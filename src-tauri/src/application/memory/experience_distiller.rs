//! Critique-to-Experience Distiller with Dual-Layer Deduplication & Dismissed Blacklist Guard.
//!
//! Converges all 3 precision ingestion paths into a single strictly-pending review queue
//! (NEVER auto-injecting unapproved memories into agent prompts):
//! 1. **Verified Workbench Rework → Approval / Delivery**: triggers ONLY when a WorkOrder had
//!    prior `changes_requested` reviews and subsequently passed verification/delivery.
//! 2. **Stage Report Piggyback (`critique_lessons`)**: zero extra CLI calls — ingests optional
//!    high-signal lessons piggybacked inside Phase 3 Stage Reports.
//! 3. **Agent Proposals (`propose_learning` MCP / `[LEARN]`)**: routes agent-proposed lessons
//!    through the exact same dedup + blacklist pipeline into the project's pending review list.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::application::memory::calibration_feedback::{
    build_rule_based_calibration_lesson, lead_skipped_available_huddle,
    should_promote_calibration_misses,
};
use crate::application::memory::{cleanup_disposable_cli_session, spawn_memory_task};
use crate::domain::agent::role_label;
use crate::domain::journal::PiggybackLesson;
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::settings::{normalize_auto_distill_experience_mode, AppSettings};
use crate::domain::vault::{
    build_rule_based_rework_lesson, evaluate_memory_dedup, parse_distilled_lessons_output,
    DistilledLesson, Memory, MemoryDedupDecision, MemoryEvidenceRef,
};
use crate::domain::work::WorkOrder;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    calibration_repo::{
        AgentCalibrationEvent, CalibrationRepo, NewCalibrationEvent,
        CALIBRATION_PROMOTION_WINDOW_SECS,
    },
    room_repo::RoomRepo,
    settings_repo::SettingsRepo,
    vault_repo::VaultRepo,
    workspace_repo::WorkspaceRepo,
    Database,
};
use crate::shared::error::AppResult;
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

const DISTILL_TIMEOUT_SECS: u64 = 40;

#[derive(Debug, Clone)]
pub enum ExperienceIngestOutcome {
    CreatedPending(Memory),
    CreatedApproved(Memory),
    ReinforcedExisting(Memory),
    BlockedByDismissed(String),
    SkippedTrivial,
}

#[derive(Clone)]
pub struct ExperienceDistiller {
    vault_repo: VaultRepo,
    calibration_repo: CalibrationRepo,
    agent_repo: AgentRepo,
    room_repo: RoomRepo,
    ws_repo: WorkspaceRepo,
    settings_repo: SettingsRepo,
    sidecar: BuiltinSidecarManager,
    events: Arc<dyn EventBus>,
    distilled_orders: Arc<Mutex<HashSet<String>>>,
    promoting_agents: Arc<Mutex<HashSet<String>>>,
}

impl ExperienceDistiller {
    pub fn new(
        db: Database,
        sidecar: BuiltinSidecarManager,
        events: Arc<dyn EventBus>,
    ) -> Self {
        Self {
            vault_repo: VaultRepo::new(db.clone()),
            calibration_repo: CalibrationRepo::new(db.clone()),
            agent_repo: AgentRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db),
            sidecar,
            events,
            distilled_orders: Arc::new(Mutex::new(HashSet::new())),
            promoting_agents: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Read the user's configured background experience distillation policy:
    /// `"off"` (disabled), `"review"` (distill into pending review queue), or `"auto_save"`
    /// (distill and auto-approve directly into active experiences).
    pub fn auto_distill_mode(&self) -> &'static str {
        let raw = self
            .settings_repo
            .get(&default_workspace_dir())
            .map(|s| s.auto_distill_experience_mode)
            .unwrap_or_else(|_| "off".to_string());
        normalize_auto_distill_experience_mode(&raw)
    }

    /// Resolve a room's owning root project workspace ID (or `""` if none).
    pub fn resolve_room_root_workspace(&self, room_id: &str) -> (String, String) {
        let Ok(Some(room)) = self.room_repo.get(room_id) else {
            return (String::new(), String::new());
        };
        let root_ws = self
            .ws_repo
            .resolve_root_workspace(&room.workspace_id)
            .ok()
            .flatten()
            .map(|(id, _)| id)
            .unwrap_or_else(|| room.workspace_id.clone());
        (root_ws, room.name)
    }

    /// Core Layer-2 Mathematical Dedup & Pending Ingestion entrypoint shared by all trigger paths.
    pub fn ingest_candidate(
        &self,
        root_workspace_id: &str,
        title: &str,
        content: &str,
        source_kind: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<ExperienceIngestOutcome> {
        self.ingest_candidate_for_agent(
            root_workspace_id,
            None,
            title,
            content,
            source_kind,
            tags,
            evidence,
        )
    }

    /// Agent-aware pending ingestion entrypoint: when `target_agent_id` is `Some(aid)`,
    /// deduplicates against Global + Origin Project + that Agent's personal rules and persists
    /// new candidates as `scope = "agent"` bound to `aid` (still strictly `status = "pending"`).
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_candidate_for_agent(
        &self,
        root_workspace_id: &str,
        target_agent_id: Option<&str>,
        title: &str,
        content: &str,
        source_kind: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<ExperienceIngestOutcome> {
        self.ingest_candidate_for_agent_with_status(
            root_workspace_id,
            target_agent_id,
            title,
            content,
            source_kind,
            "pending",
            tags,
            evidence,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ingest_candidate_for_agent_with_status(
        &self,
        root_workspace_id: &str,
        target_agent_id: Option<&str>,
        title: &str,
        content: &str,
        source_kind: &str,
        initial_status: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<ExperienceIngestOutcome> {
        let clean_title = take_chars(title.trim(), 72);
        let clean_content = take_chars(content.trim(), 420);
        if clean_title.chars().count() < 4 || clean_content.chars().count() < 10 {
            return Ok(ExperienceIngestOutcome::SkippedTrivial);
        }

        let pool = self
            .vault_repo
            .list_dedup_pool_with_agent(root_workspace_id, target_agent_id)?;
        match evaluate_memory_dedup(&clean_title, &clean_content, &pool) {
            MemoryDedupDecision::BlockedByDismissed { matched_id, score } => {
                tracing::debug!(
                    "[memory:distill] blocked by dismissed blacklist {} (score={:.2}): {}",
                    matched_id,
                    score,
                    clean_title
                );
                Ok(ExperienceIngestOutcome::BlockedByDismissed(matched_id))
            }
            MemoryDedupDecision::ReinforceExisting { matched_id, score } => {
                if let Some(updated) = self.vault_repo.reinforce_evidence(&matched_id, evidence)? {
                    tracing::info!(
                        "[memory:distill] reinforced {} (evidence_count={}, score={:.2})",
                        updated.id,
                        updated.evidence_count,
                        score
                    );
                    self.emit_memory_updates(&evidence.room_id);
                    return Ok(ExperienceIngestOutcome::ReinforcedExisting(updated));
                }
                Ok(ExperienceIngestOutcome::SkippedTrivial)
            }
            MemoryDedupDecision::InsertNewPending => {
                let target_status = if initial_status == "approved" {
                    "approved"
                } else {
                    "pending"
                };
                let created = self.vault_repo.create_candidate_for_agent(
                    root_workspace_id,
                    target_agent_id,
                    &clean_title,
                    &clean_content,
                    source_kind,
                    target_status,
                    tags,
                    evidence,
                )?;
                tracing::info!(
                    "[memory:distill] created {} experience {} ({}, scope={}, agent={:?}) for root_ws={}",
                    created.status,
                    created.id,
                    created.source_kind,
                    created.scope,
                    created.agent_id,
                    created.root_workspace_id
                );
                self.emit_memory_updates(&evidence.room_id);
                if created.status == "approved" {
                    Ok(ExperienceIngestOutcome::CreatedApproved(created))
                } else {
                    Ok(ExperienceIngestOutcome::CreatedPending(created))
                }
            }
        }
    }

    /// Path ②: Zero-extra-CLI piggyback lessons extracted alongside Phase 3 Stage Reports.
    pub fn ingest_piggyback_lessons(
        &self,
        room_id: &str,
        room_name: &str,
        root_workspace_id: &str,
        msg_id: i64,
        lessons: &[PiggybackLesson],
    ) -> usize {
        let mode = self.auto_distill_mode();
        if mode == "off" {
            return 0;
        }
        let target_status = if mode == "auto_save" {
            "approved"
        } else {
            "pending"
        };
        let mut accepted = 0usize;
        for item in lessons.iter().take(3) {
            let ev = MemoryEvidenceRef {
                room_id: room_id.to_string(),
                room_name: room_name.to_string(),
                msg_id: if msg_id > 0 { Some(msg_id) } else { None },
                work_order_id: None,
                snippet: take_chars(&item.title, 80),
                recorded_at: now_epoch(),
            };
            if let Ok(
                ExperienceIngestOutcome::CreatedPending(_)
                | ExperienceIngestOutcome::CreatedApproved(_)
                | ExperienceIngestOutcome::ReinforcedExisting(_),
            ) = self.ingest_candidate_for_agent_with_status(
                root_workspace_id,
                None,
                &item.title,
                &item.content,
                "critique",
                target_status,
                &[],
                &ev,
            ) {
                accepted += 1;
            }
        }
        accepted
    }

    /// Path ③: Agent-proposed learnings (`propose_learning` MCP tool or `[LEARN]` fallback).
    pub fn ingest_agent_proposals(
        &self,
        room_id: &str,
        room_name: &str,
        root_workspace_id: &str,
        msg_id: i64,
        proposals: &[(String, String)],
    ) -> usize {
        let mut accepted = 0usize;
        for (title, content) in proposals.iter().take(3) {
            let ev = MemoryEvidenceRef {
                room_id: room_id.to_string(),
                room_name: room_name.to_string(),
                msg_id: if msg_id > 0 { Some(msg_id) } else { None },
                work_order_id: None,
                snippet: take_chars(title, 80),
                recorded_at: now_epoch(),
            };
            if let Ok(
                ExperienceIngestOutcome::CreatedPending(_)
                | ExperienceIngestOutcome::ReinforcedExisting(_),
            ) = self.ingest_candidate(
                root_workspace_id,
                title,
                content,
                "agent_proposal",
                &[],
                &ev,
            ) {
                accepted += 1;
            }
        }
        accepted
    }

    /// Path ①: Fire-and-forget experience distillation after a Workbench WorkOrder that experienced
    /// review change requests (`changes_requested`) successfully completes rework verification or delivery.
    pub fn spawn_distill_from_verified_rework(&self, order: WorkOrder) {
        let mode = self.auto_distill_mode();
        if mode == "off" {
            return;
        }
        let auto_approve = mode == "auto_save";
        let critique_notes = collect_rework_critiques(&order);
        if critique_notes.is_empty() {
            return;
        }
        if self
            .vault_repo
            .has_evidence_for_work_order(&order.id)
            .unwrap_or(false)
        {
            return;
        }
        {
            let mut seen = self
                .distilled_orders
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if !seen.insert(order.id.clone()) {
                return;
            }
        }

        let distiller = self.clone();
        spawn_memory_task(async move {
            distiller
                .run_rework_distillation(order, critique_notes, auto_approve)
                .await;
        });
    }

    async fn run_rework_distillation(
        &self,
        order: WorkOrder,
        critique_notes: Vec<String>,
        auto_approve: bool,
    ) {
        let (resolved_ws_id, room_name) = self.resolve_room_root_workspace(&order.source_room_id);
        let root_ws_id = if resolved_ws_id.is_empty() {
            order.root_workspace_id.clone()
        } else {
            resolved_ws_id
        };
        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);

        let mut lessons: Vec<DistilledLesson> = Vec::new();
        let mut llm_attempted = false;

        if let Ok(Some(room)) = self.room_repo.get(&order.source_room_id) {
            if room.admin_enabled {
                if let Some(admin) = room.admin_agent.clone() {
                    if !admin.provider.trim().is_empty() {
                        llm_attempted = true;
                        let existing_titles = self
                            .vault_repo
                            .list_top_existing_titles(&root_ws_id, 20)
                            .unwrap_or_default();
                        let existing_block = if existing_titles.is_empty() {
                            match locale {
                                PromptLocale::ZhCn => "（当前项目尚无已有经验）".to_string(),
                                PromptLocale::EnUs => "(none yet)".to_string(),
                            }
                        } else {
                            existing_titles
                                .iter()
                                .map(|t| format!("- {t}"))
                                .collect::<Vec<_>>()
                                .join("\n")
                        };
                        let critique_block = critique_notes
                            .iter()
                            .take(6)
                            .map(|c| format!("- {}", take_chars(c, 260)))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let resolution = if !order.delivery_summary.trim().is_empty() {
                            take_chars(order.delivery_summary.trim(), 320)
                        } else if !order.parent_summary.trim().is_empty() {
                            take_chars(order.parent_summary.trim(), 320)
                        } else {
                            match locale {
                                PromptLocale::ZhCn => "返工修复后审查通过并完成交付。".to_string(),
                                PromptLocale::EnUs => {
                                    "Rework passed review verification and delivered.".to_string()
                                }
                            }
                        };

                        let prompt = render_template(
                            PromptId::MemoryDistillCritique,
                            locale,
                            &[
                                ("room_name", &room.name),
                                ("order_title", &order.title),
                                ("existing_titles", &existing_block),
                                ("critique_notes", &critique_block),
                                ("resolution_summary", &resolution),
                            ],
                        );

                        let runtime_dir = self.sidecar.runtime_dir().to_path_buf();
                        let local_ctx = LocalProviderContext {
                            sidecar: self.sidecar.clone(),
                            runtime_dir: Some(runtime_dir.clone()),
                            ollama_base_url: settings.ollama_base_url.clone(),
                            builtin_default_model: settings.builtin_model_id.clone(),
                            acp_agents: settings.acp_agents.clone(),
                            provider_configs: settings.provider_configs.clone(),
                            json_schema: None,
                            platform_mcp: None,
                            interaction_handler: None,
                            interaction_ctx: None,
                            runtime_pool: None,
                            persistent_slot_key: None,
                        };
                        let mut readonly_admin = admin.clone();
                        readonly_admin.sandbox_mode = "readonly".to_string();

                        let distill_ctrl = TurnControl::standalone(
                            format!("distill_order_{}", order.id),
                            room.space_id.clone(),
                        );
                        let res = run_provider_turn_controlled(
                            &readonly_admin.provider,
                            &readonly_admin,
                            &room,
                            &prompt,
                            "",
                            "",
                            &[],
                            DISTILL_TIMEOUT_SECS,
                            Some(&local_ctx),
                            None,
                            &distill_ctrl,
                        )
                        .await;
                        cleanup_disposable_cli_session(
                            &readonly_admin.provider,
                            &res.session_id,
                            "",
                            &settings,
                            Some(runtime_dir.as_path()),
                        );
                        if res.error.trim().is_empty() {
                            lessons = parse_distilled_lessons_output(&res.text);
                        } else {
                            tracing::warn!(
                                "[memory:distill] admin critique distillation failed for {}: {}",
                                order.id,
                                res.error
                            );
                            llm_attempted = false;
                        }
                    }
                }
            }
        }

        // Only use deterministic fallback when LLM was unavailable/failed (if LLM explicitly
        // returned `{"lessons":[]}` saying nothing reusable existed, respect its filtering!).
        if !llm_attempted && lessons.is_empty() {
            if let Some(rule_lesson) =
                build_rule_based_rework_lesson(&order.title, &critique_notes, locale)
            {
                lessons.push(rule_lesson);
            }
        }

        let ev = MemoryEvidenceRef {
            room_id: order.source_room_id.clone(),
            room_name,
            msg_id: order.source_msg_id,
            work_order_id: Some(order.id.clone()),
            snippet: take_chars(&order.title, 80),
            recorded_at: now_epoch(),
        };
        let target_status = if auto_approve { "approved" } else { "pending" };
        for lesson in lessons {
            let _ = self.ingest_candidate_for_agent_with_status(
                &root_ws_id,
                None,
                &lesson.title,
                &lesson.content,
                "critique",
                target_status,
                &lesson.tags,
                &ev,
            );
        }
    }

    /// Policy-aware synchronous rule-only rework distillation (honors `off` / `review` / `auto_save`).
    pub fn auto_distill_rework_rule_only(
        &self,
        order: &WorkOrder,
        critique_notes: &[String],
    ) -> usize {
        let mode = self.auto_distill_mode();
        if mode == "off" {
            return 0;
        }
        self.distill_rework_rule_only_with_status(
            order,
            critique_notes,
            if mode == "auto_save" {
                "approved"
            } else {
                "pending"
            },
        )
    }

    /// Deterministic rule-only ingestion path (used when no Tokio runtime is active, e.g. unit tests).
    pub fn distill_rework_rule_only(
        &self,
        order: &WorkOrder,
        critique_notes: &[String],
    ) -> usize {
        self.distill_rework_rule_only_with_status(order, critique_notes, "pending")
    }

    fn distill_rework_rule_only_with_status(
        &self,
        order: &WorkOrder,
        critique_notes: &[String],
        initial_status: &str,
    ) -> usize {
        let (resolved_ws_id, room_name) = self.resolve_room_root_workspace(&order.source_room_id);
        let root_ws_id = if resolved_ws_id.is_empty() {
            order.root_workspace_id.clone()
        } else {
            resolved_ws_id
        };
        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);
        let Some(lesson) = build_rule_based_rework_lesson(&order.title, critique_notes, locale)
        else {
            return 0;
        };
        let ev = MemoryEvidenceRef {
            room_id: order.source_room_id.clone(),
            room_name,
            msg_id: order.source_msg_id,
            work_order_id: Some(order.id.clone()),
            snippet: take_chars(&order.title, 80),
            recorded_at: now_epoch(),
        };
        match self.ingest_candidate_for_agent_with_status(
            &root_ws_id,
            None,
            &lesson.title,
            &lesson.content,
            "critique",
            initial_status,
            &lesson.tags,
            &ev,
        ) {
            Ok(
                ExperienceIngestOutcome::CreatedPending(_)
                | ExperienceIngestOutcome::CreatedApproved(_)
                | ExperienceIngestOutcome::ReinforcedExisting(_),
            ) => 1,
            _ => 0,
        }
    }

    /// Pure synchronous calibration event recorder (no background LLM spawn; used both by
    /// `record_role_lead_calibration_outcome` and deterministic unit tests).
    #[allow(clippy::too_many_arguments)]
    pub fn record_role_lead_calibration_event(
        &self,
        room_id: &str,
        lead_agent_id: &str,
        event_kind: &str,
        trigger_source: &str,
        rework_rounds: i32,
        source_msg_id: Option<i64>,
        work_order_id: &str,
        defect_summary: &str,
        huddle_window_since_epoch: f64,
        skip_huddle_window_check: bool,
    ) -> Option<AgentCalibrationEvent> {
        let (room, role_key) = if skip_huddle_window_check {
            let room = self.room_repo.get(room_id).ok().flatten()?;
            if room.kind != "group" || room.is_huddle() {
                return None;
            }
            let role_key = {
                let me = room.members.iter().find(|m| m.agent.id == lead_agent_id)?;
                if !me.is_role_lead || room.same_role_peers_for(lead_agent_id).is_empty() {
                    return None;
                }
                crate::domain::agent::normalize_role_key(&me.agent.title).to_string()
            };
            (room, role_key)
        } else {
            lead_skipped_available_huddle(
                &self.room_repo,
                room_id,
                lead_agent_id,
                huddle_window_since_epoch,
            )?
        };

        let (root_ws_id, _) = self.resolve_room_root_workspace(&room.id);
        let recorded = self
            .calibration_repo
            .record(&NewCalibrationEvent {
                agent_id: lead_agent_id.to_string(),
                role_key,
                room_id: room.id.clone(),
                root_workspace_id: root_ws_id,
                event_kind: event_kind.to_string(),
                trigger_source: trigger_source.to_string(),
                rework_rounds,
                source_msg_id,
                work_order_id: work_order_id.to_string(),
                defect_summary: defect_summary.to_string(),
            })
            .ok()
            .flatten()?;

        tracing::info!(
            "[calibration:record] agent={} kind={} src={} rework={} room={}",
            recorded.agent_id,
            recorded.event_kind,
            recorded.trigger_source,
            recorded.rework_rounds,
            recorded.room_id
        );
        Some(recorded)
    }

    /// Record a deterministic collaboration calibration outcome (`solo_miss` or `solo_ok`) for a
    /// Role Lead who operated solo despite having same-role peers in the main group.
    /// When `solo_miss` crosses the high-signal gate (`rework_rounds >= 2` or `>= 2` unpromoted
    /// misses within 30 days), asynchronously distills a cross-project personal pending Experience
    /// bound to `agent_id` (`scope = "agent"`, `status = "pending"`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_role_lead_calibration_outcome(
        &self,
        room_id: &str,
        lead_agent_id: &str,
        event_kind: &str,
        trigger_source: &str,
        rework_rounds: i32,
        source_msg_id: Option<i64>,
        work_order_id: &str,
        defect_summary: &str,
        huddle_window_since_epoch: f64,
        skip_huddle_window_check: bool,
    ) -> Option<AgentCalibrationEvent> {
        let recorded = self.record_role_lead_calibration_event(
            room_id,
            lead_agent_id,
            event_kind,
            trigger_source,
            rework_rounds,
            source_msg_id,
            work_order_id,
            defect_summary,
            huddle_window_since_epoch,
            skip_huddle_window_check,
        )?;
        if recorded.event_kind == "solo_miss" {
            self.maybe_spawn_agent_calibration_promotion(&recorded.agent_id);
        }
        Some(recorded)
    }

    fn maybe_spawn_agent_calibration_promotion(&self, agent_id: &str) {
        let since = (now_epoch() - CALIBRATION_PROMOTION_WINDOW_SECS).max(0.0);
        let Ok(unpromoted) = self
            .calibration_repo
            .list_unpromoted_misses(agent_id, since, 6)
        else {
            return;
        };
        if !should_promote_calibration_misses(&unpromoted) {
            return;
        }
        {
            let mut active = self
                .promoting_agents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if !active.insert(agent_id.to_string()) {
                return;
            }
        }
        let distiller = self.clone();
        let aid = agent_id.to_string();
        spawn_memory_task(async move {
            distiller.run_agent_calibration_promotion(&aid, unpromoted).await;
            let mut active = distiller
                .promoting_agents
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            active.remove(&aid);
        });
    }

    async fn run_agent_calibration_promotion(
        &self,
        agent_id: &str,
        misses: Vec<AgentCalibrationEvent>,
    ) {
        let Ok(Some(agent)) = self.agent_repo.get(agent_id) else {
            return;
        };
        let Some(latest) = misses.first() else {
            return;
        };
        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);
        let role_text = role_label(&agent.title, locale).to_string();

        let existing_pool = self
            .vault_repo
            .list_dedup_pool_with_agent(&latest.root_workspace_id, Some(agent_id))
            .unwrap_or_default();
        let existing_titles: Vec<String> = existing_pool
            .iter()
            .filter(|m| m.status == "approved" || m.status == "pending")
            .take(20)
            .map(|m| format!("- {}", m.title))
            .collect();
        let existing_block = if existing_titles.is_empty() {
            match locale {
                PromptLocale::ZhCn => "（暂无已有经验）".to_string(),
                PromptLocale::EnUs => "(none yet)".to_string(),
            }
        } else {
            existing_titles.join("\n")
        };

        let miss_lines = misses
            .iter()
            .take(4)
            .map(|m| {
                format!(
                    "- [{} | rework={}] {}",
                    m.trigger_source,
                    m.rework_rounds,
                    take_chars(m.defect_summary.trim(), 220)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let mut lessons: Vec<DistilledLesson> = Vec::new();
        let mut llm_attempted = false;

        if let Ok(Some(room)) = self.room_repo.get(&latest.room_id) {
            let distiller_agent = room
                .admin_agent
                .clone()
                .filter(|a| room.admin_enabled && !a.provider.trim().is_empty())
                .or_else(|| {
                    if !agent.provider.trim().is_empty() {
                        Some(agent.clone())
                    } else {
                        None
                    }
                });
            if let Some(mut readonly_runner) = distiller_agent {
                llm_attempted = true;
                readonly_runner.sandbox_mode = "readonly".to_string();
                let prompt = render_template(
                    PromptId::MemoryDistillAgentCalibration,
                    locale,
                    &[
                        ("agent_name", &agent.name),
                        ("role_label", &role_text),
                        ("existing_titles", &existing_block),
                        ("miss_events", &miss_lines),
                    ],
                );
                let runtime_dir = self.sidecar.runtime_dir().to_path_buf();
                let local_ctx = LocalProviderContext {
                    sidecar: self.sidecar.clone(),
                    runtime_dir: Some(runtime_dir.clone()),
                    ollama_base_url: settings.ollama_base_url.clone(),
                    builtin_default_model: settings.builtin_model_id.clone(),
                    acp_agents: settings.acp_agents.clone(),
                    provider_configs: settings.provider_configs.clone(),
                    json_schema: None,
                    platform_mcp: None,
                    interaction_handler: None,
                    interaction_ctx: None,
                    runtime_pool: None,
                    persistent_slot_key: None,
                };
                let cal_ctrl = TurnControl::standalone(
                    format!("distill_cal_{}", agent_id),
                    room.space_id.clone(),
                );
                let res = run_provider_turn_controlled(
                    &readonly_runner.provider,
                    &readonly_runner,
                    &room,
                    &prompt,
                    "",
                    "",
                    &[],
                    DISTILL_TIMEOUT_SECS,
                    Some(&local_ctx),
                    None,
                    &cal_ctrl,
                )
                .await;
                cleanup_disposable_cli_session(
                    &readonly_runner.provider,
                    &res.session_id,
                    "",
                    &settings,
                    Some(runtime_dir.as_path()),
                );
                if res.error.trim().is_empty() {
                    lessons = parse_distilled_lessons_output(&res.text);
                } else {
                    tracing::warn!(
                        "[calibration:promote] distillation failed for {}: {}",
                        agent_id,
                        res.error
                    );
                    llm_attempted = false;
                }
            }
        }

        if !llm_attempted && lessons.is_empty() {
            if let Some(fallback) = build_rule_based_calibration_lesson(&role_text, &misses, locale)
            {
                lessons.push(fallback);
            }
        }

        let (_, room_name) = self.resolve_room_root_workspace(&latest.room_id);
        let ev = MemoryEvidenceRef {
            room_id: latest.room_id.clone(),
            room_name,
            msg_id: latest.source_msg_id,
            work_order_id: if latest.work_order_id.trim().is_empty() {
                None
            } else {
                Some(latest.work_order_id.clone())
            },
            snippet: take_chars(&latest.defect_summary, 80),
            recorded_at: now_epoch(),
        };
        let miss_ids: Vec<String> = misses.iter().map(|m| m.id.clone()).collect();
        let mut promoted_id = String::new();
        for lesson in lessons.into_iter().take(1) {
            match self.ingest_candidate_for_agent(
                &latest.root_workspace_id,
                Some(agent_id),
                &lesson.title,
                &lesson.content,
                "calibration",
                &lesson.tags,
                &ev,
            ) {
                Ok(
                    ExperienceIngestOutcome::CreatedPending(mem)
                    | ExperienceIngestOutcome::ReinforcedExisting(mem),
                ) => {
                    promoted_id = mem.id;
                }
                Ok(ExperienceIngestOutcome::BlockedByDismissed(id)) => {
                    promoted_id = format!("dismissed:{id}");
                }
                _ => {}
            }
        }
        if !promoted_id.is_empty() {
            let _ = self.calibration_repo.mark_promoted(&miss_ids, &promoted_id);
        } else if llm_attempted {
            // LLM intentionally returned `{"lessons":[]}` (not reusable cross-project).
            let _ = self.calibration_repo.mark_promoted(&miss_ids, "skipped");
        }
    }

    /// Deterministic rule-only calibration promotion path (for synchronous unit tests).
    pub fn promote_agent_calibration_rule_only(
        &self,
        agent_id: &str,
    ) -> Option<ExperienceIngestOutcome> {
        let since = (now_epoch() - CALIBRATION_PROMOTION_WINDOW_SECS).max(0.0);
        let misses = self
            .calibration_repo
            .list_unpromoted_misses(agent_id, since, 6)
            .ok()?;
        if !should_promote_calibration_misses(&misses) {
            return None;
        }
        let agent = self.agent_repo.get(agent_id).ok().flatten()?;
        let latest = misses.first()?;
        let settings = self
            .settings_repo
            .get(&default_workspace_dir())
            .unwrap_or_else(|_| AppSettings::with_defaults(&default_workspace_dir()));
        let locale = PromptLocale::from_code(&settings.locale);
        let role_text = role_label(&agent.title, locale).to_string();
        let lesson = build_rule_based_calibration_lesson(&role_text, &misses, locale)?;
        let (_, room_name) = self.resolve_room_root_workspace(&latest.room_id);
        let ev = MemoryEvidenceRef {
            room_id: latest.room_id.clone(),
            room_name,
            msg_id: latest.source_msg_id,
            work_order_id: if latest.work_order_id.trim().is_empty() {
                None
            } else {
                Some(latest.work_order_id.clone())
            },
            snippet: take_chars(&latest.defect_summary, 80),
            recorded_at: now_epoch(),
        };
        let outcome = self
            .ingest_candidate_for_agent(
                &latest.root_workspace_id,
                Some(agent_id),
                &lesson.title,
                &lesson.content,
                "calibration",
                &lesson.tags,
                &ev,
            )
            .ok()?;
        let miss_ids: Vec<String> = misses.iter().map(|m| m.id.clone()).collect();
            match &outcome {
                ExperienceIngestOutcome::CreatedPending(m)
                | ExperienceIngestOutcome::CreatedApproved(m)
                | ExperienceIngestOutcome::ReinforcedExisting(m) => {
                    let _ = self.calibration_repo.mark_promoted(&miss_ids, &m.id);
                }
            ExperienceIngestOutcome::BlockedByDismissed(id) => {
                let _ = self
                    .calibration_repo
                    .mark_promoted(&miss_ids, &format!("dismissed:{id}"));
            }
            ExperienceIngestOutcome::SkippedTrivial => {}
        }
        Some(outcome)
    }

    fn emit_memory_updates(&self, room_id: &str) {
        self.events.emit(DomainEvent::MemoriesChanged {});
        if !room_id.trim().is_empty() {
            self.events.emit(DomainEvent::RoomMemoryChanged {
                room_id: room_id.to_string(),
            });
        }
    }
}

/// Extract substantive `changes_requested` critique summaries from a WorkOrder's review stages.
pub fn collect_rework_critiques(order: &WorkOrder) -> Vec<String> {
    let mut out = Vec::new();
    for st in &order.stages {
        for rev in &st.reviews {
            if rev.verdict == "changes_requested" {
                let s = rev.summary.trim();
                if !s.is_empty() && !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                }
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "experience_distiller_tests.rs"]
mod tests;
