use rusqlite::{params, Connection, OptionalExtension};

use crate::shared::error::{AppError, AppResult};

/// N-P1-07 mutual exclusion check before restoring an old checkpoint:
/// Rejects restore when an open `approval` wait on the order's active run or an in-flight
/// `deliver` / `restore_checkpoint` operation still depends on this order or unit!
pub fn check_restore_checkpoint_conflicts_in_tx(
    conn: &Connection,
    space_id: &str,
    order_id: &str,
    unit_id: &str,
) -> AppResult<()> {
    let run_id: Option<String> = conn
        .query_row(
            "SELECT current_run_id FROM work_orders WHERE id = ?1 AND space_id = ?2",
            params![order_id, space_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    if let Some(rid) = run_id {
        let open_approvals: i64 = conn.query_row(
            "SELECT COUNT(1) FROM execution_waits
             WHERE run_id = ?1 AND status = 'open' AND reason = 'approval'",
            params![rid],
            |r| r.get(0),
        )?;
        if open_approvals > 0 {
            return Err(AppError::with_detail(
                "work.restore_blocked_by_active_decision",
                "Cannot restore checkpoint while an approval decision is pending; reject or withdraw the approval first",
            ));
        }

        // Reject if any active attempt currently owns this unit node
        let active_unit_attempts: i64 = conn.query_row(
            "SELECT COUNT(1) FROM execution_attempts AS a
             JOIN work_node_bindings AS b ON b.run_id = a.run_id AND b.node_id = a.node_id
             WHERE b.run_id = ?1 AND b.unit_id = ?2
               AND a.phase IN ('claimed','started','waiting','unknown')",
            params![rid, unit_id],
            |r| r.get(0),
        )?;
        if active_unit_attempts > 0 {
            return Err(AppError::with_detail(
                "work.restore_blocked_by_active_attempt",
                "Cannot restore checkpoint while the target unit is still executing",
            ));
        }
    }

    let pending_ops: i64 = conn.query_row(
        "SELECT COUNT(1) FROM execution_operations
         WHERE space_id = ?1
           AND owner_kind = 'order' AND owner_id = ?2
           AND handler IN ('deliver', 'restore_checkpoint')
           AND status IN ('pending', 'sent', 'unknown', 'retry')",
        params![space_id, order_id],
        |r| r.get(0),
    )?;
    if pending_ops > 0 {
        return Err(AppError::with_detail(
            "work.restore_blocked_by_inflight_operation",
            "Cannot restore checkpoint while a delivery or restore operation is in flight or unverified",
        ));
    }

    Ok(())
}
