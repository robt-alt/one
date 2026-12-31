use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeSet, VecDeque};

use crate::execution::ports::NodeKind;
use crate::execution::store;
use crate::execution::wire::{
    decode_strict_str, encode_strict, PauseMode, PauseSource, PauseSummary, PauseTarget, V1,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::work::query::sync_order_projection_in_tx;

/// Collect `root_order_id` and all owned descendant order IDs inside `space_id` (including
/// unplanned child orders where `current_run_id IS NULL`), using `NULLIF(TRIM(parent_order_id),'')`
/// and cycle protection (N-P0-03 / A254–A258).
pub fn collect_owned_subtree_in_tx(
    conn: &Connection,
    space_id: &str,
    root_order_id: &str,
) -> AppResult<Vec<String>> {
    let mut visited = BTreeSet::new();
    let mut order_list = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(root_order_id.to_string());

    while let Some(curr) = queue.pop_front() {
        if !visited.insert(curr.clone()) {
            continue;
        }
        order_list.push(curr.clone());

        // Direct child orders via parent_order_id (handling empty-string legacy convention)
        let mut stmt = conn.prepare(
            "SELECT id FROM work_orders
             WHERE space_id = ?1 AND NULLIF(TRIM(parent_order_id), '') = ?2",
        )?;
        let children: Vec<String> = stmt
            .query_map(params![space_id, curr], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for child in children {
            if !visited.contains(&child) {
                queue.push_back(child);
            }
        }

        // Owned child orders via work_node_bindings or owner_run_id
        let cur_run: Option<String> = conn
            .query_row(
                "SELECT current_run_id FROM work_orders WHERE space_id = ?1 AND id = ?2",
                params![space_id, curr],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if let Some(run_id) = cur_run {
            let mut b_stmt = conn.prepare(
                "SELECT child_order_id FROM work_node_bindings
                 WHERE run_id = ?1 AND kind = 'owned' AND child_order_id IS NOT NULL
                 UNION
                 SELECT id FROM work_orders WHERE space_id = ?2 AND owner_run_id = ?1",
            )?;
            let run_children: Vec<String> = b_stmt
                .query_map(params![run_id, space_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(b_stmt);
            for child in run_children {
                if !visited.contains(&child) {
                    queue.push_back(child);
                }
            }
        }
    }

    Ok(order_list)
}

/// Compute effective pause sources for `order_id` by walking up its ancestor chain (`parent_order_id`),
/// ensuring even unplanned child orders inherit active ancestor pauses (N-P0-03).
pub fn effective_order_pauses_in_tx(
    conn: &Connection,
    space_id: &str,
    order_id: &str,
) -> AppResult<Vec<PauseSummary>> {
    let mut visited = BTreeSet::new();
    let mut chain = Vec::new();
    let mut curr = Some(order_id.to_string());

    while let Some(oid) = curr {
        if !visited.insert(oid.clone()) {
            break;
        }
        chain.push(oid.clone());
        let parent: Option<String> = conn
            .query_row(
                "SELECT NULLIF(TRIM(parent_order_id), '') FROM work_orders WHERE space_id = ?1 AND id = ?2",
                params![space_id, oid],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        curr = parent;
    }

    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for oid in chain {
        let mut stmt = conn.prepare(
            "SELECT pause_id, mode FROM work_pause_requests
             WHERE order_id = ?1 AND released_at IS NULL",
        )?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![oid], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for (pid, mode_str) in rows {
            if seen_ids.insert(pid.clone()) {
                out.push(PauseSummary {
                    pause_id: pid,
                    target: PauseTarget::Order {
                        order_id: oid.clone(),
                    },
                    mode: if mode_str == "immediate" {
                        PauseMode::Immediate
                    } else {
                        PauseMode::Graceful
                    },
                });
            }
        }
    }
    Ok(out)
}

/// Register (or upgrade to Immediate) a direct pause on `order_id` and cascade its `PauseSource`
/// across all owned descendant orders & runs in one atomic `write_tx` (3.2 / N-P0-03 / A254–A258).
pub fn pause_order_tree_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    order_id: &str,
    actor_id: &str,
    mode: PauseMode,
    now: f64,
) -> AppResult<String> {
    let exists: i64 = tx.query_row(
        "SELECT COUNT(1) FROM work_orders WHERE id = ?1 AND space_id = ?2",
        params![order_id, space_id],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Err(AppError::not_found("work.order_not_found"));
    }

    let mode_str = match mode {
        PauseMode::Graceful => "graceful",
        PauseMode::Immediate => "immediate",
    };

    // Reuse existing unreleased direct pause (upgrading Graceful -> Immediate if requested)
    let existing_pause: Option<(String, String)> = tx
        .query_row(
            "SELECT pause_id, mode FROM work_pause_requests
             WHERE order_id = ?1 AND released_at IS NULL",
            params![order_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    let pause_id = match existing_pause {
        Some((pid, existing_mode)) => {
            if existing_mode == "graceful" && mode == PauseMode::Immediate {
                tx.execute(
                    "UPDATE work_pause_requests SET mode = 'immediate' WHERE pause_id = ?1",
                    params![pid],
                )?;
            }
            pid
        }
        None => {
            let pid = uid("wpause");
            tx.execute(
                "INSERT INTO work_pause_requests(pause_id, order_id, mode, actor_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![pid, order_id, mode_str, actor_id, now],
            )?;
            pid
        }
    };

    let pause_source = PauseSource {
        v: V1,
        pause_id: pause_id.clone(),
        target: PauseTarget::Order {
            order_id: order_id.to_string(),
        },
        mode,
    };

    let subtree = collect_owned_subtree_in_tx(tx, space_id, order_id)?;
    for target_oid in &subtree {
        let cur_run: Option<String> = tx
            .query_row(
                "SELECT current_run_id FROM work_orders WHERE id = ?1 AND space_id = ?2",
                params![target_oid, space_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        if let Some(run_id) = cur_run {
            let raw_sources: Option<(String, String)> = tx
                .query_row(
                    "SELECT status, pause_sources_json FROM execution_runs
                     WHERE run_id = ?1 AND space_id = ?2",
                    params![run_id, space_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((status_str, raw_json)) = raw_sources {
                if !matches!(status_str.as_str(), "completed" | "failed" | "cancelled") {
                    let mut sources: Vec<PauseSource> = decode_strict_str(&raw_json)?;
                    let mut updated = false;
                    for s in &mut sources {
                        if s.pause_id == pause_id {
                            if s.mode == PauseMode::Graceful && mode == PauseMode::Immediate {
                                s.mode = PauseMode::Immediate;
                            }
                            updated = true;
                        }
                    }
                    if !updated {
                        sources.push(pause_source.clone());
                    }
                    let encoded = encode_strict(&sources)?;
                    tx.execute(
                        "UPDATE execution_runs
                         SET status='paused', pause_sources_json=?1, revision=revision+1, updated_at=?2
                         WHERE run_id=?3",
                        params![encoded, now, run_id],
                    )?;
                }
            }
        } else {
            // Unplanned child order: persist materialized paused status immediately (N-P0-03)
            tx.execute(
                "UPDATE work_orders SET status='paused', updated_at=?1
                 WHERE id=?2 AND space_id=?3 AND status NOT IN ('delivered','cancelled','failed')",
                params![now, target_oid, space_id],
            )?;
        }
        sync_order_projection_in_tx(tx, space_id, target_oid, now)?;
    }

    Ok(pause_id)
}

/// Release a specific direct `pause_id` on `order_id` and recompute effective pauses across the
/// subtree (preserving any independent child-level `work_pause_requests` per A255!).
pub fn resume_order_pause_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    order_id: &str,
    pause_id: &str,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<Vec<String>> {
    let released = tx.execute(
        "UPDATE work_pause_requests
         SET released_at = ?1
         WHERE pause_id = ?2 AND order_id = ?3 AND released_at IS NULL",
        params![now, pause_id, order_id],
    )?;
    if released == 0 {
        return Err(AppError::conflict("work.stale_pause"));
    }

    let subtree = collect_owned_subtree_in_tx(tx, space_id, order_id)?;
    let mut resumed_orders = Vec::new();

    for target_oid in &subtree {
        let remaining_order_pauses = effective_order_pauses_in_tx(tx, space_id, target_oid)?;
        let cur_run: Option<String> = tx
            .query_row(
                "SELECT current_run_id FROM work_orders WHERE id = ?1 AND space_id = ?2",
                params![target_oid, space_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        if let Some(run_id) = cur_run {
            let raw_sources: Option<(String, String)> = tx
                .query_row(
                    "SELECT status, pause_sources_json FROM execution_runs
                     WHERE run_id = ?1 AND space_id = ?2",
                    params![run_id, space_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((status_str, raw_json)) = raw_sources {
                if !matches!(status_str.as_str(), "completed" | "failed" | "cancelled") {
                    let mut sources: Vec<PauseSource> = decode_strict_str(&raw_json)?;
                    sources.retain(|s| s.pause_id != pause_id);
                    let encoded = encode_strict(&sources)?;
                    let next_status = if sources.is_empty() && remaining_order_pauses.is_empty() {
                        "waiting"
                    } else {
                        "paused"
                    };
                    tx.execute(
                        "UPDATE execution_runs
                         SET status=?1, pause_sources_json=?2, revision=revision+1, updated_at=?3
                         WHERE run_id=?4",
                        params![next_status, encoded, now, run_id],
                    )?;
                    if next_status != "paused" {
                        let _ = store::recompute_graph_in_tx(
                            tx,
                            space_id,
                            &run_id,
                            now,
                            boot_instance,
                            &format!("resume:{pause_id}"),
                            registered_executors,
                        )?;
                        resumed_orders.push(target_oid.clone());
                    }
                }
            }
        } else if remaining_order_pauses.is_empty() {
            tx.execute(
                "UPDATE work_orders SET status='pending_approval', updated_at=?1
                 WHERE id=?2 AND space_id=?3 AND status='paused'",
                params![now, target_oid, space_id],
            )?;
            resumed_orders.push(target_oid.clone());
        }

        sync_order_projection_in_tx(tx, space_id, target_oid, now)?;
    }

    Ok(resumed_orders)
}
