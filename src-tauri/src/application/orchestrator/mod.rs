mod admin_runner;
pub(crate) mod reply_processor;
mod runtime_state;
mod turn_runner;

use serde_json::{json, Map};
use std::sync::Arc;

use crate::application::memory::{ExperienceDistiller, ProviderActivityHub};
use crate::application::orchestrator::runtime_state::{spawn_background, OrchestratorState};
use crate::application::runtime_interaction_hub::RuntimeInteractionHub;
use crate::application::work::{ChatHandoffSink, WorkService};
use crate::domain::message::{sys_meta, Attachment, Message};
use crate::domain::orchestration::directives::extract_mentions;
use crate::domain::orchestration::routing_pipeline::{
    evaluate_ingress_routing, IngressAction, IngressContext,
};
use crate::domain::orchestration::routing_rules::RerouteHint;
use crate::domain::reference::MessageReference;
use crate::domain::room::UpdateRoomInput;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::OnePlatformMcpServer;
use crate::infra::sqlite::{
    message_repo::MessageRepo,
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

    /// Abort all active orchestration handles for a room and emit idle agent/admin statuses
    /// without posting a "paused" notice (used during room dissolution).
    pub fn abort_room_tasks_silently(&self, room_id: &str) -> usize {
        let room_repo = RoomRepo::new(self.state.db.clone());
        let cancelled = self.state.abort_room_handles(room_id);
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
