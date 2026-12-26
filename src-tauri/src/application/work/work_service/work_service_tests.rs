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
