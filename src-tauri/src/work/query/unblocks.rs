use rusqlite::{params, Connection};
use std::collections::BTreeMap;

use crate::execution::capacity::UnblockFact;
use crate::execution::wire::{decode_strict_str, Binding, InputRef, WaitScope};
use crate::shared::error::AppResult;

/// Compute domain `UnblockFact`s for upstream producer nodes within `space_id` by reading open
/// `execution_waits(reason='dependency')` and `work_node_bindings` (`N-P1-03`).
///
/// The resulting map is keyed by `(producer_run_id, producer_node_id)` so `work/` feeds purely
/// read-only facts into `execution::capacity::CapacityCandidate.unblocks` while `execution/`
/// stays 100% business-agnostic.
pub fn compute_work_unblock_facts_in_tx(
    conn: &Connection,
    space_id: &str,
) -> AppResult<BTreeMap<(String, String), Vec<UnblockFact>>> {
    let mut result: BTreeMap<(String, String), Vec<UnblockFact>> = BTreeMap::new();

    // 1. Inspect open dependency waits inside `space_id` (e.g. a downstream node or child run
    //    waiting on a missing upstream output) and attribute UnblockFact to the upstream producer node.
    let mut wait_stmt = conn.prepare(
        "SELECT w.run_id, r.source_kind, r.source_id, w.scope_json, r.plan_version
         FROM execution_waits AS w
         JOIN execution_runs AS r ON r.run_id = w.run_id
         WHERE r.space_id = ?1
           AND w.status = 'open'
           AND w.reason = 'dependency'",
    )?;
    let wait_rows = wait_stmt.query_map(params![space_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;

    for item in wait_rows {
        let (run_id, source_kind, source_id, scope_json, plan_version) = item?;
        let Ok(WaitScope::Dependency { required, .. }) = decode_strict_str::<WaitScope>(&scope_json)
        else {
            continue;
        };
        let blocked_target_id = format!("{source_kind}/{source_id}");
        for req in required {
            if let InputRef::Upstream { node_id, output } = req {
                result
                    .entry((run_id.clone(), node_id))
                    .or_default()
                    .push(UnblockFact {
                        blocked_target_id: blocked_target_id.clone(),
                        missing_output: output,
                        binding_revision: plan_version,
                    });
            }
        }
    }
    drop(wait_stmt);

    // 2. Inspect child order bindings (`work_node_bindings`) whose `start_requirements` point to an
    //    unfinished parent node in `space_id` while the child order is waiting to start.
    let mut bind_stmt = conn.prepare(
        "SELECT b.run_id, b.child_order_id, b.binding_json
         FROM work_node_bindings AS b
         JOIN execution_runs AS r ON r.run_id = b.run_id
         JOIN work_orders AS child ON child.id = b.child_order_id
         WHERE r.space_id = ?1
           AND b.kind IN ('owned', 'reference')
           AND b.child_order_id IS NOT NULL
           AND child.status NOT IN ('delivered', 'cancelled', 'failed')",
    )?;
    let bind_rows = bind_stmt.query_map(params![space_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;

    for item in bind_rows {
        let (parent_run_id, child_order_id, binding_json) = item?;
        let Ok(binding) = decode_strict_str::<Binding>(&binding_json) else {
            continue;
        };
        let blocked_target_id = format!("work/{child_order_id}");
        for req in &binding.start_requirements {
            // Only emit an unblock fact when the required upstream parent node is NOT yet completed.
            let node_status: Option<String> = conn
                .query_row(
                    "SELECT status FROM execution_node_runs WHERE run_id = ?1 AND node_id = ?2",
                    params![&parent_run_id, &req.node_id],
                    |r| r.get(0),
                )
                .ok();
            if node_status.as_deref() != Some("completed") {
                let missing_output = req
                    .output
                    .clone()
                    .unwrap_or_else(|| format!("{:?}", req.kind).to_ascii_lowercase());
                let entry = result
                    .entry((parent_run_id.clone(), req.node_id.clone()))
                    .or_default();
                let dup = entry.iter().any(|f| {
                    f.blocked_target_id == blocked_target_id && f.missing_output == missing_output
                });
                if !dup {
                    entry.push(UnblockFact {
                        blocked_target_id: blocked_target_id.clone(),
                        missing_output,
                        binding_revision: binding.plan_version,
                    });
                }
            }
        }
    }

    Ok(result)
}
