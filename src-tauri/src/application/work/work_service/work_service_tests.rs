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
