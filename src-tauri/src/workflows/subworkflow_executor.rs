//! `WorkflowNodeExecutor` (`NodeKind::Workflow`) & Bidirectional Nesting Helpers (`Slice 2C-4`).
//!
//! Enables ANY `ExecutionPlan` (whether originating from a Task/WorkOrder or a parent Workflow)
//! to invoke a published same-space sub-workflow cleanly on the shared `ExecutionEngine`:
//! - **Zero `Arc` cycle**: holds `Weak<ExecutionEngine>` via `OnceLock`/`StdRwLock`.
//! - **Zero single-slot deadlock**: never holds an Agent session slot while awaiting the child run;
//!   returns `NodeOutcome::Waiting(WaitScope::Dependency { source_ids: [child_run_id] })`.
//! - **Idempotent restart-safe child binding**: `one_nested_node_links` keyed by
//!   `(parent_run_id, parent_node_id, generation)` guarantees Core restarts & concurrent wakeups
//!   reuse the exact `child_run_id` and advance the parent node AT MOST ONCE (`A27`, `A123`, `A174`).
//! - **Cycle & hop-depth protection**: detects direct recursion (`wf_A -> wf_A`), indirect recursion
//!   across delegated tasks (`wf_A -> task_T -> wf_A`), and enforces `MAX_EVENT_HOPS = 8`.
//! - **A41 restricted sub-workflow enforcement**: verifies bound parent workflow, bound parent node,
//!   and presence + completion of any required preceding `NodeSpec::Human` confirmation node.
//! - **A141 strict input scoping**: forwards ONLY the explicit `ctx.inputs` wired into this node.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, RwLock as StdRwLock, Weak};

use futures_util::future::BoxFuture;
use rusqlite::{params, OptionalExtension};

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    EngineAction, EngineCommand, NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome,
    Probe,
};
use crate::execution::store::{self as exec_store, RunSnapshot};
use crate::execution::wire::{
    Answer, AttemptResult, ConfigSource, ExecutionStatus, Failure, InitialValue, Inputs,
    MaterialVersion, NodeSpec, Observed, OutputOrigin, PlanDecision, Recovery, RecoveryMode,
    Requirement, RunConfig, WaitScope, WorkflowSettings, V1,
};
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::compiler::compile_workflow;
use crate::workflows::model::{
    ParentInvocationContext, WorkflowDefinition, WorkflowInvocationRestriction,
};
use crate::workflows::service::MAX_EVENT_HOPS;
use crate::workflows::store::{self as wf_store, NestedNodeLinkRow, WorkflowRunMetaRow};

pub struct WorkflowNodeExecutor {
    db: Database,
    engine: StdRwLock<Weak<ExecutionEngine>>,
}

impl WorkflowNodeExecutor {
    pub fn new(db: Database) -> Self {
        Self {
            db,
            engine: StdRwLock::new(Weak::new()),
        }
    }

    pub fn set_engine(&self, engine: Weak<ExecutionEngine>) {
        if let Ok(mut guard) = self.engine.write() {
            *guard = engine;
        }
    }

    fn upgrade_engine(&self) -> AppResult<Arc<ExecutionEngine>> {
        self.engine
            .read()
            .ok()
            .and_then(|g| g.upgrade())
            .ok_or_else(|| AppError::internal("workflow_executor.engine_not_bound"))
    }
}

/// Validate `WorkflowInvocationRestriction` (`A41`) for any direct or nested workflow launch.
pub fn validate_workflow_invocation_restriction(
    db: &Database,
    space_id: &str,
    wf: &WorkflowDefinition,
    parent_ctx: Option<&ParentInvocationContext>,
) -> AppResult<()> {
    let Some(ref rule) = wf.invocation_restriction else {
        return Ok(());
    };
    let Some(pctx) = parent_ctx else {
        return Err(AppError::forbidden(format!(
            "workflow.restricted_subworkflow_forbidden:{} requires bound parent `{}`",
            wf.id, rule.allowed_parent_workflow_id
        )));
    };
    if pctx.parent_source_id != rule.allowed_parent_workflow_id
        || pctx.parent_node_id != rule.allowed_parent_node_id
    {
        return Err(AppError::forbidden(format!(
            "workflow.restricted_subworkflow_forbidden:parent `{}` node `{}` is not bound to `{}`",
            pctx.parent_source_id, pctx.parent_node_id, wf.id
        )));
    }
    if rule.require_preceding_human_confirm {
        let parent_snap = db
            .read_snapshot(|conn| {
                exec_store::load_run_snapshot_in_tx(conn, space_id, &pctx.parent_run_id)
            })?
            .ok_or_else(|| {
                AppError::forbidden("workflow.restricted_missing_parent_snapshot")
            })?;
        verify_preceding_human_confirm_in_snapshot(&parent_snap, &pctx.parent_node_id, rule)?;
    }
    Ok(())
}

/// Verify that `parent_node_id` in `parent_snap` has at least one upstream `NodeSpec::Human`
/// prerequisite node in the active plan AND that it is `completed` (`A41`).
fn verify_preceding_human_confirm_in_snapshot(
    parent_snap: &RunSnapshot,
    parent_node_id: &str,
    rule: &WorkflowInvocationRestriction,
) -> AppResult<()> {
    let node_map: BTreeMap<&str, &crate::execution::wire::ExecutionNode> = parent_snap
        .plan
        .nodes
        .iter()
        .map(|n| (n.node_id.as_str(), n))
        .collect();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(parent_node_id.to_string());

    let mut found_completed_human = false;
    while let Some(cur_id) = queue.pop_front() {
        let Some(node) = node_map.get(cur_id.as_str()) else {
            continue;
        };
        if cur_id != parent_node_id && matches!(node.spec, NodeSpec::Human(_)) {
            if parent_snap
                .nodes
                .get(&cur_id)
                .map(|nr| nr.status.as_str())
                == Some("completed")
            {
                found_completed_human = true;
                break;
            }
        }
        let mut prereq_ids = Vec::new();
        for req in &node.prerequisites {
            collect_requirement_node_ids(req, &mut prereq_ids);
        }
        for pid in prereq_ids {
            if visited.insert(pid.clone()) {
                queue.push_back(pid);
            }
        }
    }

    if !found_completed_human {
        return Err(AppError::forbidden(format!(
            "workflow.restricted_missing_required_confirm:parent `{}` node `{}` lacks completed Human confirmation",
            rule.allowed_parent_workflow_id, rule.allowed_parent_node_id
        )));
    }
    Ok(())
}

fn collect_requirement_node_ids(req: &Requirement, out: &mut Vec<String>) {
    match req {
        Requirement::Succeeded { node_id }
        | Requirement::Ended { node_id }
        | Requirement::Approved { node_id, .. } => out.push(node_id.clone()),
        Requirement::ConditionRoute { condition_id, .. } => out.push(condition_id.clone()),
        Requirement::SelectedRequirements {
            condition_id,
            cases,
        } => {
            out.push(condition_id.clone());
            for list in cases.values() {
                for r in list {
                    collect_requirement_node_ids(r, out);
                }
            }
        }
    }
}

/// Compute the full ancestor call chain (`["workflow:wf_a", "task:ord_1", ...]`) and hop depth
/// for `run_id` by walking `execution_runs.parent_run_id`, `one_nested_node_links`, and
/// `work_orders.owner_run_id` (enabling direct AND indirect task-mediated cycle detection!).
pub fn collect_ancestor_call_chain_in_tx(
    conn: &rusqlite::Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<(Vec<String>, u32)> {
    let mut chain = Vec::new();
    let mut visited_runs = BTreeSet::new();
    let mut cursor = Some(run_id.to_string());
    let mut depth: u32 = 0;

    while let Some(cur_run_id) = cursor {
        if !visited_runs.insert(cur_run_id.clone()) {
            break;
        }
        let run_row: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT source_kind, source_id, parent_run_id
                 FROM execution_runs
                 WHERE space_id = ?1 AND run_id = ?2",
                params![space_id, cur_run_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((src_kind, src_id, mut parent_run)) = run_row else {
            break;
        };
        chain.push(format!("{src_kind}:{src_id}"));
        depth = depth.saturating_add(1);

        // Also inspect any recorded link pointing to this run or order (captures indirect chains!)
        if let Some(link) =
            wf_store::find_parent_link_by_child_run_in_tx(conn, space_id, &cur_run_id)?
        {
            for entry in &link.call_chain {
                if !chain.contains(entry) {
                    chain.push(entry.clone());
                }
            }
            depth = depth.max(link.hop_depth);
            if parent_run.is_none() {
                parent_run = Some(link.parent_run_id);
            }
        }
        if src_kind == "work" {
            // Check if this work order was delegated by a parent workflow run (`owner_run_id`)!
            let owner_run: Option<String> = conn
                .query_row(
                    "SELECT NULLIF(TRIM(owner_run_id), '') FROM work_orders
                     WHERE space_id = ?1 AND id = ?2",
                    params![space_id, src_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(link) =
                wf_store::find_parent_link_by_child_order_in_tx(conn, space_id, &src_id)?
            {
                for entry in &link.call_chain {
                    if !chain.contains(entry) {
                        chain.push(entry.clone());
                    }
                }
                depth = depth.max(link.hop_depth);
                if parent_run.is_none() {
                    parent_run = Some(link.parent_run_id);
                }
            } else if parent_run.is_none() {
                parent_run = owner_run;
            }
        }
        cursor = parent_run;
    }

    Ok((chain, depth))
}

/// Wake any parent `NodeKind::Workflow` or `NodeKind::Task` node waiting on `child_source_id`
/// (`child_run_id` or `child_order_id`) via idempotent `AnswerWait { action: "recheck" }` (`A27`, `A123`).
pub fn wake_parent_for_child_source(
    db: &Database,
    engine: &ExecutionEngine,
    space_id: &str,
    child_source_id: &str,
) -> AppResult<usize> {
    let waiters = db.read_snapshot(|conn| {
        exec_store::find_open_dependency_waits_for_source_in_tx(conn, space_id, child_source_id)
    })?;
    let mut woken = 0usize;
    for (parent_run_id, wait_id, rev) in waiters {
        let req_id = format!("recheck:{wait_id}:{child_source_id}");
        let res = engine.execute_command(EngineCommand {
            request_id: req_id.clone(),
            space_id: space_id.to_string(),
            actor_id: "system".to_string(),
            run_id: parent_run_id.clone(),
            expected_revision: Some(rev),
            action: EngineAction::AnswerWait {
                wait_id,
                answer: Answer {
                    v: V1,
                    actor_id: "system".to_string(),
                    request_id: req_id,
                    action: "recheck".to_string(),
                    revision: rev,
                    materials: BTreeMap::new(),
                    feedback: Some(format!("child `{child_source_id}` settled")),
                    decision_id: None,
                    material_set_id: None,
                },
            },
        });
        if res.is_ok() {
            woken += 1;
            engine.notify_wake(space_id, parent_run_id, "child_settled");
        }
    }
    Ok(woken)
}

impl NodeExecutor for WorkflowNodeExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Workflow
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let NodeSpec::Workflow(ref spec) = ctx.node.spec else {
                return Err(AppError::invalid("executor.expected_workflow_spec"));
            };
            let engine = self.upgrade_engine()?;

            // 1. Check if a child workflow run is ALREADY bound for `(parent_run_id, node_id, generation)`
            let existing_link = self.db.read_snapshot(|conn| {
                wf_store::get_nested_link_in_tx(
                    conn,
                    &ctx.key.run_id,
                    &ctx.node.node_id,
                    ctx.key.generation,
                )
            })?;

            if let Some(link) = existing_link {
                if let Some(ref child_run_id) = link.child_run_id {
                    return evaluate_bound_child_workflow(&self.db, &engine, &ctx, child_run_id)
                        .await;
                }
            }

            // 2. Fresh launch: check parent metadata, ancestor call chain, cycle & depth limits!
            let (parent_source_kind, parent_source_id, ancestor_chain, current_depth) =
                self.db.read_snapshot(|conn| {
                    let (sk, sid): (String, String) = conn.query_row(
                        "SELECT source_kind, source_id FROM execution_runs
                         WHERE space_id = ?1 AND run_id = ?2",
                        params![ctx.space_id, ctx.key.run_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?;
                    let (chain, depth) =
                        collect_ancestor_call_chain_in_tx(conn, &ctx.space_id, &ctx.key.run_id)?;
                    Ok((sk, sid, chain, depth))
                })?;

            let target_key = format!("workflow:{}", spec.workflow_id);
            if ancestor_chain.iter().any(|c| c == &target_key) {
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "workflow.recursion_cycle_detected".to_string(),
                    detail: Some(format!(
                        "Cyclic nested invocation blocked: `{}` already active in call chain {:?}",
                        spec.workflow_id, ancestor_chain
                    )),
                    evidence_ids: Vec::new(),
                }));
            }
            let next_depth = current_depth.saturating_add(1);
            if next_depth > MAX_EVENT_HOPS {
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "workflow.max_hops_exceeded".to_string(),
                    detail: Some(format!(
                        "Nested workflow depth {} exceeded cap ({})",
                        next_depth, MAX_EVENT_HOPS
                    )),
                    evidence_ids: Vec::new(),
                }));
            }

            // 3. Load target sub-workflow strictly inside `ctx.space_id` (`D84` / `A274`)
            let wf_opt = self.db.read_snapshot(|conn| {
                wf_store::get_workflow_in_tx(conn, &ctx.space_id, &spec.workflow_id)
            })?;
            let Some(child_wf) = wf_opt else {
                // Check if it belongs to another space for explicit cross-space error reporting
                let other_space: Option<String> = self.db.read_snapshot(|conn| {
                    conn.query_row(
                        "SELECT space_id FROM one_workflows WHERE workflow_id = ?1",
                        params![spec.workflow_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(AppError::from)
                })?;
                let code = if other_space.is_some() {
                    "workflow.cross_space_reference_forbidden"
                } else {
                    "workflow.subworkflow_not_found"
                };
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: code.to_string(),
                    detail: Some(format!(
                        "Sub-workflow `{}` unavailable in space `{}`",
                        spec.workflow_id, ctx.space_id
                    )),
                    evidence_ids: Vec::new(),
                }));
            };

            if child_wf.lifecycle.as_deref() == Some("draft") {
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "workflow.subworkflow_not_published".to_string(),
                    detail: Some(format!("Sub-workflow `{}` is still a draft", child_wf.id)),
                    evidence_ids: Vec::new(),
                }));
            }

            // 4. Enforce A41 restricted sub-workflow binding!
            let pctx = ParentInvocationContext {
                parent_run_id: ctx.key.run_id.clone(),
                parent_source_kind,
                parent_source_id,
                parent_node_id: ctx.node.node_id.clone(),
                call_chain: ancestor_chain.clone(),
            };
            if let Err(err) =
                validate_workflow_invocation_restriction(&self.db, &ctx.space_id, &child_wf, Some(&pctx))
            {
                let is_missing_confirm = err.code.contains("restricted_missing_required_confirm")
                    || err.detail.contains("restricted_missing_required_confirm");
                let detail = if err.detail.trim().is_empty() {
                    err.code.clone()
                } else {
                    err.detail.clone()
                };
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: if is_missing_confirm {
                        "workflow.restricted_missing_required_confirm".to_string()
                    } else {
                        "workflow.restricted_subworkflow_forbidden".to_string()
                    },
                    detail: Some(detail),
                    evidence_ids: Vec::new(),
                }));
            }

            // 5. Strict input scoping (`A141`): forward ONLY explicitly wired `ctx.inputs`
            let scoped_initial = build_scoped_child_initial_input(&ctx.inputs);
            let compiled = compile_workflow(&child_wf, None, scoped_initial.as_deref())?;
            let child_run_id = uid("wfrun");
            let now_secs = now_epoch();
            let now_ms = (now_secs * 1000.0) as i64;

            let recovery_mode = match child_wf.recovery_policy.as_deref() {
                Some("smart_auto") => RecoveryMode::SmartAuto,
                _ => RecoveryMode::Manual,
            };
            let config = RunConfig {
                v: V1,
                recovery: Recovery {
                    source: ConfigSource::Workflow,
                    mode: recovery_mode,
                },
                workflow: Some(WorkflowSettings {
                    definition_version: child_wf.version,
                    source: ConfigSource::Workflow,
                    harness: child_wf.harness_policy.clone(),
                    model: String::new(),
                    reasoning_effort: None,
                }),
                max_total_reopens: Some(6),
                max_repairs_per_run: Some(3),
            };
            let decision = PlanDecision {
                v: V1,
                actor_id: "system".to_string(),
                source_ref: format!(
                    "subworkflow:{}:{}:g{}",
                    ctx.key.run_id, ctx.node.node_id, ctx.key.generation
                ),
                reason: format!("Invoke sub-workflow `{}`", child_wf.name),
                changed_nodes: Vec::new(),
                invalidated_nodes: Vec::new(),
                retained_attempts: BTreeMap::new(),
                approval_ref: None,
            };

            let req_id = format!(
                "subwf:{}:{}:g{}",
                ctx.key.run_id, ctx.node.node_id, ctx.key.generation
            );
            engine.execute_command(EngineCommand {
                request_id: req_id,
                space_id: ctx.space_id.clone(),
                actor_id: "system".to_string(),
                run_id: child_run_id.clone(),
                expected_revision: None,
                action: EngineAction::SubmitPlan {
                    source_kind: "workflow".to_string(),
                    source_id: child_wf.id.clone(),
                    plan: compiled.plan,
                    decision,
                    scope: compiled.scope,
                    inputs: compiled.inputs,
                    config,
                },
            })?;

            // Link `parent_run_id` + inherit any active parent pauses + persist `one_workflow_runs` + `one_nested_node_links`
            let mut next_chain = ancestor_chain;
            next_chain.push(target_key);
            self.db.write_tx(|tx| {
                exec_store::set_parent_run_in_tx(
                    tx,
                    &ctx.space_id,
                    &child_run_id,
                    &ctx.key.run_id,
                    now_secs,
                )?;
                let run_number = wf_store::next_run_number_in_tx(tx, &ctx.space_id)?;
                wf_store::insert_workflow_run_in_tx(
                    tx,
                    &WorkflowRunMetaRow {
                        run_id: child_run_id.clone(),
                        space_id: ctx.space_id.clone(),
                        workflow_id: child_wf.id.clone(),
                        workflow_name: child_wf.name.clone(),
                        run_number,
                        trigger_label: format!("子流程调用 ({})", ctx.node.title),
                        harness_label: child_wf.harness_policy.clone(),
                        is_partial_test: false,
                        partial_range_label: None,
                        draft_override: None,
                        started_at: now_ms,
                        updated_at: now_ms,
                    },
                )?;
                wf_store::upsert_nested_link_in_tx(
                    tx,
                    &NestedNodeLinkRow {
                        space_id: ctx.space_id.clone(),
                        parent_run_id: ctx.key.run_id.clone(),
                        parent_node_id: ctx.node.node_id.clone(),
                        generation: ctx.key.generation,
                        child_kind: "workflow".to_string(),
                        child_run_id: Some(child_run_id.clone()),
                        child_order_id: None,
                        hop_depth: next_depth,
                        call_chain: next_chain.clone(),
                        status: "active".to_string(),
                        created_at: now_ms,
                        updated_at: now_ms,
                    },
                )?;
                Ok(())
            })?;

            // Drive the child run cleanly WITHOUT holding any session slot in the parent!
            // If child completes immediately (no waits/pauses), return `Completed` right away;
            // otherwise return `Waiting(Dependency { source_ids: [child_run_id] })` so parent
            // releases all threads & session slots immediately!
            let _ = engine.run_until_idle(&ctx.space_id, &child_run_id).await;
            evaluate_bound_child_workflow(&self.db, &engine, &ctx, &child_run_id).await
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

async fn evaluate_bound_child_workflow(
    db: &Database,
    engine: &Arc<ExecutionEngine>,
    ctx: &NodeContext,
    child_run_id: &str,
) -> AppResult<NodeOutcome> {
    let Some(child_snap) = engine.snapshot(&ctx.space_id, child_run_id)? else {
        return Ok(NodeOutcome::Failed(Failure {
            v: V1,
            code: "workflow.child_run_missing".to_string(),
            detail: Some(format!("Bound child workflow run `{child_run_id}` not found")),
            evidence_ids: vec![format!("run:{child_run_id}")],
        }));
    };

    match child_snap.run.status {
        ExecutionStatus::Completed => {
            let mut outputs = BTreeMap::new();
            let mut child_resource_id = child_run_id.to_string();
            if let Some(ref res) = child_snap.run.result {
                if let Some((_k, first_mat)) = res.outputs.iter().next() {
                    child_resource_id = first_mat.resource_id.clone();
                }
                for (k, mat) in &res.outputs {
                    outputs.insert(k.clone(), mat.clone());
                }
            }
            let summary = format!(
                "Child workflow run `{child_run_id}` completed ({} outputs)",
                outputs.len()
            );
            outputs.insert(
                "result".to_string(),
                MaterialVersion {
                    resource_kind: "workflow_run".to_string(),
                    resource_id: child_resource_id,
                    version: format!("run:{child_run_id}:rev{}", child_snap.run.revision),
                    unit_id: Some(child_run_id.to_string()),
                    origin: Some(OutputOrigin {
                        run_id: ctx.key.run_id.clone(),
                        node_id: ctx.node.node_id.clone(),
                        generation: ctx.key.generation,
                        attempt_id: ctx.key.attempt_id.clone(),
                        output: "result".to_string(),
                    }),
                    verification_ids: vec![format!("run:{child_run_id}")],
                },
            );
            let _ = db.write_tx(|tx| {
                tx.execute(
                    "UPDATE one_nested_node_links SET status = 'completed', updated_at = ?1
                     WHERE parent_run_id = ?2 AND parent_node_id = ?3 AND generation = ?4",
                    params![
                        (now_epoch() * 1000.0) as i64,
                        ctx.key.run_id,
                        ctx.node.node_id,
                        ctx.key.generation
                    ],
                )?;
                Ok(())
            });
            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary,
                evidence_ids: vec![format!("run:{child_run_id}")],
                route_selection: None,
            }))
        }
        ExecutionStatus::Failed | ExecutionStatus::Cancelled => {
            let status_str = match child_snap.run.status {
                ExecutionStatus::Failed => "failed",
                ExecutionStatus::Cancelled => "cancelled",
                _ => "stopped",
            };
            let detail = child_snap
                .run
                .result
                .as_ref()
                .and_then(|r| r.failure.as_ref())
                .map(|e| e.detail.clone().unwrap_or_else(|| e.code.clone()))
                .unwrap_or_else(|| {
                    format!("Child workflow run `{child_run_id}` ended as {status_str}")
                });
            Ok(NodeOutcome::Failed(Failure {
                v: V1,
                code: format!("child_workflow.{status_str}"),
                detail: Some(detail),
                evidence_ids: vec![format!("run:{child_run_id}")],
            }))
        }
        _ => Ok(NodeOutcome::Waiting(WaitScope::Dependency {
            v: V1,
            required: Vec::new(),
            source_ids: vec![child_run_id.to_string()],
        })),
    }
}

/// Serialize ONLY the explicit inputs bound to this `NodeKind::Workflow` node (`A141` strict scoping).
fn build_scoped_child_initial_input(inputs: &Inputs) -> Option<String> {
    let mut map = serde_json::Map::new();
    for (k, mat) in &inputs.values {
        map.insert(
            k.clone(),
            serde_json::json!({
                "resource_kind": mat.resource_kind,
                "resource_id": mat.resource_id,
                "version": mat.version,
            }),
        );
    }
    if let Some(ref init_vals) = inputs.initial_values {
        for (k, val) in init_vals {
            let json_v = match val {
                InitialValue::Text(s) => serde_json::Value::String(s.clone()),
                InitialValue::Number(n) => serde_json::json!(n),
                InitialValue::Flag(b) => serde_json::Value::Bool(*b),
            };
            map.insert(k.clone(), json_v);
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(map).to_string())
    }
}
