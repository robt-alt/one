use std::sync::Arc;

use rusqlite::params;

use crate::domain::work::{
    ApprovalPolicy, EffectLevel, IsolationMode, WorkOrder, WorkOrderStatus, WorkStage,
    WorkStageKind, WorkStageStatus, WorkUnit, WorkUnitStatus,
};
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{ExecutorRegistry, SystemClock};
use crate::execution::wire::{CommandResult, RecoveryMode};
use crate::infra::sqlite::Database;
use crate::work::executor::HumanNodeExecutor;
use crate::work::intake::{
    record_work_proposal_in_tx, record_work_rejection_in_tx, OrderLinkKind, WorkIntakeService,
};

fn seed_order_with_unit(db: &Database, order_id: &str, unit_id: &str) -> WorkOrder {
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO work_orders (
                id, space_id, title, brief, root_workspace_id, status,
                current_stage_index, created_at, updated_at
             ) VALUES (
                ?1, 'space_default', 'Demo Order', 'Deliver report', 'ws_1', 'running',
                0, 100.0, 100.0
             )",
            params![order_id],
        )?;
        tx.execute(
            "INSERT INTO work_stages (id, order_id, stage_index, title, role_key, stage_kind, status, created_at, updated_at)
             VALUES ('st_1', ?1, 0, 'Stage 1', 'research', 'produce', 'pending', 100.0, 100.0)",
            params![order_id],
        )?;
        tx.execute(
            "INSERT INTO work_units (
                id, order_id, stage_id, title, workspace_id, target_cwd, driver_id,
                agent_id, status, created_at, updated_at
             ) VALUES (
                ?1, ?2, 'st_1', 'Unit 1', 'ws_1', '/tmp', 'knowledge_doc',
                'ag_1', 'pending', 100.0, 100.0
             )",
            params![unit_id, order_id],
        )?;
        Ok(())
    })
    .expect("seed order");

    WorkOrder {
        id: order_id.to_string(),
        space_id: "space_default".to_string(),
        title: "Demo Order".to_string(),
        brief: "Deliver report".to_string(),
        root_workspace_id: "ws_1".to_string(),
        approval_policy: ApprovalPolicy::default(),
        status: WorkOrderStatus::Running,
        isolation_mode: IsolationMode::default(),
        effect_level: EffectLevel::ReadOnly,
        max_rework_rounds: 2,
        created_at: 100.0,
        updated_at: 100.0,
        stages: vec![WorkStage {
            id: "st_1".to_string(),
            order_id: order_id.to_string(),
            stage_index: 0,
            title: "Stage 1".to_string(),
            role_key: "research".to_string(),
            stage_kind: WorkStageKind::Produce,
            status: WorkStageStatus::Pending,
            join_summary: String::new(),
            created_at: 100.0,
            updated_at: 100.0,
            units: vec![WorkUnit {
                id: unit_id.to_string(),
                order_id: order_id.to_string(),
                stage_id: "st_1".to_string(),
                title: "Unit 1".to_string(),
                brief_override: String::new(),
                workspace_id: "ws_1".to_string(),
                target_cwd: "/tmp".to_string(),
                driver_id: "knowledge_doc".to_string(),
                agent_id: "ag_1".to_string(),
                provider_session_id: String::new(),
                sandbox_path: String::new(),
                sandbox_meta: Default::default(),
                status: WorkUnitStatus::Pending,
                current_round: 0,
                retry_count: 0,
                summary: String::new(),
                error: String::new(),
                created_at: 100.0,
                updated_at: 100.0,
                checkpoints: vec![],
                latest_artifacts: vec![],
                latest_verification: None,
                activity_steps: vec![],
            }],
            reviews: vec![],
        }],
        ..WorkOrder::default()
    }
}

#[test]
fn a31_a32_proposal_and_rejection_create_zero_orders_and_replay_idempotently() {
    let db = Database::open_in_memory().expect("db");

    let prop = db
        .write_tx(|tx| {
            record_work_proposal_in_tx(
                tx,
                "space_default",
                "chat",
                "req_prop_1",
                "ag_chief",
                "prop_1",
                "room_1",
                42,
                "topic_a",
                "ref_1",
                1000.0,
            )
        })
        .expect("record proposal");
    assert!(matches!(prop, CommandResult::Proposal { .. }));

    // Replaying identical request_id returns same proposal idempotently
    let prop_replay = db
        .write_tx(|tx| {
            record_work_proposal_in_tx(
                tx,
                "space_default",
                "chat",
                "req_prop_1",
                "ag_chief",
                "prop_1",
                "room_1",
                42,
                "topic_a",
                "ref_1",
                1005.0,
            )
        })
        .expect("replay proposal");
    assert_eq!(prop, prop_replay);

    // Rejecting proposal records Rejected receipt and creates 0 work_orders
    let rej = db
        .write_tx(|tx| {
            record_work_rejection_in_tx(
                tx,
                "space_default",
                "chat",
                "req_rej_1",
                "user",
                "prop_1",
                "room_1",
                43,
                "topic_a",
                Some("Not needed yet".to_string()),
                1010.0,
            )
        })
        .expect("reject");
    assert!(matches!(rej, CommandResult::Rejected { .. }));

    let order_count: i64 = db
        .read_snapshot(|c| c.query_row("SELECT COUNT(1) FROM work_orders", [], |r| r.get(0)).map_err(Into::into))
        .unwrap();
    assert_eq!(order_count, 0);

    // OrderLinkKind distinguishes ownership vs independent peer review
    assert_eq!(OrderLinkKind::classify("wo_parent", ""), Some(OrderLinkKind::OwnedChild));
    assert!(OrderLinkKind::OwnedChild.cascades_pause());
    assert_eq!(
        OrderLinkKind::classify("", "wo_target"),
        Some(OrderLinkKind::IndependentReview)
    );
    assert!(!OrderLinkKind::IndependentReview.cascades_pause());
}

#[test]
fn start_or_attach_order_run_enforces_single_active_cas_and_binds_units() {
    let db = Database::open_in_memory().expect("db");
    let order = seed_order_with_unit(&db, "wo_single_1", "wu_1");
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(HumanNodeExecutor));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        Arc::new(SystemClock::new()),
        "boot_intake",
    ));
    let intake = WorkIntakeService::new(db.clone(), engine);

    let first = intake
        .start_or_attach_order_run(&order, "desktop", "req_start_1", "user", RecoveryMode::SmartAuto)
        .expect("first start");
    assert!(!first.attached_existing);
    assert_eq!(first.bound_nodes, 1);

    // Second launch (different request_id simulating StartChild vs manual race) attaches to SAME run!
    let second = intake
        .start_or_attach_order_run(&order, "child", "req_start_2", "system", RecoveryMode::SmartAuto)
        .expect("second attach");
    assert!(second.attached_existing);
    assert_eq!(second.run_id, first.run_id);

    // Verify `work_orders.current_run_id` and `work_node_bindings` persisted atomically
    let (cur_run, binding_count): (Option<String>, i64) = db
        .read_snapshot(|c| {
            let rid: Option<String> = c.query_row(
                "SELECT current_run_id FROM work_orders WHERE id = 'wo_single_1'",
                [],
                |r| r.get(0),
            )?;
            let cnt: i64 = c.query_row(
                "SELECT COUNT(1) FROM work_node_bindings WHERE run_id = ?1 AND unit_id = 'wu_1'",
                params![first.run_id],
                |r| r.get(0),
            )?;
            Ok((rid, cnt))
        })
        .unwrap();
    assert_eq!(cur_run.as_deref(), Some(first.run_id.as_str()));
    assert_eq!(binding_count, 1);
}
