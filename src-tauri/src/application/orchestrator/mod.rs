mod admin_runner;
pub(crate) mod huddle_runner;
pub(crate) mod reply_processor;
mod runtime_state;
mod turn_runner;

use serde_json::{json, Map};
use std::sync::Arc;

use crate::application::memory::{ExperienceDistiller, MilestoneService, ProviderActivityHub};
use crate::application::orchestrator::runtime_state::{spawn_background, OrchestratorState};
use crate::application::runtime_interaction_hub::RuntimeInteractionHub;
use crate::application::work::{ChatHandoffSink, WorkService};
use crate::domain::message::{attach_sys_msg, sys_meta, Attachment, Message};
use crate::domain::milestone::CreateMilestoneInput;
use crate::domain::orchestration::directives::extract_mentions;
use crate::domain::orchestration::routing_pipeline::{
    evaluate_ingress_routing, IngressAction, IngressContext,
};
use crate::domain::orchestration::routing_rules::RerouteHint;
use crate::domain::reference::MessageReference;
use crate::domain::room::{Room, UpdateRoomInput};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::OnePlatformMcpServer;
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::sqlite::{
    message_repo::MessageRepo,
    milestone_repo::MilestoneRepo,
    room_repo::{RoomRepo, SessionPatch},
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};

/// Public orchestration facade for user messages, manual member triggers, room pausing, and wave dispatch.
#[derive(Clone)]
pub struct OrchestratorService {
    pub(super) state: Arc<OrchestratorState>,
}

impl OrchestratorService {
    pub fn new(
        db: Database,
        events: Arc<dyn EventBus>,
        sidecar: BuiltinSidecarManager,
        work: WorkService,
        platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    ) -> Self {
        Self {
            state: Arc::new(OrchestratorState::new(
                db,
                events,
                sidecar,
                work,
                platform_mcp,
            )),
        }
    }

    pub fn set_interactions(&self, hub: Arc<RuntimeInteractionHub>) {
        let _ = self.state.interactions.set(hub);
    }

    pub fn set_provider_activity(&self, hub: ProviderActivityHub) {
        let _ = self.state.provider_activity.set(hub);
    }

    pub fn set_experience_distiller(&self, distiller: ExperienceDistiller) {
        let _ = self.state.experience_distiller.set(distiller);
    }

    pub fn set_milestones(&self, milestones: MilestoneService) {
        let _ = self.state.milestones.set(milestones);
    }

    pub fn set_runtime_pool(&self, pool: Arc<PersistentRuntimePool>) {
        let _ = self.state.runtime_pool.set(pool);
    }

    /// Abort all active orchestration handles for a room and emit idle agent/admin statuses
    /// without posting a "paused" notice (used during room dissolution).
    pub fn abort_room_tasks_silently(&self, room_id: &str) -> usize {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let cancelled = self.state.abort_room_handles(room_id);
        if let Some(pool) = self.state.runtime_pool.get() {
            pool.evict_room(room_id);
        }
        if let Some(hub) = self.state.interactions.get() {
            hub.cancel_for_room(room_id);
        }
        if let Ok(Some(latest_room)) = room_repo.get(room_id) {
            for member in &latest_room.members {
                if member.session.status == "thinking" {
                    let _ = room_repo.update_session(
                        room_id,
                        &member.agent.id,
                        &SessionPatch {
                            status: Some("idle".to_string()),
                            ..Default::default()
                        },
                    );
                    self.state.events.emit(DomainEvent::AgentStatus {
                        room_id: room_id.to_string(),
                        agent_id: member.agent.id.clone(),
                        agent_name: member.effective_name().to_string(),
                        avatar_emoji: member.agent.avatar_emoji.clone(),
                        avatar_color: member.agent.avatar_color.clone(),
                        status: "idle".to_string(),
                        trace_id: None,
                        parent_msg_id: None,
                        hop: None,
                        replace_msg_id: None,
                        triggered_by_name: String::new(),
                        session_id: String::new(),
                        error: String::new(),
                        status_code: String::new(),
                        status_params: Map::new(),
                    });
                }
            }
        }
        self.state.events.emit(DomainEvent::AdminStatus {
            room_id: room_id.to_string(),
            trace_id: 0,
            hop: 0,
            status: "idle".to_string(),
            agent_name: String::new(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
        });
        cancelled
    }

    pub fn stop_room(&self, room_id: &str) -> AppResult<usize> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let existing = room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if existing.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let room = room_repo
            .update(
                room_id,
                &UpdateRoomInput {
                    paused: Some(true),
                    ..Default::default()
                },
            )?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;

        let cancelled = self.state.abort_room_handles(room_id);
        if let Some(hub) = self.state.interactions.get() {
            hub.cancel_for_room(room_id);
        }

        // Re-read after aborting handles so any session that flipped to 'thinking' right before
        // abort is also cleanly reset back to idle.
        let latest_room = room_repo.get(room_id)?.unwrap_or(room);
        for member in &latest_room.members {
            if member.session.status == "thinking" {
                let _ = room_repo.update_session(
                    room_id,
                    &member.agent.id,
                    &SessionPatch {
                        status: Some("idle".to_string()),
                        ..Default::default()
                    },
                );
                self.state.events.emit(DomainEvent::AgentStatus {
                    room_id: room_id.to_string(),
                    agent_id: member.agent.id.clone(),
                    agent_name: member.effective_name().to_string(),
                    avatar_emoji: member.agent.avatar_emoji.clone(),
                    avatar_color: member.agent.avatar_color.clone(),
                    status: "idle".to_string(),
                    trace_id: None,
                    parent_msg_id: None,
                    hop: None,
                    replace_msg_id: None,
                    triggered_by_name: String::new(),
                    session_id: String::new(),
                    error: String::new(),
                    status_code: String::new(),
                    status_params: Map::new(),
                });
            }
        }
        self.state.events.emit(DomainEvent::AdminStatus {
            room_id: room_id.to_string(),
            trace_id: 0,
            hop: 0,
            status: "idle".to_string(),
            agent_name: String::new(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
        });

        let pause_meta = sys_meta("relay_paused", json!({ "count": cancelled }));
        let sys_msg = msg_repo.add(
            room_id,
            "system",
            "system",
            "系统",
            &format!("已暂停本群自动接力，并中止 {cancelled} 个进行中的任务。"),
            &[],
            &[],
            &pause_meta,
            None,
        )?;
        self.state
            .events
            .emit(DomainEvent::MessageCreated { message: sys_msg });
        let fresh = room_repo.get(room_id)?.unwrap_or(latest_room);
        self.state
            .events
            .emit(DomainEvent::RoomUpdated { room: fresh });
        Ok(cancelled)
    }

    pub fn send_user_message(
        &self,
        room_id: &str,
        content: &str,
        attachments: Vec<Attachment>,
        references: Vec<MessageReference>,
        trigger_all: bool,
    ) -> AppResult<Message> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let room = room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if room.is_huddle() && room.huddle_status == "awaiting_human" {
            self.resume_huddle_from_user(room_id);
        }

        let trimmed = content.trim();
        let clean_refs: Vec<MessageReference> = references
            .into_iter()
            .filter_map(MessageReference::normalized)
            .collect();
        if trimmed.is_empty() && attachments.is_empty() && clean_refs.is_empty() {
            return Err(AppError::invalid("message.empty"));
        }

        let mentions = extract_mentions(trimmed, &room.members, "", false);
        let sender_name = room.effective_user_label("我");
        let mut meta = Map::new();
        if !clean_refs.is_empty() {
            meta.insert("references".to_string(), json!(clean_refs));
        }
        let msg = msg_repo.add(
            room_id,
            "user",
            "user",
            sender_name,
            trimmed,
            &attachments,
            &mentions,
            &meta,
            None,
        )?;
        self.state
            .events
            .emit(DomainEvent::MessageCreated { message: msg.clone() });

        if room.members.is_empty() {
            if let Ok(Some(fresh)) = room_repo.get(room_id) {
                self.state
                    .events
                    .emit(DomainEvent::RoomUpdated { room: fresh });
            }
            return Ok(msg);
        }

        let svc = self.clone();
        let rid = room_id.to_string();
        let msg_clone = msg.clone();
        let abort_handle = spawn_background(async move {
            svc.handle_user_message(&rid, &msg_clone, trigger_all).await;
        });
        self.state.track_handle(room_id, abort_handle);
        Ok(msg)
    }

    pub fn trigger_member(&self, room_id: &str, agent_id: &str) -> AppResult<()> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let room = room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if room.is_huddle() && room.huddle_status == "awaiting_human" {
            self.resume_huddle_from_user(room_id);
        }
        if !room.members.iter().any(|m| m.agent.id == agent_id) {
            return Err(AppError::not_found("room.member_not_found"));
        }
        let recent = msg_repo.list(room_id, 0, 20)?;
        let latest_user = recent.iter().rev().find(|m| m.sender_type == "user");
        let trace_id = latest_user.map(|m| m.id);
        let parent_id = latest_user.map(|m| m.id);
        let user_display = room.effective_user_label("手动唤醒").to_string();
        let admin_managed = room.kind == "group" && room.admin_enabled && room.auto_relay;

        self.dispatch_wave(
            room_id,
            vec![agent_id.to_string()],
            1,
            trace_id,
            parent_id,
            "user",
            &user_display,
            admin_managed,
        );
        Ok(())
    }

    /// Retry a previously failed agent message IN-PLACE, preserving its original slot, trace_id,
    /// parent_msg_id, and hop so the failed error bubble is replaced seamlessly instead of spawning
    /// a duplicate message below it.
    pub fn retry_failed_message(&self, room_id: &str, msg_id: i64) -> AppResult<()> {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let room = room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let failed = msg_repo
            .get(msg_id)?
            .filter(|m| m.room_id == room_id)
            .ok_or_else(|| AppError::not_found("message.not_found"))?;
        if failed.sender_type != "agent"
            || !failed
                .meta
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            return Err(AppError::invalid("message.not_retryable"));
        }
        let agent_id = failed.sender_id.clone();
        if !room.members.iter().any(|m| m.agent.id == agent_id) {
            return Err(AppError::not_found("room.member_not_found"));
        }
        let room = if room.paused {
            if let Ok(Some(resumed)) = room_repo.update(
                room_id,
                &UpdateRoomInput {
                    paused: Some(false),
                    ..Default::default()
                },
            ) {
                self.state
                    .events
                    .emit(DomainEvent::RoomUpdated { room: resumed.clone() });
                resumed
            } else {
                room
            }
        } else {
            room
        };

        let recent = msg_repo.list(room_id, 0, 20)?;
        let latest_user = recent.iter().rev().find(|m| m.sender_type == "user");
        let trace_id = failed
            .meta
            .get("trace_id")
            .and_then(|v| v.as_i64())
            .or_else(|| latest_user.map(|m| m.id));
        let parent_id = failed
            .meta
            .get("parent_msg_id")
            .and_then(|v| v.as_i64())
            .or(trace_id);
        let hop = failed
            .meta
            .get("hop")
            .and_then(|v| v.as_i64())
            .map(|h| (h as i32).max(1))
            .unwrap_or(1);
        let triggered_by_name = failed
            .meta
            .get("triggered_by_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| room.effective_user_label("手动唤醒").to_string());
        let admin_managed = room.kind == "group" && room.admin_enabled && room.auto_relay;

        if let Some(tid) = trace_id {
            self.state
                .register_wave_targets(tid, hop, &[agent_id.clone()]);
        }
        let svc = self.clone();
        let rid = room_id.to_string();
        let abort_handle = spawn_background(async move {
            svc.run_agent_turn(
                rid,
                agent_id,
                hop,
                trace_id,
                parent_id,
                "user".to_string(),
                triggered_by_name,
                admin_managed,
                Some(msg_id),
            )
            .await;
        });
        self.state.track_handle(room_id, abort_handle);
        Ok(())
    }

    /// Resolve a pending inline `[GOAL_SHIFT]` confirmation card:
    /// - `"switch"`: archive messages strictly before `trigger_msg_id` into a Milestone titled
    ///   with the old goal, reset all non-admin CLI sessions to a clean slate, update the room's
    ///   `active_goal` to the new goal (or clear if empty), and immediately answer `trigger_msg_id`.
    /// - `"keep"`: preserve the current goal and all CLI sessions, mark `trigger_msg_id` with
    ///   `suppress_goal_shift = true`, and immediately answer `trigger_msg_id`.
    pub fn resolve_goal_shift(
        &self,
        room_id: &str,
        prompt_msg_id: i64,
        action: &str,
    ) -> AppResult<Room> {
        let norm_action = action.trim().to_ascii_lowercase();
        if norm_action != "switch" && norm_action != "keep" {
            return Err(AppError::invalid("goal_shift.invalid_action"));
        }

        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let room = room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }

        let prompt_msg = msg_repo
            .get(prompt_msg_id)?
            .filter(|m| m.room_id == room_id && m.sender_type == "system")
            .ok_or_else(|| AppError::not_found("message.not_found"))?;
        let gs_obj = prompt_msg
            .meta
            .get("goal_shift")
            .and_then(|v| v.as_object())
            .ok_or_else(|| AppError::invalid("goal_shift.not_prompt"))?;

        let status = gs_obj
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("pending");
        if status != "pending" {
            return Ok(room);
        }

        let old_goal = gs_obj
            .get("old_goal")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| room.active_goal.trim())
            .to_string();
        let new_goal = gs_obj
            .get("new_goal")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let trigger_msg_id = gs_obj
            .get("trigger_msg_id")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let target_agent_id = gs_obj
            .get("target_agent_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();

        if norm_action == "switch" {
            let seal_end = trigger_msg_id.saturating_sub(1);
            let milestone_title = if !old_goal.is_empty() {
                old_goal.clone()
            } else {
                "阶段归档".to_string()
            };
            let mut milestone_created = false;
            let mut milestone_seq: i32 = 0;

            if let Some(ms_svc) = self.state.milestones.get() {
                match ms_svc.create_milestone(
                    room_id,
                    &CreateMilestoneInput {
                        title: milestone_title,
                        summary: None,
                        end_msg_id: (seal_end > 0).then_some(seal_end),
                        // Preserve existing warm CLI sessions across tasks within the same project
                        // so members keep their codebase sweet spot; users can manually trigger
                        // "Fresh w/ Memory" in Room Settings whenever they want a clean slate.
                        reset_member_sessions: false,
                    },
                ) {
                    Ok(ms) => {
                        milestone_created = true;
                        milestone_seq = ms.seq;
                    }
                    Err(err) => {
                        tracing::info!(
                            "[goal:switch] room={} milestone skipped ({}), preserving member sessions",
                            room_id,
                            err.code
                        );
                        let _ = MilestoneRepo::new(self.state.db.clone()).discard_active(room_id);
                    }
                }
            } else {
                let _ = MilestoneRepo::new(self.state.db.clone()).discard_active(room_id);
            }

            let updated_room = room_repo
                .set_active_goal(room_id, &new_goal, trigger_msg_id)?
                .unwrap_or(room);
            if !new_goal.trim().is_empty() {
                let _ = MilestoneRepo::new(self.state.db.clone()).ensure_active_task(
                    room_id,
                    &new_goal,
                    trigger_msg_id,
                );
            }
            self.state.events.emit(DomainEvent::RoomMemoryChanged {
                room_id: room_id.to_string(),
            });

            let mut next_meta = prompt_msg.meta.clone();
            if let Some(obj) = next_meta
                .get_mut("goal_shift")
                .and_then(|v| v.as_object_mut())
            {
                obj.insert("status".to_string(), json!("switched"));
                obj.insert("milestone_created".to_string(), json!(milestone_created));
                obj.insert("milestone_seq".to_string(), json!(milestone_seq));
            }
            let (sys_code, fallback_text) = if new_goal.is_empty() {
                (
                    "goal_shift_cleared",
                    format!("已归档旧目标「{}」，等待确立新目标。", old_goal),
                )
            } else {
                (
                    "goal_shift_switched",
                    format!("已归档「{}」，切换至新目标「{}」。", old_goal, new_goal),
                )
            };
            attach_sys_msg(
                &mut next_meta,
                sys_code,
                json!({
                    "old_goal": old_goal,
                    "new_goal": new_goal,
                    "milestone_seq": milestone_seq,
                }),
            );
            if let Ok(updated_msg) = msg_repo.update_meta_in_place(
                room_id,
                prompt_msg_id,
                Some(&fallback_text),
                &next_meta,
            ) {
                self.state
                    .events
                    .emit(DomainEvent::MessageUpdated { message: updated_msg });
            }

            // Prevent the freshly switched session from immediately re-triggering `[GOAL_SHIFT]`
            // on the exact same triggering message.
            if trigger_msg_id > 0 && !new_goal.is_empty() {
                if let Ok(Some(tmsg)) = msg_repo.get(trigger_msg_id) {
                    if tmsg.room_id == room_id {
                        let mut tmeta = tmsg.meta.clone();
                        tmeta.insert("suppress_goal_shift".to_string(), json!(true));
                        let _ = msg_repo.update_meta_in_place(room_id, trigger_msg_id, None, &tmeta);
                    }
                }
            }

            self.state
                .events
                .emit(DomainEvent::RoomUpdated { room: updated_room.clone() });

            if trigger_msg_id > 0 {
                self.state.clear_trace_goal_shift_pause(trigger_msg_id);
                self.resume_after_goal_decision(room_id, trigger_msg_id, &target_agent_id);
            }
            return Ok(updated_room);
        }

        // action == "keep"
        let mut next_meta = prompt_msg.meta.clone();
        if let Some(obj) = next_meta
            .get_mut("goal_shift")
            .and_then(|v| v.as_object_mut())
        {
            obj.insert("status".to_string(), json!("kept"));
        }
        attach_sys_msg(
            &mut next_meta,
            "goal_shift_kept",
            json!({ "old_goal": old_goal }),
        );
        let fallback_text = format!("已保留当前目标「{}」继续讨论。", old_goal);
        if let Ok(updated_msg) = msg_repo.update_meta_in_place(
            room_id,
            prompt_msg_id,
            Some(&fallback_text),
            &next_meta,
        ) {
            self.state
                .events
                .emit(DomainEvent::MessageUpdated { message: updated_msg });
        }

        if trigger_msg_id > 0 {
            if let Ok(Some(tmsg)) = msg_repo.get(trigger_msg_id) {
                if tmsg.room_id == room_id {
                    let mut tmeta = tmsg.meta.clone();
                    tmeta.insert("suppress_goal_shift".to_string(), json!(true));
                    let _ = msg_repo.update_meta_in_place(room_id, trigger_msg_id, None, &tmeta);
                }
            }
            self.state.clear_trace_goal_shift_pause(trigger_msg_id);
            self.resume_after_goal_decision(room_id, trigger_msg_id, &target_agent_id);
        }
        Ok(room)
    }

    fn resume_after_goal_decision(
        &self,
        room_id: &str,
        trigger_msg_id: i64,
        preferred_agent_id: &str,
    ) {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let Ok(Some(mut room)) = room_repo.get(room_id) else {
            return;
        };
        if room.is_dissolved() || room.members.is_empty() {
            return;
        }
        let Ok(Some(trigger_msg)) = msg_repo.get(trigger_msg_id) else {
            return;
        };
        if trigger_msg.room_id != room_id {
            return;
        }
        if room.paused {
            if let Ok(Some(resumed)) = room_repo.update(
                room_id,
                &UpdateRoomInput {
                    paused: Some(false),
                    ..Default::default()
                },
            ) {
                room = resumed.clone();
                self.state
                    .events
                    .emit(DomainEvent::RoomUpdated { room: resumed });
            }
        }

        let explicit_targets: Vec<String> = if trigger_msg.mentions.len() > 1 {
            trigger_msg
                .mentions
                .iter()
                .filter(|mid| room.members.iter().any(|m| m.agent.id == **mid))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let target_ids = if !explicit_targets.is_empty() {
            explicit_targets
        } else if !preferred_agent_id.is_empty()
            && room.members.iter().any(|m| m.agent.id == preferred_agent_id)
        {
            vec![preferred_agent_id.to_string()]
        } else {
            Vec::new()
        };

        if !target_ids.is_empty() {
            let user_display = room.effective_user_label("我").to_string();
            let admin_managed = room.kind == "group" && room.admin_enabled && room.auto_relay;
            self.dispatch_wave(
                room_id,
                target_ids,
                1,
                Some(trigger_msg.id),
                Some(trigger_msg.id),
                "user",
                &user_display,
                admin_managed,
            );
        } else {
            let svc = self.clone();
            let rid = room_id.to_string();
            let handle = spawn_background(async move {
                svc.handle_user_message(&rid, &trigger_msg, false).await;
            });
            self.state.track_handle(room_id, handle);
        }
    }

    pub async fn handle_user_message(&self, room_id: &str, msg: &Message, trigger_all: bool) {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let Ok(Some(mut room)) = room_repo.get(room_id) else {
            return;
        };
        if room.is_dissolved() {
            return;
        }
        if room.paused {
            if let Ok(Some(resumed)) = room_repo.update(
                room_id,
                &UpdateRoomInput {
                    paused: Some(false),
                    ..Default::default()
                },
            ) {
                room = resumed.clone();
                self.state
                    .events
                    .emit(DomainEvent::RoomUpdated { room: resumed });
            }
        }
        if room.members.is_empty() {
            return;
        }

        let explicit_mentions = extract_mentions(&msg.content, &room.members, "", false);
        let user_display = room.effective_user_label("我").to_string();

        // Deterministic ingress for Agent-First Role Huddles: bypass Group Admin LLM completely.
        if room.is_huddle() {
            let admin_id = room.admin_agent_id.trim();
            let target_ids: Vec<String> = if !explicit_mentions.is_empty() {
                explicit_mentions
                    .into_iter()
                    .filter(|id| admin_id.is_empty() || id != admin_id)
                    .collect()
            } else if trigger_all {
                room.members
                    .iter()
                    .map(|m| m.agent.id.clone())
                    .filter(|id| admin_id.is_empty() || id != admin_id)
                    .collect()
            } else if !room.huddle_lead_agent_id.trim().is_empty()
                && room
                    .members
                    .iter()
                    .any(|m| m.agent.id == room.huddle_lead_agent_id)
            {
                vec![room.huddle_lead_agent_id.clone()]
            } else {
                room.members
                    .iter()
                    .map(|m| m.agent.id.clone())
                    .filter(|id| admin_id.is_empty() || id != admin_id)
                    .take(1)
                    .collect()
            };
            if !target_ids.is_empty() {
                self.dispatch_wave(
                    room_id,
                    target_ids,
                    1,
                    Some(msg.id),
                    Some(msg.id),
                    "user",
                    &user_display,
                    false,
                );
            }
            return;
        }

        let ingress = evaluate_ingress_routing(&IngressContext {
            room: &room,
            content: &msg.content,
            explicit_mentions: &explicit_mentions,
            trigger_all,
        });
        tracing::info!(
            "[routing:ingress] room={} trace={} rule={} path={}",
            room_id,
            msg.id,
            ingress.trace.matched_rule,
            ingress.trace.compact_path()
        );

        match ingress.action {
            IngressAction::Dispatch {
                target_ids,
                admin_managed,
            } => {
                self.dispatch_wave(
                    room_id,
                    target_ids,
                    1,
                    Some(msg.id),
                    Some(msg.id),
                    "user",
                    &user_display,
                    admin_managed,
                );
            }
            IngressAction::DelegateToAdmin {
                required_ids,
                trigger_context,
            } => {
                if !required_ids.is_empty() {
                    self.state.set_required_members(msg.id, &required_ids);
                }
                self.spawn_admin_routing(
                    room_id.to_string(),
                    msg.id,
                    msg.id,
                    1,
                    Vec::new(),
                    trigger_context,
                    Vec::new(),
                    Vec::new(),
                );
            }
            IngressAction::NoAction => {
                if let Ok(Some(fresh)) = room_repo.get(room_id) {
                    self.state
                        .events
                        .emit(DomainEvent::RoomUpdated { room: fresh });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_wave(
        &self,
        room_id: &str,
        target_ids: Vec<String>,
        hop: i32,
        trace_id: Option<i64>,
        parent_msg_id: Option<i64>,
        triggered_by_id: &str,
        triggered_by_name: &str,
        admin_managed: bool,
    ) {
        if target_ids.is_empty() {
            return;
        }
        if let Some(tid) = trace_id {
            self.state.register_wave_targets(tid, hop, &target_ids);
        }
        for aid in target_ids {
            let svc = self.clone();
            let rid = room_id.to_string();
            let trig_id = triggered_by_id.to_string();
            let trig_name = triggered_by_name.to_string();
            let abort_handle = spawn_background(async move {
                svc.run_agent_turn(
                    rid,
                    aid,
                    hop,
                    trace_id,
                    parent_msg_id,
                    trig_id,
                    trig_name,
                    admin_managed,
                    None,
                )
                .await;
            });
            self.state.track_handle(room_id, abort_handle);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_admin_routing(
        &self,
        room_id: String,
        trace_id: i64,
        parent_msg_id: i64,
        hop: i32,
        last_speakers: Vec<String>,
        trigger_context: String,
        wave_hints: Vec<(String, String)>,
        wave_reroutes: Vec<RerouteHint>,
    ) {
        let svc = self.clone();
        let rid_track = room_id.clone();
        let abort_handle = spawn_background(async move {
            svc.run_admin_routing(
                room_id,
                trace_id,
                parent_msg_id,
                hop,
                last_speakers,
                trigger_context,
                wave_hints,
                wave_reroutes,
            )
            .await;
        });
        self.state.track_handle(&rid_track, abort_handle);
    }
}

impl ChatHandoffSink for OrchestratorService {
    fn on_work_returned_to_chat(
        &self,
        room_id: String,
        conclusion_msg_id: i64,
        parent_speaker_name: String,
        next_role: String,
        next_hint: String,
    ) {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let Ok(Some(room)) = room_repo.get(&room_id) else {
            return;
        };
        if room.is_dissolved()
            || room.paused
            || !room.auto_relay
            || !room.admin_enabled
            || room.kind != "group"
        {
            return;
        }
        let trigger_context = if next_role.trim().is_empty() {
            format!("协作工单已完成并由 {parent_speaker_name} 汇总回群，请结合推进建议决定下一步")
        } else {
            format!(
                "协作工单已完成并由 {parent_speaker_name} 汇总回群，请为下一步（{next_role}）指定具体成员"
            )
        };
        let hints = if next_hint.trim().is_empty() {
            Vec::new()
        } else {
            vec![(parent_speaker_name.clone(), next_hint)]
        };
        self.spawn_admin_routing(
            room_id,
            conclusion_msg_id,
            conclusion_msg_id,
            2,
            vec![parent_speaker_name],
            trigger_context,
            hints,
            Vec::new(),
        );
    }
}

#[cfg(test)]
mod goal_shift_tests {
    use super::*;
    use crate::application::memory::MilestoneService;
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
    use crate::infra::sqlite::{
        agent_repo::AgentRepo, milestone_repo::MilestoneRepo, room_repo::NewRoomRecord,
    };
    use crate::shared::paths::AppPaths;
    use tempfile::tempdir;

    struct TestNoopBus;
    impl EventBus for TestNoopBus {
        fn emit(&self, _event: DomainEvent) {}
    }

    fn setup_goal_test_fixture() -> (
        tempfile::TempDir,
        Database,
        OrchestratorService,
        String,
        String,
        i64,
        i64,
    ) {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let events: Arc<dyn EventBus> = Arc::new(TestNoopBus);
        let sidecar = BuiltinSidecarManager::new(paths.clone());
        let work = WorkService::new(paths, db.clone(), events.clone(), sidecar.clone());
        let milestones = MilestoneService::new(db.clone(), sidecar.clone(), events.clone());
        let orch = OrchestratorService::new(db.clone(), events, sidecar, work, None);
        orch.set_milestones(milestones);

        let agent_repo = AgentRepo::new(db.clone());
        let a1 = agent_repo
            .create(&CreateAgentInput {
                name: "方案专家".to_string(),
                title: "planning".to_string(),
                personality: String::new(),
                avatar_emoji: "🧠".to_string(),
                avatar_color: "#1456f0".to_string(),
                provider: "test_noop".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".to_string(),
                enabled_skills: Vec::new(),
                node_id: String::new(),
            })
            .unwrap();
        let a2 = agent_repo
            .create(&CreateAgentInput {
                name: "开发专家".to_string(),
                title: "execution".to_string(),
                personality: String::new(),
                avatar_emoji: "🛠".to_string(),
                avatar_color: "#1456f0".to_string(),
                provider: "test_noop".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".to_string(),
                enabled_skills: Vec::new(),
                node_id: String::new(),
            })
            .unwrap();

        let room_repo = RoomRepo::new(db.clone());
        let room = room_repo
            .create(&NewRoomRecord {
                name: "测试协作群".to_string(),
                kind: "group".to_string(),
                member_ids: vec![a1.id.clone(), a2.id.clone()],
                auto_relay: true,
                admin_enabled: false,
                ..Default::default()
            })
            .unwrap();
        room_repo
            .set_active_goal(&room.id, "政府书库 XML 同步脚本", 1)
            .unwrap();
        let active_t1 = MilestoneRepo::new(db.clone())
            .ensure_active_task(&room.id, "政府书库 XML 同步脚本", 1)
            .unwrap();
        assert_eq!(active_t1.status, "active");

        let msg_repo = MessageRepo::new(db.clone());
        let m1 = msg_repo
            .add(&room.id, "user", "user", "我", "做个书库 XML 同步脚本", &[], &[], &Map::new(), None)
            .unwrap();
        let _m2 = msg_repo
            .add(&room.id, "agent", &a1.id, "方案专家", "方案已定稿。", &[], &[], &Map::new(), None)
            .unwrap();

        // Simulate existing active native CLI sessions before the pivot.
        for aid in [&a1.id, &a2.id] {
            room_repo
                .update_session(
                    &room.id,
                    aid,
                    &SessionPatch {
                        provider_session_id: Some(format!("sess_{aid}")),
                        increment_turn: true,
                        last_seen_msg_id: Some(m1.id + 1),
                        ..Default::default()
                    },
                )
                .unwrap();
        }

        let trigger_msg = msg_repo
            .add(
                &room.id,
                "user",
                "user",
                "我",
                "接下来我们做一个全新的登录页权限控制模块",
                &[],
                &[],
                &Map::new(),
                None,
            )
            .unwrap();

        let mut gs_meta = Map::new();
        gs_meta.insert("is_goal_shift_prompt".to_string(), json!(true));
        gs_meta.insert("trace_id".to_string(), json!(trigger_msg.id));
        gs_meta.insert(
            "goal_shift".to_string(),
            json!({
                "status": "pending",
                "old_goal": "政府书库 XML 同步脚本",
                "new_goal": "登录页权限控制模块",
                "reason": "与当前书库同步脚本无关的新需求",
                "trigger_msg_id": trigger_msg.id,
                "target_agent_id": a1.id,
                "detected_by_name": "方案专家",
                "milestone_created": false,
                "milestone_seq": 0,
            }),
        );
        let prompt_msg = msg_repo
            .add(
                &room.id,
                "system",
                "goal_shift",
                "系统",
                "检测到新目标",
                &[],
                &[],
                &gs_meta,
                None,
            )
            .unwrap();

        (dir, db, orch, room.id, a1.id, trigger_msg.id, prompt_msg.id)
    }

    #[tokio::test]
    async fn resolve_goal_shift_switch_archives_milestone_preserves_sessions_and_updates_goal() {
        let (_dir, db, orch, room_id, a1_id, trigger_msg_id, prompt_msg_id) =
            setup_goal_test_fixture();

        let ms_repo = MilestoneRepo::new(db.clone());
        let active_before_id = ms_repo.get_active(&room_id).unwrap().unwrap().id;

        let updated_room = orch
            .resolve_goal_shift(&room_id, prompt_msg_id, "switch")
            .unwrap();
        orch.abort_room_tasks_silently(&room_id);

        assert_eq!(updated_room.active_goal, "登录页权限控制模块");
        assert_eq!(updated_room.active_goal_since_msg_id, trigger_msg_id);

        let milestones = ms_repo.list_by_room(&room_id).unwrap();
        assert_eq!(milestones.len(), 2);
        // Old active task #1 archived IN-PLACE with exact same ID!
        assert_eq!(milestones[0].id, active_before_id);
        assert_eq!(milestones[0].status, "closed");
        assert_eq!(milestones[0].seq, 1);
        assert_eq!(milestones[0].title, "政府书库 XML 同步脚本");
        assert_eq!(milestones[0].end_msg_id, trigger_msg_id - 1);
        // New task #2 created immediately as active with its own permanent ID!
        assert_eq!(milestones[1].status, "active");
        assert_eq!(milestones[1].seq, 2);
        assert_eq!(milestones[1].title, "登录页权限控制模块");
        assert_eq!(milestones[1].start_msg_id, trigger_msg_id);

        // Warm CLI sessions are preserved across same-project task switches.
        let room_repo = RoomRepo::new(db.clone());
        let sess = room_repo.get_session(&room_id, &a1_id).unwrap();
        assert_eq!(sess.provider_session_id, format!("sess_{a1_id}"));
        assert_eq!(sess.turn_count, 1);

        let msg_repo = MessageRepo::new(db.clone());
        let prompt_after = msg_repo.get(prompt_msg_id).unwrap().unwrap();
        let gs = prompt_after.meta.get("goal_shift").unwrap();
        assert_eq!(gs.get("status").and_then(|v| v.as_str()), Some("switched"));
        assert_eq!(gs.get("milestone_created").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(gs.get("milestone_seq").and_then(|v| v.as_i64()), Some(1));

        let trigger_after = msg_repo.get(trigger_msg_id).unwrap().unwrap();
        assert_eq!(
            trigger_after
                .meta
                .get("suppress_goal_shift")
                .and_then(|v| v.as_bool()),
            Some(true)
        );

        // Idempotent second click must not create a duplicate task or archive again.
        let _ = orch
            .resolve_goal_shift(&room_id, prompt_msg_id, "switch")
            .unwrap();
        assert_eq!(
            MilestoneRepo::new(db).list_by_room(&room_id).unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn resolve_goal_shift_keep_preserves_goal_sessions_and_suppresses_retrigger() {
        let (_dir, db, orch, room_id, a1_id, trigger_msg_id, prompt_msg_id) =
            setup_goal_test_fixture();

        let room_after = orch
            .resolve_goal_shift(&room_id, prompt_msg_id, "keep")
            .unwrap();
        orch.abort_room_tasks_silently(&room_id);

        assert_eq!(room_after.active_goal, "政府书库 XML 同步脚本");
        let ms_list = MilestoneRepo::new(db.clone())
            .list_by_room(&room_id)
            .unwrap();
        assert_eq!(ms_list.len(), 1);
        assert_eq!(ms_list[0].status, "active");

        let sess = RoomRepo::new(db.clone())
            .get_session(&room_id, &a1_id)
            .unwrap();
        assert_eq!(sess.provider_session_id, format!("sess_{a1_id}"));
        assert_eq!(sess.turn_count, 1);

        let msg_repo = MessageRepo::new(db.clone());
        let prompt_after = msg_repo.get(prompt_msg_id).unwrap().unwrap();
        assert_eq!(
            prompt_after
                .meta
                .get("goal_shift")
                .and_then(|g| g.get("status"))
                .and_then(|v| v.as_str()),
            Some("kept")
        );

        let trigger_after = msg_repo.get(trigger_msg_id).unwrap().unwrap();
        assert_eq!(
            trigger_after
                .meta
                .get("suppress_goal_shift")
                .and_then(|v| v.as_bool()),
            Some(true)
        );
    }
}
