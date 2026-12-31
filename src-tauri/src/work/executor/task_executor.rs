use futures_util::future::BoxFuture;
use rusqlite::{params, OptionalExtension};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::domain::work::WorkOrderStatus;
use crate::execution::ports::{
    NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
};
use crate::execution::wire::{
    decode_strict_str, AttemptResult, Completion, Failure, InitialValue, MaterialVersion, NodeSpec,
    Observed, OutputOrigin, PauseSource, Purpose, TaskSpec, WaitScope, V1,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::store::{self as wf_store, NestedNodeLinkRow};
use crate::workflows::subworkflow_executor::collect_ancestor_call_chain_in_tx;

/// `NodeExecutor` for `NodeKind::Task` child/referenced work-order delegation nodes (3.2 & P4).
///
/// Supports TWO unified paths inside `ctx.space_id` (D84) without holding an Agent session slot:
/// 1. **Work-order bound path (`work_node_bindings`)**: evaluates owned or referenced child orders.
/// 2. **Workflow-delegated path (`one_nested_node_links` + `A35` runtime-ask gate)**:
///    - `"ask_at_runtime"`: opens a restart-safe `WaitScope::Approval { purpose: Purpose::Start }`
///      preserving goal, assignee & deliverable; reject => 0 orders created + downstream blocked;
///      approve => creates EXACTLY ONE `work_orders` row bound via `one_nested_node_links`.
///    - `"auto"`: creates EXACTLY ONE `work_orders` row idempotently, inherits parent pause state
///      (`A258`), propagates ancestor `call_chain` for indirect cycle detection, and waits cleanly.
pub struct TaskNodeExecutor {
    db: Database,
}

impl TaskNodeExecutor {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn evaluate_order_status(
        &self,
        run_id: &str,
        node_id: &str,
        completion: Completion,
        key_gen: i64,
        attempt_id: &str,
        child_order_id: &str,
        status_str: &str,
    ) -> NodeOutcome {
        let child_status = WorkOrderStatus::from_str_lossy(status_str);
        match child_status {
            WorkOrderStatus::Delivered => {
                let mut outputs = BTreeMap::new();
                let mat = MaterialVersion {
                    resource_kind: "work_order".to_string(),
                    resource_id: child_order_id.to_string(),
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
                };
                outputs.insert("deliverable".to_string(), mat.clone());
                outputs.insert("result".to_string(), mat);
                NodeOutcome::Completed(AttemptResult {
                    v: V1,
                    outputs,
                    summary: format!("child order {child_order_id} delivered"),
                    evidence_ids: vec![format!("order:{child_order_id}")],
                    route_selection: None,
                })
            }
            WorkOrderStatus::ReadyToDeliver if completion == Completion::Ended => {
                let mut outputs = BTreeMap::new();
                let mat = MaterialVersion {
                    resource_kind: "work_order".to_string(),
                    resource_id: child_order_id.to_string(),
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
                };
                outputs.insert("deliverable".to_string(), mat.clone());
                outputs.insert("result".to_string(), mat);
                NodeOutcome::Completed(AttemptResult {
                    v: V1,
                    outputs,
                    summary: format!("child order {child_order_id} ended"),
                    evidence_ids: vec![format!("order:{child_order_id}")],
                    route_selection: None,
                })
            }
            WorkOrderStatus::Failed | WorkOrderStatus::Cancelled => {
                NodeOutcome::Failed(Failure {
                    v: V1,
                    code: format!("child_order.{}", child_status.as_str()),
                    detail: Some(format!(
                        "bound child order {child_order_id} ended as {}",
                        child_status.as_str()
                    )),
                    evidence_ids: vec![format!("order:{child_order_id}")],
                })
            }
            _ => NodeOutcome::Waiting(WaitScope::Dependency {
                v: V1,
                required: Vec::new(),
                source_ids: vec![child_order_id.to_string()],
            }),
        }
    }

    fn execute_sync(&self, ctx: &NodeContext, spec: &TaskSpec) -> AppResult<NodeOutcome> {
        let space_id = ctx.space_id.clone();
        let run_id = ctx.key.run_id.clone();
        let node_id = ctx.node.node_id.clone();
        let generation = ctx.key.generation;

        // 1. Check `work_node_bindings` first (existing parent-task -> child/referenced order contract)
        let work_binding: Option<(String, String)> = self.db.read_snapshot({
            let sp = space_id.clone();
            let rid = run_id.clone();
            let nid = node_id.clone();
            move |tx| {
                let row: Option<(Option<String>, Option<String>)> = tx
                    .query_row(
                        "SELECT b.child_order_id, o.status
                         FROM work_node_bindings AS b
                         LEFT JOIN work_orders AS o
                           ON o.id = b.child_order_id AND o.space_id = ?1
                         WHERE b.run_id = ?2 AND b.node_id = ?3 AND b.kind IN ('owned', 'reference')",
                        params![sp, rid, nid],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Ok(row.and_then(|(cid, st)| cid.zip(st)))
            }
        })?;

        if let Some((child_order_id, status_str)) = work_binding {
            return Ok(self.evaluate_order_status(
                &run_id,
                &node_id,
                spec.completion,
                generation,
                &ctx.key.attempt_id,
                &child_order_id,
                &status_str,
            ));
        }

        // 2. Check existing `one_nested_node_links` (idempotent restart-safe workflow-delegated task!)
        let nested_binding: Option<(String, String)> = self.db.read_snapshot({
            let sp = space_id.clone();
            let rid = run_id.clone();
            let nid = node_id.clone();
            move |tx| {
                let link = wf_store::get_nested_link_in_tx(tx, &rid, &nid, generation)?;
                if let Some(l) = link {
                    if let Some(oid) = l.child_order_id {
                        let st: Option<String> = tx
                            .query_row(
                                "SELECT status FROM work_orders WHERE space_id = ?1 AND id = ?2",
                                params![sp, oid],
                                |r| r.get(0),
                            )
                            .optional()?;
                        if let Some(status_str) = st {
                            return Ok(Some((oid, status_str)));
                        }
                    }
                }
                Ok(None)
            }
        })?;

        if let Some((child_order_id, status_str)) = nested_binding {
            return Ok(self.evaluate_order_status(
                &run_id,
                &node_id,
                spec.completion,
                generation,
                &ctx.key.attempt_id,
                &child_order_id,
                &status_str,
            ));
        }

        // 3. Inspect run `source_kind` — only `workflow` runs auto/ask-create delegated work orders!
        let run_meta: Option<(String, String, String)> = self.db.read_snapshot({
            let sp = space_id.clone();
            let rid = run_id.clone();
            move |tx| {
                tx.query_row(
                    "SELECT source_kind, source_id, pause_sources_json
                     FROM execution_runs
                     WHERE space_id = ?1 AND run_id = ?2",
                    params![sp, rid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(AppError::from)
            }
        })?;

        let Some((source_kind, _source_id, pause_sources_json)) = run_meta else {
            return Ok(NodeOutcome::Waiting(WaitScope::Dependency {
                v: V1,
                required: Vec::new(),
                source_ids: vec![format!("unbound_task:{node_id}")],
            }));
        };
        if source_kind != "workflow" {
            return Ok(NodeOutcome::Waiting(WaitScope::Dependency {
                v: V1,
                required: Vec::new(),
                source_ids: vec![format!("unbound_task:{node_id}")],
            }));
        }

        // 4. D14 / A35: Check `"ask_at_runtime"` delegation creation mode!
        let creation_mode = read_initial_text(ctx, "delegate_creation_mode").unwrap_or("auto");
        if creation_mode.eq_ignore_ascii_case("ask_at_runtime") {
            let approved_already: bool = self.db.read_snapshot({
                let rid = run_id.clone();
                let nid = node_id.clone();
                move |tx| {
                    let count: i64 = tx.query_row(
                        "SELECT COUNT(1) FROM execution_waits
                         WHERE run_id = ?1 AND node_id = ?2 AND generation = ?3
                           AND reason = 'approval' AND status = 'consumed'",
                        params![rid, nid, generation],
                        |r| r.get(0),
                    )?;
                    Ok(count > 0)
                }
            })?;
            if !approved_already {
                let delegate_agent_preview = read_initial_text(ctx, "delegate_agent_id")
                    .unwrap_or(spec.assignment_key.as_str())
                    .to_string();
                let material_set_id = format!(
                    "delegate_ask:{}:{}:g{}:assignee={}",
                    run_id, node_id, generation, delegate_agent_preview
                );
                let mut materials = BTreeMap::new();
                materials.insert(
                    "goal".to_string(),
                    MaterialVersion {
                        resource_kind: "task_goal".to_string(),
                        resource_id: ctx.node.title.clone(),
                        version: "v1".to_string(),
                        unit_id: None,
                        origin: None,
                        verification_ids: Vec::new(),
                    },
                );
                materials.insert(
                    "assignee".to_string(),
                    MaterialVersion {
                        resource_kind: "task_assignee".to_string(),
                        resource_id: delegate_agent_preview,
                        version: "v1".to_string(),
                        unit_id: None,
                        origin: None,
                        verification_ids: Vec::new(),
                    },
                );
                materials.insert(
                    "deliverable".to_string(),
                    MaterialVersion {
                        resource_kind: "task_deliverable".to_string(),
                        resource_id: spec.deliverable.clone(),
                        version: "v1".to_string(),
                        unit_id: None,
                        origin: None,
                        verification_ids: Vec::new(),
                    },
                );
                return Ok(NodeOutcome::Waiting(WaitScope::Approval {
                    v: V1,
                    purpose: Purpose::Decision,
                    actor_ids: vec!["user".to_string()],
                    actions: vec!["approve".to_string(), "reject".to_string()],
                    node_ids: vec![node_id.clone()],
                    materials,
                    round_id: None,
                    material_set_id: Some(material_set_id),
                }));
            }
        }

        // 5. Create EXACTLY ONE delegated `work_orders` row atomically with `one_nested_node_links`
        let delegate_agent = read_initial_text(ctx, "delegate_agent_id")
            .unwrap_or(spec.assignment_key.as_str())
            .to_string();
        let delegate_project = read_initial_text(ctx, "delegate_project_id")
            .unwrap_or("")
            .to_string();
        let parent_pauses: Vec<PauseSource> =
            decode_strict_str(&pause_sources_json).unwrap_or_default();
        let initial_order_status = if !parent_pauses.is_empty() {
            "paused"
        } else {
            "pending_approval"
        };

        let now_secs = now_epoch();
        let now_ms = (now_secs * 1000.0) as i64;
        let new_order_id = uid("ord_wf");

        let created_order_id = self.db.write_tx(|tx| {
            // Double-check inside write_tx in case of concurrent claim/recovery race
            if let Some(existing) = wf_store::get_nested_link_in_tx(tx, &run_id, &node_id, generation)? {
                if let Some(oid) = existing.child_order_id {
                    return Ok(oid);
                }
            }
            let (mut chain, depth) = collect_ancestor_call_chain_in_tx(tx, &space_id, &run_id)?;
            chain.push(format!("work:{new_order_id}"));

            // Inherit nearest ancestor work_order as `parent_order_id` when nested under a parent task
            let ancestor_order_id = chain
                .iter()
                .find_map(|entry| entry.strip_prefix("work:"))
                .filter(|oid| *oid != new_order_id.as_str())
                .unwrap_or("")
                .to_string();

            tx.execute(
                "INSERT INTO work_orders (
                    id, space_id, title, brief, root_workspace_id, source_room_id,
                    status, parent_agent_id, parent_order_id, owner_run_id,
                    created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, '', ?6, ?7, ?8, ?9, ?10, ?10)",
                params![
                    new_order_id,
                    space_id,
                    ctx.node.title,
                    spec.deliverable,
                    delegate_project,
                    initial_order_status,
                    delegate_agent,
                    ancestor_order_id,
                    run_id,
                    now_secs,
                ],
            )?;

            wf_store::upsert_nested_link_in_tx(
                tx,
                &NestedNodeLinkRow {
                    space_id: space_id.clone(),
                    parent_run_id: run_id.clone(),
                    parent_node_id: node_id.clone(),
                    generation,
                    child_kind: "task".to_string(),
                    child_run_id: None,
                    child_order_id: Some(new_order_id.clone()),
                    hop_depth: depth.saturating_add(1),
                    call_chain: chain,
                    status: "active".to_string(),
                    created_at: now_ms,
                    updated_at: now_ms,
                },
            )?;
            Ok(new_order_id.clone())
        })?;

        Ok(NodeOutcome::Waiting(WaitScope::Dependency {
            v: V1,
            required: Vec::new(),
            source_ids: vec![created_order_id],
        }))
    }
}

fn read_initial_text<'a>(ctx: &'a NodeContext, input_name: &str) -> Option<&'a str> {
    let map = ctx.inputs.initial_values.as_ref()?;
    let init_key = match ctx.node.inputs.get(input_name) {
        Some(crate::execution::wire::InputRef::Initial { input_key }) => input_key.as_str(),
        _ => input_name,
    };
    map.get(input_name)
        .or_else(|| map.get(init_key))
        .and_then(|v| match v {
            InitialValue::Text(s) => {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            }
            _ => None,
        })
}

impl NodeExecutor for TaskNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Task
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Task(ref spec) = ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_task_spec"));
            };
            self.execute_sync(&ctx, spec)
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
