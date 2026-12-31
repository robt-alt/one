use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;

use crate::execution::engine::ExecutionEngine;
use crate::execution::plan::{apply_patch, Capabilities, PatchOutcome, PlanPatch};
use crate::execution::ports::{CommitReceipt, EngineAction, EngineCommand};
use crate::execution::wire::{PlanDecision, V1};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;

/// Safety guardrail limiting automated replanning edits per single run (`4.1`).
pub const MAX_AUTO_PLAN_EDITS_PER_RUN: usize = 3;

#[derive(Debug, Clone)]
pub struct ReplanResult {
    pub receipt: CommitReceipt,
    pub outcome: PatchOutcome,
    pub auto_edit_count: usize,
}

/// Apply an incremental `PlanPatch` to an active `ExecutionEngine` run with:
/// 1. `MAX_AUTO_PLAN_EDITS_PER_RUN` guardrail for automated edits (user edits bypass auto cap);
/// 2. Preservation of all unaffected upstream completed attempts via `retained_attempts`;
/// 3. Full DAG cycle & dangling-ref validation before committing `EngineAction::UpdatePlan`.
#[allow(clippy::too_many_arguments)]
pub fn apply_work_plan_patch(
    engine: &ExecutionEngine,
    space_id: &str,
    run_id: &str,
    actor_id: &str,
    source_ref: &str,
    reason: &str,
    is_auto_edit: bool,
    patch: &PlanPatch,
) -> AppResult<ReplanResult> {
    let snap = engine
        .snapshot(space_id, run_id)?
        .ok_or_else(|| AppError::not_found(format!("Run `{run_id}` not found")))?;

    let existing_auto_edits = count_auto_plan_edits(engine, run_id)?;
    if is_auto_edit && existing_auto_edits >= MAX_AUTO_PLAN_EDITS_PER_RUN {
        return Err(AppError::with_detail(
            "work.replan_budget_exhausted",
            format!(
                "Automated plan edits reached cap ({MAX_AUTO_PLAN_EDITS_PER_RUN}) for run `{run_id}`; user decision required"
            ),
        ));
    }

    let retired_ids = load_retired_node_ids(engine, run_id, &snap.plan.nodes)?;
    let caps = Capabilities {
        registered_kinds: engine.registered_kinds(),
        allow_unregistered_kinds: false,
        initial_input_keys: snap
            .run
            .inputs
            .initial_values
            .as_ref()
            .map(|m| m.keys().cloned().collect()),
    };

    let outcome = apply_patch(&snap.plan, snap.run.plan_version, &retired_ids, patch, &caps, None)
        .map_err(|issues| {
            let codes: Vec<String> = issues.iter().map(|i| format!("{}:{}", i.code, i.path)).collect();
            AppError::with_detail(
                "work.replan_invalid",
                format!("Plan patch rejected: {}", codes.join(", ")),
            )
        })?;

    // Build `retained_attempts` for every reusable node that already has an effective completed attempt
    let mut retained_attempts = BTreeMap::new();
    for node_id in &outcome.reusable_nodes {
        if let Some(nr) = snap.nodes.get(node_id) {
            if let Some(ref eff_id) = nr.effective_attempt_id {
                retained_attempts.insert(node_id.clone(), eff_id.clone());
            }
        }
    }

    let decision = PlanDecision {
        v: V1,
        actor_id: actor_id.to_string(),
        source_ref: if is_auto_edit {
            format!("auto_replan:{source_ref}")
        } else {
            source_ref.to_string()
        },
        reason: reason.to_string(),
        changed_nodes: outcome.changed_nodes.iter().cloned().collect(),
        invalidated_nodes: outcome.invalidated_nodes.iter().cloned().collect(),
        retained_attempts,
        approval_ref: None,
    };

    let receipt = engine.execute_command(EngineCommand {
        request_id: uid("replan"),
        space_id: space_id.to_string(),
        actor_id: actor_id.to_string(),
        run_id: run_id.to_string(),
        expected_revision: Some(snap.run.revision),
        action: EngineAction::UpdatePlan {
            base_version: snap.run.plan_version,
            candidate: outcome.candidate.clone(),
            decision,
        },
    })?;

    Ok(ReplanResult {
        receipt,
        outcome,
        auto_edit_count: if is_auto_edit {
            existing_auto_edits + 1
        } else {
            existing_auto_edits
        },
    })
}

/// Allocate a collision-free ephemeral specialist display name / key scoped to `(order_id, assignment_key)`
/// using deterministic short suffixing (eliminating legacy 1..999 probe loops per `4.1`).
pub fn allocate_ephemeral_agent_key(
    base_name: &str,
    order_id: &str,
    assignment_key: &str,
) -> String {
    let clean_base = base_name.trim();
    let prefix = if clean_base.is_empty() {
        "Specialist"
    } else {
        clean_base
    };
    let short_order: String = order_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let short_assign: String = assignment_key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    format!("{prefix} [{short_order}-{short_assign}]")
}

fn count_auto_plan_edits(engine: &ExecutionEngine, run_id: &str) -> AppResult<usize> {
    engine.db().read_snapshot(|conn| {
        let mut stmt = conn.prepare(
            "SELECT decision_json FROM execution_plans WHERE run_id = ?1 AND plan_version > 1",
        )?;
        let rows = stmt.query_map(params![run_id], |r| r.get::<_, String>(0))?;
        let mut count = 0usize;
        for raw in rows {
            let s = raw?;
            if s.contains("\"auto_replan:") {
                count += 1;
            }
        }
        Ok(count)
    })
}

fn load_retired_node_ids(
    engine: &ExecutionEngine,
    run_id: &str,
    current_nodes: &[crate::execution::wire::ExecutionNode],
) -> AppResult<BTreeSet<String>> {
    let active: BTreeSet<String> = current_nodes.iter().map(|n| n.node_id.clone()).collect();
    engine.db().read_snapshot(|conn| {
        let mut stmt = conn.prepare("SELECT node_id FROM execution_node_runs WHERE run_id = ?1")?;
        let rows = stmt.query_map(params![run_id], |r| r.get::<_, String>(0))?;
        let mut retired = BTreeSet::new();
        for raw in rows {
            let nid = raw?;
            if !active.contains(&nid) {
                retired.insert(nid);
            }
        }
        Ok(retired)
    })
}

#[cfg(test)]
#[path = "replan_tests.rs"]
mod tests;
