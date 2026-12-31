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
        space_id: String::new(),
        title: "实现异步流式代理".to_string(),
        brief: String::new(),
        root_workspace_id: "ws_default".to_string(),
        source_room_id: room.id.clone(),
        source_msg_id: Some(12),
        card_msg_id: None,
        source_doc_ids: vec![],
        isolation_mode: IsolationMode::Sandbox,
        approval_policy: ApprovalPolicy::default(),
        effect_level: crate::domain::work::EffectLevel::Mutating,
        status: WorkOrderStatus::Delivered,
        current_stage_index: 1,
        max_rework_rounds: 3,
        rework_count: if verdict == "changes_requested" { 1 } else { 0 },
        delivery_summary: "已修复并通过".to_string(),
        parent_agent_id: String::new(),
        next_role: String::new(),
        parent_summary: String::new(),
        target_order_id: String::new(),
        parent_order_id: String::new(),
        depends_on_order_ids: Vec::new(),
        execution_mode: String::new(),
        raw_input: String::new(),
        task_meta: serde_json::Map::new(),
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
        VaultRepo::new(db.clone())
            .has_evidence_for_work_order("wo_rework")
            .unwrap(),
        "DB idempotency guard must detect previously distilled work order after restart"
    );

    // Policy-aware rework distillation honors `off` (0) -> `review` (pending) -> `auto_save` (approved)
    let settings_repo = SettingsRepo::new(db.clone());
    let order_off = make_order("wo_rework_off", "changes_requested");
    assert_eq!(
        distiller.auto_distill_rework_rule_only(
            &order_off,
            &["关闭模式下返工不应生成任何自动提炼经验记录，必须跳过。".to_string()],
        ),
        0
    );

    settings_repo
        .update(
            &crate::domain::settings::UpdateSettingsInput {
                auto_distill_experience_mode: Some("auto_save".to_string()),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    let mut order_auto = make_order("wo_rework_auto", "changes_requested");
    order_auto.title = "优化图片压缩管线".to_string();
    assert_eq!(
        distiller.auto_distill_rework_rule_only(
            &order_auto,
            &["WebP 透明通道编码前必须做颜色边界预乘，防止半透明边缘出现黑边。".to_string()],
        ),
        1
    );
    let after_auto = VaultRepo::new(db).list_memories(None, None, false).unwrap();
    let auto_item = after_auto
        .iter()
        .find(|m| m.title.contains("优化图片压缩管线"))
        .expect("auto_save rework lesson persisted");
    assert_eq!(auto_item.status, "approved");
    assert!(auto_item.enabled);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_distill_experience_mode_respects_off_review_and_auto_save_settings() {
    use crate::domain::settings::UpdateSettingsInput;

    let dir = std::env::temp_dir().join(format!("one-v1-manual-exp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.clone());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let bus = Arc::new(DummyBus::default());
    let sidecar = BuiltinSidecarManager::new(paths);
    let distiller = ExperienceDistiller::new(db.clone(), sidecar, bus);
    let settings_repo = SettingsRepo::new(db.clone());
    let vault_repo = VaultRepo::new(db.clone());

    // 1. Default mode is `"off"`: background piggyback lessons are skipped,
    //    while explicit user-triggered proposals (`propose_learning`) still land in pending review.
    assert_eq!(distiller.auto_distill_mode(), "off");
    let piggyback = vec![PiggybackLesson {
        title: "自动阶段报告默认不入队".to_string(),
        content: "当自动提炼开关处于关闭状态时不应自动入库。".to_string(),
    }];
    assert_eq!(
        distiller.ingest_piggyback_lessons("r1", "测试群", "ws_default", 10, &piggyback),
        0
    );
    assert!(vault_repo.list_memories(None, None, false).unwrap().is_empty());

    let proposals = vec![(
        "对账公式必须覆盖所有分流出口".to_string(),
        "接收总数必须等于唯一有效数 + 重复数 + 无效隔离数，避免容错被误判为漏拉。".to_string(),
    )];
    assert_eq!(
        distiller.ingest_agent_proposals("r1", "测试群", "ws_default", 11, &proposals),
        1
    );
    let list = vault_repo.list_memories(None, None, false).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, "pending");
    assert_eq!(list[0].source_kind, "agent_proposal");

    // 2. Switch mode to `"review"`: automatic piggyback distillation creates `pending` memories for confirmation.
    settings_repo
        .update(
            &UpdateSettingsInput {
                auto_distill_experience_mode: Some("review".to_string()),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    assert_eq!(distiller.auto_distill_mode(), "review");
    let review_lessons = vec![PiggybackLesson {
        title: "异步队列回调必须带取消令牌".to_string(),
        content: "后台异步任务在取消后禁止继续写回旧状态，避免竞态污染。".to_string(),
    }];
    assert_eq!(
        distiller.ingest_piggyback_lessons("r1", "测试群", "ws_default", 12, &review_lessons),
        1
    );
    let list_review = vault_repo.list_memories(None, None, false).unwrap();
    let review_mem = list_review
        .iter()
        .find(|m| m.title == "异步队列回调必须带取消令牌")
        .expect("review lesson created");
    assert_eq!(review_mem.status, "pending");

    // 3. Switch mode to `"auto_save"`: automatic distillation saves directly as `approved` & active.
    settings_repo
        .update(
            &UpdateSettingsInput {
                auto_distill_experience_mode: Some("auto_save".to_string()),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    assert_eq!(distiller.auto_distill_mode(), "auto_save");
    let auto_lessons = vec![PiggybackLesson {
        title: "流式解析前先做 UTF-8 边界缓冲".to_string(),
        content: "按字节分片读取 stdout 时必须保留跨片不完整多字节字符，防止中文截断乱码。".to_string(),
    }];
    assert_eq!(
        distiller.ingest_piggyback_lessons("r1", "测试群", "ws_default", 13, &auto_lessons),
        1
    );
    let list_auto = vault_repo.list_memories(None, None, false).unwrap();
    let auto_mem = list_auto
        .iter()
        .find(|m| m.title == "流式解析前先做 UTF-8 边界缓冲")
        .expect("auto_save lesson created");
    assert_eq!(auto_mem.status, "approved");
    assert!(auto_mem.enabled);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_calibration_tracks_solo_misses_decays_on_approvals_and_promotes_to_personal_experience() {
    use crate::application::memory::calibration_feedback::build_active_calibration_prompt;
    use crate::domain::agent::CreateAgentInput;

    let dir = std::env::temp_dir().join(format!("one-cal-loop-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = AppPaths::from_data_dir(dir.clone());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let bus = Arc::new(DummyBus::default());
    let sidecar = BuiltinSidecarManager::new(paths);
    let distiller = ExperienceDistiller::new(db.clone(), sidecar, bus);
    let agent_repo = AgentRepo::new(db.clone());
    let room_repo = RoomRepo::new(db.clone());
    let vault_repo = VaultRepo::new(db.clone());

    let mk_ag = |name: &str, role: &str| {
        agent_repo
            .create(&CreateAgentInput {
                name: name.into(),
                provider: "claude".into(),
                title: role.into(),
                personality: String::new(),
                avatar_emoji: "🛠️".into(),
                avatar_color: "#f59e0b".into(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "safe".into(),
                enabled_skills: vec![],
                node_id: String::new(),
                max_parallel_tasks: None,
            })
            .unwrap()
    };
    let lead = mk_ag("开发专家", "execution");
    let peer = mk_ag("开发老王", "execution");
    let solo_plan = mk_ag("方案专家", "planning");

    let room = room_repo
        .create(&NewRoomRecord {
            name: "核心群".into(),
            kind: "group".into(),
            workspace_id: "ws_proj_1".into(),
            member_ids: vec![lead.id.clone(), peer.id.clone(), solo_plan.id.clone()],
            ..Default::default()
        })
        .unwrap();
    room_repo.ensure_role_leads(&room.id).unwrap();

    // 1. A Role Lead with NO same-role peers (`solo_plan`) is never blamed.
    assert!(distiller
        .record_role_lead_calibration_event(
            &room.id,
            &solo_plan.id,
            "solo_miss",
            "chat_block",
            1,
            Some(10),
            "",
            "缺少边界",
            0.0,
            false,
        )
        .is_none());

    // 2. First solo miss (rework=1) records calibration event + enables gentle prompt,
    //    but does NOT prematurely promote to Experience Vault yet.
    let ev1 = distiller
        .record_role_lead_calibration_event(
            &room.id,
            &lead.id,
            "solo_miss",
            "chat_block",
            1,
            Some(20),
            "",
            "未考虑跨平台并发隔离与许可边界",
            0.0,
            false,
        )
        .expect("first solo_miss recorded");
    assert_eq!(ev1.agent_id, lead.id);
    let prompt1 = build_active_calibration_prompt(&db, &lead.id, PromptLocale::ZhCn)
        .expect("gentle reminder active");
    assert!(prompt1.contains("个人协作校准"));
    assert!(prompt1.contains("跨平台并发隔离"));
    assert!(distiller.promote_agent_calibration_rule_only(&lead.id).is_none());

    // 3. Second recurring solo miss crosses promotion gate -> creates pending `scope = "agent"` memory!
    let _ev2 = distiller
        .record_role_lead_calibration_event(
            &room.id,
            &lead.id,
            "solo_miss",
            "peer_review_catch",
            1,
            Some(25),
            "",
            "接口契约遗漏 timeout 与 workdir 参数预留",
            0.0,
            true,
        )
        .expect("second solo_miss recorded");
    let promoted = distiller
        .promote_agent_calibration_rule_only(&lead.id)
        .expect("second miss crosses promotion gate");
    let ExperienceIngestOutcome::CreatedPending(pending_mem) = promoted else {
        panic!("expected CreatedPending, got {promoted:?}");
    };
    assert_eq!(pending_mem.scope, "agent");
    assert_eq!(pending_mem.agent_id.as_deref(), Some(lead.id.as_str()));
    assert_eq!(pending_mem.source_kind, "calibration");
    assert_eq!(pending_mem.status, "pending");

    // Pending personal experience is NOT injected until user approves!
    assert!(vault_repo
        .list_applicable_memories(&lead.id, "ws_proj_other")
        .unwrap()
        .is_empty());

    // 4. User approves via `"approve_agent"` -> follows `lead` across ANY project, never leaking to `peer`!
    let approved = vault_repo
        .review_memory(&pending_mem.id, "approve_agent", None)
        .unwrap()
        .unwrap();
    assert_eq!(approved.status, "approved");
    assert_eq!(approved.scope, "agent");
    assert_eq!(approved.agent_id.as_deref(), Some(lead.id.as_str()));

    // Cross-agent dedup isolation: `lead`'s personal rule in `ws_proj_1` must NOT block or
    // absorb an identical personal candidate for `peer` in the same project!
    let peer_outcome = distiller
        .ingest_candidate_for_agent(
            "ws_proj_1",
            Some(&peer.id),
            &approved.title,
            &approved.content,
            "calibration",
            &[],
            &MemoryEvidenceRef {
                room_id: room.id.clone(),
                room_name: room.name.clone(),
                msg_id: Some(99),
                work_order_id: None,
                snippet: "peer test".into(),
                recorded_at: now_epoch(),
            },
        )
        .unwrap();
    assert!(
        matches!(peer_outcome, ExperienceIngestOutcome::CreatedPending(ref m) if m.agent_id.as_deref() == Some(peer.id.as_str())),
        "Agent A's personal memory must never cross-contaminate Agent B's dedup pool"
    );

    let lead_in_other_proj = vault_repo
        .list_applicable_memories(&lead.id, "ws_proj_brand_new")
        .unwrap();
    assert_eq!(lead_in_other_proj.len(), 1);
    assert_eq!(lead_in_other_proj[0].id, approved.id);
    assert!(vault_repo
        .list_applicable_memories(&peer.id, "ws_proj_brand_new")
        .unwrap()
        .is_empty());

    // 5. Two consecutive clean solo approvals decay & clear the short-term gentle reminder!
    let _ok1 = distiller.record_role_lead_calibration_event(
        &room.id,
        &lead.id,
        "solo_ok",
        "chat_approved",
        0,
        Some(30),
        "",
        "",
        0.0,
        false,
    );
    assert!(build_active_calibration_prompt(&db, &lead.id, PromptLocale::ZhCn).is_some());
    let _ok2 = distiller.record_role_lead_calibration_event(
        &room.id,
        &lead.id,
        "solo_ok",
        "chat_approved",
        0,
        Some(31),
        "",
        "",
        0.0,
        false,
    );
    assert!(build_active_calibration_prompt(&db, &lead.id, PromptLocale::ZhCn).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}
