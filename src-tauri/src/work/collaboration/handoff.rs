use rusqlite::{params, Connection, OptionalExtension};

use crate::execution::wire::{
    decode_strict_str, encode_strict, OperationInput, OperationReceipt, V1,
};
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupHandoffClaim {
    pub operation_id: String,
    pub already_dispatched: bool,
    pub routing_request_id: String,
}

/// Idempotent `(room_id, conclusion_msg_id)` group handoff ledger (`3.3`).
/// Guarantees restarting Core after a room conclusion never wakes group admin handoff twice.
pub fn claim_or_get_group_handoff(
    db: &Database,
    space_id: &str,
    order_id: &str,
    room_id: &str,
    conclusion_msg_id: i64,
) -> AppResult<GroupHandoffClaim> {
    let op_key = format!("group_handoff:{room_id}:{conclusion_msg_id}");
    let now = now_epoch();

    db.write_tx(|tx| {
        let existing: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT operation_id, receipt_json
                 FROM execution_operations
                 WHERE space_id = ?1
                   AND owner_kind = 'work'
                   AND owner_id = ?2
                   AND operation_key = ?3
                   AND handler = 'group_handoff'
                   AND target_kind = 'room'
                   AND target_id = ?4",
                params![space_id, order_id, op_key, room_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        if let Some((op_id, receipt_json)) = existing {
            let routing_req = receipt_json
                .as_deref()
                .and_then(|raw| decode_strict_str::<OperationReceipt>(raw).ok())
                .and_then(|rec| match rec {
                    OperationReceipt::GroupHandoff {
                        routing_request_id, ..
                    } => Some(routing_request_id),
                    _ => None,
                })
                .unwrap_or_else(|| op_id.clone());
            return Ok(GroupHandoffClaim {
                operation_id: op_id,
                already_dispatched: true,
                routing_request_id: routing_req,
            });
        }

        let op_id = uid("op");
        let routing_request_id = uid("handoff");
        let input_json = encode_strict(&OperationInput::GroupHandoff {
            v: V1,
            room_id: room_id.to_string(),
            conclusion_msg_id,
            ready_at: now,
        })
        .map_err(|e| AppError::internal(format!("encode GroupHandoff input: {e}")))?;

        let receipt_json = encode_strict(&OperationReceipt::GroupHandoff {
            v: V1,
            conclusion_msg_id,
            routing_request_id: routing_request_id.clone(),
            turn_id: None,
            outcome: Some("dispatched".to_string()),
        })
        .map_err(|e| AppError::internal(format!("encode GroupHandoff receipt: {e}")))?;

        tx.execute(
            "INSERT INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'work', ?3, ?4, 'group_handoff', 'room', ?5, ?6, 'done', 1, 'core', ?7, NULL, ?8, ?8)",
            params![
                op_id,
                space_id,
                order_id,
                op_key,
                room_id,
                input_json,
                receipt_json,
                now
            ],
        )?;

        Ok(GroupHandoffClaim {
            operation_id: op_id,
            already_dispatched: false,
            routing_request_id,
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExperienceDistillDecision {
    AlreadySettled { receipt_id: String },
    ShouldRun { operation_id: String },
}

/// Check or claim the post-delivery experience distillation operation (`3.3`).
/// When distillation validly yields zero lessons, callers invoke `mark_experience_distill_done`
/// with `skipped_empty = true` so Core restarts NEVER re-invoke the LLM for an empty result!
pub fn claim_experience_distill(
    db: &Database,
    space_id: &str,
    order_id: &str,
    decision_id: &str,
) -> AppResult<ExperienceDistillDecision> {
    let op_key = format!("experience_distill:{order_id}:{decision_id}");
    let now = now_epoch();

    db.write_tx(|tx| {
        let existing: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT operation_id, status, receipt_json
                 FROM execution_operations
                 WHERE space_id = ?1
                   AND owner_kind = 'work'
                   AND owner_id = ?2
                   AND operation_key = ?3
                   AND handler = 'experience_distill'
                   AND target_kind = 'order'
                   AND target_id = ?2",
                params![space_id, order_id, op_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        if let Some((op_id, status, receipt_json)) = existing {
            if status == "done" {
                let receipt_id = receipt_json
                    .as_deref()
                    .and_then(|raw| decode_strict_str::<OperationReceipt>(raw).ok())
                    .and_then(|rec| match rec {
                        OperationReceipt::Notify { receipt_id, .. } => Some(receipt_id),
                        _ => None,
                    })
                    .unwrap_or_else(|| "done".to_string());
                return Ok(ExperienceDistillDecision::AlreadySettled { receipt_id });
            }
            return Ok(ExperienceDistillDecision::ShouldRun {
                operation_id: op_id,
            });
        }

        let op_id = uid("op");
        let input_json = encode_strict(&OperationInput::Notify {
            v: V1,
            event_id: op_key.clone(),
            purpose: "experience_distill".to_string(),
            payload_ref: format!("order:{order_id}"),
        })
        .map_err(|e| AppError::internal(format!("encode experience distill input: {e}")))?;

        tx.execute(
            "INSERT INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'work', ?3, ?4, 'experience_distill', 'order', ?3, ?5, 'sent', 1, 'core', NULL, NULL, ?6, ?6)",
            params![op_id, space_id, order_id, op_key, input_json, now],
        )?;

        Ok(ExperienceDistillDecision::ShouldRun {
            operation_id: op_id,
        })
    })
}

/// Persist terminal completion for experience distillation (`skipped_empty` or `saved:<count>`).
pub fn mark_experience_distill_done(
    db: &Database,
    operation_id: &str,
    saved_count: usize,
) -> AppResult<()> {
    let receipt_label = if saved_count == 0 {
        "done:skipped".to_string()
    } else {
        format!("done:saved:{saved_count}")
    };
    let receipt_json = encode_strict(&OperationReceipt::Notify {
        v: V1,
        event_id: operation_id.to_string(),
        receipt_id: receipt_label,
    })
    .map_err(|e| AppError::internal(format!("encode distill receipt: {e}")))?;
    let now = now_epoch();

    db.write_tx(|tx| {
        tx.execute(
            "UPDATE execution_operations
             SET status = 'done', receipt_json = ?2, revision = revision + 1, updated_at = ?3
             WHERE operation_id = ?1",
            params![operation_id, receipt_json, now],
        )?;
        Ok(())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentRollupStatus {
    pub parent_order_id: String,
    pub total_children: usize,
    pub settled_children: usize,
    pub pending_local_nodes: usize,
    pub ready_to_settle: bool,
}

/// Evaluate hybrid parent settlement inside a write transaction (`3.3` / `4.1`):
/// A hybrid parent order is ready to settle ONLY when BOTH all owned child orders
/// AND all local execution nodes on its current run have settled!
pub fn update_parent_summary_in_tx(
    conn: &Connection,
    space_id: &str,
    parent_order_id: &str,
    now: f64,
) -> AppResult<ParentRollupStatus> {
    let mut stmt = conn.prepare(
        "SELECT status FROM work_orders
         WHERE space_id = ?1 AND parent_order_id = ?2",
    )?;
    let child_statuses: Vec<String> = stmt
        .query_map(params![space_id, parent_order_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;

    let total_children = child_statuses.len();
    let settled_children = child_statuses
        .iter()
        .filter(|s| matches!(s.as_str(), "delivered" | "cancelled" | "failed"))
        .count();

    let current_run_id: Option<String> = conn
        .query_row(
            "SELECT current_run_id FROM work_orders WHERE id = ?1",
            params![parent_order_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    let pending_local_nodes: usize = if let Some(ref rid) = current_run_id {
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(1) FROM execution_node_runs
             WHERE run_id = ?1 AND status NOT IN ('completed','failed','skipped','cancelled')",
            params![rid],
            |r| r.get(0),
        )?;
        cnt.max(0) as usize
    } else {
        0
    };

    let ready_to_settle =
        total_children > 0 && settled_children == total_children && pending_local_nodes == 0;

    let summary = format!(
        "children {settled_children}/{total_children}, pending_local_nodes {pending_local_nodes}"
    );
    conn.execute(
        "UPDATE work_orders
         SET delivery_summary = CASE WHEN TRIM(delivery_summary) = '' THEN ?2 ELSE delivery_summary END,
             order_revision = order_revision + 1,
             updated_at = ?3
         WHERE id = ?1",
        params![parent_order_id, summary, now],
    )?;

    Ok(ParentRollupStatus {
        parent_order_id: parent_order_id.to_string(),
        total_children,
        settled_children,
        pending_local_nodes,
        ready_to_settle,
    })
}
