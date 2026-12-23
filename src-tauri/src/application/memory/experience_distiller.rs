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

use crate::application::memory::{cleanup_disposable_cli_session, spawn_memory_task};
use crate::domain::journal::PiggybackLesson;
use crate::domain::orchestration::prompt_templates::{render_template, PromptId, PromptLocale};
use crate::domain::settings::AppSettings;
use crate::domain::vault::{
    build_rule_based_rework_lesson, evaluate_memory_dedup, parse_distilled_lessons_output,
    DistilledLesson, Memory, MemoryDedupDecision, MemoryEvidenceRef,
};
use crate::domain::work::WorkOrder;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::process_runner::run_provider_turn;
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{
    room_repo::RoomRepo, settings_repo::SettingsRepo, vault_repo::VaultRepo,
    workspace_repo::WorkspaceRepo, Database,
};
use crate::shared::error::AppResult;
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

const DISTILL_TIMEOUT_SECS: u64 = 40;

/// V1 policy: disable background automatic experience distillation (Workbench rework & Stage
/// Report piggyback). Experiences are only captured when explicitly requested by the user
/// (e.g. asking a member in chat via `propose_learning` / `[LEARN]`, or manually adding one).
pub const AUTO_DISTILL_EXPERIENCES_ENABLED: bool = false;

#[derive(Debug, Clone)]
pub enum ExperienceIngestOutcome {
    CreatedPending(Memory),
    ReinforcedExisting(Memory),
    BlockedByDismissed(String),
    SkippedTrivial,
}

#[derive(Clone)]
pub struct ExperienceDistiller {
    vault_repo: VaultRepo,
    room_repo: RoomRepo,
    ws_repo: WorkspaceRepo,
    settings_repo: SettingsRepo,
    sidecar: BuiltinSidecarManager,
    events: Arc<dyn EventBus>,
    distilled_orders: Arc<Mutex<HashSet<String>>>,
}

impl ExperienceDistiller {
    pub fn new(
        db: Database,
        sidecar: BuiltinSidecarManager,
        events: Arc<dyn EventBus>,
    ) -> Self {
        Self {
            vault_repo: VaultRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db),
            sidecar,
            events,
            distilled_orders: Arc::new(Mutex::new(HashSet::new())),
        }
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

    /// Core Layer-2 Mathematical Dedup & Pending Ingestion entrypoint shared by all 3 trigger paths.
    pub fn ingest_candidate(
        &self,
        root_workspace_id: &str,
        title: &str,
        content: &str,
        source_kind: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<ExperienceIngestOutcome> {
        let clean_title = take_chars(title.trim(), 72);
        let clean_content = take_chars(content.trim(), 420);
        if clean_title.chars().count() < 4 || clean_content.chars().count() < 10 {
            return Ok(ExperienceIngestOutcome::SkippedTrivial);
        }

        let pool = self.vault_repo.list_dedup_pool(root_workspace_id)?;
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
                let created = self.vault_repo.create_pending_candidate(
                    root_workspace_id,
                    &clean_title,
                    &clean_content,
                    source_kind,
                    tags,
                    evidence,
                )?;
                tracing::info!(
                    "[memory:distill] created pending experience {} ({}) for root_ws={}",
                    created.id,
                    created.source_kind,
                    created.root_workspace_id
                );
                self.emit_memory_updates(&evidence.room_id);
                Ok(ExperienceIngestOutcome::CreatedPending(created))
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
        if !AUTO_DISTILL_EXPERIENCES_ENABLED {
            return 0;
        }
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
                | ExperienceIngestOutcome::ReinforcedExisting(_),
            ) = self.ingest_candidate(
                root_workspace_id,
                &item.title,
                &item.content,
                "critique",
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
        if !AUTO_DISTILL_EXPERIENCES_ENABLED {
            return;
        }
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
            distiller.run_rework_distillation(order, critique_notes).await;
        });
    }

    async fn run_rework_distillation(&self, order: WorkOrder, critique_notes: Vec<String>) {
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
                        };
                        let mut readonly_admin = admin.clone();
                        readonly_admin.sandbox_mode = "readonly".to_string();

                        let res = run_provider_turn(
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
        for lesson in lessons {
            let _ = self.ingest_candidate(
                &root_ws_id,
                &lesson.title,
                &lesson.content,
                "critique",
                &lesson.tags,
                &ev,
            );
        }
    }

    /// Deterministic rule-only ingestion path (used when no Tokio runtime is active, e.g. unit tests).
    pub fn distill_rework_rule_only(
        &self,
        order: &WorkOrder,
        critique_notes: &[String],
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
        match self.ingest_candidate(
            &root_ws_id,
            &lesson.title,
            &lesson.content,
            "critique",
            &lesson.tags,
            &ev,
        ) {
            Ok(
                ExperienceIngestOutcome::CreatedPending(_)
                | ExperienceIngestOutcome::ReinforcedExisting(_),
            ) => 1,
            _ => 0,
        }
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
mod tests {
    use super::*;
    use crate::domain::work::{
        ApprovalPolicy, IsolationMode, WorkOrderStatus, WorkReview, WorkStage, WorkStageKind,
        WorkStageStatus,
    };
    use crate::infra::sqlite::room_repo::NewRoomRecord;
    use crate::shared::paths::AppPaths;

    #[derive(Default)]
    struct DummyBus {
        events: Mutex<Vec<DomainEvent>>,
    }
    impl EventBus for DummyBus {
        fn emit(&self, event: DomainEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    #[test]
    fn distiller_deduplicates_reinforces_and_respects_dismissed_blacklist_end_to_end() {
        let dir = std::env::temp_dir().join(format!("one-distill-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_data_dir(dir.clone());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let bus = Arc::new(DummyBus::default());
        let sidecar = BuiltinSidecarManager::new(paths);
        let distiller = ExperienceDistiller::new(db.clone(), sidecar, bus);
        let vault_repo = VaultRepo::new(db);

        let ev1 = MemoryEvidenceRef {
            room_id: "rm_a".to_string(),
            room_name: "研发群".to_string(),
            msg_id: Some(10),
            work_order_id: None,
            snippet: "首次踩坑".to_string(),
            recorded_at: 100.0,
        };
        let out1 = distiller
            .ingest_candidate(
                "ws_proj",
                "SQLite FTS5 trigram 查询禁止表别名",
                "在 SQLite FTS5 trigram 虚拟表上执行 MATCH 与 bm25 查询时不能加表别名，否则会报语法或列解析错误。",
                "critique",
                &["sqlite".to_string()],
                &ev1,
            )
            .unwrap();
        let created = match out1 {
            ExperienceIngestOutcome::CreatedPending(m) => m,
            other => panic!("expected CreatedPending, got {other:?}"),
        };
        assert_eq!(created.status, "pending");
        assert_eq!(created.evidence_count, 1);

        // Paraphrased repeat from another turn reinforces `evidence_count` instead of creating a duplicate
        let ev2 = MemoryEvidenceRef {
            room_id: "rm_a".to_string(),
            room_name: "研发群".to_string(),
            msg_id: Some(25),
            work_order_id: None,
            snippet: "二次印证".to_string(),
            recorded_at: 200.0,
        };
        let out2 = distiller
            .ingest_candidate(
                "ws_proj",
                "FTS5 trigram 虚拟表禁止使用表别名",
                "执行 SQLite FTS5 trigram 虚拟表 MATCH 和 bm25 查询时不要使用表别名。",
                "agent_proposal",
                &[],
                &ev2,
            )
            .unwrap();
        match out2 {
            ExperienceIngestOutcome::ReinforcedExisting(m) => {
                assert_eq!(m.id, created.id);
                assert_eq!(m.evidence_count, 2);
            }
            other => panic!("expected ReinforcedExisting, got {other:?}"),
        }

        // User dismisses it -> subsequent similar proposals are silently blocked forever
        vault_repo.review_memory(&created.id, "dismiss", None).unwrap();
        let out3 = distiller
            .ingest_candidate(
                "ws_proj",
                "SQLite FTS5 trigram 查询不能起表别名",
                "SQLite FTS5 trigram 虚拟表执行 MATCH 与 bm25 时禁止加表别名。",
                "critique",
                &[],
                &ev2,
            )
            .unwrap();
        assert!(matches!(out3, ExperienceIngestOutcome::BlockedByDismissed(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rework_distillation_triggers_only_when_changes_requested_reviews_exist() {
        let dir = std::env::temp_dir().join(format!("one-rework-distill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_data_dir(dir.clone());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let bus = Arc::new(DummyBus::default());
        let sidecar = BuiltinSidecarManager::new(paths);

        let room = RoomRepo::new(db.clone())
            .create(&NewRoomRecord {
                name: "工程群".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();

        let make_order = |id: &str, verdict: &str| WorkOrder {
            id: id.to_string(),
            title: "实现异步流式代理".to_string(),
            brief: String::new(),
            root_workspace_id: "ws_default".to_string(),
            source_room_id: room.id.clone(),
            source_msg_id: Some(12),
            card_msg_id: None,
            source_doc_ids: vec![],
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::default(),
            status: WorkOrderStatus::Delivered,
            current_stage_index: 1,
            max_rework_rounds: 3,
            rework_count: if verdict == "changes_requested" { 1 } else { 0 },
            delivery_summary: "已修复并通过".to_string(),
            parent_agent_id: String::new(),
            next_role: String::new(),
            parent_summary: String::new(),
            target_order_id: String::new(),
            stages: vec![WorkStage {
                id: "st_rev".to_string(),
                order_id: id.to_string(),
                stage_index: 1,
                title: "审查".to_string(),
                role_key: "review".to_string(),
                stage_kind: WorkStageKind::Review,
                status: WorkStageStatus::Completed,
                join_summary: String::new(),
                units: vec![],
                reviews: vec![WorkReview {
                    id: 1,
                    stage_id: "st_rev".to_string(),
                    order_id: id.to_string(),
                    reviewer_agent_id: "rev".to_string(),
                    reviewer_name: "审查官".to_string(),
                    verdict: verdict.to_string(),
                    summary: "SSE 转发未清理 hop-by-hop 响应头导致下游连接复用异常，需剥离 Connection 与 Transfer-Encoding。".to_string(),
                    target_unit_ids: vec![],
                    created_at: 100.0,
                }],
                created_at: 100.0,
                updated_at: 100.0,
            }],
            created_at: 100.0,
            updated_at: 100.0,
        };

        let clean_order = make_order("wo_clean", "approved");
        assert!(collect_rework_critiques(&clean_order).is_empty());

        let reworked_order = make_order("wo_rework", "changes_requested");
        let critiques = collect_rework_critiques(&reworked_order);
        assert_eq!(critiques.len(), 1);

        let distiller = ExperienceDistiller::new(db.clone(), sidecar, bus);
        assert_eq!(distiller.distill_rework_rule_only(&reworked_order, &critiques), 1);

        let list = VaultRepo::new(db.clone()).list_memories(None, None, false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, "pending");
        assert_eq!(list[0].source_kind, "critique");
        assert_eq!(list[0].root_workspace_id, "ws_default");
        assert!(
            VaultRepo::new(db)
                .has_evidence_for_work_order("wo_rework")
                .unwrap(),
            "DB idempotency guard must detect previously distilled work order after restart"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_disables_automatic_experience_distillation_while_keeping_user_triggered_proposals() {
        let dir = std::env::temp_dir().join(format!("one-v1-manual-exp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = AppPaths::from_data_dir(dir.clone());
        paths.ensure_dirs().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        let bus = Arc::new(DummyBus::default());
        let sidecar = BuiltinSidecarManager::new(paths);
        let distiller = ExperienceDistiller::new(db.clone(), sidecar, bus);

        assert!(!AUTO_DISTILL_EXPERIENCES_ENABLED);
        let piggyback = vec![PiggybackLesson {
            title: "自动阶段报告不应入队".to_string(),
            content: "第一版关闭阶段报告自动顺带提炼经验。".to_string(),
        }];
        assert_eq!(
            distiller.ingest_piggyback_lessons("r1", "测试群", "ws_default", 10, &piggyback),
            0
        );
        assert!(VaultRepo::new(db.clone())
            .list_memories(None, None, false)
            .unwrap()
            .is_empty());

        // User explicitly asks an agent in chat -> `propose_learning` / `[LEARN]` still lands in pending review.
        let proposals = vec![(
            "对账公式必须覆盖所有分流出口".to_string(),
            "接收总数必须等于唯一有效数 + 重复数 + 无效隔离数，避免容错被误判为漏拉。".to_string(),
        )];
        assert_eq!(
            distiller.ingest_agent_proposals("r1", "测试群", "ws_default", 11, &proposals),
            1
        );
        let list = VaultRepo::new(db).list_memories(None, None, false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, "pending");
        assert_eq!(list[0].source_kind, "agent_proposal");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
