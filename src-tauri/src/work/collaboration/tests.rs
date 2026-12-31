use std::collections::BTreeMap;

use rusqlite::params;

use crate::infra::sqlite::Database;
use crate::work::collaboration::{
    claim_experience_distill, claim_or_get_group_handoff, commit_room_reporting_idempotent,
    mark_experience_distill_done, update_parent_summary_in_tx, ExperienceDistillDecision,
    RoomReportRequest,
};

fn seed_room(db: &Database, room_id: &str) {
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO rooms (id, name, kind, chat_mode, space_id, created_at, updated_at)
             VALUES (?1, 'Test Room', 'group', 'group', 'space_default', 100.0, 100.0)",
            params![room_id],
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn roomless_and_room_backed_reporting_are_strictly_idempotent_with_zero_duplicates() {
    let db = Database::open_in_memory().unwrap();
    seed_room(&db, "room_col_1");

    // 1. Roomless work order performs ZERO room_docs / messages writes
    let roomless = commit_room_reporting_idempotent(
        &db,
        &RoomReportRequest {
            space_id: "space_default".to_string(),
            order_id: "wo_roomless".to_string(),
            decision_id: "dec_1".to_string(),
            room_id: String::new(),
            sender_id: "ag_1".to_string(),
            sender_name: "Agent".to_string(),
            doc_title: Some("Should not write".to_string()),
            doc_content: Some("Body".to_string()),
            chat_digest: "Summary".to_string(),
            purpose: "delivery".to_string(),
            outputs: BTreeMap::new(),
        },
    )
    .expect("roomless report");
    assert!(roomless.skipped_roomless);
    assert!(roomless.conclusion_msg_id.is_none());

    let (doc_cnt_0, msg_cnt_0): (i64, i64) = db
        .read_snapshot(|c| {
            Ok((
                c.query_row("SELECT COUNT(1) FROM room_docs", [], |r| r.get(0))?,
                c.query_row("SELECT COUNT(1) FROM messages", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    assert_eq!((doc_cnt_0, msg_cnt_0), (0, 0));

    // 2. Room-backed order writes RoomDoc + Message + backfills source_msg_id atomically
    let req = RoomReportRequest {
        space_id: "space_default".to_string(),
        order_id: "wo_room_1".to_string(),
        decision_id: "dec_2".to_string(),
        room_id: "room_col_1".to_string(),
        sender_id: "ag_1".to_string(),
        sender_name: "Architect".to_string(),
        doc_title: Some("最终交付方案".to_string()),
        doc_content: Some("# 方案详情\n完整结论内容".to_string()),
        chat_digest: "已完成交付并归档文档。".to_string(),
        purpose: "delivery".to_string(),
        outputs: BTreeMap::new(),
    };
    let first = commit_room_reporting_idempotent(&db, &req).expect("first room report");
    assert!(!first.replayed);
    assert!(first.doc_id.is_some());
    assert!(first.conclusion_msg_id.is_some());

    // Verify source_msg_id backfilled atomically
    let linked_msg_id: Option<i64> = db
        .read_snapshot(|c| {
            c.query_row(
                "SELECT source_msg_id FROM room_docs WHERE id = ?1",
                params![first.doc_id.unwrap()],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(linked_msg_id, first.conclusion_msg_id);

    // Replay same (order_id, decision_id) -> zero duplicate docs or messages!
    let replay = commit_room_reporting_idempotent(&db, &req).expect("replay room report");
    assert!(replay.replayed);
    assert_eq!(replay.conclusion_msg_id, first.conclusion_msg_id);
    assert_eq!(replay.doc_id, first.doc_id);

    let (doc_cnt_1, msg_cnt_1): (i64, i64) = db
        .read_snapshot(|c| {
            Ok((
                c.query_row("SELECT COUNT(1) FROM room_docs", [], |r| r.get(0))?,
                c.query_row("SELECT COUNT(1) FROM messages", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    assert_eq!((doc_cnt_1, msg_cnt_1), (1, 1));

    // 3. Group handoff deduplicates by (room_id, conclusion_msg_id)
    let h1 = claim_or_get_group_handoff(
        &db,
        "space_default",
        "wo_room_1",
        "room_col_1",
        first.conclusion_msg_id.unwrap(),
    )
    .unwrap();
    assert!(!h1.already_dispatched);
    let h2 = claim_or_get_group_handoff(
        &db,
        "space_default",
        "wo_room_1",
        "room_col_1",
        first.conclusion_msg_id.unwrap(),
    )
    .unwrap();
    assert!(h2.already_dispatched);
    assert_eq!(h1.routing_request_id, h2.routing_request_id);
}

#[test]
fn empty_experience_distillation_persists_skipped_marker_and_hybrid_parent_checks_both_children_and_local_nodes()
{
    let db = Database::open_in_memory().unwrap();

    // 1. Valid empty distillation records `done:skipped`; subsequent restart skips LLM completely
    let d1 = claim_experience_distill(&db, "space_default", "wo_exp_1", "dec_9").unwrap();
    let op_id = match d1 {
        ExperienceDistillDecision::ShouldRun { operation_id } => operation_id,
        other => panic!("expected ShouldRun, got {other:?}"),
    };
    mark_experience_distill_done(&db, &op_id, 0).unwrap();

    let d2 = claim_experience_distill(&db, "space_default", "wo_exp_1", "dec_9").unwrap();
    assert_eq!(
        d2,
        ExperienceDistillDecision::AlreadySettled {
            receipt_id: "done:skipped".to_string()
        }
    );

    // 2. Hybrid parent order checks BOTH children AND pending local execution nodes
    db.write_tx(|tx| {
        for (oid, parent, status) in [
            ("wo_parent", "", "running"),
            ("wo_child_1", "wo_parent", "delivered"),
            ("wo_child_2", "wo_parent", "running"),
        ] {
            tx.execute(
                "INSERT INTO work_orders (
                    id, space_id, title, brief, root_workspace_id, status,
                    parent_order_id, created_at, updated_at
                 ) VALUES (
                    ?1, 'space_default', ?1, 'goal', 'ws_1', ?3, ?2, 100.0, 100.0
                 )",
                params![oid, parent, status],
            )?;
        }
        Ok(())
    })
    .unwrap();

    let rollup_partial = db
        .write_tx(|tx| update_parent_summary_in_tx(tx, "space_default", "wo_parent", 200.0))
        .unwrap();
    assert_eq!(rollup_partial.total_children, 2);
    assert_eq!(rollup_partial.settled_children, 1);
    assert!(!rollup_partial.ready_to_settle);

    // Settle second child -> now ready_to_settle == true when no pending local nodes exist!
    let rollup_done = db
        .write_tx(|tx| {
            tx.execute(
                "UPDATE work_orders SET status = 'delivered' WHERE id = 'wo_child_2'",
                [],
            )?;
            update_parent_summary_in_tx(tx, "space_default", "wo_parent", 210.0)
        })
        .unwrap();
    assert_eq!(rollup_done.settled_children, 2);
    assert!(rollup_done.ready_to_settle);

    // Hybrid check: all children settled, BUT a local execution node on parent's current_run_id
    // is still `running` -> `ready_to_settle` MUST stay `false` until local node settles!
    let rollup_blocked_by_local = db
        .write_tx(|tx| {
            tx.execute(
                "INSERT INTO execution_runs (
                    run_id, space_id, source_kind, source_id, request_id, plan_version, status,
                    revision, scope_json, inputs_json, config_json, pause_sources_json,
                    created_at, updated_at
                 ) VALUES (
                    'wrun_parent', 'space_default', 'work', 'wo_parent', 'req_p', 1, 'running',
                    1, '{}', '{}', '{}', '[]', 215.0, 215.0
                 )",
                [],
            )?;
            tx.execute(
                "INSERT INTO execution_plans (
                    run_id, plan_version, format_version, base_version, plan_json, decision_json, created_at
                 ) VALUES ('wrun_parent', 1, 1, NULL, '{}', '{}', 215.0)",
                [],
            )?;
            tx.execute(
                "INSERT INTO execution_node_runs (
                    run_id, node_id, generation, revision, status, wait_seq, updated_at
                 ) VALUES ('wrun_parent', 'n_synth', 1, 1, 'running', 0, 215.0)",
                [],
            )?;
            tx.execute(
                "UPDATE work_orders SET current_run_id = 'wrun_parent' WHERE id = 'wo_parent'",
                [],
            )?;
            update_parent_summary_in_tx(tx, "space_default", "wo_parent", 216.0)
        })
        .unwrap();
    assert_eq!(rollup_blocked_by_local.pending_local_nodes, 1);
    assert!(!rollup_blocked_by_local.ready_to_settle);

    let rollup_after_local_done = db
        .write_tx(|tx| {
            tx.execute(
                "UPDATE execution_node_runs SET status = 'completed' WHERE run_id = 'wrun_parent' AND node_id = 'n_synth'",
                [],
            )?;
            update_parent_summary_in_tx(tx, "space_default", "wo_parent", 220.0)
        })
        .unwrap();
    assert_eq!(rollup_after_local_done.pending_local_nodes, 0);
    assert!(rollup_after_local_done.ready_to_settle);
}
