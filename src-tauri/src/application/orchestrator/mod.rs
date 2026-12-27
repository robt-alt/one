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
use crate::domain::orchestration::prompt_templates::PromptLocale;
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

/// Concurrency mode for dispatching a multi-member turn wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WaveExecutionMode {
    /// Run all targets concurrently (used for greetings/roll-call `broadcast`, manual
    /// `trigger_all`, and internal Role Huddle peer waves).
    Parallel,
    /// Run targets sequentially one after another: `target_ids[0]` leads first and persists
    /// its reply, then each subsequent member sees the lead's message and responds directly
    /// with commentary/critique instead of writing parallel overlapping essays.
    Sequential,
}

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
            WaveExecutionMode::Sequential,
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
            let _ = svc
                .run_agent_turn(
                    rid,
                    agent_id,
                    hop,
                    trace_id,
                    parent_id,
                    parent_id,
                    "user".to_string(),
                    triggered_by_name,
                    admin_managed,
                    Some(msg_id),
                    None,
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
            let mode = if room.is_huddle() {
                WaveExecutionMode::Parallel
            } else {
                WaveExecutionMode::Sequential
            };
            self.dispatch_wave(
                room_id,
                target_ids,
                1,
                Some(trigger_msg.id),
                Some(trigger_msg.id),
                "user",
                &user_display,
                admin_managed,
                mode,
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
                    WaveExecutionMode::Parallel,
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
                let mode = if trigger_all || room.is_huddle() {
                    WaveExecutionMode::Parallel
                } else {
                    WaveExecutionMode::Sequential
                };
                self.dispatch_wave(
                    room_id,
                    target_ids,
                    1,
                    Some(msg.id),
                    Some(msg.id),
                    "user",
                    &user_display,
                    admin_managed,
                    mode,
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
        mode: WaveExecutionMode,
    ) {
        if target_ids.is_empty() {
            return;
        }
        if let Some(tid) = trace_id {
            self.state.register_wave_targets(tid, hop, &target_ids);
        }

        // Main-group substantive multi-speaker waves run sequentially (Lead -> Commentator):
        // speaker 0 leads first and posts to the room, then each subsequent member sees the
        // lead's reply in unread context and responds directly instead of writing parallel
        // overlapping essays.
        if mode == WaveExecutionMode::Sequential && target_ids.len() >= 2 {
            let svc = self.clone();
            let rid = room_id.to_string();
            let trig_id = triggered_by_id.to_string();
            let trig_name = triggered_by_name.to_string();
            let (_, locale) = self.state.build_local_provider_ctx();
            let abort_handle = spawn_background(async move {
                let wave_origin_msg_id = parent_msg_id;
                let wave_has_handoff_card = wave_origin_msg_id
                    .and_then(|pid| MessageRepo::new(svc.state.db.clone()).get(pid).ok().flatten())
                    .map(|m| m.room_id == rid && m.meta.get("handoff_card").is_some())
                    .unwrap_or(false);
                let mut prior_speakers: Vec<String> = Vec::new();
                let mut current_parent_msg_id = parent_msg_id;
                let mut halted = false;

                for (idx, aid) in target_ids.into_iter().enumerate() {
                    if idx > 0 {
                        if !halted {
                            halted = svc.state.is_trace_paused_for_goal_shift(trace_id)
                                || RoomRepo::new(svc.state.db.clone())
                                    .get(&rid)
                                    .ok()
                                    .flatten()
                                    .map(|r| r.paused || r.is_dissolved())
                                    .unwrap_or(true);
                        }
                        if halted {
                            svc.state.discard_wave_member(trace_id, hop, &aid);
                            continue;
                        }
                    }

                    let relay_prior = if prior_speakers.is_empty() {
                        None
                    } else {
                        Some(prior_speakers.clone())
                    };
                    let effective_trig_name = if prior_speakers.is_empty() || wave_has_handoff_card
                    {
                        trig_name.clone()
                    } else {
                        match locale {
                            PromptLocale::ZhCn => format!("{trig_name}（接力评议）"),
                            PromptLocale::EnUs => format!("{trig_name} (Relay Commentary)"),
                        }
                    };

                    let outcome = svc
                        .run_agent_turn(
                            rid.clone(),
                            aid,
                            hop,
                            trace_id,
                            current_parent_msg_id,
                            wave_origin_msg_id,
                            trig_id.clone(),
                            effective_trig_name,
                            admin_managed,
                            None,
                            relay_prior,
                        )
                        .await;

                    if outcome.halt_remaining_wave {
                        halted = true;
                    }
                    if !outcome.is_reroute {
                        if let Some(mid) = outcome.posted_msg_id {
                            current_parent_msg_id = Some(mid);
                        }
                        if !outcome.speaker_name.is_empty() {
                            prior_speakers.push(outcome.speaker_name);
                        }
                    }
                }
            });
            self.state.track_handle(room_id, abort_handle);
            return;
        }

        for aid in target_ids {
            let svc = self.clone();
            let rid = room_id.to_string();
            let trig_id = triggered_by_id.to_string();
            let trig_name = triggered_by_name.to_string();
            let abort_handle = spawn_background(async move {
                let _ = svc
                    .run_agent_turn(
                        rid,
                        aid,
                        hop,
                        trace_id,
                        parent_msg_id,
                        parent_msg_id,
                        trig_id,
                        trig_name,
                        admin_managed,
                        None,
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
mod goal_shift_tests;
