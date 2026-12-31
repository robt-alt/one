pub mod unblocks;

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::domain::activity::ExecutionStep;
use crate::domain::work::{
    ApprovalPolicy, EffectLevel, IsolationMode, WorkArtifact, WorkCheckpoint, WorkOrder,
    WorkOrderStatus, WorkReview, WorkStage, WorkStageKind, WorkStageStatus, WorkUnit,
    WorkUnitStatus, WorkVerification,
};
use crate::execution::store::{self, AttemptRecord, NodeRunRecord, RunSnapshot};
use crate::execution::wire::{
    ConfigSource, ExecutionStatus, NodeSpec, PauseMode, PauseSummary, PauseTarget, RecoverySource,
    RecoverySummary, WaitScope, WaitSummary, WorkDelta, WorkExecutionSummary, WorkSnapshot,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;

/// Projected `WorkOrder` wire view combining backwards-compatible order fields with the
/// authoritative P0 `WorkExecutionSummary` (2.2 / 4.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectedWorkOrder {
    #[serde(flatten)]
    pub order: WorkOrder,
    pub execution: WorkExecutionSummary,
}

#[derive(Debug, Clone)]
struct OrderDbRow {
    order: WorkOrder,
    order_revision: i64,
    owner_revision: i64,
    current_run_id: Option<String>,
    owner_run_id: Option<String>,
}

/// Pure read-only snapshot projection service (02#query / 2.2 / A278).
/// Produces zero SQLite writes, zero wakes, and zero executor invocations.
#[derive(Clone)]
pub struct WorkQueryService {
    db: Database,
}

impl WorkQueryService {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Return a consistent space-scoped `WorkSnapshot` read inside a single read-only transaction.
    pub fn list_snapshot(&self, space_id: &str) -> AppResult<WorkSnapshot<ProjectedWorkOrder>> {
        let sid = space_id.to_string();
        self.db.read_snapshot(move |tx| {
            let snapshot_revision = store::get_space_revision_in_tx(tx, &sid)?;
            let rows = load_space_order_rows_in_tx(tx, &sid)?;
            let mut orders = Vec::with_capacity(rows.len());
            for row in rows {
                orders.push(project_order_row_in_tx(tx, row, snapshot_revision)?);
            }
            Ok(WorkSnapshot {
                space_id: sid,
                snapshot_revision,
                orders,
            })
        })
    }

    /// Return a single projected order strictly scoped to `space_id` (D84).
    pub fn get_order_snapshot(
        &self,
        space_id: &str,
        order_id: &str,
    ) -> AppResult<Option<(i64, ProjectedWorkOrder)>> {
        let sid = space_id.to_string();
        let oid = order_id.to_string();
        self.db.read_snapshot(move |tx| {
            let snapshot_revision = store::get_space_revision_in_tx(tx, &sid)?;
            let Some(row) = load_single_order_row_in_tx(tx, &sid, &oid)? else {
                return Ok(None);
            };
            let projected = project_order_row_in_tx(tx, row, snapshot_revision)?;
            Ok(Some((snapshot_revision, projected)))
        })
    }

    /// Return incremental changed orders with `order_revision > since_revision` (4.2 sync).
    pub fn list_delta(
        &self,
        space_id: &str,
        since_revision: i64,
    ) -> AppResult<WorkDelta<ProjectedWorkOrder>> {
        let sid = space_id.to_string();
        self.db.read_snapshot(move |tx| {
            let snapshot_revision = store::get_space_revision_in_tx(tx, &sid)?;
            let rows = load_space_order_rows_in_tx(tx, &sid)?;
            let mut orders = Vec::new();
            for row in rows {
                if row.order_revision > since_revision {
                    orders.push(project_order_row_in_tx(tx, row, snapshot_revision)?);
                }
            }
            Ok(WorkDelta {
                space_id: sid,
                snapshot_revision,
                orders,
                removed: Vec::new(),
            })
        })
    }
}

/// Synchronize materialized `work_orders.status`, `work_stages.status`, `work_orders.order_revision`,
/// and `one_space_revisions` atomically inside the caller's `write_tx` (P1-6 / N-P1-04).
pub fn sync_order_projection_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    order_id: &str,
    now: f64,
) -> AppResult<i64> {
    let new_space_rev = store::bump_space_revision_in_tx(tx, space_id)?;
    let Some(row) = load_single_order_row_in_tx(tx, space_id, order_id)? else {
        return Ok(new_space_rev);
    };
    let projected = project_order_row_in_tx(tx, row, new_space_rev)?;

    tx.execute(
        "UPDATE work_orders
         SET status=?1, current_stage_index=?2, order_revision=?3, updated_at=?4
         WHERE id=?5 AND space_id=?6",
        params![
            projected.order.status.as_str(),
            projected.order.current_stage_index,
            new_space_rev,
            now,
            order_id,
            space_id
        ],
    )?;

    for stage in &projected.order.stages {
        tx.execute(
            "UPDATE work_stages SET status=?1, updated_at=?2 WHERE id=?3 AND order_id=?4",
            params![stage.status.as_str(), now, stage.id, order_id],
        )?;
    }

    Ok(new_space_rev)
}

fn load_space_order_rows_in_tx(conn: &Connection, space_id: &str) -> AppResult<Vec<OrderDbRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, space_id, title, brief, root_workspace_id, source_room_id, source_msg_id,
                card_msg_id, source_doc_ids_json, isolation_mode, approval_policy, effect_level,
                status, current_stage_index, max_rework_rounds, rework_count, delivery_summary,
                parent_agent_id, next_role, parent_summary, target_order_id, parent_order_id,
                depends_on_order_ids_json, execution_mode, raw_input, task_meta_json,
                created_at, updated_at, owner_revision, order_revision, current_run_id, owner_run_id
         FROM work_orders
         WHERE space_id = ?1
         ORDER BY updated_at DESC, id DESC",
    )?;
    let rows = stmt.query_map(params![space_id], decode_order_db_row)?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item?);
    }
    Ok(out)
}

fn load_single_order_row_in_tx(
    conn: &Connection,
    space_id: &str,
    order_id: &str,
) -> AppResult<Option<OrderDbRow>> {
    conn.query_row(
        "SELECT id, space_id, title, brief, root_workspace_id, source_room_id, source_msg_id,
                card_msg_id, source_doc_ids_json, isolation_mode, approval_policy, effect_level,
                status, current_stage_index, max_rework_rounds, rework_count, delivery_summary,
                parent_agent_id, next_role, parent_summary, target_order_id, parent_order_id,
                depends_on_order_ids_json, execution_mode, raw_input, task_meta_json,
                created_at, updated_at, owner_revision, order_revision, current_run_id, owner_run_id
         FROM work_orders
         WHERE space_id = ?1 AND id = ?2",
        params![space_id, order_id],
        decode_order_db_row,
    )
    .optional()
    .map_err(Into::into)
}

fn decode_order_db_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OrderDbRow> {
    let doc_ids_raw: String = r.get(8)?;
    let deps_raw: String = r.get(22)?;
    let meta_raw: String = r.get(25)?;
    let source_doc_ids: Vec<i64> = serde_json::from_str(&doc_ids_raw).unwrap_or_default();
    let depends_on_order_ids: Vec<String> = serde_json::from_str(&deps_raw).unwrap_or_default();
    let task_meta: Map<String, Value> = serde_json::from_str(&meta_raw).unwrap_or_default();

    let order = WorkOrder {
        id: r.get(0)?,
        space_id: r.get(1)?,
        title: r.get(2)?,
        brief: r.get(3)?,
        root_workspace_id: r.get(4)?,
        source_room_id: r.get(5)?,
        source_msg_id: r.get(6)?,
        card_msg_id: r.get(7)?,
        source_doc_ids,
        isolation_mode: IsolationMode::from_str_lossy(&r.get::<_, String>(9)?),
        approval_policy: ApprovalPolicy::from_str_lossy(&r.get::<_, String>(10)?),
        effect_level: EffectLevel::from_str_lossy(&r.get::<_, String>(11)?),
        status: WorkOrderStatus::from_str_lossy(&r.get::<_, String>(12)?),
        current_stage_index: r.get(13)?,
        max_rework_rounds: r.get(14)?,
        rework_count: r.get(15)?,
        delivery_summary: r.get(16)?,
        parent_agent_id: r.get(17)?,
        next_role: r.get(18)?,
        parent_summary: r.get(19)?,
        target_order_id: r.get(20)?,
        parent_order_id: r.get(21)?,
        depends_on_order_ids,
        execution_mode: r.get(23)?,
        raw_input: r.get(24)?,
        task_meta,
        created_at: r.get(26)?,
        updated_at: r.get(27)?,
        stages: Vec::new(),
    };

    Ok(OrderDbRow {
        order,
        owner_revision: r.get(28)?,
        order_revision: r.get(29)?,
        current_run_id: r.get(30)?,
        owner_run_id: r.get(31)?,
    })
}

fn load_direct_order_pauses_in_tx(
    conn: &Connection,
    order_id: &str,
) -> AppResult<Vec<PauseSummary>> {
    let mut stmt = conn.prepare(
        "SELECT pause_id, mode FROM work_pause_requests
         WHERE order_id = ?1 AND released_at IS NULL
         ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map(params![order_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for item in rows {
        let (pause_id, mode_str) = item?;
        let mode = if mode_str == "immediate" {
            PauseMode::Immediate
        } else {
            PauseMode::Graceful
        };
        out.push(PauseSummary {
            pause_id,
            target: PauseTarget::Order {
                order_id: order_id.to_string(),
            },
            mode,
        });
    }
    Ok(out)
}

fn load_stages_and_units_in_tx(
    conn: &Connection,
    order_id: &str,
    run_snap: Option<&RunSnapshot>,
) -> AppResult<Vec<WorkStage>> {
    // Load unit -> node_id binding map when a run exists so projection reads ONLY from execution tables (A278)
    let mut unit_to_node: BTreeMap<String, String> = BTreeMap::new();
    if let Some(snap) = run_snap {
        let mut b_stmt = conn.prepare(
            "SELECT unit_id, node_id FROM work_node_bindings
             WHERE run_id = ?1 AND kind = 'unit' AND unit_id IS NOT NULL",
        )?;
        let rows = b_stmt.query_map(params![snap.run.run_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for item in rows {
            let (uid, nid) = item?;
            unit_to_node.insert(uid, nid);
        }
    }

    let mut stage_stmt = conn.prepare(
        "SELECT id, order_id, stage_index, title, role_key, stage_kind, status, join_summary, created_at, updated_at
         FROM work_stages
         WHERE order_id = ?1
         ORDER BY stage_index ASC",
    )?;
    let stage_rows = stage_stmt.query_map(params![order_id], |r| {
        Ok(WorkStage {
            id: r.get(0)?,
            order_id: r.get(1)?,
            stage_index: r.get(2)?,
            title: r.get(3)?,
            role_key: r.get(4)?,
            stage_kind: WorkStageKind::from_str_lossy(&r.get::<_, String>(5)?),
            status: WorkStageStatus::from_str_lossy(&r.get::<_, String>(6)?),
            join_summary: r.get(7)?,
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
            units: Vec::new(),
            reviews: Vec::new(),
        })
    })?;
    let mut stages: Vec<WorkStage> = stage_rows.collect::<Result<Vec<_>, _>>()?;
    drop(stage_stmt);

    // Load reviews grouped by stage
    let mut rev_stmt = conn.prepare(
        "SELECT id, stage_id, order_id, reviewer_agent_id, reviewer_name, verdict, summary,
                target_unit_ids_json, created_at
         FROM work_reviews
         WHERE order_id = ?1
         ORDER BY id ASC",
    )?;
    let rev_rows = rev_stmt.query_map(params![order_id], |r| {
        let targets_raw: String = r.get(7)?;
        let targets: Vec<String> = serde_json::from_str(&targets_raw).unwrap_or_default();
        Ok(WorkReview {
            id: r.get(0)?,
            stage_id: r.get(1)?,
            order_id: r.get(2)?,
            reviewer_agent_id: r.get(3)?,
            reviewer_name: r.get(4)?,
            verdict: r.get(5)?,
            summary: r.get(6)?,
            target_unit_ids: targets,
            created_at: r.get(8)?,
        })
    })?;
    let mut reviews_by_stage: BTreeMap<String, Vec<WorkReview>> = BTreeMap::new();
    for item in rev_rows {
        let rev = item?;
        reviews_by_stage
            .entry(rev.stage_id.clone())
            .or_default()
            .push(rev);
    }
    drop(rev_stmt);

    // Load units (11 persistent structural columns + legacy columns only used when run_snap is None!)
    let mut unit_stmt = conn.prepare(
        "SELECT id, order_id, stage_id, workspace_id, target_cwd, driver_id, sandbox_path,
                sandbox_meta_json, current_round, created_at, updated_at,
                title, brief_override, agent_id, provider_session_id, status,
                retry_count, summary, error, activity_steps_json
         FROM work_units
         WHERE order_id = ?1
         ORDER BY created_at ASC, id ASC",
    )?;
    let unit_rows = unit_stmt.query_map(params![order_id], |r| {
        let meta_raw: String = r.get(7)?;
        let steps_raw: String = r.get::<_, String>(19).unwrap_or_else(|_| "[]".to_string());
        Ok(WorkUnit {
            id: r.get(0)?,
            order_id: r.get(1)?,
            stage_id: r.get(2)?,
            workspace_id: r.get(3)?,
            target_cwd: r.get(4)?,
            driver_id: r.get(5)?,
            sandbox_path: r.get(6)?,
            sandbox_meta: serde_json::from_str(&meta_raw).unwrap_or_default(),
            current_round: r.get(8)?,
            created_at: r.get(9)?,
            updated_at: r.get(10)?,
            title: r.get(11)?,
            brief_override: r.get(12)?,
            agent_id: r.get(13)?,
            provider_session_id: r.get(14)?,
            status: WorkUnitStatus::from_str_lossy(&r.get::<_, String>(15)?),
            retry_count: r.get(16)?,
            summary: r.get(17)?,
            error: r.get(18)?,
            checkpoints: Vec::new(),
            latest_artifacts: Vec::new(),
            latest_verification: None,
            activity_steps: serde_json::from_str::<Vec<ExecutionStep>>(&steps_raw)
                .unwrap_or_default(),
        })
    })?;
    let mut units_by_stage: BTreeMap<String, Vec<WorkUnit>> = BTreeMap::new();
    for item in unit_rows {
        let mut unit = item?;
        unit.checkpoints = load_unit_checkpoints_in_tx(conn, &unit.id)?;
        unit.latest_verification = load_unit_latest_verification_in_tx(conn, &unit.id)?;

        // A278 / D89: When a P0 run is active/bound, project the 9 unit fields strictly from
        // `execution_plans`, `execution_node_runs`, and `execution_attempts` — ignoring legacy cols!
        if let Some(snap) = run_snap {
            let node_id = unit_to_node
                .get(&unit.id)
                .cloned()
                .unwrap_or_else(|| format!("unit:{}", unit.id));
            if let Some(nr) = snap.nodes.get(&node_id) {
                project_unit_from_execution(conn, &mut unit, snap, &node_id, nr)?;
            }
        } else if let Some(last_cp) = unit.checkpoints.last() {
            unit.latest_artifacts = load_checkpoint_artifacts_in_tx(conn, &last_cp.id)?;
        }

        units_by_stage
            .entry(unit.stage_id.clone())
            .or_default()
            .push(unit);
    }
    drop(unit_stmt);

    for stage in &mut stages {
        stage.units = units_by_stage.remove(&stage.id).unwrap_or_default();
        stage.reviews = reviews_by_stage.remove(&stage.id).unwrap_or_default();
        if run_snap.is_some() && !stage.units.is_empty() {
            stage.status = project_stage_status(&stage.units, &stage.reviews);
        }
    }

    Ok(stages)
}

fn project_unit_from_execution(
    conn: &Connection,
    unit: &mut WorkUnit,
    snap: &RunSnapshot,
    node_id: &str,
    nr: &NodeRunRecord,
) -> AppResult<()> {
    // 1. Title, brief_override, and agent_id come strictly from the active ExecutionPlan node!
    if let Some(plan_node) = snap.plan.nodes.iter().find(|n| n.node_id == node_id) {
        unit.title = plan_node.title.clone();
        if let NodeSpec::Agent(spec) = &plan_node.spec {
            unit.brief_override = spec.brief.clone();
            match &spec.assignment {
                crate::execution::wire::Assignment::Existing { agent_id } => {
                    unit.agent_id = agent_id.clone();
                }
                crate::execution::wire::Assignment::Dynamic { role_key, .. } => {
                    unit.agent_id = format!("dynamic:{role_key}");
                }
            }
        }
    }

    // 2. Locate current and effective attempts (N-P2-05)
    let current_att: Option<&AttemptRecord> = nr
        .current_attempt_id
        .as_deref()
        .and_then(|aid| snap.attempts.iter().find(|a| a.attempt_id == aid));
    let effective_att: Option<&AttemptRecord> = nr
        .effective_attempt_id
        .as_deref()
        .and_then(|aid| snap.attempts.iter().find(|a| a.attempt_id == aid));

    // 3. Project status from node status + attempt progress stage (02#query table)
    unit.status = match nr.status.as_str() {
        "unready" | "ready" => {
            if nr.generation > 1 && effective_att.is_none() {
                WorkUnitStatus::ChangesRequested
            } else {
                WorkUnitStatus::Pending
            }
        }
        "running" => match current_att.and_then(|a| a.progress.stage) {
            Some(crate::execution::wire::ProgressStage::Preparing) => WorkUnitStatus::Preparing,
            Some(crate::execution::wire::ProgressStage::Verifying) => WorkUnitStatus::Verifying,
            _ => WorkUnitStatus::Running,
        },
        "waiting" => WorkUnitStatus::Pending,
        "completed" => {
            // Delivered only when a verified Deliver operation receipt exists for this unit's effective output
            let delivered = snap.operations.iter().any(|op| {
                op.handler == "deliver"
                    && op.status == "done"
                    && matches!(
                        &op.input,
                        crate::execution::wire::OperationInput::Deliver { unit_id: Some(uid), .. }
                        if uid == &unit.id
                    )
            });
            if delivered {
                WorkUnitStatus::Delivered
            } else {
                WorkUnitStatus::Completed
            }
        }
        "failed" => WorkUnitStatus::Failed,
        "cancelled" => WorkUnitStatus::Cancelled,
        "skipped" => WorkUnitStatus::Completed,
        _ => WorkUnitStatus::Pending,
    };

    // 4. Project summary, error, retry_count, provider_session_id, and activity_steps strictly from attempts!
    let active_or_eff = effective_att.or(current_att);
    unit.summary = effective_att
        .and_then(|a| a.result.as_ref())
        .map(|r| r.summary.clone())
        .or_else(|| current_att.map(|a| a.progress.summary.clone()))
        .unwrap_or_default();
    unit.error = current_att
        .and_then(|a| a.error.as_ref())
        .map(|e| {
            e.detail
                .clone()
                .unwrap_or_else(|| e.code.clone())
        })
        .unwrap_or_default();
    unit.retry_count = active_or_eff.map(|a| a.repair_count as i32).unwrap_or(0);
    unit.provider_session_id = active_or_eff
        .and_then(|a| a.resources.session_ref_ids.first().cloned())
        .unwrap_or_default();
    unit.activity_steps = active_or_eff
        .and_then(|a| a.progress.steps.clone())
        .unwrap_or_default();

    // 5. N-P2-05: Select effective checkpoint strictly from effective_attempt_id via work_attempt_links
    if let Some(eff) = effective_att {
        let linked_cp_id: Option<String> = conn
            .query_row(
                "SELECT record_id FROM work_attempt_links
                 WHERE attempt_id = ?1 AND kind = 'checkpoint'
                 ORDER BY rowid DESC LIMIT 1",
                params![eff.attempt_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(cp_id) = linked_cp_id {
            unit.latest_artifacts = load_checkpoint_artifacts_in_tx(conn, &cp_id)?;
        }
    }

    Ok(())
}

fn project_stage_status(units: &[WorkUnit], reviews: &[WorkReview]) -> WorkStageStatus {
    if units.iter().any(|u| {
        matches!(
            u.status,
            WorkUnitStatus::Preparing | WorkUnitStatus::Running | WorkUnitStatus::Verifying
        )
    }) {
        return WorkStageStatus::Running;
    }
    if units.iter().any(|u| u.status == WorkUnitStatus::Failed) {
        return WorkStageStatus::Failed;
    }
    if units
        .iter()
        .any(|u| u.status == WorkUnitStatus::ChangesRequested)
    {
        return WorkStageStatus::ChangesRequested;
    }
    if units.iter().all(|u| {
        matches!(
            u.status,
            WorkUnitStatus::Completed | WorkUnitStatus::Delivered
        )
    }) {
        if reviews.iter().any(|r| r.verdict == "changes_requested") {
            return WorkStageStatus::ChangesRequested;
        }
        return WorkStageStatus::Completed;
    }
    WorkStageStatus::Pending
}

fn load_unit_checkpoints_in_tx(
    conn: &Connection,
    unit_id: &str,
) -> AppResult<Vec<WorkCheckpoint>> {
    let mut stmt = conn.prepare(
        "SELECT id, unit_id, round, ref_token, summary, artifact_count, created_at
         FROM work_checkpoints
         WHERE unit_id = ?1
         ORDER BY round ASC, created_at ASC",
    )?;
    let rows = stmt.query_map(params![unit_id], |r| {
        Ok(WorkCheckpoint {
            id: r.get(0)?,
            unit_id: r.get(1)?,
            round: r.get(2)?,
            ref_token: r.get(3)?,
            summary: r.get(4)?,
            artifact_count: r.get(5)?,
            created_at: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn load_checkpoint_artifacts_in_tx(
    conn: &Connection,
    checkpoint_id: &str,
) -> AppResult<Vec<WorkArtifact>> {
    let mut stmt = conn.prepare(
        "SELECT id, unit_id, checkpoint_id, relative_path, change_kind, artifact_kind, size_bytes, meta_json
         FROM work_artifacts
         WHERE checkpoint_id = ?1
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![checkpoint_id], |r| {
        let meta_raw: String = r.get(7)?;
        Ok(WorkArtifact {
            id: r.get(0)?,
            unit_id: r.get(1)?,
            checkpoint_id: r.get(2)?,
            relative_path: r.get(3)?,
            change_kind: r.get(4)?,
            artifact_kind: r.get(5)?,
            size_bytes: r.get::<_, i64>(6)?.max(0) as u64,
            meta: serde_json::from_str(&meta_raw).unwrap_or_default(),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn load_unit_latest_verification_in_tx(
    conn: &Connection,
    unit_id: &str,
) -> AppResult<Option<WorkVerification>> {
    conn.query_row(
        "SELECT id, unit_id, checkpoint_id, verifier_id, command_label, passed, exit_code,
                summary, log_tail, evidence_paths_json, duration_ms, created_at
         FROM work_verifications
         WHERE unit_id = ?1
         ORDER BY id DESC LIMIT 1",
        params![unit_id],
        |r| {
            let paths_raw: String = r.get(9)?;
            Ok(WorkVerification {
                id: r.get(0)?,
                unit_id: r.get(1)?,
                checkpoint_id: r.get(2)?,
                verifier_id: r.get(3)?,
                command_label: r.get(4)?,
                passed: r.get::<_, i64>(5)? != 0,
                exit_code: r.get(6)?,
                summary: r.get(7)?,
                log_tail: r.get(8)?,
                evidence_paths: serde_json::from_str(&paths_raw).unwrap_or_default(),
                duration_ms: r.get(10)?,
                created_at: r.get(11)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn project_order_row_in_tx(
    conn: &Connection,
    mut row: OrderDbRow,
    snapshot_revision: i64,
) -> AppResult<ProjectedWorkOrder> {
    let run_snap = match &row.current_run_id {
        Some(rid) => store::load_run_snapshot_in_tx(conn, &row.order.space_id, rid)?,
        None => None,
    };

    // Merge direct order pauses (even when run_snap is None!) + run-level pause sources
    let mut pause_sources = load_direct_order_pauses_in_tx(conn, &row.order.id)?;
    let mut seen_pauses: BTreeSet<String> = pause_sources
        .iter()
        .map(|p| p.pause_id.clone())
        .collect();
    if let Some(snap) = &run_snap {
        for ps in &snap.run.pause_sources {
            if seen_pauses.insert(ps.pause_id.clone()) {
                pause_sources.push(PauseSummary {
                    pause_id: ps.pause_id.clone(),
                    target: ps.target.clone(),
                    mode: ps.mode,
                });
            }
        }
    }

    row.order.stages = load_stages_and_units_in_tx(conn, &row.order.id, run_snap.as_ref())?;

    // Project active stage navigation index (earliest non-completed stage)
    if let Some(first_active) = row
        .order
        .stages
        .iter()
        .find(|s| s.status != WorkStageStatus::Completed)
    {
        row.order.current_stage_index = first_active.stage_index;
    }

    let waits: Vec<WaitSummary> = run_snap
        .as_ref()
        .map(|snap| {
            snap.open_waits
                .iter()
                .map(|w| {
                    let (actions, material_set_id, source_order_id) = match &w.scope {
                        WaitScope::Approval {
                            actions,
                            material_set_id,
                            ..
                        } => (actions.clone(), material_set_id.clone(), None),
                        WaitScope::Interrupted { actions, .. } => (actions.clone(), None, None),
                        WaitScope::Dependency { source_ids, .. } => {
                            (Vec::new(), None, source_ids.first().cloned())
                        }
                        _ => (Vec::new(), None, None),
                    };
                    WaitSummary {
                        wait_id: w.wait_id.clone(),
                        reason: w.reason.clone(),
                        actions,
                        node_id: w.node_id.clone(),
                        source_order_id,
                        material_set_id,
                        missing_output: None,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    // Project order status from business terminal -> effective pause -> waits -> execution state (02#query)
    if !matches!(
        row.order.status,
        WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled
    ) {
        if !pause_sources.is_empty() {
            row.order.status = WorkOrderStatus::Paused;
        } else if let Some(snap) = &run_snap {
            row.order.status = match snap.run.status {
                ExecutionStatus::Paused => WorkOrderStatus::Paused,
                ExecutionStatus::Cancelled => WorkOrderStatus::Cancelled,
                ExecutionStatus::Failed => WorkOrderStatus::Failed,
                ExecutionStatus::Completed => {
                    if row.order.has_mutating_produce_stage() {
                        WorkOrderStatus::ReadyToDeliver
                    } else {
                        WorkOrderStatus::Delivered
                    }
                }
                ExecutionStatus::Waiting => {
                    if waits.iter().any(|w| w.reason == "approval") {
                        WorkOrderStatus::AwaitingStageGate
                    } else if row
                        .order
                        .stages
                        .iter()
                        .any(|s| s.status == WorkStageStatus::ChangesRequested)
                    {
                        WorkOrderStatus::AwaitingRework
                    } else {
                        WorkOrderStatus::Running
                    }
                }
                ExecutionStatus::Queued | ExecutionStatus::Running => WorkOrderStatus::Running,
            };
        }
    }

    let active_count = run_snap
        .as_ref()
        .map(|snap| {
            snap.nodes
                .values()
                .filter(|n| n.status == "running")
                .count() as u32
        })
        .unwrap_or(0);

    let recovery = run_snap.as_ref().map(|snap| RecoverySummary {
        mode: snap.run.config.recovery.mode,
        source: match snap.run.config.recovery.source {
            ConfigSource::Global => RecoverySource::Global,
            ConfigSource::Workflow => RecoverySource::Workflow,
        },
    });

    let available_actions = compute_available_actions(
        &row.order.status,
        &pause_sources,
        &waits,
        run_snap.as_ref().map(|s| s.run.status),
    );

    let execution = WorkExecutionSummary {
        run_id: run_snap.as_ref().map(|s| s.run.run_id.clone()),
        plan_version: run_snap.as_ref().map(|s| s.run.plan_version),
        revision: run_snap.as_ref().map(|s| s.run.revision).unwrap_or(0),
        snapshot_revision,
        order_revision: row.order_revision,
        status: run_snap.as_ref().map(|s| s.run.status),
        active_count,
        recovery,
        pause_sources,
        waits,
        available_actions,
    };

    // Keep unused metadata fields exercised for future lineage queries
    let _ = (row.owner_revision, &row.owner_run_id);

    Ok(ProjectedWorkOrder {
        order: row.order,
        execution,
    })
}

/// Deterministic action matrix exposed on `WorkExecutionSummary.available_actions` so the UI
/// (e.g. `TaskDetailView`) never routes `awaiting_stage_gate` straight to delivery!
pub fn compute_available_actions(
    status: &WorkOrderStatus,
    pause_sources: &[PauseSummary],
    waits: &[WaitSummary],
    run_status: Option<ExecutionStatus>,
) -> Vec<String> {
    let mut actions = Vec::new();
    let is_terminal = matches!(
        status,
        WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled | WorkOrderStatus::Failed
    );
    if is_terminal {
        return actions;
    }

    if !pause_sources.is_empty() || *status == WorkOrderStatus::Paused {
        actions.push("resume".to_string());
    } else {
        actions.push("pause".to_string());
    }

    if waits.iter().any(|w| w.reason == "interrupted") {
        actions.push("continue_run".to_string());
        actions.push("abandon_run".to_string());
    }

    match status {
        WorkOrderStatus::PendingApproval => actions.push("approve_start".to_string()),
        WorkOrderStatus::AwaitingStageGate => actions.push("approve_stage_gate".to_string()),
        WorkOrderStatus::AwaitingReview => {
            actions.push("approve_review".to_string());
            actions.push("rework".to_string());
        }
        WorkOrderStatus::AwaitingRework => actions.push("rework".to_string()),
        WorkOrderStatus::ReadyToDeliver => {
            actions.push("deliver".to_string());
            actions.push("rework".to_string());
        }
        WorkOrderStatus::Running | WorkOrderStatus::Paused => {}
        WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled | WorkOrderStatus::Failed => {}
    }

    if !matches!(
        run_status,
        Some(ExecutionStatus::Completed | ExecutionStatus::Cancelled | ExecutionStatus::Failed)
    ) {
        actions.push("cancel".to_string());
    }
    actions
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
