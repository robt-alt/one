use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};

use crate::domain::work::WorkOrder;
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{EngineAction, EngineCommand};
use crate::execution::store as exec_store;
use crate::execution::wire::{
    encode_strict, Binding, CommandResult, ConfigSource, Inputs, PlanDecision, Recovery,
    RecoveryMode, RunConfig, RunScope, V1,
};
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::work::intake::proposals::{lookup_command_receipt_in_tx, record_command_receipt_in_tx};
use crate::work::planning::convert::{
    convert_order_to_plan, convert_pending_order_slice_to_plan, BindingIntent,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedRunResult {
    pub run_id: String,
    pub attached_existing: bool,
    pub plan_version: i64,
    pub revision: i64,
    pub bound_nodes: usize,
}

/// Unified P0 Work Intake & Engine Attachment service (`4.1`).
/// Enforces single-active run CAS (`execution_current_work`), idempotent `one_command_receipts`,
/// and atomic `work_node_bindings` + `work_orders.current_run_id` persistence.
#[derive(Clone)]
pub struct WorkIntakeService {
    db: Database,
    engine: Arc<ExecutionEngine>,
}

impl WorkIntakeService {
    pub fn new(db: Database, engine: Arc<ExecutionEngine>) -> Self {
        Self { db, engine }
    }

    /// Idempotently start a new `ExecutionEngine` run for `order` OR attach to its already-active
    /// run via single-active CAS (`execution_current_work` index), ensuring `StartChild` and manual
    /// launches never spawn two concurrent runs for the same order (`4.1`).
    pub fn start_or_attach_order_run(
        &self,
        order: &WorkOrder,
        source: &str,
        request_id: &str,
        actor_id: &str,
        recovery_mode: RecoveryMode,
    ) -> AppResult<AttachedRunResult> {
        let space_id = order.space_id.trim();
        let effective_space = if space_id.is_empty() {
            "space_default"
        } else {
            space_id
        };
        let req_id = if request_id.trim().is_empty() {
            uid("req")
        } else {
            request_id.trim().to_string()
        };

        // 1. Check command receipt idempotency first
        if let Some((_key, CommandResult::Committed { run_id: Some(existing_rid), revision, .. })) =
            self.db.read_snapshot(|conn| {
                lookup_command_receipt_in_tx(conn, effective_space, source, &req_id)
            })?
        {
            if let Some(snap) = self.engine.snapshot(effective_space, &existing_rid)? {
                return Ok(AttachedRunResult {
                    run_id: existing_rid,
                    attached_existing: true,
                    plan_version: snap.run.plan_version,
                    revision,
                    bound_nodes: snap.plan.nodes.len(),
                });
            }
        }

        // 2. Check if an active run already exists for this work order (single-active CAS)
        let active_existing: Option<(String, i64, i64)> = self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT run_id, plan_version, revision
                 FROM execution_runs
                 WHERE space_id = ?1
                   AND source_kind = 'work'
                   AND source_id = ?2
                   AND status IN ('queued','running','waiting','paused')
                 LIMIT 1",
                params![effective_space, order.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(AppError::from)
        })?;

        if let Some((existing_run_id, plan_version, revision)) = active_existing {
            return Ok(AttachedRunResult {
                run_id: existing_run_id,
                attached_existing: true,
                plan_version,
                revision,
                bound_nodes: 0,
            });
        }

        // 3. Convert `WorkOrder` into validated v1 `ExecutionPlan` + `BindingIntent` map
        let candidate = convert_order_to_plan(order).map_err(|issues| {
            let codes: Vec<String> = issues.iter().map(|i| i.code.clone()).collect();
            AppError::with_detail(
                "work.plan_invalid",
                format!("Failed to convert order `{}` to execution plan: {}", order.id, codes.join(", ")),
            )
        })?;

        let new_run_id = uid("wrun");
        let now = now_epoch();
        let registered = self.engine.registered_kinds();
        let boot = self.engine.boot_instance().to_string();

        let cmd = EngineCommand {
            request_id: req_id.clone(),
            space_id: effective_space.to_string(),
            actor_id: actor_id.to_string(),
            run_id: new_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: order.id.clone(),
                plan: candidate.plan.clone(),
                decision: PlanDecision {
                    v: V1,
                    actor_id: actor_id.to_string(),
                    source_ref: format!("intake:{source}:{req_id}"),
                    reason: format!("Start work order `{}`", order.title),
                    changed_nodes: Vec::new(),
                    invalidated_nodes: Vec::new(),
                    retained_attempts: BTreeMap::new(),
                    approval_ref: None,
                },
                scope: RunScope {
                    v: V1,
                    start_nodes: Vec::new(),
                    end_nodes: Vec::new(),
                    allowed_nodes: BTreeSet::new(),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: RunConfig {
                    v: V1,
                    recovery: Recovery {
                        source: ConfigSource::Global,
                        mode: recovery_mode,
                    },
                    workflow: None,
                    max_total_reopens: Some(6),
                    max_repairs_per_run: Some(3),
                },
            },
        };

        // 4. Commit execution run + `work_node_bindings` + `work_orders.current_run_id` + receipt in ONE `write_tx`
        let res = self.db.write_tx(|tx| {
            // Re-check inside exclusive write tx for race safety (`execution_current_work`)
            let raced_existing: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT run_id, plan_version, revision
                     FROM execution_runs
                     WHERE space_id = ?1
                       AND source_kind = 'work'
                       AND source_id = ?2
                       AND status IN ('queued','running','waiting','paused')
                     LIMIT 1",
                    params![effective_space, order.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((existing_run_id, plan_version, revision)) = raced_existing {
                return Ok(AttachedRunResult {
                    run_id: existing_run_id,
                    attached_existing: true,
                    plan_version,
                    revision,
                    bound_nodes: 0,
                });
            }

            let receipt = exec_store::apply_command_in_tx(tx, &cmd, now, &boot, &registered)?;
            let bound_nodes = persist_node_bindings_in_tx(
                tx,
                &receipt.run_id,
                receipt.plan_version,
                &order.id,
                &candidate.bindings,
            )?;

            tx.execute(
                "UPDATE work_orders
                 SET current_run_id = ?2,
                     order_revision = order_revision + 1,
                     updated_at = ?3
                 WHERE id = ?1",
                params![order.id, receipt.run_id, now],
            )?;

            let cmd_result = CommandResult::Committed {
                v: V1,
                business_id: order.id.clone(),
                revision: receipt.revision,
                decision_id: None,
                run_id: Some(receipt.run_id.clone()),
                operation_ids: Vec::new(),
            };
            record_command_receipt_in_tx(
                tx,
                effective_space,
                source,
                &req_id,
                actor_id,
                "work.start_run",
                &format!("order:{}", order.id),
                "work",
                &order.id,
                &cmd_result,
                now,
            )?;

            Ok(AttachedRunResult {
                run_id: receipt.run_id,
                attached_existing: false,
                plan_version: receipt.plan_version,
                revision: receipt.revision,
                bound_nodes,
            })
        })?;

        if !res.attached_existing {
            self.engine
                .notify_wake(effective_space, res.run_id.clone(), "work_intake_started");
        }
        Ok(res)
    }

    /// Start a continuation run for ONLY the pending/unfinished units from `order.current_stage_index`
    /// onward (preserving completed sibling units during rework, stage-append, or resume) while
    /// chaining `previous_run_id` when a prior terminal run exists.
    pub fn start_or_attach_pending_slice_run(
        &self,
        order: &WorkOrder,
        source: &str,
        request_id: &str,
        actor_id: &str,
        recovery_mode: RecoveryMode,
    ) -> AppResult<AttachedRunResult> {
        let space_id = order.space_id.trim();
        let effective_space = if space_id.is_empty() {
            "space_default"
        } else {
            space_id
        };
        let req_id = if request_id.trim().is_empty() {
            uid("req")
        } else {
            request_id.trim().to_string()
        };

        // Single-active CAS check first
        let active_existing: Option<(String, i64, i64)> = self.db.read_snapshot(|conn| {
            conn.query_row(
                "SELECT run_id, plan_version, revision
                 FROM execution_runs
                 WHERE space_id = ?1
                   AND source_kind = 'work'
                   AND source_id = ?2
                   AND status IN ('queued','running','waiting','paused')
                 LIMIT 1",
                params![effective_space, order.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(AppError::from)
        })?;
        if let Some((existing_run_id, plan_version, revision)) = active_existing {
            return Ok(AttachedRunResult {
                run_id: existing_run_id,
                attached_existing: true,
                plan_version,
                revision,
                bound_nodes: 0,
            });
        }

        let candidate = convert_pending_order_slice_to_plan(order).map_err(|issues| {
            let codes: Vec<String> = issues.iter().map(|i| i.code.clone()).collect();
            AppError::with_detail(
                "work.plan_invalid",
                format!(
                    "Failed to convert pending slice of order `{}` to execution plan: {}",
                    order.id,
                    codes.join(", ")
                ),
            )
        })?;

        let new_run_id = uid("wrun");
        let now = now_epoch();
        let registered = self.engine.registered_kinds();
        let boot = self.engine.boot_instance().to_string();

        let cmd = EngineCommand {
            request_id: req_id.clone(),
            space_id: effective_space.to_string(),
            actor_id: actor_id.to_string(),
            run_id: new_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: order.id.clone(),
                plan: candidate.plan.clone(),
                decision: PlanDecision {
                    v: V1,
                    actor_id: actor_id.to_string(),
                    source_ref: format!("intake:{source}:{req_id}"),
                    reason: format!("Schedule pending slice for order `{}`", order.title),
                    changed_nodes: Vec::new(),
                    invalidated_nodes: Vec::new(),
                    retained_attempts: BTreeMap::new(),
                    approval_ref: None,
                },
                scope: RunScope {
                    v: V1,
                    start_nodes: Vec::new(),
                    end_nodes: Vec::new(),
                    allowed_nodes: BTreeSet::new(),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: RunConfig {
                    v: V1,
                    recovery: Recovery {
                        source: ConfigSource::Global,
                        mode: recovery_mode,
                    },
                    workflow: None,
                    max_total_reopens: Some(6),
                    max_repairs_per_run: Some(3),
                },
            },
        };

        let res = self.db.write_tx(|tx| {
            let raced_existing: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT run_id, plan_version, revision
                     FROM execution_runs
                     WHERE space_id = ?1
                       AND source_kind = 'work'
                       AND source_id = ?2
                       AND status IN ('queued','running','waiting','paused')
                     LIMIT 1",
                    params![effective_space, order.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((existing_run_id, plan_version, revision)) = raced_existing {
                return Ok(AttachedRunResult {
                    run_id: existing_run_id,
                    attached_existing: true,
                    plan_version,
                    revision,
                    bound_nodes: 0,
                });
            }

            let prev_run_id: Option<String> = tx
                .query_row(
                    "SELECT current_run_id FROM work_orders WHERE id = ?1",
                    params![order.id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();

            let receipt = exec_store::apply_command_in_tx(tx, &cmd, now, &boot, &registered)?;
            if let Some(prev_rid) = prev_run_id.filter(|s| !s.trim().is_empty()) {
                tx.execute(
                    "UPDATE execution_runs SET previous_run_id = ?1 WHERE run_id = ?2",
                    params![prev_rid, receipt.run_id],
                )?;
            }

            let bound_nodes = persist_node_bindings_in_tx(
                tx,
                &receipt.run_id,
                receipt.plan_version,
                &order.id,
                &candidate.bindings,
            )?;

            tx.execute(
                "UPDATE work_orders
                 SET current_run_id = ?2,
                     order_revision = order_revision + 1,
                     updated_at = ?3
                 WHERE id = ?1",
                params![order.id, receipt.run_id, now],
            )?;

            let cmd_result = CommandResult::Committed {
                v: V1,
                business_id: order.id.clone(),
                revision: receipt.revision,
                decision_id: None,
                run_id: Some(receipt.run_id.clone()),
                operation_ids: Vec::new(),
            };
            record_command_receipt_in_tx(
                tx,
                effective_space,
                source,
                &req_id,
                actor_id,
                "work.schedule_slice",
                &format!("order:{}:stage:{}", order.id, order.current_stage_index),
                "work",
                &order.id,
                &cmd_result,
                now,
            )?;

            Ok(AttachedRunResult {
                run_id: receipt.run_id,
                attached_existing: false,
                plan_version: receipt.plan_version,
                revision: receipt.revision,
                bound_nodes,
            })
        })?;

        if !res.attached_existing {
            self.engine
                .notify_wake(effective_space, res.run_id.clone(), "work_slice_started");
        }
        Ok(res)
    }
}

/// Persist `work_node_bindings` rows mapping compiled `ExecutionNode` IDs back to `work_units`,
/// owned child orders, referenced orders, or stage gates inside the same commit transaction.
pub fn persist_node_bindings_in_tx(
    conn: &Connection,
    run_id: &str,
    plan_version: i64,
    order_id: &str,
    bindings: &BTreeMap<String, BindingIntent>,
) -> AppResult<usize> {
    let mut inserted = 0usize;
    for (node_id, intent) in bindings {
        match intent {
            BindingIntent::Unit {
                stage_id,
                existing_unit_id,
            } => {
                let Some(uid_ref) = existing_unit_id.as_deref().filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                let b_json = encode_strict(&Binding {
                    format_version: V1,
                    plan_version,
                    start_requirements: Vec::new(),
                    stage_id: Some(stage_id.clone()),
                    decision_key: None,
                })
                .map_err(|e| AppError::internal(format!("encode Binding failed: {e}")))?;
                conn.execute(
                    "INSERT OR REPLACE INTO work_node_bindings (
                        run_id, node_id, order_id, kind, unit_id, child_order_id, archived_child_id,
                        assignment_key, binding_json
                     ) VALUES (?1, ?2, ?3, 'unit', ?4, NULL, NULL, ?5, ?6)",
                    params![run_id, node_id, order_id, uid_ref, format!("unit:{uid_ref}"), b_json],
                )?;
                inserted += 1;
            }
            BindingIntent::OwnedTask {
                assignment_key,
                child_order_id,
            } => {
                let (live_child, archived_child) = match child_order_id.as_deref() {
                    Some(cid) if !cid.trim().is_empty() => (Some(cid), None),
                    _ => (None, Some(format!("pending:{assignment_key}"))),
                };
                let b_json = encode_strict(&Binding {
                    format_version: V1,
                    plan_version,
                    start_requirements: Vec::new(),
                    stage_id: None,
                    decision_key: None,
                })
                .map_err(|e| AppError::internal(format!("encode Binding failed: {e}")))?;
                conn.execute(
                    "INSERT OR REPLACE INTO work_node_bindings (
                        run_id, node_id, order_id, kind, unit_id, child_order_id, archived_child_id,
                        assignment_key, binding_json
                     ) VALUES (?1, ?2, ?3, 'owned', NULL, ?4, ?5, ?6, ?7)",
                    params![
                        run_id,
                        node_id,
                        order_id,
                        live_child,
                        archived_child,
                        assignment_key,
                        b_json
                    ],
                )?;
                inserted += 1;
            }
            BindingIntent::ReferencedTask { order_id: ref_oid } => {
                let b_json = encode_strict(&Binding {
                    format_version: V1,
                    plan_version,
                    start_requirements: Vec::new(),
                    stage_id: None,
                    decision_key: None,
                })
                .map_err(|e| AppError::internal(format!("encode Binding failed: {e}")))?;
                conn.execute(
                    "INSERT OR REPLACE INTO work_node_bindings (
                        run_id, node_id, order_id, kind, unit_id, child_order_id, archived_child_id,
                        assignment_key, binding_json
                     ) VALUES (?1, ?2, ?3, 'reference', NULL, ?4, NULL, ?5, ?6)",
                    params![
                        run_id,
                        node_id,
                        order_id,
                        ref_oid,
                        format!("ref:{ref_oid}"),
                        b_json
                    ],
                )?;
                inserted += 1;
            }
            BindingIntent::Gate { decision_key } => {
                let b_json = encode_strict(&Binding {
                    format_version: V1,
                    plan_version,
                    start_requirements: Vec::new(),
                    stage_id: None,
                    decision_key: Some(decision_key.clone()),
                })
                .map_err(|e| AppError::internal(format!("encode Binding failed: {e}")))?;
                conn.execute(
                    "INSERT OR REPLACE INTO work_node_bindings (
                        run_id, node_id, order_id, kind, unit_id, child_order_id, archived_child_id,
                        assignment_key, binding_json
                     ) VALUES (?1, ?2, ?3, 'gate', NULL, NULL, NULL, ?4, ?5)",
                    params![run_id, node_id, order_id, format!("gate:{decision_key}"), b_json],
                )?;
                inserted += 1;
            }
        }
    }
    Ok(inserted)
}
