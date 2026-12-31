use serde_json::{json, Map};
use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use crate::application::memory::calibration_feedback::build_active_calibration_prompt;
use crate::application::orchestrator::reply_processor::process_agent_reply_with_goal_policy;
use crate::application::orchestrator::runtime_state::spawn_background;
use crate::application::orchestrator::{OrchestratorService, WaveExecutionMode};
use crate::application::references::registry::resolve_references;
use crate::application::references::resolver::ResolveContext;
use crate::application::work::{AgentWorkRequestOutcome, ChatReviewVerdictOutcome};
use crate::domain::activity::{
    compact_steps_for_storage, now_epoch_ms, upsert_execution_step, ExecutionStep, StepStatus,
    MAX_LIVE_EXECUTION_STEPS,
};
use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::doc_diff::{compute_doc_diff, DocDiffOutcome, DocRevision};
use crate::domain::handoff::{HandoffCard, HandoffDocRef};
use crate::domain::journal::{
    build_huddle_shared_journals_section, build_journal_handover_section, local_iso_week_key,
    select_tiered_journals_for_recall,
};
use crate::domain::message::attach_sys_msg;
use crate::domain::milestone::{
    active_phase_start_msg_id, build_milestone_context_section, current_phase_seq,
};
use crate::domain::usage::SessionUsage;
use crate::domain::work::ReworkWorkOrderInput;
use crate::domain::reference::{extract_message_references, MessageReference};
use crate::domain::orchestration::context_delta::{
    compute_context_delta, fingerprint_text, ContextFingerprints,
};
use crate::domain::orchestration::directives::{
    extract_cite_doc_ids, extract_fetch_topic_ids, extract_goal_shift_directive,
    extract_read_doc_ids, extract_read_room_doc_ids, extract_room_doc_directives,
    has_streaming_room_doc_block, render_member_key_mentions, sanitize_stream_preview,
    strip_self_directives_allow_empty,
};
use crate::domain::orchestration::huddle_memory_capsule::{
    build_huddle_parent_memory_capsule, HuddleParentMemoryCapsuleInput,
};
use crate::domain::orchestration::loop_detector::{extract_trace_nodes, TurnTraceNode};
use crate::domain::orchestration::prompt_builder::{
    build_cloned_dm_prompt, build_fetched_docs_prompt, build_fetched_room_docs_prompt,
    build_fetched_topics_prompt, build_incoming_handoff_section_with_read_state,
    build_room_doc_toc_lines, build_sequential_commentary_section,
    build_sequential_handoff_section, build_turn_prompt_with_memory,
    compute_static_context_fingerprints, fingerprint_mcp_tool_catalog,
    format_role_huddle_status_section, GoalTurnPolicy, RoomDocPromptView,
};
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::room_doc::{
    infer_room_doc_relation, normalize_room_doc_relation, CreateRoomDocInput, RoomDoc,
    UpdateRoomDocInput,
};
use crate::domain::orchestration::routing_pipeline::{
    evaluate_relay_routing, trace_has_unapproved_write_permission, RelayAction, RelayContext,
};
use crate::domain::orchestration::routing_rules::RerouteHint;
use crate::domain::orchestration::topic_summarizer::build_topic_summary;
use crate::domain::orchestration::unread_minutes::{
    build_unread_context_plan_with_mode, extract_trigger_query, UnreadMinutesMode,
};
use crate::infra::mcp::{McpTurnScope, McpWrittenRoomDoc};
use crate::infra::providers::output_parser::has_explicit_write_denial;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::{run_provider_turn_controlled, DEFAULT_TIMEOUT_SECS};
use crate::infra::providers::{StreamCallback, StreamProgress};
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    journal_repo::JournalRepo,
    message_repo::MessageRepo,
    milestone_repo::MilestoneRepo,
    project_doc_repo::ProjectDocRepo,
    room_doc_repo::RoomDocRepo,
    room_repo::{RoomRepo, SessionPatch},
    topic_repo::TopicRepo,
    vault_repo::VaultRepo,
    work_repo::WorkRepo,
    workspace_repo::WorkspaceRepo,
};
use crate::shared::events::DomainEvent;
use crate::shared::id::uid;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

/// Summary of one executed agent turn used by sequential multi-speaker waves to pass
/// lead context to commentators or halt cleanly on blocking human gates / opened huddles.
#[derive(Debug, Default)]
pub(super) struct TurnOutcome {
    pub posted_msg_id: Option<i64>,
    pub speaker_name: String,
    pub is_reroute: bool,
    pub halt_remaining_wave: bool,
}

impl OrchestratorService {
    /// Execute a single agent's turn: build prompt, stream live progress, run up to 2 on-demand
    /// `[FETCH]` topic pulls, post-process reply/directives, persist state, and advance the relay wave.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_agent_turn(
        &self,
        room_id: String,
        agent_id: String,
        hop: i32,
        trace_id: Option<i64>,
        parent_msg_id: Option<i64>,
        handoff_source_msg_id: Option<i64>,
        triggered_by_id: String,
        triggered_by_name: String,
        admin_managed: bool,
        replace_msg_id: Option<i64>,
        sequential_prior_speakers: Option<Vec<String>>,
    ) -> TurnOutcome {
        let mut outcome = TurnOutcome::default();
        self.run_agent_turn_inner(
            room_id,
            agent_id,
            hop,
            trace_id,
            parent_msg_id,
            handoff_source_msg_id,
            triggered_by_id,
            triggered_by_name,
            admin_managed,
            replace_msg_id,
            sequential_prior_speakers,
            &mut outcome,
        )
        .await;
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agent_turn_inner(
        &self,
        room_id: String,
        agent_id: String,
        hop: i32,
        trace_id: Option<i64>,
        parent_msg_id: Option<i64>,
        handoff_source_msg_id: Option<i64>,
        _triggered_by_id: String,
        triggered_by_name: String,
        admin_managed: bool,
        replace_msg_id: Option<i64>,
        sequential_prior_speakers: Option<Vec<String>>,
        turn_outcome: &mut TurnOutcome,
    ) {
        let lock = self.state.session_lock(&room_id, &agent_id);
        let _guard = lock.lock().await;

        let room_repo = RoomRepo::new(self.state.db.clone());
        let agent_repo = AgentRepo::new(self.state.db.clone());
        let msg_repo = MessageRepo::new(self.state.db.clone());
        let topic_repo = TopicRepo::new(self.state.db.clone());
        let vault_repo = VaultRepo::new(self.state.db.clone());
        let ws_repo = WorkspaceRepo::new(self.state.db.clone());
        let doc_repo = ProjectDocRepo::new(self.state.db.clone());

        let Ok(Some(room)) = room_repo.get(&room_id) else {
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        };
        if room.paused {
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        }
        let Ok(Some(mut agent)) = agent_repo.get(&agent_id) else {
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        };

        let member_info = room.members.iter().find(|m| m.agent.id == agent_id);
        let mut display_name = member_info
            .map(|m| m.effective_name().to_string())
            .unwrap_or_else(|| agent.name.clone());
        let last_seen = member_info.map(|m| m.last_seen_msg_id).unwrap_or(0);
        let sess = room_repo
            .get_session(&room_id, &agent_id)
            .unwrap_or_else(|_| crate::domain::room::RoomSession {
                provider_session_id: String::new(),
                fork_from_session_id: String::new(),
                turn_count: 0,
                status: "idle".to_string(),
                last_error: String::new(),
                session_usage: None,
            });
        let mut provider_session_id = sess.provider_session_id.clone();
        let fork_from_session_id = sess.fork_from_session_id.clone();
        let is_cloned_dm = room.kind == "dm" && !room.source_kind.is_empty();
        // Long sessions (including across task switches in the same project) are delegated to
        // the underlying CLI harness's native context management & compaction so warm project
        // context is preserved; clean-slate rollovers happen only via manual trigger.
        let is_resume = !provider_session_id.is_empty();
        // Acquire foreground provider activity guard so background Stage Report scheduler yields
        // immediately (and cancels any in-flight background report targeting this exact member).
        let _fg_activity_guard = self
            .state
            .provider_activity
            .get()
            .map(|hub| hub.acquire_foreground(&agent.provider, &room_id, &agent_id));

        let _ = room_repo.update_session(
            &room_id,
            &agent_id,
            &SessionPatch {
                status: Some("thinking".to_string()),
                last_error: Some(String::new()),
                ..Default::default()
            },
        );
        self.state.events.emit(DomainEvent::AgentStatus {
            room_id: room_id.clone(),
            agent_id: agent_id.clone(),
            agent_name: display_name.clone(),
            avatar_emoji: agent.avatar_emoji.clone(),
            avatar_color: agent.avatar_color.clone(),
            status: "thinking".to_string(),
            trace_id,
            parent_msg_id,
            hop: Some(hop),
            replace_msg_id,
            triggered_by_name: triggered_by_name.clone(),
            session_id: String::new(),
            error: String::new(),
            status_code: String::new(),
            status_params: Map::new(),
        });

        let started = Instant::now();
        let milestone_repo = MilestoneRepo::new(self.state.db.clone());
        let milestones = if is_cloned_dm {
            Vec::new()
        } else {
            milestone_repo.list_by_room(&room_id).unwrap_or_default()
        };
        let active_start_id = active_phase_start_msg_id(&milestones);
        let current_seq = current_phase_seq(&milestones);

        let mut new_messages = if is_cloned_dm {
            topic_repo
                .list_current_topic_messages(&room_id, trace_id, if is_resume { last_seen } else { 0 })
                .unwrap_or_default()
        } else if is_resume && last_seen > 0 {
            // Hard active-goal boundary: never pull unread chat messages from already-archived
            // previous goals/milestones (prior phases are already distilled into closed milestones).
            let unread_floor = last_seen.max(active_start_id);
            let unread = msg_repo
                .list_unread_visible_for_member(&room_id, unread_floor, Some(&agent_id), 60)
                .unwrap_or_default();
            if !unread.is_empty() {
                unread
            } else {
                topic_repo
                    .list_current_topic_messages(&room_id, trace_id, unread_floor)
                    .unwrap_or_default()
            }
        } else {
            let recent = msg_repo
                .list_recent_visible_after(&room_id, active_start_id, 12)
                .unwrap_or_default();
            if !recent.is_empty() {
                recent
            } else {
                topic_repo
                    .list_current_topic_messages(&room_id, trace_id, 0)
                    .unwrap_or_default()
            }
        };
        if let Some(rid) = replace_msg_id {
            new_messages.retain(|m| {
                m.id != rid
                    && !m
                        .meta
                        .get("is_error")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
            });
            if new_messages.is_empty() {
                new_messages = topic_repo
                    .list_current_topic_messages(&room_id, trace_id, 0)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|m| {
                        m.id != rid
                            && !m
                                .meta
                                .get("is_error")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                    })
                    .collect();
            }
        }
        let read_through_msg_id = new_messages.last().map(|m| m.id).unwrap_or(last_seen);
        let trigger_msg = trace_id.and_then(|tid| msg_repo.get(tid).ok().flatten());
        let suppress_goal_shift = trigger_msg
            .as_ref()
            .and_then(|m| m.meta.get("suppress_goal_shift"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if suppress_goal_shift {
            if let Some(ref tm) = trigger_msg {
                if !new_messages.iter().any(|m| m.id == tm.id) {
                    new_messages.push(tm.clone());
                    new_messages.sort_by_key(|m| m.id);
                }
            }
        }
        let allow_goal_shift = room.kind == "group"
            && !room.is_huddle()
            && !room.active_goal.trim().is_empty()
            && !suppress_goal_shift
            && replace_msg_id.is_none()
            && trace_id
                .map(|tid| {
                    !self.state.is_trace_paused_for_goal_shift(Some(tid))
                        && !msg_repo
                            .has_substantive_agent_reply_for_trace(&room_id, tid)
                            .unwrap_or(false)
                        && !msg_repo
                            .has_goal_shift_prompt_for_trace(&room_id, tid)
                            .unwrap_or(false)
                })
                .unwrap_or(false);
        let goal_policy = GoalTurnPolicy {
            allow_goal_shift,
            suppress_goal_shift,
        };

        let (root_ws_id, root_ws_name) = ws_repo
            .resolve_root_workspace(&room.workspace_id)
            .ok()
            .flatten()
            .unwrap_or_else(|| (room.workspace_id.clone(), String::new()));
        let project_docs = if !root_ws_id.is_empty() {
            doc_repo
                .list_published_by_root(&root_ws_id, 24)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let room_doc_repo = RoomDocRepo::new(self.state.db.clone());
        let is_group_chat = room.kind == "group";
        let room_docs = if room.is_huddle() {
            // In a child Role Huddle, surface:
            //   1. Huddle-local working drafts (pass-by-reference docs created inside this huddle), AND
            //   2. Main-group room documents explicitly authorized read-only by the Role Lead.
            let mut combined = room_doc_repo.list_by_room(&room_id, 16).unwrap_or_default();
            for &did in &room.huddle_context_scope.room_doc_ids {
                if !combined.iter().any(|d| d.id == did) {
                    if let Ok(Some(doc)) = room_doc_repo.get_in_room(&room.parent_room_id, did) {
                        combined.push(doc);
                    }
                }
            }
            combined
        } else if is_group_chat {
            room_doc_repo.list_by_room(&room_id, 24).unwrap_or_default()
        } else {
            Vec::new()
        };

        let (mut local_ctx, prompt_locale) = self.state.build_local_provider_ctx();
        // Hard engineering boundary (Plan Mode vs Execution Mode):
        // Group chat turns ALWAYS run read-only so CLI agents cannot silently mutate workspace
        // files outside a Workbench sandbox; upper-layer One capabilities (profile/avatar/nickname,
        // knowledge proposals, project docs, room docs, room topics, and Workbench launches) are
        // exposed via the scoped loopback One Platform MCP server with strict server-side filtering.
        let mut turn_agent = agent.clone();
        // Persistent chat slot key shared by both the Platform MCP mount (fixed URL across turns
        // for KV cache stability) and the PersistentRuntimePool (reuses live CLI/ACP subprocesses).
        let slot_key = crate::infra::providers::runtime_pool::chat_slot_key(&room_id, &agent_id);
        let turn_key = if room.is_dissolved() {
            uid("turn")
        } else {
            slot_key.clone()
        };
        if is_group_chat {
            turn_agent.sandbox_mode = "readonly".to_string();
        }
        let my_is_role_lead = room
            .members
            .iter()
            .find(|m| m.agent.id == agent_id)
            .map(|m| m.is_role_lead)
            .unwrap_or(false);
        let (same_role_peers, other_role_leads) =
            if is_group_chat && !room.is_huddle() && !room.is_dissolved() && my_is_role_lead {
                room.huddle_invitees_for(&agent_id)
            } else {
                (Vec::new(), Vec::new())
            };
        let can_chair_huddle = !same_role_peers.is_empty() || !other_role_leads.is_empty();
        let active_role_huddle = if can_chair_huddle {
            room_repo
                .find_active_huddle_for_lead(&room_id, &agent_id)
                .ok()
                .flatten()
        } else {
            None
        };
        let has_active_role_huddle = active_role_huddle.is_some();
        let latest_role_huddle = if active_role_huddle.is_some() {
            active_role_huddle
        } else if can_chair_huddle {
            room_repo
                .find_latest_huddle_for_lead(&room_id, &agent_id)
                .ok()
                .flatten()
        } else {
            None
        };
        let allow_open_huddle = is_group_chat
            && !room.is_dissolved()
            && !room.is_huddle()
            && my_is_role_lead
            && can_chair_huddle
            && !has_active_role_huddle;
        let huddle_peer_names: Vec<String> = same_role_peers
            .iter()
            .map(|p| p.effective_name().to_string())
            .collect();
        let huddle_peer_summary = same_role_peers
            .iter()
            .map(|p| format!("{} ({}) [{}]", p.agent.id, p.effective_name(), p.agent.provider))
            .collect::<Vec<_>>()
            .join(", ");
        let huddle_cross_role_leads_summary = other_role_leads
            .iter()
            .map(|p| {
                format!(
                    "{} ({}) [{} · {}]",
                    p.agent.id,
                    p.effective_name(),
                    crate::domain::agent::role_label(&p.agent.title, prompt_locale),
                    p.agent.provider
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let allow_conclude_huddle =
            room.is_active_huddle() && room.huddle_lead_agent_id == agent_id;

        let workspace_read_root = if !room.is_dissolved()
            && !room.cwd.trim().is_empty()
            && std::path::Path::new(room.cwd.trim()).is_dir()
        {
            room.cwd.trim().to_string()
        } else {
            String::new()
        };

        let prev_fp = if is_resume && !is_cloned_dm {
            room_repo
                .get_context_fingerprints(&room_id, &agent_id)
                .unwrap_or_default()
        } else {
            ContextFingerprints::default()
        };

        let mcp_lease = self.state.register_platform_mcp_turn(McpTurnScope {
            turn_key: turn_key.clone(),
            room_id: room_id.clone(),
            agent_id: agent_id.clone(),
            agent_name: display_name.clone(),
            root_workspace_id: root_ws_id.clone(),
            is_group_chat,
            allow_workbench: is_group_chat && !room.is_dissolved() && !room.is_huddle(),
            allow_profile: !room.is_dissolved(),
            allow_room_nickname: is_group_chat && !room.is_dissolved(),
            allow_learnings: !room.is_dissolved(),
            allow_project_docs: !root_ws_id.is_empty(),
            allow_room_docs: is_group_chat && !room.is_dissolved() && !room.is_huddle(),
            allow_huddle_working_docs: room.is_active_huddle(),
            allow_handoff: is_group_chat
                && !room.is_dissolved()
                && !room.is_huddle()
                && room.auto_relay,
            allow_room_topics: true,
            allow_open_huddle,
            huddle_peer_names,
            huddle_peer_summary,
            huddle_cross_role_leads_summary,
            allow_conclude_huddle,
            parent_room_id: if room.is_huddle() {
                room.parent_room_id.clone()
            } else {
                String::new()
            },
            huddle_allowed_room_doc_ids: if room.is_huddle() {
                room.huddle_context_scope.room_doc_ids.clone()
            } else {
                Vec::new()
            },
            huddle_allowed_journal_ids: if room.is_huddle() {
                room.huddle_context_scope.journal_ids.clone()
            } else {
                Vec::new()
            },
            huddle_allowed_message_ranges: if room.is_huddle() {
                room.huddle_context_scope.message_ranges.clone()
            } else {
                Vec::new()
            },
            workspace_read_root,
            read_room_doc_versions: prev_fp.read_room_doc_versions.clone(),
            read_project_doc_versions: prev_fp.read_project_doc_versions.clone(),
            ..Default::default()
        });
        local_ctx.platform_mcp = mcp_lease.as_ref().map(|lease| lease.mount().clone());
        if !room.is_dissolved() {
            local_ctx.persistent_slot_key = Some(slot_key);
        }
        if let Some(hub) = self.state.interactions.get() {
            let hub_dyn: Arc<dyn crate::domain::runtime_interaction::RuntimeInteractionHandler> =
                hub.clone();
            local_ctx.interaction_handler = Some(hub_dyn);
            local_ctx.interaction_ctx = Some(
                crate::domain::runtime_interaction::RuntimeInteractionContext {
                    provider_id: turn_agent.provider.clone(),
                    agent_id: turn_agent.id.clone(),
                    agent_name: display_name.clone(),
                    room_id: room_id.clone(),
                    order_id: String::new(),
                    unit_id: String::new(),
                },
            );
        }
        let turn_refs: Vec<MessageReference> = new_messages
            .iter()
            .filter(|m| m.sender_type == "user")
            .flat_map(|m| extract_message_references(&m.meta))
            .collect();
        let resolved_refs = resolve_references(
            &ResolveContext {
                db: &self.state.db,
                room: &room,
                root_workspace_id: &root_ws_id,
                root_workspace_name: &root_ws_name,
                locale: prompt_locale,
            },
            &turn_refs,
        );

        let active_room_work = if !is_cloned_dm && room.kind == "group" {
            self.state.work.build_active_room_work_context(
                &room_id,
                &agent_id,
                normalize_role_key(&agent.title),
                prompt_locale,
            )
        } else {
            None
        };
        let active_work_order_id = active_room_work.as_ref().map(|(oid, _)| oid.clone());

        let mut next_context_fingerprints: Option<ContextFingerprints> = None;
        let mut has_incoming_handoff = false;
        let mut prompt = if is_cloned_dm {
            let is_native_cont = is_resume || !fork_from_session_id.is_empty();
            let imported_hist = if is_native_cont {
                Vec::new()
            } else {
                msg_repo.list_imported_recent(&room_id, 28).unwrap_or_default()
            };
            build_cloned_dm_prompt(
                &room,
                &new_messages,
                &imported_hist,
                &resolved_refs,
                is_native_cont,
                prompt_locale,
            )
        } else {
            let has_platform_mcp = local_ctx.platform_mcp.is_some()
                && crate::infra::providers::registry::adapter_capabilities(&agent.provider)
                    .map(|c| c.supports_platform_mcp)
                    .unwrap_or(false);
            let incoming_handoff_section = if is_group_chat {
                handoff_source_msg_id
                    .or(parent_msg_id)
                    .and_then(|pid| msg_repo.get(pid).ok().flatten())
                    .filter(|pm| pm.room_id == room_id)
                    .and_then(|pm| {
                        let card: HandoffCard = pm
                            .meta
                            .get("handoff_card")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())?;
                        if !card.is_valid() || !card.targets_agent(&agent_id) {
                            return None;
                        }
                        // Pointer-only handoff delivery: never auto-inline document bodies;
                        // refresh explicit doc pointers from SQLite and annotate with the
                        // receiver's per-session read status so cached docs are skipped cleanly.
                        let mut pointer_doc_refs = Vec::new();
                        for doc_ref in &card.room_docs {
                            if let Ok(Some(doc)) = room_doc_repo.get_in_room(&room_id, doc_ref.id) {
                                pointer_doc_refs.push(HandoffDocRef {
                                    id: doc.id,
                                    title: doc.title,
                                    version: doc.version,
                                });
                            }
                        }
                        tracing::info!(
                            "[handoff:deliver] room={} from={} to={} pointer_docs={}",
                            room_id,
                            pm.sender_name,
                            display_name,
                            pointer_doc_refs.len()
                        );
                        Some(build_incoming_handoff_section_with_read_state(
                            &pm.sender_name,
                            &card,
                            &[],
                            &pointer_doc_refs,
                            if is_resume {
                                Some(&prev_fp.read_room_doc_versions)
                            } else {
                                None
                            },
                            has_platform_mcp,
                            prompt_locale,
                        ))
                    })
            } else {
                None
            };
            has_incoming_handoff = incoming_handoff_section.is_some();

            let earliest_in_window = new_messages.first().map(|m| m.id).unwrap_or(i64::MAX);
            let topic_index = if is_resume || has_incoming_handoff {
                // On resumed turns (already covered by Meeting Minutes) or incoming Handoff Card
                // turns (where the card + compact current-goal overview supply context), omit
                // older topic indexes so fresh/resumed handoff receivers stay laser-focused.
                Vec::new()
            } else {
                topic_repo
                    .list_room_topics(&room_id, trace_id, last_seen, 12)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|t| t.max_msg_id < earliest_in_window && t.max_msg_id > active_start_id)
                    .collect()
            };
            let memories = vault_repo
                .list_applicable_memories(&agent_id, &root_ws_id)
                .unwrap_or_default();
            let skills = vault_repo
                .list_applicable_skills(&agent)
                .unwrap_or_default();
            let trigger_query = extract_trigger_query(&new_messages, trace_id, parent_msg_id);
            let bm25_ranks = if trigger_query.is_empty() {
                std::collections::HashMap::new()
            } else {
                msg_repo
                    .search_bm25_ranks(&room_id, &trigger_query, 24)
                    .unwrap_or_default()
            };
            let now_secs = now_epoch();
            let minutes_mode = if has_incoming_handoff {
                UnreadMinutesMode::HandoffCompact
            } else {
                UnreadMinutesMode::Standard
            };
            let unread_plan = build_unread_context_plan_with_mode(
                &new_messages,
                &milestones,
                trace_id,
                parent_msg_id,
                Some(&agent_id),
                is_resume,
                has_platform_mcp,
                &bm25_ranks,
                now_secs,
                minutes_mode,
                prompt_locale,
            );
            tracing::info!(
                "{}",
                unread_plan.trace.format_log(&room_id, &agent_id, current_seq)
            );
            let mcp_tool_catalog = mcp_lease
                .as_ref()
                .map(|lease| lease.tool_catalog())
                .unwrap_or(&[]);
            let mut curr_fp = compute_static_context_fingerprints(
                &room,
                &agent,
                &project_docs,
                &room_docs,
                &memories,
                &skills,
                &milestones,
                &topic_index,
                prompt_locale,
            );
            curr_fp.mcp_tools = if has_platform_mcp {
                fingerprint_mcp_tool_catalog(mcp_tool_catalog)
            } else {
                String::new()
            };
            if is_resume {
                curr_fp.seen_room_doc_versions = prev_fp.seen_room_doc_versions.clone();
                curr_fp.read_room_doc_versions = prev_fp.read_room_doc_versions.clone();
                curr_fp.read_project_doc_versions = prev_fp.read_project_doc_versions.clone();
            }
            for d in &room_docs {
                curr_fp.mark_room_doc_seen(d.id, d.version);
            }
            let delta_flags = compute_context_delta(&prev_fp, &curr_fp, is_resume);
            let (prompt_room_docs, is_incremental_room_docs): (Vec<RoomDoc>, bool) =
                if is_resume && !room.is_huddle() && !prev_fp.seen_room_doc_versions.is_empty() {
                    let changed: Vec<RoomDoc> = room_docs
                        .iter()
                        .filter(|d| {
                            prev_fp.seen_room_doc_versions.get(&d.id).copied() != Some(d.version)
                        })
                        .cloned()
                        .collect();
                    (changed, true)
                } else {
                    (room_docs.clone(), false)
                };
            next_context_fingerprints = Some(curr_fp);

            let milestone_section = if milestones.is_empty() {
                None
            } else {
                let ms_plan = build_milestone_context_section(
                    &milestones,
                    &trigger_query,
                    &bm25_ranks,
                    now_secs,
                    has_platform_mcp,
                    delta_flags.updated_milestones,
                    prompt_locale,
                );
                if !ms_plan.recalled_milestone_ids.is_empty() {
                    let _ = milestone_repo.increment_access_counts(&ms_plan.recalled_milestone_ids);
                }
                if !is_resume
                    || delta_flags.include_milestones
                    || !ms_plan.recalled_milestone_ids.is_empty()
                {
                    ms_plan.section
                } else {
                    None
                }
            };
            let journal_handover_section = if !is_resume && room.is_huddle() {
                let journal_repo = JournalRepo::new(self.state.db.clone());
                let mut shared_journals = Vec::new();
                for jid in &room.huddle_context_scope.journal_ids {
                    if let Ok(Some(j)) = journal_repo.get(jid) {
                        if j.room_id == room.parent_room_id {
                            shared_journals.push(j);
                        }
                    }
                }
                let shared_section = build_huddle_shared_journals_section(
                    &shared_journals,
                    &room.huddle_context_scope.room_doc_ids,
                    has_platform_mcp,
                    prompt_locale,
                );

                // Clean-session Parent-Room Memory Capsule: replaces expensive parent session
                // forking with a compact read-only alignment digest (parent goal, blackboard,
                // recent milestones, active-phase decisions, and this member's own parent Stage
                // Reports) injected once on the participant's first huddle turn.
                let parent_capsule = if !room.parent_room_id.trim().is_empty() {
                    let parent_room = room_repo.get(&room.parent_room_id).ok().flatten();
                    let parent_milestones = milestone_repo
                        .list_by_room(&room.parent_room_id)
                        .unwrap_or_default();
                    let parent_active_start = active_phase_start_msg_id(&parent_milestones);
                    let parent_active_messages = msg_repo
                        .list_recent_visible_after(&room.parent_room_id, parent_active_start, 40)
                        .unwrap_or_default();
                    let self_raw_journals = journal_repo
                        .list_recent_for_member(&room.parent_room_id, &agent_id, 12)
                        .unwrap_or_default();
                    let current_week = local_iso_week_key(now_epoch());
                    let self_parent_journals =
                        select_tiered_journals_for_recall(&self_raw_journals, &current_week, 2);
                    let lead_shared_ids: Vec<String> =
                        shared_journals.iter().map(|j| j.id.clone()).collect();
                    build_huddle_parent_memory_capsule(&HuddleParentMemoryCapsuleInput {
                        parent_active_goal: parent_room
                            .as_ref()
                            .map(|r| r.active_goal.as_str())
                            .unwrap_or(""),
                        parent_blackboard: parent_room
                            .as_ref()
                            .map(|r| r.blackboard.as_str())
                            .unwrap_or(""),
                        parent_milestones: &parent_milestones,
                        parent_active_messages: &parent_active_messages,
                        self_parent_journals: &self_parent_journals,
                        lead_shared_journal_ids: &lead_shared_ids,
                        allowed_room_doc_ids: &room.huddle_context_scope.room_doc_ids,
                        has_platform_mcp,
                    })
                } else {
                    None
                };

                match (parent_capsule, shared_section) {
                    (Some(c), Some(s)) => Some(format!("{c}\n\n{s}")),
                    (Some(c), None) => Some(c),
                    (None, Some(s)) => Some(s),
                    (None, None) => None,
                }
            } else if !is_resume && is_group_chat {
                let raw_journals = JournalRepo::new(self.state.db.clone())
                    .list_recent_for_member(&room_id, &agent_id, 20)
                    .unwrap_or_default();
                let current_week = local_iso_week_key(now_epoch());
                let recent_journals =
                    select_tiered_journals_for_recall(&raw_journals, &current_week, 3);
                build_journal_handover_section(&recent_journals, has_platform_mcp, prompt_locale)
            } else {
                None
            };
            let mut lead_status_lines: Vec<String> = Vec::new();
            if let Some(huddle_status_line) =
                format_role_huddle_status_section(latest_role_huddle.as_ref(), prompt_locale)
            {
                lead_status_lines.push(huddle_status_line);
            }
            if is_group_chat
                && !room.is_huddle()
                && !room.is_dissolved()
                && my_is_role_lead
                && !same_role_peers.is_empty()
            {
                if let Some(cal_line) =
                    build_active_calibration_prompt(&self.state.db, &agent_id, prompt_locale)
                {
                    lead_status_lines.push(cal_line);
                }
            }
            let role_huddle_status_section = if lead_status_lines.is_empty() {
                None
            } else {
                Some(lead_status_lines.join("\n"))
            };
            build_turn_prompt_with_memory(
                &agent,
                &room,
                &new_messages,
                &topic_index,
                &root_ws_name,
                &project_docs,
                RoomDocPromptView {
                    docs: &prompt_room_docs,
                    read_versions: if is_resume {
                        Some(&prev_fp.read_room_doc_versions)
                    } else {
                        None
                    },
                    is_incremental: is_incremental_room_docs,
                },
                &resolved_refs,
                &memories,
                &skills,
                is_resume,
                hop,
                room.max_hops,
                has_platform_mcp,
                prompt_locale,
                milestone_section.as_deref(),
                journal_handover_section.as_deref(),
                incoming_handoff_section.as_deref(),
                Some(&unread_plan),
                delta_flags,
                goal_policy,
                mcp_tool_catalog,
                role_huddle_status_section.as_deref(),
            )
        };
        if let Some((_, ref work_ctx_block)) = active_room_work {
            prompt.push_str("\n\n");
            prompt.push_str(work_ctx_block);
        }
        if let Some(ref leads) = sequential_prior_speakers {
            let cue = if has_incoming_handoff {
                build_sequential_handoff_section(leads, prompt_locale)
            } else {
                build_sequential_commentary_section(leads, prompt_locale)
            };
            if !cue.is_empty() {
                prompt.push_str("\n\n");
                prompt.push_str(&cue);
            }
        }

        let live_session_id = Arc::new(StdMutex::new(provider_session_id.clone()));
        let make_stream_cb = |sub_turn: usize| -> StreamCallback {
            let events = self.state.events.clone();
            let db_for_sid = self.state.db.clone();
            let live_sid_ref = live_session_id.clone();
            let has_fork = !fork_from_session_id.is_empty();
            let fork_guard_sid = fork_from_session_id.clone();
            let rid = room_id.clone();
            let aid = agent_id.clone();
            let disp = display_name.clone();
            let raw_name = agent.name.clone();
            let role_zh = role_label_zh(&agent.title).to_string();
            let stream_members = room.members.clone();
            let throttle = StdMutex::new((
                Option::<Instant>::None,
                String::new(),
                String::new(),
                String::new(),
            ));
            Arc::new(move |prog: StreamProgress| {
                if let Some(raw_sid) = prog
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && (fork_guard_sid.is_empty() || *s != fork_guard_sid))
                {
                    let should_persist = {
                        let mut sid_guard = live_sid_ref.lock().unwrap_or_else(|e| e.into_inner());
                        if *sid_guard != raw_sid {
                            *sid_guard = raw_sid.to_string();
                            true
                        } else {
                            false
                        }
                    };
                    if should_persist {
                        let _ = RoomRepo::new(db_for_sid.clone()).update_session(
                            &rid,
                            &aid,
                            &SessionPatch {
                                provider_session_id: Some(raw_sid.to_string()),
                                fork_from_session_id: if has_fork {
                                    Some(String::new())
                                } else {
                                    None
                                },
                                ..Default::default()
                            },
                        );
                    }
                }
                let raw_clean =
                    sanitize_stream_preview(&prog.text, &[disp.as_str(), raw_name.as_str()], &role_zh);
                let clean = render_member_key_mentions(&raw_clean, &stream_members);
                let th = prog.thinking.trim().to_string();
                let mut act = prog.activity.trim().to_string();
                if act.is_empty() && has_streaming_room_doc_block(&prog.text) {
                    act = match prompt_locale {
                        PromptLocale::ZhCn => "正在写入群内文档…".to_string(),
                        PromptLocale::EnUs => "Writing room document…".to_string(),
                    };
                }
                let step_update = prog.step_update.map(|mut s| {
                    if sub_turn > 0 {
                        s.id = format!("t{sub_turn}:{}", s.id);
                    }
                    s
                });
                let has_step = step_update.is_some();
                let mut guard = throttle.lock().unwrap();
                if !has_step && guard.1 == clean && guard.2 == th && guard.3 == act {
                    return;
                }
                let activity_changed = guard.3 != act;
                let first_text = guard.1.is_empty() && !clean.is_empty();
                let first_thinking = guard.2.is_empty() && !th.is_empty();
                let interval_ok = guard
                    .0
                    .map(|t| t.elapsed() >= Duration::from_millis(16))
                    .unwrap_or(true);
                if !has_step && !activity_changed && !first_text && !first_thinking && !interval_ok
                {
                    return;
                }
                guard.0 = Some(Instant::now());
                guard.1 = clean.clone();
                guard.2 = th.clone();
                guard.3 = act.clone();
                drop(guard);
                events.emit(DomainEvent::AgentStream {
                    room_id: rid.clone(),
                    agent_id: aid.clone(),
                    trace_id,
                    hop: Some(hop),
                    text: clean,
                    thinking: th,
                    activity: act,
                    step_update,
                });
            })
        };

        let mut turn_steps: Vec<ExecutionStep> = Vec::new();
        let merge_steps = |acc: &mut Vec<ExecutionStep>, incoming: &[ExecutionStep], sub_turn: usize| {
            for s in incoming {
                let mut cloned = s.clone();
                if sub_turn > 0 {
                    cloned.id = format!("t{sub_turn}:{}", cloned.id);
                }
                let _ = upsert_execution_step(acc, cloned, MAX_LIVE_EXECUTION_STEPS);
            }
        };

        let primary_ctrl = TurnControl::standalone(
            format!("chat_{}_{}_{}", room_id, agent_id, trace_id.unwrap_or(0)),
            room.space_id.clone(),
        );
        let mut result = run_provider_turn_controlled(
            &turn_agent.provider,
            &turn_agent,
            &room,
            &prompt,
            &provider_session_id,
            &fork_from_session_id,
            &new_messages,
            DEFAULT_TIMEOUT_SECS,
            Some(&local_ctx),
            Some(make_stream_cb(0)),
            &primary_ctrl,
        )
        .await;
        // P0-8 explicit fork->fresh re-acquire ONLY when confirmed zero prompt bytes were sent.
        if provider_session_id.trim().is_empty()
            && !fork_from_session_id.trim().is_empty()
            && result.returncode != 0
            && !result.outcome_unknown
            && !primary_ctrl.was_prompt_sent()
            && result.error_code == "provider.session_unavailable"
        {
            let fresh_ctrl = TurnControl::standalone(
                format!("chat_{}_{}_{}_fresh", room_id, agent_id, trace_id.unwrap_or(0)),
                room.space_id.clone(),
            );
            result = run_provider_turn_controlled(
                &turn_agent.provider,
                &turn_agent,
                &room,
                &prompt,
                "",
                "",
                &new_messages,
                DEFAULT_TIMEOUT_SECS,
                Some(&local_ctx),
                Some(make_stream_cb(0)),
                &fresh_ctrl,
            )
            .await;
        }
        merge_steps(&mut turn_steps, &result.activity_steps, 0);

        // Silent on-demand retrieval loop (max 2 pulls):
        // - `[FETCH: #topic_id]` (strictly per-room)
        // - `[READ_DOC: #doc_id]` (strictly scoped to current root project's Project Space)
        // - `[READ_ROOM_DOC: #doc_id]` (strictly scoped to the current room)
        let mut fetched_topics_used: Vec<i64> = Vec::new();
        let mut already_fetched_topics: HashSet<i64> = HashSet::new();
        let mut fetched_docs_used: Vec<(i64, String, i64)> = Vec::new();
        let mut already_fetched_docs: HashSet<i64> = HashSet::new();
        let mut fetched_room_docs_used: Vec<(i64, String, i64)> = Vec::new();
        let mut already_fetched_room_docs: HashSet<i64> = HashSet::new();
        for fetch_round in 0..2 {
            if !result.error.is_empty() && result.text.is_empty() {
                break;
            }
            let req_topic_ids: Vec<i64> = extract_fetch_topic_ids(&result.text, 5)
                .into_iter()
                .filter(|id| !already_fetched_topics.contains(id))
                .collect();
            let req_doc_ids: Vec<i64> = extract_read_doc_ids(&result.text, 5)
                .into_iter()
                .filter(|id| !already_fetched_docs.contains(id))
                .collect();
            let req_room_doc_ids: Vec<i64> = if is_group_chat {
                extract_read_room_doc_ids(&result.text, 5)
                    .into_iter()
                    .filter(|id| !already_fetched_room_docs.contains(id))
                    .collect()
            } else {
                Vec::new()
            };
            if req_topic_ids.is_empty() && req_doc_ids.is_empty() && req_room_doc_ids.is_empty() {
                break;
            }
            for &id in &req_topic_ids {
                already_fetched_topics.insert(id);
            }
            for &id in &req_doc_ids {
                already_fetched_docs.insert(id);
            }
            for &id in &req_room_doc_ids {
                already_fetched_room_docs.insert(id);
            }

            if !req_doc_ids.is_empty() || !req_room_doc_ids.is_empty() {
                let tag_list = if !req_doc_ids.is_empty() {
                    &req_doc_ids
                } else {
                    &req_room_doc_ids
                }
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join("、");
                let mut sp = Map::new();
                sp.insert("docs".to_string(), json!(tag_list));
                self.state.events.emit(DomainEvent::AgentStatus {
                    room_id: room_id.clone(),
                    agent_id: agent_id.clone(),
                    agent_name: display_name.clone(),
                    avatar_emoji: agent.avatar_emoji.clone(),
                    avatar_color: agent.avatar_color.clone(),
                    status: "thinking".to_string(),
                    trace_id,
                    parent_msg_id,
                    hop: Some(hop),
                    replace_msg_id,
                    triggered_by_name: triggered_by_name.clone(),
                    session_id: String::new(),
                    error: String::new(),
                    status_code: "chat.status.fetching_docs".to_string(),
                    status_params: sp,
                });
            } else {
                let tag_list = req_topic_ids
                    .iter()
                    .map(|id| format!("#{id}"))
                    .collect::<Vec<_>>()
                    .join("、");
                let mut sp = Map::new();
                sp.insert("topics".to_string(), json!(tag_list));
                self.state.events.emit(DomainEvent::AgentStatus {
                    room_id: room_id.clone(),
                    agent_id: agent_id.clone(),
                    agent_name: display_name.clone(),
                    avatar_emoji: agent.avatar_emoji.clone(),
                    avatar_color: agent.avatar_color.clone(),
                    status: "thinking".to_string(),
                    trace_id,
                    parent_msg_id,
                    hop: Some(hop),
                    replace_msg_id,
                    triggered_by_name: triggered_by_name.clone(),
                    session_id: String::new(),
                    error: String::new(),
                    status_code: "chat.status.fetching_topics".to_string(),
                    status_params: sp,
                });
            }

            let mut follow_parts: Vec<String> = Vec::new();
            if !req_doc_ids.is_empty() {
                let mut fetched_docs = Vec::new();
                let mut missing_docs = Vec::new();
                for did in req_doc_ids {
                    match doc_repo.get_published_in_root(&root_ws_id, did).ok().flatten() {
                        Some(mut doc) if !doc.is_folder() || !doc.content.trim().is_empty() => {
                            if is_resume {
                                if let Some(&prior_v) = prev_fp.read_project_doc_versions.get(&doc.id) {
                                    if prior_v > 0 && prior_v < doc.version {
                                        if let Ok(Some(old_rev)) =
                                            doc_repo.get_revision_in_root(&root_ws_id, doc.id, prior_v)
                                        {
                                            let latest = DocRevision {
                                                doc_id: doc.id,
                                                version: doc.version,
                                                title: doc.title.clone(),
                                                category: doc.category.clone(),
                                                summary: doc.summary.clone(),
                                                content: doc.content.clone(),
                                                author_name: doc.author_name.clone(),
                                                created_at: doc.updated_at,
                                            };
                                            if let Some(diff_body) =
                                                render_fallback_diff_body(&old_rev, &latest, prior_v)
                                            {
                                                doc.content = diff_body;
                                            }
                                        }
                                    }
                                }
                            }
                            fetched_docs_used.push((doc.id, doc.title.clone(), doc.version));
                            fetched_docs.push(doc);
                        }
                        _ => missing_docs.push(did),
                    }
                }
                follow_parts.push(build_fetched_docs_prompt(
                    &display_name,
                    &root_ws_name,
                    &fetched_docs,
                    &missing_docs,
                    fetch_round == 0,
                    prompt_locale,
                ));
            }
            if !req_room_doc_ids.is_empty() {
                let mut fetched_rdocs = Vec::new();
                let mut missing_rdocs = Vec::new();
                for did in req_room_doc_ids {
                    match room_doc_repo.get_in_room(&room_id, did).ok().flatten() {
                        Some(mut doc) => {
                            if is_resume {
                                if let Some(&prior_v) = prev_fp.read_room_doc_versions.get(&doc.id) {
                                    if prior_v > 0 && prior_v < doc.version {
                                        if let Ok(Some(old_rev)) =
                                            room_doc_repo.get_revision_in_room(&room_id, doc.id, prior_v)
                                        {
                                            let latest = DocRevision {
                                                doc_id: doc.id,
                                                version: doc.version,
                                                title: doc.title.clone(),
                                                category: doc.category.clone(),
                                                summary: doc.summary.clone(),
                                                content: doc.content.clone(),
                                                author_name: doc.author_name.clone(),
                                                created_at: doc.updated_at,
                                            };
                                            if let Some(diff_body) =
                                                render_fallback_diff_body(&old_rev, &latest, prior_v)
                                            {
                                                doc.content = diff_body;
                                            }
                                        }
                                    }
                                }
                            }
                            fetched_room_docs_used.push((doc.id, doc.title.clone(), doc.version));
                            fetched_rdocs.push(doc);
                        }
                        None => missing_rdocs.push(did),
                    }
                }
                follow_parts.push(build_fetched_room_docs_prompt(
                    &display_name,
                    &room.name,
                    &fetched_rdocs,
                    &missing_rdocs,
                    fetch_round == 0,
                    prompt_locale,
                ));
            }
            if !req_topic_ids.is_empty() {
                let mut fetched_pairs = Vec::new();
                let mut missing_ids = Vec::new();
                for tid in req_topic_ids {
                    let msgs = topic_repo.get_topic_messages(&room_id, tid).unwrap_or_default();
                    if msgs.is_empty() {
                        missing_ids.push(tid);
                    } else {
                        fetched_topics_used.push(tid);
                        fetched_pairs.push((tid, msgs));
                    }
                }
                follow_parts.push(build_fetched_topics_prompt(
                    &display_name,
                    &room.name,
                    &fetched_pairs,
                    &missing_ids,
                    fetch_round == 0,
                    prompt_locale,
                ));
            }

            if !result.session_id.is_empty() {
                provider_session_id = result.session_id.clone();
            }
            self.state.events.emit(DomainEvent::AgentStream {
                room_id: room_id.clone(),
                agent_id: agent_id.clone(),
                trace_id,
                hop: Some(hop),
                text: String::new(),
                thinking: String::new(),
                activity: String::new(),
                step_update: None,
            });
            let follow_prompt = follow_parts.join("\n\n");
            let sub_turn = fetch_round + 1;
            let follow_ctrl = TurnControl::standalone(
                format!("chat_{}_{}_fetch_{}", room_id, agent_id, sub_turn),
                room.space_id.clone(),
            );
            result = run_provider_turn_controlled(
                &turn_agent.provider,
                &turn_agent,
                &room,
                &follow_prompt,
                &provider_session_id,
                "",
                &new_messages,
                DEFAULT_TIMEOUT_SECS,
                Some(&local_ctx),
                Some(make_stream_cb(sub_turn)),
                &follow_ctrl,
            )
            .await;
            merge_steps(&mut turn_steps, &result.activity_steps, sub_turn);
        }

        let already_acted_in_workbench = mcp_lease
            .as_ref()
            .map(|lease| lease.has_workbench_action())
            .unwrap_or(false);

        // Deterministic engineering recovery: if a headless CLI aborted with empty text after a
        // non-file-write (e.g. shell/Bash) denial in read-only group chat, perform ONE automatic
        // in-session recovery turn so planning/review replies complete cleanly without shell tools
        // (and real build tasks cleanly invoke Workbench execution).
        if is_group_chat
            && !already_acted_in_workbench
            && result.text.trim().is_empty()
            && !result.denied_actions.is_empty()
            && !has_explicit_write_denial(&result.denied_actions)
        {
            if !result.session_id.is_empty() {
                provider_session_id = result.session_id.clone();
            }
            let blocked_list = result.denied_actions.join(", ");
            let recovery_prompt = render_template(
                PromptId::MemberReadonlyRecovery,
                prompt_locale,
                &[("blocked_list", &blocked_list)],
            );
            self.state.events.emit(DomainEvent::AgentStream {
                room_id: room_id.clone(),
                agent_id: agent_id.clone(),
                trace_id,
                hop: Some(hop),
                text: String::new(),
                thinking: String::new(),
                activity: String::new(),
                step_update: None,
            });
            let rec_ctrl = TurnControl::standalone(
                format!("chat_{}_{}_readonly_rec", room_id, agent_id),
                room.space_id.clone(),
            );
            result = run_provider_turn_controlled(
                &turn_agent.provider,
                &turn_agent,
                &room,
                &recovery_prompt,
                &provider_session_id,
                "",
                &new_messages,
                DEFAULT_TIMEOUT_SECS,
                Some(&local_ctx),
                Some(make_stream_cb(9)),
                &rec_ctrl,
            )
            .await;
            merge_steps(&mut turn_steps, &result.activity_steps, 9);
        }

        // Consume the turn lease and collect all structured side effects executed via One Platform MCP.
        let mut mcp_effects = mcp_lease.map(|lease| lease.finish()).unwrap_or_default();
        for (doc_id, doc_title, doc_ver) in &fetched_room_docs_used {
            mcp_effects.push_fetched_room_doc(*doc_id, doc_title.clone(), *doc_ver);
        }
        // Fallback `[ROOM_DOC: ...]...[/ROOM_DOC]` ingestion for non-MCP providers (e.g. `agy`,
        // `deepseek`, `ollama`, generic `acp`): strictly scoped to `room_id`, identical card &
        // event pipeline as `write_room_doc`.
        if is_group_chat && !room.is_dissolved() {
            let text_room_docs = extract_room_doc_directives(&result.text);
            let caller_role_key = normalize_role_key(&agent.title);
            for rd in text_room_docs {
                let inferred_parent = rd.parent_doc_id.or_else(|| {
                    if mcp_effects.fetched_room_docs.len() == 1 {
                        Some(mcp_effects.fetched_room_docs[0].0)
                    } else {
                        None
                    }
                });
                let inferred_relation = if inferred_parent.is_some() {
                    infer_room_doc_relation(
                        rd.relation.as_deref().unwrap_or(""),
                        &rd.title,
                        caller_role_key,
                    )
                    .to_string()
                } else {
                    String::new()
                };
                let saved_pair = if let Some(did) = rd.doc_id {
                    match room_doc_repo.update(
                        &room_id,
                        did,
                        &UpdateRoomDocInput {
                            title: (!rd.title.trim().is_empty()).then(|| rd.title.clone()),
                            category: rd.category.clone(),
                            summary: rd.summary.clone(),
                            content: Some(rd.content.clone()),
                            author_agent_id: Some(agent_id.clone()),
                            author_name: Some(display_name.clone()),
                            parent_doc_id: rd.parent_doc_id.filter(|&p| p != did).map(Some),
                            relation: rd
                                .relation
                                .as_deref()
                                .map(|r| normalize_room_doc_relation(r).to_string()),
                            bump_version: None,
                        },
                    ) {
                        Ok(Some(updated)) => Some((updated, "updated")),
                        _ => room_doc_repo
                            .create(
                                &room_id,
                                &CreateRoomDocInput {
                                    title: if rd.title.trim().is_empty() {
                                        format!("群文档 #{did}")
                                    } else {
                                        rd.title.clone()
                                    },
                                    category: rd
                                        .category
                                        .clone()
                                        .unwrap_or_else(|| "design".to_string()),
                                    summary: rd.summary.clone().unwrap_or_default(),
                                    content: rd.content.clone(),
                                    author_agent_id: agent_id.clone(),
                                    author_name: display_name.clone(),
                                    source_msg_id: None,
                                    parent_doc_id: inferred_parent,
                                    relation: inferred_relation.clone(),
                                },
                            )
                            .ok()
                            .map(|created| (created, "created")),
                    }
                } else {
                    room_doc_repo
                        .create(
                            &room_id,
                            &CreateRoomDocInput {
                                title: rd.title.clone(),
                                category: rd
                                    .category
                                    .clone()
                                    .unwrap_or_else(|| "design".to_string()),
                                summary: rd.summary.clone().unwrap_or_default(),
                                content: rd.content.clone(),
                                author_agent_id: agent_id.clone(),
                                author_name: display_name.clone(),
                                source_msg_id: None,
                                parent_doc_id: inferred_parent,
                                relation: inferred_relation,
                            },
                        )
                        .ok()
                        .map(|created| (created, "created"))
                };
                if let Some((saved, action)) = saved_pair {
                    tracing::info!(
                        "[room_doc:fallback] room={} agent={} action={} doc_id={} version={} title=\"{}\"",
                        room_id,
                        agent_id,
                        action,
                        saved.id,
                        saved.version,
                        saved.title
                    );
                    mcp_effects.push_written_room_doc(McpWrittenRoomDoc {
                        id: saved.id,
                        title: saved.title,
                        category: saved.category,
                        summary: saved.summary,
                        version: saved.version,
                        action: action.to_string(),
                    });
                }
            }
        }
        let mut mcp_launched_order_id = mcp_effects.launched_work_order_id.clone();
        let mut pending_write_perm = mcp_effects.write_permission_request.clone();
        let mcp_opened_huddle = mcp_effects.opened_huddle.clone();
        let mcp_concluded_huddle = mcp_effects.concluded_huddle.clone();
        for (doc_id, doc_title, doc_ver) in &mcp_effects.fetched_docs {
            if !fetched_docs_used.iter().any(|(id, _, _)| id == doc_id) {
                fetched_docs_used.push((*doc_id, doc_title.clone(), *doc_ver));
            }
        }
        for &tid in &mcp_effects.fetched_topics {
            if !fetched_topics_used.contains(&tid) {
                fetched_topics_used.push(tid);
            }
        }
        if mcp_effects.profile_changed || mcp_effects.room_nick_changed {
            if let Ok(Some(fresh_ag)) = agent_repo.get(&agent_id) {
                agent = fresh_ag;
            }
            if let Ok(Some(fresh_rm)) = room_repo.get(&room_id) {
                if let Some(m) = fresh_rm.members.iter().find(|m| m.agent.id == agent_id) {
                    display_name = m.effective_name().to_string();
                }
            }
        }

        let mut fallback_synthesized_denial = false;
        if mcp_launched_order_id.is_some() && result.text.trim().is_empty() {
            result.text = "已将任务转入工作台执行，完成后由我汇总汇报。".to_string();
            result.error.clear();
        } else if let Some(ref hreq) = mcp_opened_huddle {
            if result.text.trim().is_empty() {
                result.text = format!(
                    "问题较为复杂，我已拉起同角色内部讨论小群「{}」，待意见收敛后由我统一汇总回主群。",
                    hreq.title
                );
                result.error.clear();
            }
        } else if mcp_concluded_huddle.is_some() && result.text.trim().is_empty() {
            result.text = "讨论已收敛，正在将最终结论汇总回主群并归档当前讨论小群。".to_string();
            result.error.clear();
        } else if let Some(ref req) = pending_write_perm {
            if result.text.trim().is_empty() {
                result.text = format!(
                    "已确认方案并提交本地沙箱写入权限申请（{}），请点击下方按钮批准并转入工作台执行。",
                    req.title
                );
                result.error.clear();
            }
        } else if !mcp_effects.written_room_docs.is_empty() && result.text.trim().is_empty() {
            result.text = if mcp_effects.written_room_docs.len() == 1 {
                let d = &mcp_effects.written_room_docs[0];
                let verb = if d.action == "updated" {
                    "已更新"
                } else {
                    "已生成"
                };
                format!(
                    "{verb}群内文档《{}》（v{}），点击下方卡片查看完整内容。",
                    d.title, d.version
                )
            } else {
                let titles: Vec<String> = mcp_effects
                    .written_room_docs
                    .iter()
                    .take(3)
                    .map(|d| format!("《{}》", d.title))
                    .collect();
                format!(
                    "已整理 {} 篇群内文档（{}），点击下方卡片查看完整内容。",
                    mcp_effects.written_room_docs.len(),
                    titles.join("、")
                )
            };
            result.error.clear();
        } else if let Some(ref card) = mcp_effects.handoff_card {
            if result.text.trim().is_empty() {
                let at_names = card
                    .to_names
                    .iter()
                    .map(|n| format!("@{n}"))
                    .collect::<Vec<_>>()
                    .join("、");
                result.text = format!("已交接给 {at_names}，详见下方交接任务卡。");
                result.error.clear();
            }
        } else if !mcp_effects.self_updates.is_empty() && result.text.trim().is_empty() {
            result.text = format!("已更新资料：{}。", mcp_effects.self_updates.join("、"));
            result.error.clear();
        } else if is_group_chat
            && !result.denied_actions.is_empty()
            && mcp_launched_order_id.is_none()
            && pending_write_perm.is_none()
            && result.text.trim().is_empty()
        {
            fallback_synthesized_denial = true;
            result.text = format!(
                "群聊处于只读讨论模式，已拦截写入操作（{}）。请点击下方按钮转入工作台隔离沙箱继续执行。",
                result.denied_actions.join("、")
            );
            result.error.clear();
        }

        let duration_ms = started.elapsed().as_millis() as i64;
        let live_persisted_sid = live_session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let final_sid = if !result.session_id.trim().is_empty() {
            result.session_id
        } else if !live_persisted_sid.is_empty() {
            live_persisted_sid
        } else {
            provider_session_id
        };

        if !result.error.is_empty() && result.text.is_empty() {
            let _ = room_repo.update_session(
                &room_id,
                &agent_id,
                &SessionPatch {
                    provider_session_id: Some(final_sid),
                    status: Some("error".to_string()),
                    last_error: Some(take_chars(&result.error, 400)),
                    ..Default::default()
                },
            );
            let mut emeta = Map::new();
            emeta.insert("is_error".to_string(), json!(true));
            emeta.insert("error_kind".to_string(), json!("provider_error"));
            emeta.insert("provider".to_string(), json!(agent.provider));
            emeta.insert("avatar_emoji".to_string(), json!(agent.avatar_emoji));
            emeta.insert("avatar_color".to_string(), json!(agent.avatar_color));
            emeta.insert("title".to_string(), json!(agent.title));
            emeta.insert("duration_ms".to_string(), json!(duration_ms));
            if let Some(mut turn_usage) = result.usage.clone() {
                turn_usage.duration_ms = duration_ms.max(0) as u64;
                let mut sess_usage = if !is_resume && fork_from_session_id.is_empty() {
                    SessionUsage::default()
                } else {
                    room_repo.get_session_usage(&room_id, &agent_id).unwrap_or_default()
                };
                sess_usage.merge_turn(&turn_usage, now_epoch());
                let _ = room_repo.save_session_usage(&room_id, &agent_id, &sess_usage);
                turn_usage.session = Some(sess_usage);
                emeta.insert("usage".to_string(), json!(turn_usage));
            }
            if !turn_steps.is_empty() {
                let now = now_epoch_ms();
                for s in &mut turn_steps {
                    if s.status == StepStatus::Running {
                        s.status = StepStatus::Error;
                        if s.finished_at_ms.is_none() {
                            s.finished_at_ms = Some(now);
                        }
                    }
                }
                emeta.insert(
                    "activity_steps".to_string(),
                    json!(compact_steps_for_storage(&turn_steps)),
                );
            }
            if let Some(tid) = trace_id {
                emeta.insert("trace_id".to_string(), json!(tid));
            }
            if let Some(pid) = parent_msg_id {
                emeta.insert("parent_msg_id".to_string(), json!(pid));
            }
            emeta.insert("hop".to_string(), json!(hop));
            attach_sys_msg(
                &mut emeta,
                "provider_error",
                if result.error_code.is_empty() {
                    json!({ "error": result.error })
                } else {
                    json!({
                        "error": result.error,
                        "error_code": result.error_code,
                        "error_params": result.error_params,
                    })
                },
            );
            let err_content = format!("本轮回复失败：{}", result.error);
            if let Some(rid) = replace_msg_id {
                if let Ok(err_msg) = msg_repo.update_in_place(
                    &room_id,
                    rid,
                    &display_name,
                    &err_content,
                    &[],
                    &emeta,
                ) {
                    self.state
                        .events
                        .emit(DomainEvent::MessageUpdated { message: err_msg });
                }
            } else if let Ok(err_msg) = msg_repo.add(
                &room_id,
                "agent",
                &agent_id,
                &display_name,
                &err_content,
                &[],
                &[],
                &emeta,
                None,
            ) {
                self.state
                    .events
                    .emit(DomainEvent::MessageCreated { message: err_msg });
            }
            self.state.events.emit(DomainEvent::AgentStatus {
                room_id: room_id.clone(),
                agent_id: agent_id.clone(),
                agent_name: display_name,
                avatar_emoji: agent.avatar_emoji,
                avatar_color: agent.avatar_color,
                status: "error".to_string(),
                trace_id,
                parent_msg_id,
                hop: Some(hop),
                replace_msg_id,
                triggered_by_name,
                session_id: String::new(),
                error: result.error,
                status_code: String::new(),
                status_params: Map::new(),
            });
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        }

        let mut cited_docs_used: Vec<(i64, String)> = Vec::new();
        if !root_ws_id.is_empty() {
            let mut seen_cited: HashSet<i64> = HashSet::new();
            for did in extract_cite_doc_ids(&result.text, 6) {
                if !seen_cited.insert(did) {
                    continue;
                }
                if let Some(doc) = doc_repo
                    .get_published_in_root(&root_ws_id, did)
                    .ok()
                    .flatten()
                {
                    cited_docs_used.push((doc.id, doc.title));
                }
            }
        }

        // If a parallel sibling in this wave already paused the trace for a user-confirmed
        // goal shift while we were running, silently discard this turn without advancing watermarks.
        if self.state.is_trace_paused_for_goal_shift(trace_id) {
            let _ = room_repo.update_session(
                &room_id,
                &agent_id,
                &SessionPatch {
                    status: Some("idle".to_string()),
                    ..Default::default()
                },
            );
            self.state.events.emit(DomainEvent::AgentStatus {
                room_id: room_id.clone(),
                agent_id: agent_id.clone(),
                agent_name: display_name,
                avatar_emoji: agent.avatar_emoji,
                avatar_color: agent.avatar_color,
                status: "idle".to_string(),
                trace_id,
                parent_msg_id,
                hop: Some(hop),
                replace_msg_id,
                triggered_by_name: String::new(),
                session_id: String::new(),
                error: String::new(),
                status_code: String::new(),
                status_params: Map::new(),
            });
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        }

        let allow_goal_shift_now = allow_goal_shift
            && trace_id
                .map(|tid| {
                    !self.state.is_trace_paused_for_goal_shift(Some(tid))
                        && !msg_repo
                            .has_substantive_agent_reply_for_trace(&room_id, tid)
                            .unwrap_or(false)
                        && !msg_repo
                            .has_goal_shift_prompt_for_trace(&room_id, tid)
                            .unwrap_or(false)
                })
                .unwrap_or(false);

        let room_name_for_distill = room.name.clone();
        let room_dissolved = room.is_dissolved();
        let room_active_goal_snapshot = room.active_goal.clone();
        let mut processed = process_agent_reply_with_goal_policy(
            &room_id,
            &agent_id,
            agent,
            room,
            display_name,
            &result.text,
            &result.thinking,
            &fetched_topics_used,
            &fetched_docs_used,
            &cited_docs_used,
            duration_ms,
            hop,
            trace_id,
            parent_msg_id,
            &triggered_by_name,
            &mcp_effects,
            &room_docs,
            &agent_repo,
            &room_repo,
            allow_goal_shift_now,
        );

        // Fast-bounce interception for strong-model `[GOAL_SHIFT: ...]` directives:
        // Do NOT save an agent prose bubble and do NOT advance `last_seen_msg_id` so either
        // "archive & switch" (keep warm CLI sessions while updating active goal) or "keep current
        // goal" (continue cleanly) works smoothly.
        if let Some(ref gs) = processed.goal_shift_dir {
            if let Some(tid) = trace_id {
                let wlock = self.state.wave_lock(tid);
                let _wguard = wlock.lock().await;
                let already_replied = msg_repo
                    .has_substantive_agent_reply_for_trace(&room_id, tid)
                    .unwrap_or(false);
                let already_prompted = msg_repo
                    .has_goal_shift_prompt_for_trace(&room_id, tid)
                    .unwrap_or(false);
                if !already_replied
                    && !already_prompted
                    && self.state.pause_trace_for_goal_shift(tid)
                {
                    let old_goal = room_repo
                        .get(&room_id)
                        .ok()
                        .flatten()
                        .map(|r| r.active_goal)
                        .filter(|g| !g.trim().is_empty())
                        .unwrap_or_else(|| room_active_goal_snapshot.clone());
                    let mut gs_meta = Map::new();
                    gs_meta.insert("is_goal_shift_prompt".to_string(), json!(true));
                    gs_meta.insert("trace_id".to_string(), json!(tid));
                    gs_meta.insert(
                        "goal_shift".to_string(),
                        json!({
                            "status": "pending",
                            "old_goal": old_goal,
                            "new_goal": gs.new_goal,
                            "reason": gs.reason,
                            "trigger_msg_id": tid,
                            "target_agent_id": agent_id,
                            "detected_by_name": processed.display_name,
                            "milestone_created": false,
                            "milestone_seq": 0,
                        }),
                    );
                    let sys_code = if gs.new_goal.trim().is_empty() {
                        "goal_shift_pending_clear"
                    } else {
                        "goal_shift_pending"
                    };
                    attach_sys_msg(
                        &mut gs_meta,
                        sys_code,
                        json!({
                            "old_goal": old_goal,
                            "new_goal": gs.new_goal,
                            "reason": gs.reason,
                        }),
                    );
                    let fallback_text = if gs.new_goal.trim().is_empty() {
                        format!(
                            "检测到准备结束当前目标「{}」，是否归档并开启新阶段？",
                            old_goal
                        )
                    } else {
                        format!(
                            "检测到新目标「{}」（与当前目标「{}」不同），是否归档旧目标并切换？",
                            gs.new_goal, old_goal
                        )
                    };
                    if let Ok(prompt_msg) = msg_repo.add(
                        &room_id,
                        "system",
                        "goal_shift",
                        "系统",
                        &fallback_text,
                        &[],
                        &[],
                        &gs_meta,
                        None,
                    ) {
                        tracing::info!(
                            "[goal:shift_prompt] room={} trace={} agent={} old=\"{}\" new=\"{}\"",
                            room_id,
                            tid,
                            agent_id,
                            old_goal,
                            gs.new_goal
                        );
                        self.state
                            .events
                            .emit(DomainEvent::MessageCreated { message: prompt_msg });
                    }
                }
            }
            let _ = room_repo.update_session(
                &room_id,
                &agent_id,
                &SessionPatch {
                    status: Some("idle".to_string()),
                    last_error: Some(String::new()),
                    ..Default::default()
                },
            );
            self.state.events.emit(DomainEvent::AgentStatus {
                room_id: room_id.clone(),
                agent_id: agent_id.clone(),
                agent_name: processed.display_name,
                avatar_emoji: processed.agent.avatar_emoji,
                avatar_color: processed.agent.avatar_color,
                status: "idle".to_string(),
                trace_id,
                parent_msg_id,
                hop: Some(hop),
                replace_msg_id,
                triggered_by_name: String::new(),
                session_id: String::new(),
                error: String::new(),
                status_code: String::new(),
                status_params: Map::new(),
            });
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        }

        // Defensive guard: if a suppressed/raced turn emitted ONLY `[GOAL_SHIFT: ...]` with no
        // substantive prose, discard silently rather than leaking raw directive text into chat.
        if processed.goal_shift_dir.is_none()
            && extract_goal_shift_directive(&result.text).is_some()
            && strip_self_directives_allow_empty(&result.text).is_empty()
        {
            let _ = room_repo.update_session(
                &room_id,
                &agent_id,
                &SessionPatch {
                    status: Some("idle".to_string()),
                    ..Default::default()
                },
            );
            self.state.events.emit(DomainEvent::AgentStatus {
                room_id: room_id.clone(),
                agent_id: agent_id.clone(),
                agent_name: processed.display_name,
                avatar_emoji: processed.agent.avatar_emoji,
                avatar_color: processed.agent.avatar_color,
                status: "idle".to_string(),
                trace_id,
                parent_msg_id,
                hop: Some(hop),
                replace_msg_id,
                triggered_by_name: String::new(),
                session_id: String::new(),
                error: String::new(),
                status_code: String::new(),
                status_params: Map::new(),
            });
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        }

        let had_fallback_work_order = processed.work_order_dir.is_some();

        // Unified backend capability gate for non-MCP fallback directives (`[WORK_ORDER]` / `[READY_WORK]`):
        // evaluates the exact same active-room, real-local-dir, and read/write rules BEFORE saving
        // `out_msg` so `meta.write_permission_request` is emitted atomically on first paint.
        if is_group_chat
            && mcp_launched_order_id.is_none()
            && pending_write_perm.is_none()
            && processed.reroute_dir.is_none()
        {
            if let Some(ref wo_dir) = processed.work_order_dir {
                let mut effective_dir = wo_dir.clone();
                if effective_dir.target_order_id.trim().is_empty()
                    && effective_dir.access_mode != "write"
                    && (effective_dir.role == "review"
                        || (effective_dir.role.is_empty()
                            && normalize_role_key(&processed.agent.title) == "review"))
                {
                    if let Some(ref active_oid) = active_work_order_id {
                        effective_dir.target_order_id = active_oid.clone();
                    }
                }
                match self.state.work.evaluate_agent_work_request(
                    &room_id,
                    &agent_id,
                    None,
                    &effective_dir,
                    &processed.clean_reply,
                ) {
                    Ok(AgentWorkRequestOutcome::Launched(order)) => {
                        tracing::info!(
                            "[work:agent_launch] room={} parent={} order={} status={} units={} next_role={}",
                            room_id,
                            agent_id,
                            order.id,
                            order.status.as_str(),
                            order.stages.first().map(|s| s.units.len()).unwrap_or(0),
                            order.next_role
                        );
                        mcp_launched_order_id = Some(order.id);
                    }
                    Ok(AgentWorkRequestOutcome::AwaitingUserPermission(req)) => {
                        tracing::info!(
                            "[work:fallback_write_perm] room={} applicant={} cwd={} driver={}",
                            room_id,
                            agent_id,
                            req.target_cwd,
                            req.driver_id
                        );
                        pending_write_perm = Some(req);
                    }
                    Err(e) => {
                        tracing::warn!(
                            "[work:agent_launch] rejected: room={} agent={} err={} {}",
                            room_id,
                            agent_id,
                            e.code,
                            e.detail
                        );
                    }
                }
                processed.work_order_dir = None;
            } else if let Some(ref rw_dir) = processed.ready_work_dir {
                if let Some(req) = self.state.work.validate_fallback_write_ready(
                    &room_id,
                    &agent_id,
                    rw_dir,
                    &processed.clean_reply,
                ) {
                    pending_write_perm = Some(req);
                } else {
                    processed.meta.remove("work_ready");
                }
            }
        }

        if let Some(ref req) = pending_write_perm {
            processed
                .meta
                .insert("write_permission_request".to_string(), json!(req));
            processed.handoff_status = "NEED_HUMAN".to_string();
            processed
                .meta
                .insert("handoff_status".to_string(), json!("NEED_HUMAN"));
            processed.mentioned_ids.clear();
            processed.handoff_card = None;
            processed.meta.remove("handoff_card");
            processed.meta.remove("handoff_targets");
            processed.reply_done = false;
        }

        let had_readonly_write_denial = is_group_chat
            && !result.denied_actions.is_empty()
            && (has_explicit_write_denial(&result.denied_actions) || fallback_synthesized_denial)
            && mcp_launched_order_id.is_none()
            && pending_write_perm.is_none()
            && !had_fallback_work_order
            && processed.work_rework_dir.is_none()
            && processed.reroute_dir.is_none();
        if had_readonly_write_denial {
            processed.meta.insert(
                "sandbox_write_denied".to_string(),
                json!({ "actions": result.denied_actions }),
            );
            if processed.handoff_status.is_empty() {
                processed.handoff_status = "NEED_HUMAN".to_string();
                processed
                    .meta
                    .insert("handoff_status".to_string(), json!("NEED_HUMAN"));
            }
        }
        if let Some(ref oid) = mcp_launched_order_id {
            processed
                .meta
                .insert("mcp_work_order_id".to_string(), json!(oid));
            processed.handoff_card = None;
            processed.meta.remove("handoff_card");
        }
        if !turn_steps.is_empty() {
            processed.meta.insert(
                "activity_steps".to_string(),
                json!(compact_steps_for_storage(&turn_steps)),
            );
        }
        if let Some(mut turn_usage) = result.usage.clone() {
            turn_usage.duration_ms = duration_ms.max(0) as u64;
            let mut sess_usage = if !is_resume && fork_from_session_id.is_empty() {
                SessionUsage::default()
            } else {
                room_repo.get_session_usage(&room_id, &agent_id).unwrap_or_default()
            };
            sess_usage.merge_turn(&turn_usage, now_epoch());
            let _ = room_repo.save_session_usage(&room_id, &agent_id, &sess_usage);
            turn_usage.session = Some(sess_usage);
            processed.meta.insert("usage".to_string(), json!(turn_usage));
        }

        let replaced_existing = replace_msg_id.is_some();
        let save_res = if let Some(rid) = replace_msg_id {
            msg_repo.update_in_place(
                &room_id,
                rid,
                &processed.display_name,
                &processed.clean_reply,
                &processed.mentioned_ids,
                &processed.meta,
            )
        } else {
            msg_repo.add(
                &room_id,
                "agent",
                &agent_id,
                &processed.display_name,
                &processed.clean_reply,
                &[],
                &processed.mentioned_ids,
                &processed.meta,
                None,
            )
        };
        let Ok(out_msg) = save_res else {
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        };
        turn_outcome.posted_msg_id = Some(out_msg.id);
        turn_outcome.speaker_name = processed.display_name.clone();
        turn_outcome.is_reroute = processed.reroute_dir.is_some();
        turn_outcome.halt_remaining_wave = pending_write_perm.is_some();

        if !mcp_effects.written_room_docs.is_empty() {
            let written_ids: Vec<i64> = mcp_effects.written_room_docs.iter().map(|d| d.id).collect();
            let _ = room_doc_repo.bind_source_msg_id(&room_id, &written_ids, out_msg.id);
            if let Ok(fresh_rdocs) = room_doc_repo.list_by_room(&room_id, 100) {
                if let Some(ref mut fp) = next_context_fingerprints {
                    let toc_slice = &fresh_rdocs[..fresh_rdocs.len().min(24)];
                    fp.room_docs = fingerprint_text(
                        &build_room_doc_toc_lines(toc_slice, prompt_locale).join("\n"),
                    );
                }
                self.state.events.emit(DomainEvent::RoomDocsChanged {
                    room_id: room_id.clone(),
                    docs: fresh_rdocs,
                });
            }
        }

        // Phase 4 Path ③: Route agent-proposed learnings (`propose_learning` / `[LEARN]`)
        // through the dual-layer dedup & dismissed-blacklist pipeline into pending review.
        if !room_dissolved {
            if let Some(distiller) = self.state.experience_distiller.get() {
                if let Some(arr) = processed
                    .meta
                    .get("suggested_learnings")
                    .and_then(|v| v.as_array())
                {
                    let proposals: Vec<(String, String)> = arr
                        .iter()
                        .filter_map(|item| {
                            let t = item.get("title")?.as_str()?.trim();
                            let c = item.get("content")?.as_str()?.trim();
                            if t.is_empty() || c.is_empty() {
                                None
                            } else {
                                Some((t.to_string(), c.to_string()))
                            }
                        })
                        .collect();
                    if !proposals.is_empty() {
                        let _ = distiller.ingest_agent_proposals(
                            &room_id,
                            &room_name_for_distill,
                            &root_ws_id,
                            out_msg.id,
                            &proposals,
                        );
                    }
                }
            }
        }

        // Concurrency-safe watermark update: if a teammate posted a visible message between
        // `read_through_msg_id` and `out_msg.id` while we were thinking, keep `last_seen_msg_id`
        // at `read_through_msg_id` so the next turn automatically catches that teammate's message
        // (while excluding our own `out_msg`).
        let has_concurrent_intervening = msg_repo
            .has_intervening_visible_messages(&room_id, read_through_msg_id, out_msg.id, &agent_id)
            .unwrap_or(false);
        let next_last_seen = if has_concurrent_intervening {
            read_through_msg_id.max(last_seen)
        } else {
            out_msg.id.max(read_through_msg_id).max(last_seen)
        };

        let safe_final_sid = if !fork_from_session_id.is_empty()
            && final_sid.trim() == fork_from_session_id.trim()
        {
            String::new()
        } else {
            final_sid.clone()
        };
        let _ = room_repo.update_session(
            &room_id,
            &agent_id,
            &SessionPatch {
                provider_session_id: if safe_final_sid.is_empty() && !fork_from_session_id.is_empty() {
                    None
                } else {
                    Some(safe_final_sid.clone())
                },
                fork_from_session_id: if !safe_final_sid.is_empty() && !fork_from_session_id.is_empty() {
                    Some(String::new())
                } else {
                    None
                },
                increment_turn: true,
                status: Some("idle".to_string()),
                last_error: Some(String::new()),
                last_seen_msg_id: Some(next_last_seen),
                ..Default::default()
            },
        );
        if is_group_chat {
            let _ = room_repo.touch_member_activity(&room_id, &agent_id, now_epoch());
        }
        if let Some(ref mut fp) = next_context_fingerprints {
            for (doc_id, _, doc_ver) in &mcp_effects.fetched_room_docs {
                fp.mark_room_doc_read(*doc_id, *doc_ver);
                fp.mark_room_doc_seen(*doc_id, *doc_ver);
            }
            for wd in &mcp_effects.written_room_docs {
                fp.mark_room_doc_read(wd.id, wd.version);
                fp.mark_room_doc_seen(wd.id, wd.version);
            }
            for (doc_id, _, doc_ver) in &fetched_docs_used {
                fp.mark_project_doc_read(*doc_id, *doc_ver);
            }
            let _ = room_repo.save_context_fingerprints(&room_id, &agent_id, fp);
        }

        // Zero-cost topic summary refresh
        if let Some(tid) = trace_id {
            if let Ok(tmsgs) = topic_repo.get_topic_messages(&room_id, tid) {
                if !tmsgs.is_empty() {
                    let sum = build_topic_summary(&tmsgs);
                    let _ = topic_repo.upsert_summary(&room_id, tid, &sum);
                }
            }
        }

        if replaced_existing {
            self.state
                .events
                .emit(DomainEvent::MessageUpdated { message: out_msg.clone() });
        } else {
            self.state
                .events
                .emit(DomainEvent::MessageCreated { message: out_msg.clone() });
        }
        self.state.events.emit(DomainEvent::AgentStatus {
            room_id: room_id.clone(),
            agent_id: agent_id.clone(),
            agent_name: processed.display_name.clone(),
            avatar_emoji: processed.agent.avatar_emoji,
            avatar_color: processed.agent.avatar_color,
            status: "idle".to_string(),
            trace_id,
            parent_msg_id,
            hop: Some(hop),
            replace_msg_id,
            triggered_by_name: String::new(),
            session_id: final_sid,
            error: String::new(),
            status_code: String::new(),
            status_params: Map::new(),
        });

        // Auto-pin the room's active task anchor when a strong-model specialist establishes one on
        // the first substantive turn (`[GOAL: ...]`). Creates a permanent `status='active'` task
        // record immediately so all subsequent Stage Reports bind directly to its task ID.
        let mut goal_changed = false;
        if let Some(ref extracted_goal) = processed.goal_dir {
            if !room_dissolved {
                if let Ok(Some(cur_room)) = room_repo.get(&room_id) {
                    if cur_room.active_goal.trim().is_empty() {
                        let since_id = trace_id.unwrap_or(out_msg.id);
                        if room_repo
                            .set_active_goal(&room_id, extracted_goal, since_id)
                            .is_ok()
                        {
                            let _ = milestone_repo.ensure_active_task(
                                &room_id,
                                extracted_goal,
                                since_id,
                            );
                            tracing::info!(
                                "[goal:anchor] room={} goal=\"{}\" since_msg={}",
                                room_id,
                                extracted_goal,
                                since_id
                            );
                            goal_changed = true;
                        }
                    }
                }
            }
        }

        if processed.profile_changed {
            if let Ok(agents) = agent_repo.list() {
                self.state
                    .events
                    .emit(DomainEvent::AgentsChanged { agents });
            }
            let target_space = room_repo
                .get(&room_id)
                .ok()
                .flatten()
                .map(|r| r.space_id)
                .unwrap_or_else(|| self.state.db.active_space_id());
            if let Ok(rooms) = room_repo.list_in_space(&target_space) {
                self.state
                    .events
                    .emit(DomainEvent::RoomsChanged { rooms });
            }
        } else if processed.room_nick_changed || goal_changed {
            if let Ok(Some(r)) = room_repo.get(&room_id) {
                self.state
                    .events
                    .emit(DomainEvent::RoomUpdated { room: r });
            }
        }
        if goal_changed {
            self.state.events.emit(DomainEvent::RoomMemoryChanged {
                room_id: room_id.clone(),
            });
        }

        // ---- Parent-Agent Scoped WorkOrder Launch / Rework / Role Huddle / Chat Review Verdict ----
        if let Some(hreq) = mcp_opened_huddle {
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            match self.start_role_huddle(&room_id, &agent_id, &hreq, Some(out_msg.id)) {
                Ok(_) => {
                    // Huddle is now running in the background; halt any remaining main-group
                    // sequential commentators so they do not talk over the active huddle.
                    turn_outcome.halt_remaining_wave = true;
                }
                Err(e) => {
                    tracing::warn!(
                        "[huddle:open_failed] room={} lead={} err={} {}",
                        room_id,
                        agent_id,
                        e.code,
                        e.detail
                    );
                }
            }
            return;
        }
        if let Some(conclusion) = mcp_concluded_huddle {
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            let svc = self.clone();
            let rid = room_id.clone();
            spawn_background(async move {
                if let Err(e) = svc.conclude_role_huddle(&rid, Some(&conclusion), false).await {
                    tracing::warn!("[huddle:conclude_failed] huddle={} err={} {}", rid, e.code, e.detail);
                }
            });
            return;
        }
        if mcp_launched_order_id.is_some() {
            // WorkOrder was already created or reworked live during this turn via the built-in
            // Workbench MCP tool (`launch_work_order` / `rework_work_order`); stop the chat wave
            // cleanly while the sandbox executes in the Workbench.
            self.state.discard_wave_member(trace_id, hop, &agent_id);
            return;
        }
        if processed.reroute_dir.is_none() {
            if let Some(ref rw_dir) = processed.work_rework_dir {
                let target_oid = if !rw_dir.order_id.trim().is_empty() {
                    rw_dir.order_id.trim().to_string()
                } else {
                    active_work_order_id.clone().unwrap_or_default()
                };
                if !target_oid.is_empty() {
                    let fb = if !rw_dir.feedback.trim().is_empty() {
                        rw_dir.feedback.trim().to_string()
                    } else {
                        processed.clean_reply.clone()
                    };
                    match self.state.work.request_rework(
                        &target_oid,
                        &ReworkWorkOrderInput {
                            feedback: fb,
                            target_unit_ids: rw_dir.target_unit_ids.clone(),
                        },
                    ) {
                        Ok(order) => {
                            tracing::info!(
                                "[work:agent_rework] room={} agent={} order={} round={}",
                                room_id,
                                agent_id,
                                order.id,
                                order.rework_count
                            );
                            self.state.discard_wave_member(trace_id, hop, &agent_id);
                            return;
                        }
                        Err(e) => {
                            tracing::warn!(
                                "[work:agent_rework] failed: room={} order={} err={} {}",
                                room_id,
                                target_oid,
                                e.code,
                                e.detail
                            );
                        }
                    }
                }
            } else {
                let mut handled_work_order_verdict = false;
                if let Some(ref target_oid) = active_work_order_id {
                    let verdict_opt = if processed.handoff_status == "APPROVED" {
                        Some("approved")
                    } else if processed.handoff_status == "BLOCK" {
                        Some("changes_requested")
                    } else {
                        None
                    };
                    if let Some(verdict) = verdict_opt {
                        match self.state.work.record_chat_review_verdict(
                            target_oid,
                            &agent_id,
                            &processed.display_name,
                            verdict,
                            &processed.clean_reply,
                        ) {
                            Ok(
                                ChatReviewVerdictOutcome::ReadyToDeliver { .. }
                                | ChatReviewVerdictOutcome::AutoDelivering { .. },
                            ) => {
                                handled_work_order_verdict = true;
                                processed.reply_done = true;
                                processed.next_hint.clear();
                                processed.mentioned_ids.clear();
                            }
                            Ok(ChatReviewVerdictOutcome::NeedsRework {
                                parent_name,
                                round_next,
                                ..
                            }) => {
                                handled_work_order_verdict = true;
                                if processed.next_hint.trim().is_empty() {
                                    processed.next_hint = if parent_name.is_empty() {
                                        format!("审查未通过（第 {round_next} 轮返工），请原负责人在原沙箱继续修复")
                                    } else {
                                        format!("审查未通过（第 {round_next} 轮返工），请 {parent_name} 在原沙箱继续修复")
                                    };
                                }
                                processed.reply_done = false;
                            }
                            Ok(ChatReviewVerdictOutcome::MaxReworkReached { .. }) => {
                                handled_work_order_verdict = true;
                                processed.handoff_status = "NEED_HUMAN".to_string();
                            }
                            Err(_) => {}
                        }
                    }
                }
                if !handled_work_order_verdict
                    && is_group_chat
                    && matches!(processed.handoff_status.as_str(), "BLOCK" | "APPROVED")
                {
                    // Cross-role chat-level review verdict (non-WorkOrder, e.g. Reviewer issuing
                    // `BLOCK` or `APPROVED` on a Role Lead's design/plan in the main group): feed
                    // back into the preceding Role Lead's personal collaboration calibration loop.
                    let reviewer_role = normalize_role_key(&processed.agent.title);
                    if let Some(distiller) = self.state.experience_distiller.get() {
                        if let Ok(Some(cal_room)) = room_repo.get(&room_id) {
                            if !cal_room.is_huddle() {
                                let recent_topic_msgs = trace_id
                                    .and_then(|tid| topic_repo.get_topic_messages(&room_id, tid).ok())
                                    .unwrap_or_else(|| msg_repo.list(&room_id, 0, 12).unwrap_or_default());
                                if let Some(prev_lead_msg) = recent_topic_msgs.iter().rev().find(|m| {
                                    m.id < out_msg.id
                                        && m.sender_type == "agent"
                                        && m.sender_id != agent_id
                                        && !m.sender_id.trim().is_empty()
                                        && cal_room.members.iter().any(|mem| {
                                            mem.agent.id == m.sender_id
                                                && mem.is_role_lead
                                                && normalize_role_key(&mem.agent.title) != reviewer_role
                                                && !cal_room.same_role_peers_for(&m.sender_id).is_empty()
                                        })
                                }) {
                                    let ev_kind = if processed.handoff_status == "BLOCK" {
                                        "solo_miss"
                                    } else {
                                        "solo_ok"
                                    };
                                    let trig_src = if processed.handoff_status == "BLOCK" {
                                        "chat_block"
                                    } else {
                                        "chat_approved"
                                    };
                                    let summary_text = if processed.handoff_status == "BLOCK" {
                                        take_chars(processed.clean_reply.trim(), 240)
                                    } else {
                                        String::new()
                                    };
                                    distiller.record_role_lead_calibration_outcome(
                                        &room_id,
                                        &prev_lead_msg.sender_id,
                                        ev_kind,
                                        trig_src,
                                        if processed.handoff_status == "BLOCK" { 1 } else { 0 },
                                        Some(prev_lead_msg.id),
                                        "",
                                        &summary_text,
                                        (prev_lead_msg.created_at - 1800.0).max(0.0),
                                        false,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // ---- Wave completion & automatic relay / Group Admin continuation ----
        let completion = if let Some(tid) = trace_id {
            let rr_hint = processed.reroute_dir.as_ref().map(|rr| RerouteHint {
                from_name: processed.display_name.clone(),
                suggested_role: rr.suggested_role.clone(),
                reason: rr.reason.clone(),
            });
            self.state
                .finish_wave_member(
                    tid,
                    hop,
                    &agent_id,
                    &processed.display_name,
                    &processed.next_hint,
                    rr_hint,
                    processed.reply_done,
                    processed.handoff_status == "NEED_HUMAN",
                )
                .await
        } else {
            Default::default()
        };

        let Ok(Some(latest_room)) = room_repo.get(&room_id) else {
            return;
        };
        // Hard concurrency guard: if a sibling peer in the same parallel Round-1 wave already
        // escalated this Role Huddle to `awaiting_human`, never let a slower sibling's completion
        // override the pause and dispatch Group Admin or auto-conclude.
        if latest_room.is_huddle_awaiting_human() {
            return;
        }

        // Deterministic Agent-First Role Huddle routing: never send high-density Agent-native
        // shorthand through the 1.5B/3B Group Admin router. Star topology chaired by the Lead:
        //   - Lead NEED_HUMAN -> pause huddle awaiting human decision (Peers never halt the huddle
        //     directly; they return compressed escalation signals to the Lead to consolidate first)
        //   - Peer wave complete -> return deterministically to Role Lead
        //   - Lead mentions peer(s) -> dispatch targeted peers in parallel
        //   - Lead finishes without mentions (or hop limit reached) -> synthesize & conclude back to main group
        if latest_room.is_active_huddle() {
            let lead_id = latest_room.huddle_lead_agent_id.trim();
            let is_lead_speaker = lead_id.is_empty() || agent_id == lead_id;
            if processed.handoff_status == "NEED_HUMAN" && is_lead_speaker {
                self.mark_huddle_awaiting_human(&room_id, &processed.clean_reply);
                return;
            }
            if !completion.complete {
                return;
            }
            if latest_room.max_hops > 0 && hop >= latest_room.max_hops {
                let svc = self.clone();
                let rid = room_id.clone();
                spawn_background(async move {
                    let _ = svc.conclude_role_huddle(&rid, None, false).await;
                });
                return;
            }
            let admin_id = latest_room.admin_agent_id.trim();
            if !lead_id.is_empty() && agent_id != lead_id {
                tracing::info!(
                    "[huddle:route] room={} hop={} peer={} -> lead={}",
                    room_id,
                    hop,
                    agent_id,
                    lead_id
                );
                self.dispatch_wave(
                    &room_id,
                    vec![lead_id.to_string()],
                    hop + 1,
                    trace_id,
                    Some(out_msg.id),
                    &agent_id,
                    &processed.display_name,
                    false,
                    WaveExecutionMode::Parallel,
                );
            } else {
                let mentioned_peers: Vec<String> = processed
                    .mentioned_ids
                    .iter()
                    .filter(|id| {
                        id.as_str() != lead_id
                            && (admin_id.is_empty() || id.as_str() != admin_id)
                            && latest_room.members.iter().any(|m| m.agent.id == **id)
                    })
                    .cloned()
                    .collect();
                if !mentioned_peers.is_empty() {
                    tracing::info!(
                        "[huddle:route] room={} hop={} lead={} -> peers={:?}",
                        room_id,
                        hop,
                        agent_id,
                        mentioned_peers
                    );
                    self.dispatch_wave(
                        &room_id,
                        mentioned_peers,
                        hop + 1,
                        trace_id,
                        Some(out_msg.id),
                        &agent_id,
                        &processed.display_name,
                        false,
                        WaveExecutionMode::Parallel,
                    );
                } else {
                    let svc = self.clone();
                    let rid = room_id.clone();
                    spawn_background(async move {
                        let _ = svc.conclude_role_huddle(&rid, None, false).await;
                    });
                }
            }
            return;
        }

        let pending_req_left = trace_id
            .map(|tid| self.state.has_pending_required(tid))
            .unwrap_or(false);
        let topic_msgs = trace_id
            .and_then(|tid| topic_repo.get_topic_messages(&room_id, tid).ok())
            .unwrap_or_default();
        let pending_human_gate = if topic_msgs
            .iter()
            .any(|m| m.sender_type == "agent" && m.meta.get("write_permission_request").is_some())
        {
            let launched_ids = WorkRepo::new(self.state.db.clone()).list_launched_source_msg_ids(&room_id);
            trace_has_unapproved_write_permission(&topic_msgs, &launched_ids)
        } else {
            false
        };
        let trace_nodes: Vec<TurnTraceNode> =
            extract_trace_nodes(&topic_msgs, &latest_room.admin_agent_id);
        let effective_mentioned_ids: Vec<String> = processed
            .mentioned_ids
            .iter()
            .filter(|id| !completion.pending_ids.contains(*id))
            .cloned()
            .collect();
        let effective_handoff_status = if !processed.handoff_status.is_empty() {
            processed.handoff_status.as_str()
        } else if completion.complete && completion.any_need_human {
            "NEED_HUMAN"
        } else {
            ""
        };
        let relay = evaluate_relay_routing(&RelayContext {
            room: &latest_room,
            hop,
            wave_complete: completion.complete,
            wave_speakers: &completion.speakers,
            wave_hints: &completion.hints,
            wave_reroutes: &completion.reroutes,
            wave_all_done: completion.all_done,
            handoff_status: effective_handoff_status,
            mentioned_ids: &effective_mentioned_ids,
            next_hint: &processed.next_hint,
            admin_managed,
            pending_required_left: pending_req_left,
            pending_human_gate,
            member_names: &processed.member_names,
            trace_nodes: &trace_nodes,
        });
        tracing::info!(
            "[routing:relay] room={} trace={:?} hop={} rule={} path={}",
            room_id,
            trace_id,
            hop,
            relay.trace.matched_rule,
            relay.trace.compact_path()
        );

        match relay.action {
            RelayAction::Stop => {
                if latest_room.is_active_huddle() {
                    if processed.handoff_status == "NEED_HUMAN" {
                        self.mark_huddle_awaiting_human(&room_id, &processed.clean_reply);
                    } else if completion.complete {
                        if !latest_room.admin_enabled
                            && hop == 1
                            && agent_id != latest_room.huddle_lead_agent_id
                            && !latest_room.huddle_lead_agent_id.is_empty()
                        {
                            self.dispatch_wave(
                                &room_id,
                                vec![latest_room.huddle_lead_agent_id.clone()],
                                2,
                                trace_id,
                                Some(out_msg.id),
                                &agent_id,
                                &processed.display_name,
                                false,
                                WaveExecutionMode::Parallel,
                            );
                        } else if relay.trace.matched_rule == "AllDoneStopRule"
                            || agent_id == latest_room.huddle_lead_agent_id
                        {
                            let svc = self.clone();
                            let rid = room_id.clone();
                            spawn_background(async move {
                                let _ = svc.conclude_role_huddle(&rid, None, false).await;
                            });
                        }
                    }
                }
            }
            RelayAction::DispatchWave {
                target_ids,
                next_hop,
                admin_managed: next_managed,
            } => {
                let mode = if latest_room.is_huddle() {
                    WaveExecutionMode::Parallel
                } else {
                    WaveExecutionMode::Sequential
                };
                self.dispatch_wave(
                    &room_id,
                    target_ids,
                    next_hop,
                    trace_id,
                    Some(out_msg.id),
                    &agent_id,
                    &processed.display_name,
                    next_managed,
                    mode,
                );
            }
            RelayAction::HopLimitReached { max_hops } => {
                if latest_room.is_active_huddle() {
                    let svc = self.clone();
                    let rid = room_id.clone();
                    spawn_background(async move {
                        let _ = svc.conclude_role_huddle(&rid, None, false).await;
                    });
                } else if let Some(tid) = trace_id {
                    let mut gmeta = Map::new();
                    gmeta.insert("hop_limit_reached".to_string(), json!(true));
                    gmeta.insert("trace_id".to_string(), json!(tid));
                    gmeta.insert("parent_msg_id".to_string(), json!(out_msg.id));
                    gmeta.insert("triggered_by_name".to_string(), json!("群管理员"));
                    gmeta.insert("hop".to_string(), json!(hop));
                    gmeta.insert("matched_rule".to_string(), json!(relay.trace.matched_rule));
                    gmeta.insert("routing_trace".to_string(), json!(relay.trace.steps));
                    attach_sys_msg(
                        &mut gmeta,
                        "hop_limit_reached",
                        json!({ "maxHops": max_hops }),
                    );
                    if let Ok(guard_msg) = msg_repo.add(
                        &room_id,
                        "system",
                        "system",
                        "系统",
                        &format!("已达到管理员调度上限（{max_hops} 轮），已暂停等待你的确认。"),
                        &[],
                        &[],
                        &gmeta,
                        None,
                    ) {
                        self.state
                            .events
                            .emit(DomainEvent::MessageCreated { message: guard_msg });
                    }
                }
            }
            RelayAction::ContinueWithAdmin {
                next_hop,
                trigger_context,
            } => {
                if let Some(tid) = trace_id {
                    self.spawn_admin_routing(
                        room_id,
                        tid,
                        out_msg.id,
                        next_hop,
                        completion.speakers,
                        trigger_context,
                        completion.hints,
                        completion.reroutes,
                    );
                }
            }
        }
    }
}

/// Format a compact unified diff body for non-MCP `[READ_DOC]` / `[READ_ROOM_DOC]` fallback
/// requests when the resumed session already read `prior_version < latest.version`.
/// Returns `None` when the rewrite is large (so the caller delivers the full text cleanly).
fn render_fallback_diff_body(
    old_rev: &DocRevision,
    latest: &DocRevision,
    prior_version: i64,
) -> Option<String> {
    let full_chars = latest.content.trim().chars().count();
    match compute_doc_diff(old_rev, latest) {
        DocDiffOutcome::NoContentChange { metadata_notes } => {
            let meta = if metadata_notes.is_empty() {
                String::new()
            } else {
                format!("\n{}", metadata_notes.join("\n"))
            };
            Some(format!(
                "[正文自 v{prior_version} 起无变化，仅元数据/版本号更新]{meta}"
            ))
        }
        DocDiffOutcome::TooLarge => None,
        DocDiffOutcome::UnifiedDiff {
            metadata_notes,
            hunks_text,
            added_lines,
            removed_lines,
        } => {
            let diff_chars = hunks_text.chars().count();
            if full_chars < 400 || (diff_chars as f64) > (full_chars as f64) * 0.72 {
                return None;
            }
            let mut parts = vec![format!(
                "[仅展示自你上次已读 v{prior_version} → v{} 的增量变更（+{added_lines}/-{removed_lines} 行）]",
                latest.version
            )];
            if !metadata_notes.is_empty() {
                parts.push(metadata_notes.join("\n"));
            }
            parts.push(hunks_text);
            Some(parts.join("\n"))
        }
    }
}
