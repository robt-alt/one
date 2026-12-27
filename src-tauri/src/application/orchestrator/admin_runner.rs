use serde_json::{json, Map};
use std::collections::{HashMap, HashSet};

use crate::application::group_admin_service::decide_next_speakers;
use crate::application::orchestrator::runtime_state::spawn_background;
use crate::application::orchestrator::OrchestratorService;
use crate::domain::message::{attach_sys_msg, Message};
use crate::domain::orchestration::admin_prompt_builder::format_user_message_for_admin;
use crate::domain::orchestration::loop_detector::{extract_trace_nodes, TurnTraceNode};
use crate::domain::orchestration::routing_pipeline::RoutingTrace;
use crate::domain::orchestration::routing_rules::{AdminDecision, RerouteHint};
use crate::infra::sqlite::{
    message_repo::MessageRepo,
    room_repo::{RoomRepo, SessionPatch},
    topic_repo::TopicRepo,
};
use crate::shared::events::DomainEvent;
use crate::shared::text::take_chars;

#[allow(clippy::too_many_arguments)]
fn build_admin_trace_meta(
    admin_id: &str,
    admin_name: &str,
    admin_emoji: &str,
    admin_color: &str,
    trace_id: i64,
    parent_msg_id: i64,
    hop: i32,
    decision: &AdminDecision,
) -> Map<String, serde_json::Value> {
    let mut trace_meta = Map::new();
    trace_meta.insert("is_admin_decision".to_string(), json!(true));
    trace_meta.insert("is_admin_routing".to_string(), json!(true));
    trace_meta.insert("agent_id".to_string(), json!(admin_id));
    trace_meta.insert("agent_name".to_string(), json!(admin_name));
    trace_meta.insert("avatar_emoji".to_string(), json!(admin_emoji));
    trace_meta.insert("avatar_color".to_string(), json!(admin_color));
    trace_meta.insert("trace_id".to_string(), json!(trace_id));
    trace_meta.insert("parent_msg_id".to_string(), json!(parent_msg_id));
    trace_meta.insert("hop".to_string(), json!(hop));
    trace_meta.insert("reason".to_string(), json!(decision.reason));
    trace_meta.insert("next_ids".to_string(), json!(decision.next_ids));
    trace_meta.insert("next_names".to_string(), json!(decision.next_names));
    trace_meta.insert("done".to_string(), json!(decision.done));
    trace_meta.insert("raw_error".to_string(), json!(decision.raw_error));
    trace_meta.insert("matched_rule".to_string(), json!(decision.matched_rule));
    trace_meta.insert("routing_trace".to_string(), json!(decision.trace_steps));
    trace_meta
}

impl OrchestratorService {
    /// Execute one Group Admin routing hop: collect context, invoke Admin decision, persist
    /// routing traces / intervention notices / dispatch errors, and trigger the chosen wave.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_admin_routing(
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
        let room_repo = RoomRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let topic_repo = TopicRepo::new(self.state.db.clone());

        let Ok(Some(initial_room)) = room_repo.get(&room_id) else {
            return;
        };
        if initial_room.paused
            || initial_room.is_dissolved()
            || !initial_room.admin_enabled
            || initial_room.is_huddle_awaiting_human()
        {
            return;
        }

        let admin_id = initial_room
            .admin_agent
            .as_ref()
            .map(|a| a.id.clone())
            .unwrap_or_else(|| "admin".to_string());
        let lock = self.state.session_lock(&room_id, &admin_id);
        let _guard = lock.lock().await;

        let Ok(Some(room)) = room_repo.get(&room_id) else {
            return;
        };
        if room.paused
            || room.is_dissolved()
            || !room.admin_enabled
            || room.is_huddle_awaiting_human()
        {
            return;
        }
        let admin_agent = room.admin_agent.clone();
        let admin_emoji = admin_agent
            .as_ref()
            .map(|a| a.avatar_emoji.clone())
            .unwrap_or_else(|| "👑".to_string());
        let admin_color = admin_agent
            .as_ref()
            .map(|a| a.avatar_color.clone())
            .unwrap_or_else(|| "#d97706".to_string());
        let admin_name = room
            .members
            .iter()
            .find(|m| m.agent.id == admin_id)
            .map(|m| m.effective_name().to_string())
            .or_else(|| admin_agent.as_ref().map(|a| a.name.clone()))
            .unwrap_or_else(|| "群管理员".to_string());

        self.state.events.emit(DomainEvent::AdminStatus {
            room_id: room_id.clone(),
            trace_id,
            hop,
            status: "routing".to_string(),
            agent_name: admin_name.clone(),
            avatar_emoji: admin_emoji.clone(),
            avatar_color: admin_color.clone(),
        });

        let recent = msg_repo.list(&room_id, 0, 18).unwrap_or_default();
        let visible_recent: Vec<Message> = recent
            .into_iter()
            .filter(|m| {
                !m.meta
                    .get("is_admin_decision")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            })
            .collect();
        let latest_visible_id = visible_recent.last().map(|m| m.id).unwrap_or(0);

        // Reuse persistent per-room CLI session for Group Admin (auto-rollover at 24 turns).
        let mut admin_session_id = String::new();
        let mut incremental_visible: Option<Vec<Message>> = None;
        if admin_agent.is_some() {
            if let Ok(sess) = room_repo.get_session(&room_id, &admin_id) {
                if !sess.provider_session_id.is_empty() && sess.turn_count < 24 {
                    admin_session_id = sess.provider_session_id;
                    let last_seen = room
                        .members
                        .iter()
                        .find(|m| m.agent.id == admin_id)
                        .map(|m| m.last_seen_msg_id)
                        .unwrap_or(0);
                    if last_seen > 0 {
                        let inc: Vec<Message> = msg_repo
                            .list(&room_id, last_seen, 30)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|m| {
                                !m.meta
                                    .get("is_admin_decision")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false)
                            })
                            .collect();
                        incremental_visible = Some(inc);
                    }
                }
            }
            let _ = room_repo.update_session(
                &room_id,
                &admin_id,
                &SessionPatch {
                    status: Some("thinking".to_string()),
                    last_error: Some(String::new()),
                    ..Default::default()
                },
            );
        }

        let (local_ctx, prompt_locale) = self.state.build_local_provider_ctx();
        let root_text = msg_repo
            .get(trace_id)
            .ok()
            .flatten()
            .map(|m| {
                if m.sender_type == "agent" {
                    m.meta
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            m.meta
                                .get("work_order_title")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                                .map(str::to_string)
                        })
                        .unwrap_or(m.content)
                } else {
                    format_user_message_for_admin(&m.content, &m.attachments, prompt_locale)
                }
            })
            .unwrap_or_default();

        let mut round_speaker_counts: HashMap<String, usize> = HashMap::new();
        let mut rerouted_ids: HashSet<String> = HashSet::new();
        let mut trace_nodes: Vec<TurnTraceNode> = Vec::new();
        let in_reroute_chain = !wave_reroutes.is_empty();
        if let Ok(tmsgs) = topic_repo.get_topic_messages(&room_id, trace_id) {
            trace_nodes = extract_trace_nodes(&tmsgs, &admin_id);
            for tm in tmsgs {
                if tm.sender_type == "agent" && tm.sender_id != admin_id {
                    // Only exclude previously rerouted members while actively resolving a reroute chain;
                    // once a specialist answers, earlier rerouters are eligible again for follow-up hops.
                    if in_reroute_chain
                        && tm
                            .meta
                            .get("is_reroute")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                    {
                        rerouted_ids.insert(tm.sender_id.clone());
                    }
                    let sname = tm.sender_name.trim();
                    if !sname.is_empty() {
                        *round_speaker_counts.entry(sname.to_string()).or_insert(0) += 1;
                    }
                }
            }
        }

        let req_ids = self.state.pending_required_ids(trace_id);
        let decision = decide_next_speakers(
            &room,
            &visible_recent,
            incremental_visible.as_deref(),
            &last_speakers,
            &req_ids,
            &wave_hints,
            &wave_reroutes,
            &rerouted_ids,
            &round_speaker_counts,
            &trace_nodes,
            &root_text,
            hop,
            room.max_hops,
            &trigger_context,
            &admin_session_id,
            &local_ctx,
            prompt_locale,
        )
        .await;

        let routing_trace = RoutingTrace {
            matched_rule: decision.matched_rule.clone(),
            steps: decision.trace_steps.clone(),
        };
        tracing::info!(
            "[routing:admin] room={} trace={} hop={} rule={} next={:?} done={} intervene={} path={}",
            room_id,
            trace_id,
            hop,
            routing_trace.matched_rule,
            decision.next_ids,
            decision.done,
            decision.intervene,
            routing_trace.compact_path()
        );

        self.state.events.emit(DomainEvent::AdminStatus {
            room_id: room_id.clone(),
            trace_id,
            hop,
            status: "idle".to_string(),
            agent_name: admin_name.clone(),
            avatar_emoji: admin_emoji.clone(),
            avatar_color: admin_color.clone(),
        });

        if admin_agent.is_some() {
            if !decision.raw_error.is_empty() {
                let _ = room_repo.update_session(
                    &room_id,
                    &admin_id,
                    &SessionPatch {
                        status: Some("error".to_string()),
                        last_error: Some(take_chars(&decision.raw_error, 400)),
                        ..Default::default()
                    },
                );
            } else {
                let _ = room_repo.update_session(
                    &room_id,
                    &admin_id,
                    &SessionPatch {
                        provider_session_id: if decision.session_id.is_empty() {
                            None
                        } else {
                            Some(decision.session_id.clone())
                        },
                        increment_turn: !decision.session_refreshed,
                        reset_turns: decision.session_refreshed,
                        status: Some("idle".to_string()),
                        last_error: Some(String::new()),
                        last_seen_msg_id: if latest_visible_id > 0 {
                            Some(latest_visible_id)
                        } else {
                            None
                        },
                        ..Default::default()
                    },
                );
            }
        }

        // Record compact hidden admin routing trace entry (including exact rule chain trace)
        let mut trace_meta = build_admin_trace_meta(
            &admin_id,
            &admin_name,
            &admin_emoji,
            &admin_color,
            trace_id,
            parent_msg_id,
            hop,
            &decision,
        );

        let trace_text = if decision.intervene {
            attach_sys_msg(
                &mut trace_meta,
                "admin_routing_stopped",
                json!({ "reason": decision.reason }),
            );
            format!("群管理员已叫停：{}", decision.reason)
        } else if !decision.next_names.is_empty() {
            let names = decision.next_names.join("、");
            if decision.reason.is_empty() {
                attach_sys_msg(
                    &mut trace_meta,
                    "admin_routing_dispatched",
                    json!({ "names": names }),
                );
                format!("群管理员指派 {names} 发言")
            } else {
                attach_sys_msg(
                    &mut trace_meta,
                    "admin_routing_dispatched_reason",
                    json!({ "names": names, "reason": decision.reason }),
                );
                format!("群管理员指派 {names} 发言（{}）", decision.reason)
            }
        } else if !decision.raw_error.is_empty() {
            attach_sys_msg(
                &mut trace_meta,
                "admin_routing_failed",
                json!({ "reason": decision.reason }),
            );
            format!("群管理员调度失败：{}", decision.reason)
        } else if decision.reason.is_empty() {
            attach_sys_msg(&mut trace_meta, "admin_routing_done", json!({}));
            "群管理员收尾".to_string()
        } else {
            attach_sys_msg(
                &mut trace_meta,
                "admin_routing_done_reason",
                json!({ "reason": decision.reason }),
            );
            format!("群管理员收尾（{}）", decision.reason)
        };

        if let Ok(admin_msg) = msg_repo.add(
            &room_id,
            "system",
            &admin_id,
            &admin_name,
            &trace_text,
            &[],
            &[],
            &trace_meta,
            None,
        ) {
            self.state
                .events
                .emit(DomainEvent::MessageCreated { message: admin_msg });
        }

        // Forced intervention -> visible amber bubble directly speaking to user
        if decision.intervene && !decision.notice.is_empty() {
            let mut nmeta = Map::new();
            nmeta.insert("is_admin_intervention".to_string(), json!(true));
            nmeta.insert("agent_id".to_string(), json!(admin_id));
            nmeta.insert("agent_name".to_string(), json!(admin_name));
            nmeta.insert(
                "provider".to_string(),
                json!(admin_agent
                    .as_ref()
                    .map(|a| a.provider.as_str())
                    .unwrap_or(&room.admin_provider)),
            );
            nmeta.insert("avatar_emoji".to_string(), json!(admin_emoji));
            nmeta.insert("avatar_color".to_string(), json!(admin_color));
            nmeta.insert(
                "title".to_string(),
                json!(admin_agent
                    .as_ref()
                    .map(|a| a.title.as_str())
                    .unwrap_or("coordination")),
            );
            nmeta.insert("trace_id".to_string(), json!(trace_id));
            nmeta.insert("parent_msg_id".to_string(), json!(parent_msg_id));
            nmeta.insert("triggered_by_name".to_string(), json!("管理员介入"));
            nmeta.insert("handoff_status".to_string(), json!("NEED_HUMAN"));
            nmeta.insert("hop".to_string(), json!(hop));
            if !decision.notice_code.is_empty() {
                attach_sys_msg(&mut nmeta, &decision.notice_code, decision.notice_params.clone());
            }
            if let Ok(notice_msg) = msg_repo.add(
                &room_id,
                "agent",
                &admin_id,
                &admin_name,
                &decision.notice,
                &[],
                &[],
                &nmeta,
                None,
            ) {
                if admin_agent.is_some() {
                    let _ = room_repo.update_session(
                        &room_id,
                        &admin_id,
                        &SessionPatch {
                            last_seen_msg_id: Some(notice_msg.id),
                            ..Default::default()
                        },
                    );
                }
                self.state
                    .events
                    .emit(DomainEvent::MessageCreated { message: notice_msg });
            }
            if room.is_active_huddle() {
                self.mark_huddle_awaiting_human(&room_id, &decision.notice);
            }
            return;
        }

        if !decision.raw_error.is_empty() {
            let mut emeta = Map::new();
            emeta.insert("is_error".to_string(), json!(true));
            emeta.insert("error_kind".to_string(), json!("admin_dispatch_error"));
            emeta.insert("agent_id".to_string(), json!(admin_id));
            emeta.insert("avatar_emoji".to_string(), json!(admin_emoji));
            emeta.insert("avatar_color".to_string(), json!(admin_color));
            emeta.insert("trace_id".to_string(), json!(trace_id));
            emeta.insert("parent_msg_id".to_string(), json!(parent_msg_id));
            emeta.insert("hop".to_string(), json!(hop));
            let err_preview = take_chars(&decision.raw_error, 600);
            attach_sys_msg(
                &mut emeta,
                "admin_dispatch_error",
                json!({ "reason": decision.reason, "error": err_preview }),
            );
            if let Ok(err_msg) = msg_repo.add(
                &room_id,
                "agent",
                &admin_id,
                &admin_name,
                &format!("调度派单失败：{}\n{err_preview}", decision.reason),
                &[],
                &[],
                &emeta,
                None,
            ) {
                self.state
                    .events
                    .emit(DomainEvent::MessageCreated { message: err_msg });
            }
            return;
        }

        if !decision.next_ids.is_empty() {
            let mode = if room.is_huddle() || decision.declared_intent == "broadcast" {
                crate::application::orchestrator::WaveExecutionMode::Parallel
            } else {
                crate::application::orchestrator::WaveExecutionMode::Sequential
            };
            self.dispatch_wave(
                &room_id,
                decision.next_ids,
                hop,
                Some(trace_id),
                Some(parent_msg_id),
                &admin_id,
                &admin_name,
                true,
                mode,
            );
        } else if decision.done && !decision.intervene && room.is_active_huddle() {
            let svc = self.clone();
            let rid = room_id.clone();
            spawn_background(async move {
                let _ = svc.conclude_role_huddle(&rid, None, false).await;
            });
        }
    }
}
