use futures_util::future::BoxFuture;
use rusqlite::{params, OptionalExtension};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::domain::work::WorkOrderStatus;
use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{
    AttemptResult, Completion, Failure, MaterialVersion, NodeSpec, Observed, OutputOrigin,
    WaitScope, V1,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};

/// `NodeExecutor` for `NodeKind::Task` child/referenced work-order delegation nodes (3.2).
/// Evaluates the bound `work_orders` row strictly inside `ctx.space_id` (D84) and releases
/// control without holding an Agent session while the child order progresses.
pub struct TaskNodeExecutor {
    db: Database,
}

impl TaskNodeExecutor {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn evaluate_child(&self, space_id: &str, run_id: &str, node_id: &str, completion: Completion, key_gen: i64, attempt_id: &str) -> AppResult<NodeOutcome> {
        let space_owned = space_id.to_string();
        let run_owned = run_id.to_string();
        let node_owned = node_id.to_string();
        let binding: Option<(String, String)> = self.db.read_snapshot(move |tx| {
            let row: Option<(Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT b.child_order_id, o.status
                     FROM work_node_bindings AS b
                     LEFT JOIN work_orders AS o
                       ON o.id = b.child_order_id AND o.space_id = ?1
                     WHERE b.run_id = ?2 AND b.node_id = ?3 AND b.kind IN ('owned', 'reference')",
                    params![space_owned, run_owned, node_owned],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            Ok(row.and_then(|(cid, st)| cid.zip(st)))
        })?;

        let Some((child_order_id, status_str)) = binding else {
            return Ok(NodeOutcome::Waiting(WaitScope::Dependency {
                v: V1,
                required: Vec::new(),
                source_ids: vec![format!("unbound_task:{node_id}")],
            }));
        };

        let child_status = WorkOrderStatus::from_str_lossy(&status_str);
        match child_status {
            WorkOrderStatus::Delivered => {
                let mut outputs = BTreeMap::new();
                outputs.insert(
                    "deliverable".to_string(),
                    MaterialVersion {
                        resource_kind: "work_order".to_string(),
                        resource_id: child_order_id.clone(),
                        version: "delivered".to_string(),
                        unit_id: None,
                        origin: Some(OutputOrigin {
                            run_id: run_id.to_string(),
                            node_id: node_id.to_string(),
                            generation: key_gen,
                            attempt_id: attempt_id.to_string(),
                            output: "deliverable".to_string(),
                        }),
                        verification_ids: Vec::new(),
                    },
                );
                Ok(NodeOutcome::Completed(AttemptResult {
                    v: V1,
                    outputs,
                    summary: format!("child order {child_order_id} delivered"),
                    evidence_ids: vec![format!("order:{child_order_id}")],
                }))
            }
            WorkOrderStatus::ReadyToDeliver if completion == Completion::Ended => {
                let mut outputs = BTreeMap::new();
                outputs.insert(
                    "deliverable".to_string(),
                    MaterialVersion {
                        resource_kind: "work_order".to_string(),
                        resource_id: child_order_id.clone(),
                        version: "ready_to_deliver".to_string(),
                        unit_id: None,
                        origin: Some(OutputOrigin {
                            run_id: run_id.to_string(),
                            node_id: node_id.to_string(),
                            generation: key_gen,
                            attempt_id: attempt_id.to_string(),
                            output: "deliverable".to_string(),
                        }),
                        verification_ids: Vec::new(),
                    },
                );
                Ok(NodeOutcome::Completed(AttemptResult {
                    v: V1,
                    outputs,
                    summary: format!("child order {child_order_id} ended"),
                    evidence_ids: vec![format!("order:{child_order_id}")],
                }))
            }
            WorkOrderStatus::Failed | WorkOrderStatus::Cancelled => {
                Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: format!("child_order.{}", child_status.as_str()),
                    detail: Some(format!("bound child order {child_order_id} ended as {}", child_status.as_str())),
                    evidence_ids: vec![format!("order:{child_order_id}")],
                }))
            }
            _ => Ok(NodeOutcome::Waiting(WaitScope::Dependency {
                v: V1,
                required: Vec::new(),
                source_ids: vec![child_order_id],
            })),
        }
    }
}

impl NodeExecutor for TaskNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Task
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Task(spec) = &ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_task_spec"));
            };
            self.evaluate_child(
                &ctx.space_id,
                &ctx.key.run_id,
                &ctx.node.node_id,
                spec.completion,
                ctx.key.generation,
                &ctx.key.attempt_id,
            )
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::InFlight,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}
