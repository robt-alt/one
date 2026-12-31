use super::*;
use crate::domain::activity::{ExecutionStep, StepKind, StepStatus};
use crate::domain::work::{ApprovalPolicy, IsolationMode};
use tempfile::tempdir;

struct NoopBus;
impl EventBus for NoopBus {
    fn emit(&self, _event: DomainEvent) {}
}

#[test]
fn stop_order_preserves_completed_units_and_early_session_id() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let svc = WorkService::new(paths, db.clone(), events, sidecar);

    let order = svc
        .work_repo
        .create_order(&NewWorkOrderRecord {
            space_id: String::new(),
            title: "Parallel audit".to_string(),
            brief: "Inspect latency".to_string(),
            root_workspace_id: String::new(),
            source_room_id: String::new(),
            source_msg_id: None,
            source_doc_ids: Vec::new(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::ReadOnly,
            status: WorkOrderStatus::Running,
            max_rework_rounds: 2,
            parent_agent_id: String::new(),
            next_role: String::new(),
            target_order_id: String::new(),
            parent_order_id: String::new(),
            depends_on_order_ids: Vec::new(),
            execution_mode: String::new(),
            raw_input: String::new(),
            task_meta: serde_json::Map::new(),
            stages: vec![NewWorkStageRecord {
                title: "Stage 1".to_string(),
                role_key: "review".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![
                    NewWorkUnitRecord {
                        title: "Unit Done".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "knowledge_doc".to_string(),
                        agent_id: "ag_1".to_string(),
                    },
                    NewWorkUnitRecord {
                        title: "Unit Running".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "knowledge_doc".to_string(),
                        agent_id: "ag_1".to_string(),
                    },
                ],
            }],
        })
        .unwrap();

    let stage = &order.stages[0];
    let done_unit = &stage.units[0];
    let run_unit = &stage.units[1];

    svc.work_repo
        .update_stage_state(&stage.id, &WorkStageStatus::Running, None)
        .unwrap();
    svc.work_repo
        .update_unit_state(
            &done_unit.id,
            &WorkUnitStatus::Completed,
            Some(1),
            Some(0),
            Some("sid_done_1"),
            Some("Completed report"),
            Some(""),
        )
        .unwrap();
    svc.work_repo
        .update_unit_state(
            &run_unit.id,
            &WorkUnitStatus::Running,
            Some(0),
            Some(0),
            None,
            None,
            Some(""),
        )
        .unwrap();
    // Simulate mid-stream Turn-1 session ID discovery before stop_order fires.
    svc.work_repo
        .set_unit_provider_session_id(&run_unit.id, "sid_live_turn1")
        .unwrap();
    svc.work_repo
        .update_unit_activity_steps(
            &run_unit.id,
            &[ExecutionStep {
                id: "r1:tool_1".to_string(),
                kind: StepKind::Search,
                status: StepStatus::Running,
                title: "Reading repo".to_string(),
                file_path: String::new(),
                line_range: String::new(),
                added_lines: None,
                removed_lines: None,
                exit_code: None,
                command: String::new(),
                detail: String::new(),
                started_at_ms: 1000,
                finished_at_ms: None,
            }],
        )
        .unwrap();

    let stopped = svc.stop_order(&order.id).unwrap();
    assert_eq!(stopped.status, WorkOrderStatus::Paused);
    assert_eq!(stopped.stages[0].status, WorkStageStatus::Pending);

    let u0 = &stopped.stages[0].units[0];
    let u1 = &stopped.stages[0].units[1];
    assert_eq!(u0.status, WorkUnitStatus::Completed);
    assert_eq!(u0.summary, "Completed report");
    assert_eq!(u0.provider_session_id, "sid_done_1");

    assert_eq!(u1.status, WorkUnitStatus::Pending);
    assert_eq!(u1.provider_session_id, "sid_live_turn1");
    assert_eq!(u1.activity_steps[0].status, StepStatus::Error);
    assert!(u1.activity_steps[0].finished_at_ms.is_some());

    // Stopping an already-paused order is idempotent.
    let stopped_again = svc.stop_order(&order.id).unwrap();
    assert_eq!(stopped_again.status, WorkOrderStatus::Paused);
}

#[test]
fn blocked_upstream_pause_rewinds_to_produce_without_burning_rework_budget() {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let svc = WorkService::new(paths, db.clone(), events, sidecar);

    let order = svc
        .work_repo
        .create_order(&NewWorkOrderRecord {
            space_id: String::new(),
            title: "Prototype drawing".to_string(),
            brief: "Render UI via local service".to_string(),
            root_workspace_id: String::new(),
            source_room_id: String::new(),
            source_msg_id: None,
            source_doc_ids: Vec::new(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::Mutating,
            status: WorkOrderStatus::Paused,
            max_rework_rounds: 2,
            parent_agent_id: "ag_creative".to_string(),
            next_role: "review".to_string(),
            target_order_id: String::new(),
            parent_order_id: String::new(),
            depends_on_order_ids: Vec::new(),
            execution_mode: String::new(),
            raw_input: String::new(),
            task_meta: serde_json::Map::new(),
            stages: vec![
                NewWorkStageRecord {
                    title: "Produce".to_string(),
                    role_key: "creative".to_string(),
                    stage_kind: WorkStageKind::Produce,
                    units: vec![NewWorkUnitRecord {
                        title: "Prototype".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "git_worktree".to_string(),
                        agent_id: "ag_creative".to_string(),
                    }],
                },
                NewWorkStageRecord {
                    title: "Review".to_string(),
                    role_key: "review".to_string(),
                    stage_kind: WorkStageKind::Review,
                    units: vec![NewWorkUnitRecord {
                        title: "Reviewer".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "knowledge_doc".to_string(),
                        agent_id: "ag_review".to_string(),
                    }],
                },
            ],
        })
        .unwrap();

    let review_stage = &order.stages[1];
    svc.work_repo
        .update_order_state(&order.id, &WorkOrderStatus::Paused, 1, 0, None)
        .unwrap();
    svc.work_repo
        .update_stage_state(&review_stage.id, &WorkStageStatus::AwaitingGate, None)
        .unwrap();
    svc.work_repo
        .record_review(
            &review_stage.id,
            &order.id,
            "ag_review",
            "Reviewer",
            "blocked_upstream",
            "Local service port unreachable; downstream unit clean",
            &[],
        )
        .unwrap();

    let paused = svc.get_order(&order.id).unwrap();
    assert!(paused.is_paused_by_upstream_blocker());

    let rt = tokio::runtime::Runtime::new().unwrap();
    // 1. `request_rework` on an upstream-blocked paused order resumes stage 0 with rework_count == 0.
    let reworked = rt.block_on(async {
        let o = svc
            .request_rework(
                &order.id,
                &ReworkWorkOrderInput {
                    feedback: "Upstream service is now live".to_string(),
                    target_unit_ids: vec![],
                },
            )
            .unwrap();
        let _ = svc.stop_order(&o.id);
        o
    });
    assert_eq!(reworked.current_stage_index, 0);
    assert_eq!(reworked.rework_count, 0);

    // Re-park at stage 1 as paused-by-upstream-blocker and verify `approve_or_resume` rewinds to stage 0 too.
    svc.work_repo
        .update_order_state(&order.id, &WorkOrderStatus::Paused, 1, 0, None)
        .unwrap();
    let resumed = rt.block_on(async {
        let o = svc.approve_or_resume(&order.id).unwrap();
        let _ = svc.stop_order(&o.id);
        o
    });
    assert_eq!(resumed.current_stage_index, 0);
    assert_eq!(resumed.rework_count, 0);
    assert_eq!(resumed.stages[0].status, WorkStageStatus::Pending);
    assert_eq!(resumed.stages[1].status, WorkStageStatus::Pending);
}

#[test]
fn detach_reapable_order_sessions_clears_unit_sids_and_protects_room_and_sibling_sessions() {
    use crate::domain::agent::CreateAgentInput;
    use crate::infra::sqlite::room_repo::{NewRoomRecord, SessionPatch};

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let svc = WorkService::new(paths, db.clone(), events, sidecar);

    let ag = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "Designer".to_string(),
            provider: "agy".to_string(),
            title: String::new(),
            personality: String::new(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let room = svc
        .room_repo
        .create(&NewRoomRecord {
            name: "Main Room".to_string(),
            kind: "group".to_string(),
            workspace_id: "ws_default".to_string(),
            ..Default::default()
        })
        .unwrap();
    svc.room_repo.add_member(&room.id, &ag.id).unwrap();
    svc.room_repo
        .update_session(
            &room.id,
            &ag.id,
            &SessionPatch {
                provider_session_id: Some("sess_room_live_1111".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

    // Order A: contains 1 ephemeral forked work session, 1 accidental room-session echo, and 1 sibling-shared session.
    let order_a = svc
        .work_repo
        .create_order(&NewWorkOrderRecord {
            space_id: String::new(),
            title: "Order A".to_string(),
            brief: "Draw boards".to_string(),
            root_workspace_id: String::new(),
            source_room_id: room.id.clone(),
            source_msg_id: None,
            source_doc_ids: Vec::new(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::Action,
            status: WorkOrderStatus::Delivered,
            max_rework_rounds: 2,
            parent_agent_id: ag.id.clone(),
            next_role: String::new(),
            target_order_id: String::new(),
            parent_order_id: String::new(),
            depends_on_order_ids: Vec::new(),
            execution_mode: String::new(),
            raw_input: String::new(),
            task_meta: serde_json::Map::new(),
            stages: vec![NewWorkStageRecord {
                title: "Design".to_string(),
                role_key: "design".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![
                    NewWorkUnitRecord {
                        title: "Ephemeral unit".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "direct_action".to_string(),
                        agent_id: ag.id.clone(),
                    },
                    NewWorkUnitRecord {
                        title: "Room-echo unit".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "direct_action".to_string(),
                        agent_id: ag.id.clone(),
                    },
                    NewWorkUnitRecord {
                        title: "Sibling-shared unit".to_string(),
                        brief_override: String::new(),
                        workspace_id: String::new(),
                        target_cwd: String::new(),
                        driver_id: "direct_action".to_string(),
                        agent_id: ag.id.clone(),
                    },
                ],
            }],
        })
        .unwrap();

    // Order B (still running): holds `sess_sibling_active_3333`.
    let order_b = svc
        .work_repo
        .create_order(&NewWorkOrderRecord {
            space_id: String::new(),
            title: "Order B".to_string(),
            brief: "Active sibling".to_string(),
            root_workspace_id: String::new(),
            source_room_id: room.id.clone(),
            source_msg_id: None,
            source_doc_ids: Vec::new(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::Action,
            status: WorkOrderStatus::Running,
            max_rework_rounds: 2,
            parent_agent_id: ag.id.clone(),
            next_role: String::new(),
            target_order_id: String::new(),
            parent_order_id: String::new(),
            depends_on_order_ids: Vec::new(),
            execution_mode: String::new(),
            raw_input: String::new(),
            task_meta: serde_json::Map::new(),
            stages: vec![NewWorkStageRecord {
                title: "Design".to_string(),
                role_key: "design".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![NewWorkUnitRecord {
                    title: "Active sibling unit".to_string(),
                    brief_override: String::new(),
                    workspace_id: String::new(),
                    target_cwd: String::new(),
                    driver_id: "direct_action".to_string(),
                    agent_id: ag.id.clone(),
                }],
            }],
        })
        .unwrap();

    svc.work_repo
        .set_unit_provider_session_id(&order_a.stages[0].units[0].id, "sess_work_ephemeral_2222")
        .unwrap();
    svc.work_repo
        .set_unit_provider_session_id(&order_a.stages[0].units[1].id, "sess_room_live_1111")
        .unwrap();
    svc.work_repo
        .set_unit_provider_session_id(&order_a.stages[0].units[2].id, "sess_sibling_active_3333")
        .unwrap();
    svc.work_repo
        .set_unit_provider_session_id(&order_b.stages[0].units[0].id, "sess_sibling_active_3333")
        .unwrap();

    let hydrated_a = svc.get_order(&order_a.id).unwrap();
    let (targets, protected) = svc.detach_reapable_order_sessions(&hydrated_a);

    // Only the truly ephemeral session is eligible for external deletion!
    assert_eq!(
        targets,
        vec![("agy".to_string(), "sess_work_ephemeral_2222".to_string())]
    );
    assert!(protected.contains("sess_room_live_1111"));
    assert!(protected.contains("sess_sibling_active_3333"));

    // All Order A unit session pointers are cleared in SQLite while Order B & room remain untouched.
    let after_a = svc.get_order(&order_a.id).unwrap();
    for u in &after_a.stages[0].units {
        assert!(u.provider_session_id.is_empty());
    }
    let after_b = svc.get_order(&order_b.id).unwrap();
    assert_eq!(
        after_b.stages[0].units[0].provider_session_id,
        "sess_sibling_active_3333"
    );
    let room_sess = svc.room_repo.get_session(&room.id, &ag.id).unwrap();
    assert_eq!(room_sess.provider_session_id, "sess_room_live_1111");
}

fn make_test_work_service() -> (tempfile::TempDir, Database, WorkService) {
    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let svc = WorkService::new(paths, db.clone(), events, sidecar);
    (dir, db, svc)
}

#[test]
fn ephemeral_agent_stays_hidden_from_global_roster_until_promoted() {
    use crate::domain::agent::CreateAgentInput;
    let (_tmp, db, svc) = make_test_work_service();
    let agent_repo = crate::infra::sqlite::agent_repo::AgentRepo::new(db.clone());
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let agent_svc = crate::application::agent_service::AgentService::new(db, events);

    // Create a permanent developer agent first.
    let perm = agent_svc
        .create(&CreateAgentInput {
            name: "商品开发".to_string(),
            provider: "agy".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "负责核心模块".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    assert_eq!(agent_repo.list().unwrap().len(), 1);
    assert_eq!(agent_repo.count().unwrap(), 1);

    // Spawn an ephemeral agent for a task with the same base name -> auto-deduplicates cleanly!
    let eph = agent_repo
        .create_ephemeral(
            "wo_phase1_test",
            &CreateAgentInput {
                name: "商品开发".to_string(),
                provider: "agy".to_string(),
                title: "execution".to_string(),
                personality: String::new(),
                avatar_emoji: "⚡".to_string(),
                avatar_color: "#6d28d9".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: "专职负责商品与 SKU 服务".to_string(),
                default_cwd: String::new(),
                sandbox_mode: "safe".to_string(),
                enabled_skills: vec![],
                node_id: String::new(),
                max_parallel_tasks: None,
            },
        )
        .unwrap();
    assert_eq!(eph.ephemeral_order_id, "wo_phase1_test");
    assert_ne!(eph.name, perm.name);
    assert!(eph.name.starts_with("商品开发"));

    // Permanent list & count remain unpolluted; order-scoped query returns the ephemeral agent.
    assert_eq!(agent_repo.list().unwrap().len(), 1);
    assert_eq!(agent_repo.count().unwrap(), 1);
    let scoped = agent_svc.list_ephemeral_by_order("wo_phase1_test").unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].id, eph.id);

    // Promote to permanent -> keeps same ID, clears ephemeral_order_id, enters permanent roster.
    let promoted = agent_svc
        .promote_ephemeral(&eph.id, Some("SKU 专职开发"))
        .unwrap();
    assert_eq!(promoted.id, eph.id);
    assert_eq!(promoted.name, "SKU 专职开发");
    assert!(promoted.ephemeral_order_id.is_empty());
    assert_eq!(agent_repo.list().unwrap().len(), 2);
    assert_eq!(agent_repo.count().unwrap(), 2);
    assert!(agent_svc
        .list_ephemeral_by_order("wo_phase1_test")
        .unwrap()
        .is_empty());
    let _ = svc;
}

#[test]
fn work_order_human_member_allows_empty_stages_and_persists_task_meta() {
    let (_tmp, _db, svc) = make_test_work_service();
    let mut init_meta = serde_json::Map::new();
    init_meta.insert("humanOwnerMemberId".to_string(), serde_json::json!("hm_alice"));
    init_meta.insert("humanOwnerName".to_string(), serde_json::json!("Alice"));
    init_meta.insert("urgencyLevel".to_string(), serde_json::json!("urgent"));

    let created = svc
        .create_order(&crate::domain::work::CreateWorkOrderInput {
            title: "请 Alice 核对支付费率".to_string(),
            brief: "确认渠道费率表".to_string(),
            execution_mode: "human_member".to_string(),
            raw_input: "请 Alice 核对下支付费率表，今天确认".to_string(),
            parent_order_id: "wo_parent_1".to_string(),
            depends_on_order_ids: vec!["wo_dep_1".to_string()],
            task_meta: init_meta,
            stages: vec![],
            ..Default::default()
        })
        .unwrap();

    assert_eq!(created.status, WorkOrderStatus::PendingApproval);
    assert!(created.stages.is_empty());
    assert_eq!(created.execution_mode, "human_member");
    assert_eq!(created.parent_order_id, "wo_parent_1");
    assert_eq!(created.depends_on_order_ids, vec!["wo_dep_1".to_string()]);
    assert_eq!(created.raw_input, "请 Alice 核对下支付费率表，今天确认");
    assert_eq!(
        created.task_meta.get("humanOwnerName").and_then(|v| v.as_str()),
        Some("Alice")
    );

    // Approving a human-only order with no AI stages returns a clean validation error.
    assert!(svc.approve_or_resume(&created.id).is_err());

    // Partial meta patch shallow-merges new keys, preserves untouched keys, and removes null keys.
    let mut patch_map = serde_json::Map::new();
    patch_map.insert("promisedTimeLabel".to_string(), serde_json::json!("今天 18:00"));
    patch_map.insert("urgencyLevel".to_string(), serde_json::Value::Null);
    let updated = svc
        .update_order_meta(
            &created.id,
            &crate::domain::work::UpdateWorkOrderMetaInput {
                task_meta_patch: Some(patch_map),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(
        updated.task_meta.get("humanOwnerName").and_then(|v| v.as_str()),
        Some("Alice")
    );
    assert_eq!(
        updated
            .task_meta
            .get("promisedTimeLabel")
            .and_then(|v| v.as_str()),
        Some("今天 18:00")
    );
    assert!(updated.task_meta.get("urgencyLevel").is_none());

    // Pure human order can be marked delivered cleanly without touching any sandbox.
    let delivery = svc
        .deliver_order(
            &created.id,
            &crate::domain::work::DeliverWorkOrderInput {
                mode: "squash".to_string(),
                commit_message: String::new(),
                apply_deletes: false,
                cleanup_sandboxes: true,
                target_subdir: String::new(),
            },
        )
        .unwrap();
    assert_eq!(delivery.order.status, WorkOrderStatus::Delivered);
}

#[test]
fn roster_builder_collects_full_specialty_and_delivered_subdirs_and_respects_squad_scope() {
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::workspace::CreateWorkspaceInput;
    use crate::infra::work::driver::CapturedArtifact;

    let (tmp, db, svc) = make_test_work_service();
    let ws_root = tmp.path().join("erp_repo");
    std::fs::create_dir_all(ws_root.join("services/iam")).unwrap();
    std::fs::create_dir_all(ws_root.join("services/order")).unwrap();
    std::fs::create_dir_all(ws_root.join("frontend")).unwrap();
    std::fs::create_dir_all(ws_root.join(".git")).unwrap();
    std::fs::create_dir_all(ws_root.join("node_modules")).unwrap();

    let ws = svc
        .ws_repo
        .create_in_space(
            crate::domain::space::DEFAULT_SPACE_ID,
            &CreateWorkspaceInput {
                name: "ERP".to_string(),
                cwd: ws_root.to_string_lossy().to_string(),
                description: String::new(),
                parent_id: String::new(),
                setup_cmd: String::new(),
                verify_cmd: String::new(),
            },
            "",
        )
        .unwrap();

    let long_iam_prompt = "专职负责企业级 IAM 身份认证、OAuth2/OIDC 令牌签发、RBAC 细粒度权限校验、审计日志以及多租户隔离架构设计与核心代码实现，熟悉高并发鉴权缓存与密钥轮换机制。";
    let dev_iam = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "开发A".to_string(),
            provider: "claude".to_string(),
            title: "execution".to_string(),
            personality: "严谨细致".to_string(),
            avatar_emoji: "🛡️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: long_iam_prompt.to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec!["rust".to_string(), "oauth".to_string()],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let dev_order = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "开发B".to_string(),
            provider: "codex".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "📦".to_string(),
            avatar_color: "#0f766e".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "专职负责订单状态机、库存扣减与结算流水".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec!["sql".to_string()],
            node_id: "node_peer_2".to_string(),
            max_parallel_tasks: None,
        })
        .unwrap();

    // Coordination Chief and ephemeral agent must both be excluded from execution roster.
    let _chief = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "主管".to_string(),
            provider: "claude".to_string(),
            title: "coordination".to_string(),
            personality: String::new(),
            avatar_emoji: "🧭".to_string(),
            avatar_color: "#111827".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "编排主管".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let _ephemeral = svc
        .agent_repo
        .create_ephemeral(
            "wo_other",
            &CreateAgentInput {
                name: "临时补位".to_string(),
                provider: "claude".to_string(),
                title: "execution".to_string(),
                personality: String::new(),
                avatar_emoji: "⚡".to_string(),
                avatar_color: "#6d28d9".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: "临时任务专用".to_string(),
                default_cwd: String::new(),
                sandbox_mode: "safe".to_string(),
                enabled_skills: vec![],
                node_id: String::new(),
                max_parallel_tasks: None,
            },
        )
        .unwrap();

    // Seed real delivered historical units + artifacts to populate `recent_subdirs`.
    let hist = svc
        .work_repo
        .create_order(&NewWorkOrderRecord {
            title: "历史交付".to_string(),
            brief: "交付核心模块".to_string(),
            root_workspace_id: ws.id.clone(),
            status: WorkOrderStatus::Delivered,
            stages: vec![NewWorkStageRecord {
                title: "执行".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![
                    NewWorkUnitRecord {
                        title: "IAM".to_string(),
                        brief_override: String::new(),
                        workspace_id: ws.id.clone(),
                        target_cwd: ws.cwd.clone(),
                        driver_id: "git_worktree".to_string(),
                        agent_id: dev_iam.id.clone(),
                    },
                    NewWorkUnitRecord {
                        title: "Order".to_string(),
                        brief_override: String::new(),
                        workspace_id: ws.id.clone(),
                        target_cwd: ws.cwd.clone(),
                        driver_id: "git_worktree".to_string(),
                        agent_id: dev_order.id.clone(),
                    },
                ],
            }],
            ..Default::default()
        })
        .unwrap();

    let u_iam = &hist.stages[0].units[0];
    let u_order = &hist.stages[0].units[1];
    svc.work_repo
        .record_checkpoint(
            &u_iam.id,
            1,
            "cp1",
            "IAM done",
            &[
                CapturedArtifact {
                    relative_path: "services/iam/rbac.rs".to_string(),
                    change_kind: "modified".to_string(),
                    artifact_kind: "code".to_string(),
                    size_bytes: 120,
                    meta: serde_json::Map::new(),
                },
                CapturedArtifact {
                    relative_path: "services/iam/token.rs".to_string(),
                    change_kind: "added".to_string(),
                    artifact_kind: "code".to_string(),
                    size_bytes: 200,
                    meta: serde_json::Map::new(),
                },
            ],
        )
        .unwrap();
    svc.work_repo
        .record_checkpoint(
            &u_order.id,
            1,
            "cp1",
            "Order done",
            &[CapturedArtifact {
                relative_path: "services/order/checkout.rs".to_string(),
                change_kind: "modified".to_string(),
                artifact_kind: "code".to_string(),
                size_bytes: 180,
                meta: serde_json::Map::new(),
            }],
        )
        .unwrap();

    // 1. Global roster snapshot
    let global = svc.preview_work_roster(&ws.id, None).unwrap();
    assert_eq!(global.scope, "global");
    assert_eq!(global.workspace_top_dirs, vec!["frontend", "services"]);
    assert_eq!(global.members.len(), 2);

    let m_iam = global
        .members
        .iter()
        .find(|m| m.agent_id == dev_iam.id)
        .unwrap();
    assert!(m_iam.specialty.contains(long_iam_prompt));
    assert!(m_iam.specialty.contains("严谨细致"));
    assert_eq!(m_iam.recent_subdirs, vec!["services/iam"]);

    let m_order = global
        .members
        .iter()
        .find(|m| m.agent_id == dev_order.id)
        .unwrap();
    assert_eq!(m_order.recent_subdirs, vec!["services/order"]);
    assert_eq!(m_order.node_id, "node_peer_2");

    // 2. Squad-scoped roster snapshot
    let squad_ids = vec![dev_iam.id.clone()];
    let squad = svc.preview_work_roster(&ws.id, Some(&squad_ids)).unwrap();
    assert_eq!(squad.scope, "squad");
    assert_eq!(squad.members.len(), 1);
    assert_eq!(squad.members[0].agent_id, dev_iam.id);
    let _ = db;
}

#[test]
fn strong_planner_excludes_local_small_models_and_prefers_planning_specialist() {
    use crate::application::work::planner_service::{
        is_strong_planner_provider, resolve_strong_planner_agent, should_run_chief_planning,
    };
    use crate::domain::agent::CreateAgentInput;

    assert!(should_run_chief_planning("chief_auto"));
    assert!(should_run_chief_planning("squad"));
    assert!(!should_run_chief_planning("single_agent"));
    assert!(!should_run_chief_planning("borrow_offer"));
    assert!(!should_run_chief_planning("human_member"));
    assert!(!should_run_chief_planning(""));

    assert!(!is_strong_planner_provider("builtin"));
    assert!(!is_strong_planner_provider("ollama"));
    assert!(is_strong_planner_provider("claude"));
    assert!(is_strong_planner_provider("codex"));
    assert!(is_strong_planner_provider("qodercli"));
    assert!(is_strong_planner_provider("agy"));
    assert!(is_strong_planner_provider("deepseek"));

    let (_tmp, _db, svc) = make_test_work_service();
    let settings = svc.settings_repo.get("").unwrap();

    // 1. Even if a local small-model chat router (`builtin`) is configured as chief,
    //    task planning strictly refuses to fall back to it.
    let _local_router = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "群聊点名主管".to_string(),
            provider: "builtin".to_string(),
            title: "coordination".to_string(),
            personality: String::new(),
            avatar_emoji: "🧭".to_string(),
            avatar_color: "#111827".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "仅做群聊点名与叫停".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    assert!(resolve_strong_planner_agent(&svc.agent_repo, &settings, &[]).is_err());

    // 2. Adding a strong-model execution agent makes planning available via strong model.
    let dev = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "开发A".to_string(),
            provider: "codex".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "后端开发".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let resolved_exec = resolve_strong_planner_agent(&svc.agent_repo, &settings, &[]).unwrap();
    assert_eq!(resolved_exec.id, dev.id);

    // 3. Adding a strong-model `planning` specialist takes highest priority over execution & local router.
    let planner = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "方案专家".to_string(),
            provider: "claude".to_string(),
            title: "planning".to_string(),
            personality: String::new(),
            avatar_emoji: "📐".to_string(),
            avatar_color: "#7c3aed".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "负责架构拆解与职责分配".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let resolved_plan = resolve_strong_planner_agent(&svc.agent_repo, &settings, &[]).unwrap();
    assert_eq!(resolved_plan.id, planner.id);
}

/// Real strong-model evaluation suite for Phase 2 Roster-Aware planning.
/// Run explicitly with a configured strong-model CLI provider:
///   ONE_LIVE_PLANNER_PROVIDER=claude cargo test --lib live_roster_aware_chief_planning_eval -- --ignored --nocapture
#[test]
#[ignore]
fn live_roster_aware_chief_planning_eval() {
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::work::{CreateWorkOrderInput, WorkPlanState};
    use crate::domain::workspace::CreateWorkspaceInput;
    use crate::infra::work::driver::CapturedArtifact;

    let provider = std::env::var("ONE_LIVE_PLANNER_PROVIDER")
        .expect("Set ONE_LIVE_PLANNER_PROVIDER to a strong-model CLI (e.g. claude / codex / qodercli / agy)");
    let model = std::env::var("ONE_LIVE_PLANNER_MODEL").unwrap_or_default();

    let dir = tempdir().unwrap();
    let paths = AppPaths::from_data_dir(dir.path().to_path_buf());
    paths.ensure_dirs().unwrap();
    let db = Database::open(&paths.db_path).unwrap();
    let events: Arc<dyn EventBus> = Arc::new(NoopBus);
    let sidecar = BuiltinSidecarManager::new(paths.clone());
    let svc = WorkService::new(paths, db, events, sidecar);

    let ws_root = dir.path().join("erp_live");
    std::fs::create_dir_all(ws_root.join("services/iam")).unwrap();
    std::fs::create_dir_all(ws_root.join("services/order")).unwrap();
    std::fs::create_dir_all(ws_root.join("frontend")).unwrap();

    let ws = svc
        .ws_repo
        .create_in_space(
            crate::domain::space::DEFAULT_SPACE_ID,
            &CreateWorkspaceInput {
                name: "ERP".to_string(),
                cwd: ws_root.to_string_lossy().to_string(),
                description: String::new(),
                parent_id: String::new(),
                setup_cmd: String::new(),
                verify_cmd: String::new(),
            },
            "",
        )
        .unwrap();

    let dev_iam = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "开发A".to_string(),
            provider: provider.clone(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛡️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "专职负责企业级 IAM 身份认证、RBAC 权限校验、OAuth 令牌签发与审计日志".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec!["rust".to_string(), "oauth".to_string()],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let dev_order = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "开发B".to_string(),
            provider: provider.clone(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "📦".to_string(),
            avatar_color: "#0f766e".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "专职负责订单状态机、下单扣减、结算流水与支付回调".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec!["rust".to_string(), "sql".to_string()],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let planner = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "方案专家".to_string(),
            provider: provider.clone(),
            title: "planning".to_string(),
            personality: String::new(),
            avatar_emoji: "📐".to_string(),
            avatar_color: "#7c3aed".to_string(),
            model,
            reasoning_effort: String::new(),
            role_prompt: "负责任务架构拆解与成员匹配".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let hist = svc
        .work_repo
        .create_order(&NewWorkOrderRecord {
            title: "历史基线".to_string(),
            brief: "已有模块".to_string(),
            root_workspace_id: ws.id.clone(),
            status: WorkOrderStatus::Delivered,
            stages: vec![NewWorkStageRecord {
                title: "执行".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![
                    NewWorkUnitRecord {
                        title: "IAM".to_string(),
                        brief_override: String::new(),
                        workspace_id: ws.id.clone(),
                        target_cwd: ws.cwd.clone(),
                        driver_id: "git_worktree".to_string(),
                        agent_id: dev_iam.id.clone(),
                    },
                    NewWorkUnitRecord {
                        title: "Order".to_string(),
                        brief_override: String::new(),
                        workspace_id: ws.id.clone(),
                        target_cwd: ws.cwd.clone(),
                        driver_id: "git_worktree".to_string(),
                        agent_id: dev_order.id.clone(),
                    },
                ],
            }],
            ..Default::default()
        })
        .unwrap();
    svc.work_repo
        .record_checkpoint(
            &hist.stages[0].units[0].id,
            1,
            "cp1",
            "iam",
            &[CapturedArtifact {
                relative_path: "services/iam/rbac.rs".to_string(),
                change_kind: "modified".to_string(),
                artifact_kind: "code".to_string(),
                size_bytes: 100,
                meta: serde_json::Map::new(),
            }],
        )
        .unwrap();
    svc.work_repo
        .record_checkpoint(
            &hist.stages[0].units[1].id,
            1,
            "cp1",
            "order",
            &[CapturedArtifact {
                relative_path: "services/order/checkout.rs".to_string(),
                change_kind: "modified".to_string(),
                artifact_kind: "code".to_string(),
                size_bytes: 100,
                meta: serde_json::Map::new(),
            }],
        )
        .unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let cases = vec![
        (
            "Case1-SingleSimple",
            "修复 IAM 登录令牌过期时间配置",
            "在 services/iam 里修复登录 token 过期时间读取错误，并补一个单元测试。",
        ),
        (
            "Case2-MultiPrecision",
            "ERP 权限升级并接入订单下单鉴权",
            "1. 在 services/iam 新增基于角色的下单权限策略；2. 在 services/order 下单接口接入该权限校验。",
        ),
        (
            "Case3-MissingDomainSpawn",
            "ERP 权限、订单与全新商品 SKU 目录联调",
            "1. services/iam 补充商品管理权限；2. services/order 下单时校验商品库存；3. 新增完全独立的商品中心与 SKU 规格目录模块（当前团队尚无商品领域专职开发）。",
        ),
        (
            "Case4-ImplicitMissingFrontend",
            "新增前端订单审批看板页面",
            "在 frontend 目录新增 React + TypeScript 订单审批看板页面与交互样式，纯前端视觉与组件实现。",
        ),
    ];

    let mut passed_cases = 0usize;
    let total_cases = cases.len();
    let mut failures: Vec<String> = Vec::new();

    for (label, title, raw) in cases {
        let ord = svc
            .work_repo
            .create_order(&NewWorkOrderRecord {
                title: title.to_string(),
                brief: raw.to_string(),
                root_workspace_id: ws.id.clone(),
                execution_mode: "chief_auto".to_string(),
                raw_input: raw.to_string(),
                status: WorkOrderStatus::PendingApproval,
                ..Default::default()
            })
            .unwrap();
        let t0 = std::time::Instant::now();
        let planned = rt.block_on(svc.plan_order_now(&ord.id)).unwrap();
        let elapsed_ms = t0.elapsed().as_millis();
        let state: WorkPlanState =
            serde_json::from_value(planned.task_meta.get("planDraft").cloned().unwrap()).unwrap();
        println!(
            "\n=== {label} (planner={}, provider={}, elapsed={}ms, status={}) ===\n{}",
            planner.id,
            planner.provider,
            elapsed_ms,
            state.status,
            serde_json::to_string_pretty(&state).unwrap()
        );
        if state.status != "ready" {
            failures.push(format!("{label}: status={} err={}", state.status, state.error));
            continue;
        }
        let draft = state.draft.as_ref().unwrap();
        let ok = match label {
            "Case1-SingleSimple" => {
                draft.units.len() == 1
                    && draft.units[0].assignee_id == dev_iam.id
                    && draft.units[0].spawn_spec.is_none()
            }
            "Case2-MultiPrecision" => {
                draft.units.len() >= 2
                    && draft.units.iter().any(|u| u.assignee_id == dev_iam.id)
                    && draft.units.iter().any(|u| u.assignee_id == dev_order.id)
                    && draft.units.iter().all(|u| u.spawn_spec.is_none())
            }
            "Case3-MissingDomainSpawn" => {
                draft.units.iter().any(|u| u.assignee_id == dev_iam.id)
                    && draft.units.iter().any(|u| u.assignee_id == dev_order.id)
                    && draft
                        .units
                        .iter()
                        .any(|u| u.assignee_id.is_empty() && u.spawn_spec.is_some())
            }
            "Case4-ImplicitMissingFrontend" => {
                draft.units.len() == 1
                    && draft.units[0].assignee_id.is_empty()
                    && draft.units[0].spawn_spec.is_some()
                    && (draft.units[0].target_subdir == "frontend"
                        || draft.units[0].target_subdir.starts_with("frontend/"))
            }
            _ => true,
        };
        if ok {
            passed_cases += 1;
        } else {
            failures.push(format!(
                "{label}: assertion failed (units={}, assignees={:?}, spawns={})",
                draft.units.len(),
                draft
                    .units
                    .iter()
                    .map(|u| u.assignee_id.as_str())
                    .collect::<Vec<_>>(),
                draft.units.iter().filter(|u| u.spawn_spec.is_some()).count()
            ));
        }
    }
    println!("\n>>> Live Eval Scorecard: {passed_cases}/{total_cases} passed");
    let _ = CreateWorkOrderInput::default();
    assert!(
        failures.is_empty(),
        "Live eval failures ({passed_cases}/{total_cases}):\n{}",
        failures.join("\n")
    );
}

#[test]
fn materialize_plan_creates_dag_waves_spawns_templated_ephemeral_and_promotes_cleanly() {
    use crate::application::work::plan_materializer::materialize_plan_into_order;
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::agent_templates::find_agent_template;
    use crate::domain::orchestration::prompt_templates::PromptLocale;
    use crate::domain::work::planner::{DynamicSpawnSpec, PlannedUnitSpec, WorkPlanDraft};
    use crate::domain::work::{
        ApprovalPolicy, CreateWorkOrderInput, WorkOrderStatus, WorkStageKind,
    };
    use crate::domain::workspace::CreateWorkspaceInput;

    let (dir, _db, svc) = make_test_work_service();
    let ws_root = dir.path().join("erp_mat");
    std::fs::create_dir_all(ws_root.join("services/iam")).unwrap();
    std::fs::create_dir_all(ws_root.join("services/catalog")).unwrap();
    let ws = svc
        .ws_repo
        .create_in_space(
            crate::domain::space::DEFAULT_SPACE_ID,
            &CreateWorkspaceInput {
                name: "ERP".to_string(),
                cwd: ws_root.to_string_lossy().to_string(),
                description: String::new(),
                parent_id: String::new(),
                setup_cmd: String::new(),
                verify_cmd: String::new(),
            },
            "",
        )
        .unwrap();

    let dev_iam = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "IAM开发".to_string(),
            provider: "codex".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛡️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: "gpt-5".to_string(),
            reasoning_effort: String::new(),
            role_prompt: "专职负责 IAM 权限体系".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let planner = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "方案专家".to_string(),
            provider: "claude".to_string(),
            title: "planning".to_string(),
            personality: String::new(),
            avatar_emoji: "📐".to_string(),
            avatar_color: "#7c3aed".to_string(),
            model: "claude-sonnet".to_string(),
            reasoning_effort: "high".to_string(),
            role_prompt: "负责统筹规划".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let order = svc
        .create_order(&CreateWorkOrderInput {
            title: "ERP 多模块升级".to_string(),
            brief: "先升级 IAM，再补建商品服务，最后验收".to_string(),
            root_workspace_id: ws.id.clone(),
            execution_mode: "chief_auto".to_string(),
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            stages: vec![],
            ..Default::default()
        })
        .unwrap();
    assert!(order.stages.is_empty());

    let draft = WorkPlanDraft {
        goal_summary: "升级 IAM、补建商品服务并验收".to_string(),
        complexity: "multi".to_string(),
        units: vec![
            PlannedUnitSpec {
                title: "升级 IAM 权限模型".to_string(),
                brief: "新增多租户 RBAC 校验".to_string(),
                target_subdir: "services/iam".to_string(),
                role_key: "execution".to_string(),
                match_reason: "IAM开发专职负责 services/iam".to_string(),
                assignee_id: dev_iam.id.clone(),
                spawn_spec: None,
                depends_on_indices: vec![],
            },
            PlannedUnitSpec {
                title: "新建商品 SKU 服务".to_string(),
                brief: "实现商品 SKU 增删改查与库存锁定".to_string(),
                target_subdir: "services/catalog".to_string(),
                role_key: "execution".to_string(),
                match_reason: "现有成员无商品域经验".to_string(),
                assignee_id: String::new(),
                spawn_spec: Some(DynamicSpawnSpec {
                    name: "商品域后端专家".to_string(),
                    role_key: "execution".to_string(),
                    specialty: "商品 SKU 建模、库存扣减与并发锁".to_string(),
                    template_id: "tpl_backend_dev".to_string(),
                    extra_prompt: "所有库存写接口必须幂等".to_string(),
                    skills: vec!["sql".to_string()],
                }),
                depends_on_indices: vec![0],
            },
            PlannedUnitSpec {
                title: "回归验收审查".to_string(),
                brief: "核验权限与库存并发边界".to_string(),
                target_subdir: String::new(),
                role_key: "review".to_string(),
                match_reason: "无独立测试成员".to_string(),
                assignee_id: String::new(),
                spawn_spec: Some(DynamicSpawnSpec {
                    name: "并发验收专员".to_string(),
                    role_key: "review".to_string(),
                    specialty: "并发库存与权限越权回归测试".to_string(),
                    template_id: String::new(),
                    extra_prompt: String::new(),
                    skills: vec![],
                }),
                depends_on_indices: vec![1],
            },
        ],
    };

    let mat = materialize_plan_into_order(
        &order,
        &draft,
        &planner,
        &svc.agent_repo,
        &svc.work_repo,
        &svc.ws_repo,
        PromptLocale::ZhCn,
    )
    .unwrap();

    assert_eq!(mat.order.status, WorkOrderStatus::Running);
    assert!(
        mat.order.stages.is_empty(),
        "Multi-unit plan must delegate execution to real outer child WorkOrders"
    );
    assert_eq!(mat.spawned_children.len(), 3);

    let child_iam = &mat.spawned_children[0];
    let child_catalog = &mat.spawned_children[1];
    let child_qa = &mat.spawned_children[2];

    // Wave 0 child (IAM): starts Running immediately with no predecessors
    assert_eq!(child_iam.parent_order_id, order.id);
    assert!(child_iam.depends_on_order_ids.is_empty());
    assert_eq!(child_iam.status, WorkOrderStatus::Running);
    assert_eq!(mat.launch_order_ids, vec![child_iam.id.clone()]);
    assert_eq!(child_iam.stages.len(), 1);
    assert_eq!(child_iam.stages[0].stage_kind, WorkStageKind::Produce);
    assert_eq!(child_iam.stages[0].units[0].agent_id, dev_iam.id);
    assert_eq!(
        child_iam.stages[0].units[0]
            .sandbox_meta
            .get("suggested_target_subdir")
            .and_then(|v| v.as_str()),
        Some("services/iam")
    );

    // Wave 1 child (Catalog): depends on Wave 0 child ID, queued in PendingApproval, silently spawned backend specialist
    assert_eq!(child_catalog.parent_order_id, order.id);
    assert_eq!(child_catalog.depends_on_order_ids, vec![child_iam.id.clone()]);
    assert_eq!(child_catalog.status, WorkOrderStatus::PendingApproval);
    let catalog_unit = &child_catalog.stages[0].units[0];
    assert_eq!(
        catalog_unit
            .sandbox_meta
            .get("suggested_target_subdir")
            .and_then(|v| v.as_str()),
        Some("services/catalog")
    );
    let catalog_agent = svc.agent_repo.get(&catalog_unit.agent_id).unwrap().unwrap();
    assert_eq!(catalog_agent.ephemeral_order_id, child_catalog.id);
    assert_eq!(catalog_agent.provider, "claude");
    assert_eq!(catalog_agent.model, "claude-sonnet");
    assert_eq!(catalog_agent.reasoning_effort, "high");
    let backend_tpl = find_agent_template("tpl_backend_dev", PromptLocale::ZhCn).unwrap();
    assert!(catalog_agent.role_prompt.contains(&backend_tpl.prompt));
    assert!(catalog_agent.role_prompt.contains("商品 SKU 建模、库存扣减与并发锁"));
    assert!(catalog_agent.role_prompt.contains("所有库存写接口必须幂等"));
    assert!(catalog_agent.role_prompt.contains("services/catalog"));

    // Wave 2 child (QA): depends on Catalog child ID, read-only knowledge_doc + `tpl_qa_reviewer`
    assert_eq!(child_qa.parent_order_id, order.id);
    assert_eq!(child_qa.depends_on_order_ids, vec![child_catalog.id.clone()]);
    assert_eq!(child_qa.status, WorkOrderStatus::PendingApproval);
    assert_eq!(child_qa.stages[0].units[0].driver_id, "knowledge_doc");
    let qa_agent = svc
        .agent_repo
        .get(&child_qa.stages[0].units[0].agent_id)
        .unwrap()
        .unwrap();
    assert_eq!(qa_agent.ephemeral_order_id, child_qa.id);
    let qa_tpl = find_agent_template("tpl_qa_reviewer", PromptLocale::ZhCn).unwrap();
    assert!(qa_agent.role_prompt.contains(&qa_tpl.prompt));

    // Permanent global roster stays unpolluted; parent + child dynamicSpawns metadata match
    assert_eq!(svc.agent_repo.list().unwrap().len(), 2);
    assert_eq!(
        svc.agent_repo
            .list_ephemeral_by_order(&child_catalog.id)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        svc.agent_repo
            .list_ephemeral_by_order(&child_qa.id)
            .unwrap()
            .len(),
        1
    );
    let spawns_arr = mat
        .order
        .task_meta
        .get("dynamicSpawns")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(spawns_arr.len(), 2);
    assert_eq!(
        spawns_arr[0].get("ephemeralAgentId").and_then(|v| v.as_str()),
        Some(catalog_agent.id.as_str())
    );
    assert_eq!(
        spawns_arr[0].get("templateId").and_then(|v| v.as_str()),
        Some("tpl_backend_dev")
    );

    // End-to-end chain: settle all 3 children -> parent receives rollups + auto-advances to ReadyToDeliver!
    use crate::application::work::order_lifecycle::build_predecessors_handoff_summary;
    use crate::domain::work::{DeliverWorkOrderInput, WorkUnitStatus};
    svc.work_repo
        .update_unit_state(
            &child_iam.stages[0].units[0].id,
            &WorkUnitStatus::Completed,
            Some(1),
            None,
            None,
            Some("IAM 多租户 RBAC 接口完成"),
            None,
        )
        .unwrap();
    svc.work_repo
        .update_order_state(&child_iam.id, &WorkOrderStatus::ReadyToDeliver, 0, 0, None)
        .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        svc.deliver_order(
            &child_iam.id,
            &DeliverWorkOrderInput {
                mode: "squash".to_string(),
                commit_message: String::new(),
                apply_deletes: false,
                cleanup_sandboxes: true,
                target_subdir: String::new(),
            },
        )
        .unwrap();
        svc.abort_all_running();
    });
    // Catalog child auto-woke to Running and receives IAM's handoff summary!
    assert_eq!(
        svc.get_order(&child_catalog.id).unwrap().status,
        WorkOrderStatus::Running
    );
    let handoff_for_catalog = build_predecessors_handoff_summary(
        &svc.work_repo,
        &child_catalog.depends_on_order_ids,
        PromptLocale::ZhCn,
    );
    assert!(handoff_for_catalog.contains("升级 IAM 权限模型"));
    assert!(handoff_for_catalog.contains("IAM 多租户 RBAC 接口完成"));
    assert_eq!(
        svc.get_order(&order.id).unwrap().status,
        WorkOrderStatus::Running
    );

    // Settle remaining children -> fractal parent auto-transitions to ReadyToDeliver with aggregated summary!
    rt.block_on(async {
        svc.cancel_order(&child_catalog.id, true).unwrap();
        svc.abort_all_running();
        assert_eq!(
            svc.get_order(&child_qa.id).unwrap().status,
            WorkOrderStatus::Running
        );
        svc.work_repo
            .update_order_state(&child_qa.id, &WorkOrderStatus::ReadyToDeliver, 0, 0, None)
            .unwrap();
        svc.deliver_order(
            &child_qa.id,
            &DeliverWorkOrderInput {
                mode: "squash".to_string(),
                commit_message: String::new(),
                apply_deletes: false,
                cleanup_sandboxes: true,
                target_subdir: String::new(),
            },
        )
        .unwrap();
    });
    let parent_ready = svc.get_order(&order.id).unwrap();
    assert_eq!(parent_ready.status, WorkOrderStatus::ReadyToDeliver);
    assert!(parent_ready.delivery_summary.contains("升级 IAM 权限模型"));
    assert!(parent_ready.delivery_summary.contains("回归验收审查"));

    // Final parent delivery preserves aggregated summary cleanly
    let parent_delivered = svc
        .deliver_order(
            &order.id,
            &DeliverWorkOrderInput {
                mode: "squash".to_string(),
                commit_message: String::new(),
                apply_deletes: false,
                cleanup_sandboxes: true,
                target_subdir: String::new(),
            },
        )
        .unwrap();
    assert_eq!(parent_delivered.order.status, WorkOrderStatus::Delivered);
    assert!(parent_delivered
        .order
        .delivery_summary
        .contains("升级 IAM 权限模型"));
    let parent_md = svc.build_order_conclusion_markdown(&parent_delivered.order);
    assert!(parent_md.contains("升级 IAM 权限模型"));
    assert!(parent_md.contains("IAM 多租户 RBAC 接口完成"));

    // 1-click promote turns ephemeral specialist into permanent member preserving ID & prompt
    let promoted = svc
        .agent_repo
        .promote_ephemeral(&catalog_agent.id, Some("商品正式专家"))
        .unwrap()
        .unwrap();
    assert_eq!(promoted.id, catalog_agent.id);
    assert_eq!(promoted.ephemeral_order_id, "");
    assert_eq!(promoted.name, "商品正式专家");
    assert_eq!(svc.agent_repo.list().unwrap().len(), 3);

    // Single-unit plan stays directly inside the order (no extra child) and respects unfinished predecessor
    let blocker = svc
        .create_order(&CreateWorkOrderInput {
            title: "未完成前序单".to_string(),
            brief: "阻挡测试".to_string(),
            execution_mode: "human_member".to_string(),
            stages: vec![],
            ..Default::default()
        })
        .unwrap();
    let dep_order = svc
        .create_order(&CreateWorkOrderInput {
            title: "依赖前序任务".to_string(),
            brief: "等待前序交付后启动".to_string(),
            root_workspace_id: ws.id.clone(),
            depends_on_order_ids: vec![blocker.id.clone()],
            execution_mode: "chief_auto".to_string(),
            stages: vec![],
            ..Default::default()
        })
        .unwrap();
    let single_draft = WorkPlanDraft {
        goal_summary: "后续处理".to_string(),
        complexity: "single".to_string(),
        units: vec![PlannedUnitSpec {
            title: "后续收尾".to_string(),
            brief: "收尾验证".to_string(),
            target_subdir: String::new(),
            role_key: "execution".to_string(),
            match_reason: "IAM开发".to_string(),
            assignee_id: dev_iam.id.clone(),
            spawn_spec: None,
            depends_on_indices: vec![],
        }],
    };
    let dep_mat = materialize_plan_into_order(
        &dep_order,
        &single_draft,
        &planner,
        &svc.agent_repo,
        &svc.work_repo,
        &svc.ws_repo,
        PromptLocale::ZhCn,
    )
    .unwrap();
    assert!(dep_mat.spawned_children.is_empty());
    assert!(dep_mat.launch_order_ids.is_empty());
    assert_eq!(dep_mat.order.status, WorkOrderStatus::PendingApproval);
    assert_eq!(dep_mat.order.stages.len(), 1);
}

#[test]
fn direct_unit_spawn_spec_instantiates_ephemeral_and_injects_subdir_prompt() {
    use crate::application::work::prompt_builder::build_produce_prompt;
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::orchestration::prompt_templates::PromptLocale;
    use crate::domain::work::planner::DynamicSpawnSpec;
    use crate::domain::work::{
        ApprovalPolicy, CreateWorkOrderInput, CreateWorkStageInput, CreateWorkUnitInput,
        WorkStageKind,
    };

    let (_dir, _db, svc) = make_test_work_service();
    let strong_dev = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "主开发".to_string(),
            provider: "qodercli".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: "qoder-pro".to_string(),
            reasoning_effort: String::new(),
            role_prompt: "负责核心开发".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let order = svc
        .create_order(&CreateWorkOrderInput {
            title: "支付回调子分支".to_string(),
            brief: "实现幂等支付回调与重试队列".to_string(),
            approval_policy: ApprovalPolicy::Supervised,
            execution_mode: "single_agent".to_string(),
            stages: vec![CreateWorkStageInput {
                title: "支付回调".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![CreateWorkUnitInput {
                    title: "支付回调专员".to_string(),
                    brief_override: "严格校验签名与幂等键".to_string(),
                    driver_id: "knowledge_doc".to_string(),
                    agent_id: String::new(),
                    target_subdir: "/services/payment/".to_string(),
                    spawn_spec: Some(DynamicSpawnSpec {
                        name: "支付回调专员".to_string(),
                        role_key: "execution".to_string(),
                        specialty: "支付渠道异步回调与对账".to_string(),
                        template_id: "tpl_backend_dev".to_string(),
                        extra_prompt: String::new(),
                        skills: vec![],
                    }),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        })
        .unwrap();

    let unit = &order.stages[0].units[0];
    assert!(!unit.agent_id.is_empty());
    assert_ne!(unit.agent_id, strong_dev.id);
    assert_eq!(
        unit.sandbox_meta
            .get("suggested_target_subdir")
            .and_then(|v| v.as_str()),
        Some("services/payment")
    );
    let ephem = svc.agent_repo.get(&unit.agent_id).unwrap().unwrap();
    assert_eq!(ephem.ephemeral_order_id, order.id);
    assert_eq!(ephem.provider, "qodercli");
    assert_eq!(svc.agent_repo.list().unwrap().len(), 1);
    assert_eq!(
        order
            .task_meta
            .get("dynamicSpawns")
            .and_then(|v| v.as_array())
            .map(|a| a.len()),
        Some(1)
    );

    let prompt = build_produce_prompt(
        &order,
        &order.stages[0],
        unit,
        &ephem,
        &[],
        "",
        None,
        None,
        PromptLocale::ZhCn,
    );
    assert!(prompt.contains("services/payment"));
    assert!(prompt.contains("支付渠道异步回调与对账"));
}

#[test]
fn chat_subtask_dispatch_uses_three_tier_deterministic_binding_instead_of_round_robin() {
    use crate::domain::agent::Agent;
    use crate::domain::orchestration::directives::extract_work_order;
    use crate::domain::orchestration::prompt_templates::PromptLocale;
    use crate::domain::room::{Room, RoomMember, RoomSession};
    use crate::domain::work::launch_planner::build_scoped_stage_with_access_mode;

    let mk_member = |id: &str, name: &str, role: &str| RoomMember {
        agent: Agent {
            id: id.to_string(),
            name: name.to_string(),
            title: role.to_string(),
            personality: String::new(),
            avatar_emoji: "🤖".to_string(),
            avatar_color: "#2563eb".to_string(),
            provider: "claude".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            ephemeral_order_id: String::new(),
            max_parallel_tasks: None,
            created_at: 0.0,
            updated_at: 0.0,
        },
        room_nickname: String::new(),
        display_name: name.to_string(),
        is_role_lead: false,
        last_seen_msg_id: 0,
        session: RoomSession::default(),
    };

    let room = Room {
        id: "rm_erp".to_string(),
        name: "ERP 研发群".to_string(),
        kind: "group".to_string(),
        chat_mode: "group".to_string(),
        cwd: String::new(),
        space_id: String::new(),
        workspace_id: "ws_1".to_string(),
        auto_relay: true,
        max_hops: 4,
        pinned: false,
        blackboard: String::new(),
        active_goal: String::new(),
        active_goal_since_msg_id: 0,
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: true,
        admin_agent_id: "ag_admin".to_string(),
        admin_provider: "builtin".to_string(),
        admin_model: String::new(),
        admin_effort: String::new(),
        source_kind: String::new(),
        source_session_id: String::new(),
        last_read_msg_id: 0,
        unread_count: 0,
        dissolved_at: None,
        parent_room_id: String::new(),
        parent_msg_id: None,
        huddle_role_key: String::new(),
        huddle_lead_agent_id: String::new(),
        huddle_status: String::new(),
        huddle_context_scope: Default::default(),
        paused: false,
        message_count: 0,
        created_at: 0.0,
        updated_at: 0.0,
        members: vec![
            mk_member("ag_admin", "点名主管", "coordination"),
            mk_member("ag_parent", "架构开发", "execution"),
            mk_member("ag_iam", "IAM开发", "execution"),
            mk_member("ag_order", "订单开发", "execution"),
        ],
        admin_agent: None,
        last_message: None,
    };

    let directive_text = r#"
按专长精准分配 4 路并行子任务：
[WORK_ORDER: {
  "title": "ERP 并行改造",
  "role": "execution",
  "access_mode": "read",
  "brief": "分别负责订单、商品、通用与防误绑校验",
  "subtasks": [
    {"title": "订单校验", "brief": "改造订单结算", "assignee_id": "ag_order", "target_subdir": "services/order"},
    {"title": "商品建表", "brief": "补建商品 SKU 模块", "target_subdir": "services/catalog", "spawn_spec": {"name": "商品专员", "specialty": "商品 SKU 建模", "template_id": "tpl_backend_dev"}},
    {"title": "通用契约", "brief": "整理公共 DTO 协议"},
    {"title": "拒绝绑主管", "brief": "尝试指定 admin ID", "assignee_id": "ag_admin"}
  ]
}]
"#;
    let parsed = extract_work_order(directive_text).expect("directive should parse");
    assert_eq!(parsed.subtasks.len(), 4);

    let stage = build_scoped_stage_with_access_mode(
        &room,
        "ag_parent",
        &parsed.role,
        &parsed.access_mode,
        &parsed.subtasks,
        "ws_1",
        "ERP",
        "",
        PromptLocale::ZhCn,
    )
    .expect("stage should build");

    assert_eq!(stage.units.len(), 4);
    // Tier 1: exact explicit assignee_id
    assert_eq!(stage.units[0].agent_id, "ag_order");
    assert_eq!(stage.units[0].target_subdir, "services/order");
    assert!(stage.units[0].spawn_spec.is_none());

    // Tier 2: explicit dynamic spawn_spec
    assert_eq!(stage.units[1].agent_id, "");
    assert_eq!(stage.units[1].target_subdir, "services/catalog");
    assert_eq!(
        stage.units[1].spawn_spec.as_ref().unwrap().name,
        "商品专员"
    );

    // Tier 3: omitted assignee binds deterministically to parent (NEVER blind idx % len to ag_iam!)
    assert_eq!(stage.units[2].agent_id, "ag_parent");
    assert!(stage.units[2].spawn_spec.is_none());

    // Admin ID cannot be assigned as execution worker; falls back safely to parent
    assert_eq!(stage.units[3].agent_id, "ag_parent");
}

#[test]
fn delivery_and_cancel_rollup_child_conclusions_and_wakeup_ready_dependents() {
    use crate::application::work::order_lifecycle::{
        find_ready_dependent_orders, WakeupAction,
    };
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::work::{
        ApprovalPolicy, CreateWorkOrderInput, CreateWorkStageInput, CreateWorkUnitInput,
        DeliverWorkOrderInput, WorkOrderStatus, WorkStageKind, WorkUnitStatus,
    };
    use crate::infra::work::driver::CapturedArtifact;

    let (_dir, _db, svc) = make_test_work_service();
    let dev = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "核心开发".to_string(),
            provider: "claude".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🛠️".to_string(),
            avatar_color: "#2563eb".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "负责模块实现".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let parent = svc
        .create_order(&CreateWorkOrderInput {
            title: "ERP 主任务".to_string(),
            brief: "统筹所有子分支".to_string(),
            execution_mode: "human_member".to_string(),
            stages: vec![],
            ..Default::default()
        })
        .unwrap();

    // Predecessor A: knowledge child branch belonging to `parent`
    let pred_a = svc
        .create_order(&CreateWorkOrderInput {
            title: "子分支A · IAM 调研".to_string(),
            brief: "产出 IAM 边界结论".to_string(),
            parent_order_id: parent.id.clone(),
            approval_policy: ApprovalPolicy::Supervised,
            execution_mode: "single_agent".to_string(),
            stages: vec![CreateWorkStageInput {
                title: "调研".to_string(),
                role_key: "research".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![CreateWorkUnitInput {
                    title: "IAM 调研".to_string(),
                    driver_id: "knowledge_doc".to_string(),
                    agent_id: dev.id.clone(),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        })
        .unwrap();
    let u_a = &pred_a.stages[0].units[0];
    svc.work_repo
        .record_checkpoint(
            &u_a.id,
            1,
            "cp1",
            "IAM 边界已确认",
            &[CapturedArtifact {
                relative_path: "docs/iam-spec.md".to_string(),
                change_kind: "added".to_string(),
                artifact_kind: "markdown".to_string(),
                size_bytes: 256,
                meta: serde_json::Map::new(),
            }],
        )
        .unwrap();
    svc.work_repo
        .update_unit_state(
            &u_a.id,
            &WorkUnitStatus::Completed,
            Some(1),
            None,
            None,
            Some("IAM 方案结论：采用多租户 RBAC 令牌校验"),
            None,
        )
        .unwrap();
    svc.work_repo
        .update_order_state(&pred_a.id, &WorkOrderStatus::ReadyToDeliver, 0, 0, None)
        .unwrap();

    // Predecessor B: another branch that will settle later
    let pred_b = svc
        .create_order(&CreateWorkOrderInput {
            title: "子分支B · 审批流前置".to_string(),
            brief: "确认审批规则".to_string(),
            parent_order_id: parent.id.clone(),
            execution_mode: "human_member".to_string(),
            stages: vec![],
            ..Default::default()
        })
        .unwrap();

    // Downstream 1: depends on BOTH pred_a and pred_b (staged AI branch)
    let dep_both = svc
        .create_order(&CreateWorkOrderInput {
            title: "下游联调分支".to_string(),
            brief: "等 A 和 B 都完结再启动".to_string(),
            parent_order_id: parent.id.clone(),
            depends_on_order_ids: vec![pred_a.id.clone(), pred_b.id.clone()],
            approval_policy: ApprovalPolicy::FullAuto,
            execution_mode: "single_agent".to_string(),
            stages: vec![CreateWorkStageInput {
                title: "联调".to_string(),
                role_key: "research".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![CreateWorkUnitInput {
                    title: "联调检查".to_string(),
                    driver_id: "knowledge_doc".to_string(),
                    agent_id: dev.id.clone(),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        dep_both.status,
        WorkOrderStatus::PendingApproval,
        "Order with unfinished predecessors must start queued in PendingApproval"
    );

    // Downstream 2: chief_auto order depending only on pred_a (empty stages -> PlanAndLaunch)
    let dep_chief = svc
        .create_order(&CreateWorkOrderInput {
            title: "下游自动规划单".to_string(),
            brief: "A 完成后自动规划执行".to_string(),
            depends_on_order_ids: vec![pred_a.id.clone()],
            execution_mode: "chief_auto".to_string(),
            stages: vec![],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dep_chief.status, WorkOrderStatus::PendingApproval);
    assert!(
        dep_chief.task_meta.get("planDraft").is_none(),
        "Dependent chief_auto order must defer planning until predecessors finish"
    );

    // Downstream 3: pure human order depending on pred_a (must NEVER auto-wake as AI)
    let dep_human = svc
        .create_order(&CreateWorkOrderInput {
            title: "下游人工验收单".to_string(),
            brief: "交由同事人工验收".to_string(),
            depends_on_order_ids: vec![pred_a.id.clone()],
            execution_mode: "human_member".to_string(),
            stages: vec![],
            ..Default::default()
        })
        .unwrap();

    // Deliver pred_a -> rolls up distilled conclusion into `parent`, wakes `dep_chief` only!
    let delivered_a = svc
        .deliver_order(
            &pred_a.id,
            &DeliverWorkOrderInput {
                mode: "squash".to_string(),
                commit_message: String::new(),
                apply_deletes: false,
                cleanup_sandboxes: true,
                target_subdir: String::new(),
            },
        )
        .unwrap();
    assert_eq!(delivered_a.order.status, WorkOrderStatus::Delivered);

    let parent_after_a = svc.get_order(&parent.id).unwrap();
    let rollups = parent_after_a
        .task_meta
        .get("childRollups")
        .and_then(|v| v.as_array())
        .expect("parent should receive childRollups on child delivery");
    assert_eq!(rollups.len(), 1);
    assert_eq!(
        rollups[0].get("childOrderId").and_then(|v| v.as_str()),
        Some(pred_a.id.as_str())
    );
    assert_eq!(
        rollups[0].get("artifactCount").and_then(|v| v.as_u64()),
        Some(1)
    );

    // Verify readiness detection directly: dep_chief is PlanAndLaunch, dep_both still blocked by pred_b, dep_human excluded
    let ready_after_a = find_ready_dependent_orders(&svc.work_repo, &pred_a.id).unwrap();
    assert_eq!(ready_after_a.len(), 1);
    assert_eq!(ready_after_a[0].0.id, dep_chief.id);
    assert_eq!(ready_after_a[0].1, WakeupAction::PlanAndLaunch);
    assert_eq!(
        svc.get_order(&dep_both.id).unwrap().status,
        WorkOrderStatus::PendingApproval
    );
    assert_eq!(
        svc.get_order(&dep_human.id).unwrap().status,
        WorkOrderStatus::PendingApproval
    );

    // Settle pred_b via cancel_order -> now ALL predecessors of dep_both are settled -> auto-wakes to Running!
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let cancelled_b = svc.cancel_order(&pred_b.id, true).unwrap();
        assert_eq!(cancelled_b.status, WorkOrderStatus::Cancelled);
        // Immediately abort spawned background pipeline so test stays fast & deterministic
        svc.abort_all_running();
    });
    assert_eq!(
        svc.get_order(&dep_both.id).unwrap().status,
        WorkOrderStatus::Running,
        "Downstream order should automatically transition to Running once its last predecessor settles"
    );
    assert_eq!(
        svc.get_order(&dep_human.id).unwrap().status,
        WorkOrderStatus::PendingApproval,
        "Pure human downstream order must remain queued without launching AI"
    );
}

#[test]
fn sidebar_order_discussion_resolves_targets_builds_readonly_prompts_and_appends_reply_safely() {
    use crate::application::work::order_discussion_service::{
        append_agent_reply_to_question_cards, build_order_discussion_prompts,
        resolve_discussion_target_agent,
    };
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::orchestration::prompt_templates::PromptLocale;
    use crate::domain::project_doc::ProjectDoc;
    use crate::domain::work::planner::DynamicSpawnSpec;
    use crate::domain::work::{
        ApprovalPolicy, CreateWorkOrderInput, CreateWorkStageInput, CreateWorkUnitInput,
        UpdateWorkOrderMetaInput, WorkStageKind,
    };

    let (_dir, _db, svc) = make_test_work_service();
    let settings = svc.settings_repo.get("").unwrap();

    // Configure local small-model router + strong planning specialist
    let _local_router = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "点名小模型".to_string(),
            provider: "builtin".to_string(),
            title: "coordination".to_string(),
            personality: String::new(),
            avatar_emoji: "🧭".to_string(),
            avatar_color: "#111827".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "仅群聊点名".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let strong_planner = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "方案专家".to_string(),
            provider: "claude".to_string(),
            title: "planning".to_string(),
            personality: String::new(),
            avatar_emoji: "📐".to_string(),
            avatar_color: "#7c3aed".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: "严格守护架构边界与接口契约".to_string(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    let mut init_meta = serde_json::Map::new();
    init_meta.insert(
        "childRollups".to_string(),
        serde_json::json!([{
            "childOrderId": "wo_child_1",
            "childTitle": "IAM 子分支",
            "status": "delivered",
            "summary": "已完成 JWT 刷新与租户隔离",
            "artifactCount": 3,
            "deliveredAt": 1700000000.0
        }]),
    );
    init_meta.insert(
        "questionCards".to_string(),
        serde_json::json!([{
            "id": "qc_1",
            "code": "Q1",
            "title": "确认熔断阈值",
            "originalProblem": "下游支付超时是按 200ms 还是 500ms 熔断？",
            "initiatorName": "我",
            "understood": true,
            "agreed": false,
            "decided": false,
            "alignmentItems": [
                {"id": "al_1", "title": "保留幂等重试键", "status": "confirmed"},
                {"id": "al_2", "title": "确定超时阈值", "status": "pending"}
            ],
            "discussions": [
                {
                    "id": "dn_u1",
                    "authorName": "我",
                    "mode": "chief",
                    "content": "@我的主管 200ms 会不会误伤冷启动请求？",
                    "createdAt": 1700000001.0
                }
            ],
            "createdAt": 1700000000.0
        }]),
    );

    let order = svc
        .create_order(&CreateWorkOrderInput {
            title: "支付网关稳定性改造".to_string(),
            brief: "实现幂等支付回调与熔断策略".to_string(),
            approval_policy: ApprovalPolicy::Supervised,
            execution_mode: "single_agent".to_string(),
            task_meta: init_meta,
            stages: vec![CreateWorkStageInput {
                title: "回调实现".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![CreateWorkUnitInput {
                    title: "支付回调专员".to_string(),
                    driver_id: "knowledge_doc".to_string(),
                    agent_id: String::new(),
                    target_subdir: "services/payment".to_string(),
                    spawn_spec: Some(DynamicSpawnSpec {
                        name: "支付专员".to_string(),
                        role_key: "execution".to_string(),
                        specialty: "支付回调与熔断".to_string(),
                        template_id: "tpl_backend_dev".to_string(),
                        extra_prompt: String::new(),
                        skills: vec![],
                    }),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        })
        .unwrap();

    // 1. `@我的主管` (empty target_agent_id) resolves strong planner, excluding local `builtin` router
    let (chief_agent, is_chief) =
        resolve_discussion_target_agent(&svc.agent_repo, &settings, &order, "").unwrap();
    assert!(is_chief);
    assert_eq!(chief_agent.id, strong_planner.id);

    // 2. Explicit `@支付专员` resolves task-scoped ephemeral specialist seamlessly
    let ephem_id = order.stages[0].units[0].agent_id.clone();
    let (ephem_agent, is_chief_ephem) =
        resolve_discussion_target_agent(&svc.agent_repo, &settings, &order, &ephem_id).unwrap();
    assert!(!is_chief_ephem);
    assert_eq!(ephem_agent.id, ephem_id);

    // 3. Read-only prompts embed brief, rollup, linked doc, question card, and cited evidence
    let doc = ProjectDoc {
        id: 7,
        root_workspace_id: String::new(),
        parent_id: None,
        node_type: "doc".to_string(),
        sort_order: 0,
        title: "支付超时规范".to_string(),
        category: "contract".to_string(),
        context_weight: "core".to_string(),
        summary: String::new(),
        content: "P99 冷启动耗时约 320ms，建议阈值不低于 500ms。".to_string(),
        source_workspace_id: String::new(),
        source_workspace_name: String::new(),
        source_room_id: String::new(),
        source_room_name: String::new(),
        source_msg_id: None,
        author_name: "user".to_string(),
        version: 1,
        status: "published".to_string(),
        has_draft: false,
        draft_parent_id: None,
        draft_parent_set: false,
        draft_title: String::new(),
        draft_category: String::new(),
        draft_summary: String::new(),
        draft_content: String::new(),
        draft_updated_at: 0.0,
        created_at: 0.0,
        updated_at: 0.0,
    };
    let (sys, usr) = build_order_discussion_prompts(
        &order,
        &chief_agent,
        &[doc],
        "qc_1",
        "@我的主管 200ms 会不会误伤冷启动请求？",
        "支付超时规范",
        PromptLocale::ZhCn,
    );
    assert!(sys.contains("只读协作模式"));
    assert!(sys.contains("严格守护架构边界与接口契约"));
    assert!(usr.contains("已完成 JWT 刷新与租户隔离"));
    assert!(usr.contains("P99 冷启动耗时约 320ms"));
    assert!(usr.contains("确定超时阈值"));
    assert!(usr.contains("支付超时规范"));

    // 4. Simulate concurrent user edit while Agent was thinking, then append reply -> zero clobbering!
    let mut concurrent_cards = order
        .task_meta
        .get("questionCards")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap();
    concurrent_cards[0]
        .as_object_mut()
        .unwrap()
        .get_mut("discussions")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "dn_u2_concurrent",
            "authorName": "我",
            "mode": "participants",
            "content": "补充：高峰期也会有偶发抖动",
            "createdAt": 1700000005.0
        }));
    let mut patch = serde_json::Map::new();
    patch.insert(
        "questionCards".to_string(),
        serde_json::Value::Array(concurrent_cards),
    );
    svc.work_repo
        .update_order_meta(
            &order.id,
            &UpdateWorkOrderMetaInput {
                task_meta_patch: Some(patch),
                ..Default::default()
            },
        )
        .unwrap();

    let updated = append_agent_reply_to_question_cards(
        &svc.work_repo,
        &order.id,
        "qc_1",
        &chief_agent,
        true,
        "建议熔断阈值定为 500ms（避开 P99 320ms 冷启动抖动），并保持幂等重试键。",
        "支付超时规范",
        PromptLocale::ZhCn,
    )
    .unwrap();

    let final_discussions = updated
        .task_meta
        .get("questionCards")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("discussions"))
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(final_discussions.len(), 3);
    assert_eq!(
        final_discussions[1].get("id").and_then(|v| v.as_str()),
        Some("dn_u2_concurrent")
    );
    assert_eq!(
        final_discussions[2]
            .get("authorAgentId")
            .and_then(|v| v.as_str()),
        Some(strong_planner.id.as_str())
    );
    assert_eq!(
        final_discussions[2].get("mode").and_then(|v| v.as_str()),
        Some("chief")
    );
    assert!(final_discussions[2]
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap()
        .contains("500ms"));
}

#[test]
fn slice_2a_1b_work_service_drives_lifecycle_solely_through_execution_engine_with_zero_dual_scheduling()
{
    use crate::domain::agent::CreateAgentInput;
    use crate::domain::work::{
        ApprovalPolicy, CreateWorkOrderInput, CreateWorkStageInput, CreateWorkUnitInput,
        DeliverWorkOrderInput, IsolationMode, ReworkWorkOrderInput, WorkOrderStatus, WorkStageKind,
        WorkUnitStatus,
    };
    use rusqlite::params;

    let (_dir, db, svc) = make_test_work_service();
    let ag_a = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "Backend A".to_string(),
            provider: "claude".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "A".to_string(),
            avatar_color: "#111827".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    let ag_b = svc
        .agent_repo
        .create(&CreateAgentInput {
            name: "Backend B".to_string(),
            provider: "codex".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "B".to_string(),
            avatar_color: "#1456f0".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: vec![],
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();

    // 1. Create order in FullAuto -> schedules immediately onto ExecutionEngine!
    let order = svc
        .create_order(&CreateWorkOrderInput {
            title: "Unified Engine Lifecycle".to_string(),
            brief: "Verify 100% ExecutionEngine cutover".to_string(),
            root_workspace_id: String::new(),
            source_room_id: String::new(),
            source_msg_id: None,
            source_doc_ids: vec![],
            isolation_mode: IsolationMode::InPlace,
            approval_policy: ApprovalPolicy::FullAuto,
            max_rework_rounds: Some(2),
            execution_mode: "manual_stages".to_string(),
            stages: vec![
                CreateWorkStageInput {
                    title: "Produce".to_string(),
                    role_key: "execution".to_string(),
                    stage_kind: WorkStageKind::Produce,
                    units: vec![
                        CreateWorkUnitInput {
                            title: "Unit A".to_string(),
                            brief_override: "Build A".to_string(),
                            driver_id: "knowledge_doc".to_string(),
                            agent_id: ag_a.id.clone(),
                            ..Default::default()
                        },
                        CreateWorkUnitInput {
                            title: "Unit B".to_string(),
                            brief_override: "Build B".to_string(),
                            driver_id: "knowledge_doc".to_string(),
                            agent_id: ag_b.id.clone(),
                            ..Default::default()
                        },
                    ],
                },
                CreateWorkStageInput {
                    title: "Review".to_string(),
                    role_key: "review".to_string(),
                    stage_kind: WorkStageKind::Review,
                    units: vec![CreateWorkUnitInput {
                        title: "QA".to_string(),
                        brief_override: "Review A & B".to_string(),
                        driver_id: "knowledge_doc".to_string(),
                        agent_id: ag_a.id.clone(),
                        ..Default::default()
                    }],
                },
            ],
            ..Default::default()
        })
        .unwrap();

    let u_a = order.stages[0].units[0].id.clone();
    let u_b = order.stages[0].units[1].id.clone();
    let u_rev = order.stages[1].units[0].id.clone();

    let (run_1, run_1_status, bindings_cnt): (String, String, i64) = db
        .read_snapshot(|c| {
            let rid: String = c.query_row(
                "SELECT current_run_id FROM work_orders WHERE id = ?1",
                params![order.id],
                |r| r.get(0),
            )?;
            let st: String = c.query_row(
                "SELECT status FROM execution_runs WHERE run_id = ?1",
                params![rid],
                |r| r.get(0),
            )?;
            let bcnt: i64 = c.query_row(
                "SELECT COUNT(1) FROM work_node_bindings WHERE run_id = ?1 AND kind = 'unit'",
                params![rid],
                |r| r.get(0),
            )?;
            Ok((rid, st, bcnt))
        })
        .unwrap();
    assert!(!run_1.is_empty());
    assert_ne!(run_1_status, "cancelled");
    assert_eq!(bindings_cnt, 3);

    // 2. stop_order pauses via work_pause_requests + execution_runs.status = 'paused'
    let stopped = svc.stop_order(&order.id).unwrap();
    assert_eq!(stopped.status, WorkOrderStatus::Paused);
    let (paused_run_st, open_pauses): (String, i64) = db
        .read_snapshot(|c| {
            Ok((
                c.query_row(
                    "SELECT status FROM execution_runs WHERE run_id = ?1",
                    params![run_1],
                    |r| r.get(0),
                )?,
                c.query_row(
                    "SELECT COUNT(1) FROM work_pause_requests WHERE order_id = ?1 AND released_at IS NULL",
                    params![order.id],
                    |r| r.get(0),
                )?,
            ))
        })
        .unwrap();
    assert_eq!(paused_run_st, "paused");
    assert_eq!(open_pauses, 1);

    // 3. approve_or_resume releases pause and keeps the EXACT same run_1 active
    let resumed = svc.approve_or_resume(&order.id).unwrap();
    assert_eq!(resumed.status, WorkOrderStatus::Running);
    let (resumed_rid, resumed_st, remaining_pauses): (String, String, i64) = db
        .read_snapshot(|c| {
            let rid: String = c.query_row(
                "SELECT current_run_id FROM work_orders WHERE id = ?1",
                params![order.id],
                |r| r.get(0),
            )?;
            let st: String = c.query_row(
                "SELECT status FROM execution_runs WHERE run_id = ?1",
                params![rid],
                |r| r.get(0),
            )?;
            let open: i64 = c.query_row(
                "SELECT COUNT(1) FROM work_pause_requests WHERE order_id = ?1 AND released_at IS NULL",
                params![order.id],
                |r| r.get(0),
            )?;
            Ok((rid, st, open))
        })
        .unwrap();
    assert_eq!(resumed_rid, run_1);
    assert_ne!(resumed_st, "paused");
    assert_eq!(remaining_pauses, 0);

    // 4. Simulate run_1 completing -> ReadyToDeliver, then request directional rework ONLY on u_b!
    svc.work_repo
        .update_unit_state(&u_a, &WorkUnitStatus::Completed, Some(1), None, None, Some("A ok"), None)
        .unwrap();
    svc.work_repo
        .update_unit_state(&u_b, &WorkUnitStatus::Completed, Some(1), None, None, Some("B ok"), None)
        .unwrap();
    svc.work_repo
        .update_order_state(&order.id, &WorkOrderStatus::ReadyToDeliver, 1, 0, None)
        .unwrap();
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE execution_runs SET status = 'completed' WHERE run_id = ?1",
            params![run_1],
        )?;
        Ok(())
    })
    .unwrap();

    let reworked = svc
        .request_rework(
            &order.id,
            &ReworkWorkOrderInput {
                feedback: "Fix edge case in B only".to_string(),
                target_unit_ids: vec![u_b.clone()],
            },
        )
        .unwrap();
    assert_eq!(reworked.status, WorkOrderStatus::Running);
    assert_eq!(reworked.rework_count, 1);

    let (run_2, prev_rid, run_2_nodes): (String, Option<String>, Vec<String>) = db
        .read_snapshot(|c| {
            let rid: String = c.query_row(
                "SELECT current_run_id FROM work_orders WHERE id = ?1",
                params![order.id],
                |r| r.get(0),
            )?;
            let prev: Option<String> = c.query_row(
                "SELECT previous_run_id FROM execution_runs WHERE run_id = ?1",
                params![rid],
                |r| r.get(0),
            )?;
            let mut stmt = c.prepare(
                "SELECT node_id FROM execution_node_runs WHERE run_id = ?1 ORDER BY node_id ASC",
            )?;
            let nodes: Vec<String> = stmt
                .query_map(params![rid], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((rid, prev, nodes))
        })
        .unwrap();
    assert_ne!(run_2, run_1);
    assert_eq!(prev_rid.as_deref(), Some(run_1.as_str()));
    assert!(run_2_nodes.contains(&format!("unit:{u_b}")));
    assert!(run_2_nodes.contains(&format!("unit:{u_rev}")));
    assert!(
        !run_2_nodes.contains(&format!("unit:{u_a}")),
        "Directional rework must NEVER re-schedule already-completed sibling Unit A"
    );

    // 5. cancel_order marks run_2 cancelled in ExecutionEngine
    let cancelled = svc.cancel_order(&order.id, false).unwrap();
    assert_eq!(cancelled.status, WorkOrderStatus::Cancelled);
    let run_2_status: String = db
        .read_snapshot(|c| {
            c.query_row(
                "SELECT status FROM execution_runs WHERE run_id = ?1",
                params![run_2],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(run_2_status, "cancelled");

    // 6. Verify P0-10 deliver_order persists idempotent `deliver` operation receipt in SQLite
    let order2 = svc
        .create_order(&CreateWorkOrderInput {
            title: "Delivery Receipt Order".to_string(),
            brief: "Check P0-10 ledger".to_string(),
            root_workspace_id: String::new(),
            source_room_id: String::new(),
            source_msg_id: None,
            source_doc_ids: vec![],
            isolation_mode: IsolationMode::InPlace,
            approval_policy: ApprovalPolicy::Supervised,
            max_rework_rounds: Some(2),
            execution_mode: "manual_stages".to_string(),
            stages: vec![CreateWorkStageInput {
                title: "Produce".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![CreateWorkUnitInput {
                    title: "Report".to_string(),
                    driver_id: "knowledge_doc".to_string(),
                    agent_id: ag_a.id.clone(),
                    ..Default::default()
                }],
            }],
            ..Default::default()
        })
        .unwrap();
    svc.work_repo
        .update_order_state(&order2.id, &WorkOrderStatus::ReadyToDeliver, 0, 0, None)
        .unwrap();
    let deliv = svc
        .deliver_order(
            &order2.id,
            &DeliverWorkOrderInput {
                mode: "squash".to_string(),
                commit_message: String::new(),
                apply_deletes: false,
                cleanup_sandboxes: true,
                target_subdir: String::new(),
            },
        )
        .unwrap();
    assert_eq!(deliv.order.status, WorkOrderStatus::Delivered);
    let deliver_ops: i64 = db
        .read_snapshot(|c| {
            c.query_row(
                "SELECT COUNT(1) FROM execution_operations
                 WHERE owner_kind = 'work' AND owner_id = ?1 AND handler = 'deliver' AND status = 'done'",
                params![order2.id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(deliver_ops, 1);
}
