use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::execution::plan::{
    self, Capabilities, ConditionDecisionFact, Eligibility, NodeFact, NodeFactStatus,
    RequirementStatus, RunFacts,
};
use crate::execution::ports::{
    AttemptKey, CommitReceipt, EngineAction, EngineCommand, NodeKind, NodeOutcome,
};
use crate::execution::wire::{
    decode_strict_str, encode_strict, Answer, AttemptResult, CommandResult, Evidence,
    ExecutionNode, ExecutionPlan, ExecutionStatus, Failure, InitialValue, InputRef, Inputs,
    Interruption, MaterialVersion, Materials, NodeReason, NodeSpec, OperationInput,
    OperationReceipt, OutputOrigin, PauseMode, PauseSource, PlanDecision, Progress, Report,
    Resources, RouteSelection, RunConfig, RunResult, RunScope, WaitScope, V1,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;

pub const DUE_SCAN_PAGE_SIZE: usize = 64;
const SOURCE_ENGINE_CMD: &str = "engine_cmd";

pub fn execution_status_as_str(status: ExecutionStatus) -> &'static str {
    match status {
        ExecutionStatus::Queued => "queued",
        ExecutionStatus::Running => "running",
        ExecutionStatus::Waiting => "waiting",
        ExecutionStatus::Paused => "paused",
        ExecutionStatus::Completed => "completed",
        ExecutionStatus::Failed => "failed",
        ExecutionStatus::Cancelled => "cancelled",
    }
}

pub fn execution_status_from_str(raw: &str) -> ExecutionStatus {
    match raw {
        "queued" => ExecutionStatus::Queued,
        "running" => ExecutionStatus::Running,
        "waiting" => ExecutionStatus::Waiting,
        "paused" => ExecutionStatus::Paused,
        "completed" => ExecutionStatus::Completed,
        "failed" => ExecutionStatus::Failed,
        "cancelled" => ExecutionStatus::Cancelled,
        _ => ExecutionStatus::Waiting,
    }
}

pub fn is_terminal_run_status(status: ExecutionStatus) -> bool {
    matches!(
        status,
        ExecutionStatus::Completed | ExecutionStatus::Failed | ExecutionStatus::Cancelled
    )
}

fn node_fact_status_from_str(raw: &str) -> NodeFactStatus {
    match raw {
        "unready" => NodeFactStatus::Unready,
        "ready" => NodeFactStatus::Ready,
        "running" => NodeFactStatus::Running,
        "waiting" => NodeFactStatus::Waiting,
        "completed" => NodeFactStatus::Completed,
        "failed" => NodeFactStatus::Failed,
        "skipped" => NodeFactStatus::Skipped,
        "cancelled" => NodeFactStatus::Cancelled,
        _ => NodeFactStatus::Unready,
    }
}

#[derive(Debug, Clone)]
pub struct RunRecord {
    pub run_id: String,
    pub space_id: String,
    pub source_kind: String,
    pub source_id: String,
    pub request_id: String,
    pub previous_run_id: Option<String>,
    pub parent_run_id: Option<String>,
    pub plan_version: i64,
    pub status: ExecutionStatus,
    pub revision: i64,
    pub scope: RunScope,
    pub inputs: Inputs,
    pub config: RunConfig,
    pub result: Option<RunResult>,
    pub pause_sources: Vec<PauseSource>,
    pub next_check_at: Option<f64>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct NodeRunRecord {
    pub run_id: String,
    pub node_id: String,
    pub generation: i64,
    pub revision: i64,
    pub status: String,
    pub current_attempt_id: Option<String>,
    pub effective_attempt_id: Option<String>,
    pub wait_id: Option<String>,
    pub wait_seq: i64,
    pub reason: Option<NodeReason>,
    pub next_check_at: Option<f64>,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct AttemptRecord {
    pub attempt_id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt_no: i64,
    pub plan_version: i64,
    pub generation: i64,
    pub phase: String,
    pub actor_id: Option<String>,
    pub inputs: Inputs,
    pub resources: Resources,
    pub progress_seq: i64,
    pub progress: Progress,
    pub repair_count: i64,
    pub result: Option<AttemptResult>,
    pub error: Option<Failure>,
    pub owner_instance: Option<String>,
    pub fence: i64,
    pub claimed_at: f64,
    pub started_at: Option<f64>,
    pub finished_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct WaitRecord {
    pub wait_id: String,
    pub run_id: String,
    pub node_id: Option<String>,
    pub attempt_id: Option<String>,
    pub generation: Option<i64>,
    pub reason: String,
    pub request_key: String,
    pub target_kind: String,
    pub target_id: String,
    pub scope: WaitScope,
    pub status: String,
    pub answer: Option<Answer>,
    pub created_at: f64,
    pub consumed_at: Option<f64>,
    pub next_check_at: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct OperationRecord {
    pub operation_id: String,
    pub space_id: String,
    pub owner_kind: String,
    pub owner_id: String,
    pub operation_key: String,
    pub handler: String,
    pub target_kind: String,
    pub target_id: String,
    pub input: OperationInput,
    pub status: String,
    pub revision: i64,
    pub owner_instance: Option<String>,
    pub receipt: Option<OperationReceipt>,
    pub next_check_at: Option<f64>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone)]
pub struct RunSnapshot {
    pub run: RunRecord,
    pub plan: ExecutionPlan,
    pub plan_decision: PlanDecision,
    pub nodes: BTreeMap<String, NodeRunRecord>,
    pub attempts: Vec<AttemptRecord>,
    pub open_waits: Vec<WaitRecord>,
    pub operations: Vec<OperationRecord>,
    pub space_revision: i64,
}

#[derive(Debug, Clone)]
pub struct ClaimedAttempt {
    pub key: AttemptKey,
    pub space_id: String,
    pub node: ExecutionNode,
    pub inputs: Inputs,
    pub plan_version: i64,
    pub run_revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportApplied {
    Applied { run_status: ExecutionStatus },
    DuplicateEvidence,
    StaleHistoryOnly,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DueNodeCursor {
    pub due: f64,
    pub run_id: String,
    pub node_id: String,
}

#[derive(Debug, Clone)]
pub struct ActiveAttemptScanItem {
    pub space_id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt_id: String,
    pub generation: i64,
    pub phase: String,
    pub owner_instance: Option<String>,
    pub fence: i64,
    pub run_status: ExecutionStatus,
}

#[derive(Debug, Clone)]
pub struct ReadyBootScanItem {
    pub space_id: String,
    pub run_id: String,
    pub node_id: String,
    pub generation: i64,
    pub dispatch_boot: String,
    pub action_id: String,
    pub plan_version: i64,
    pub recovery_mode: crate::execution::wire::RecoveryMode,
}

pub fn bump_space_revision_in_tx(tx: &Transaction<'_>, space_id: &str) -> AppResult<i64> {
    let rev: i64 = tx.query_row(
        "INSERT INTO one_space_revisions (space_id, revision) VALUES (?1, 1)
         ON CONFLICT(space_id) DO UPDATE SET revision = revision + 1
         RETURNING revision",
        params![space_id],
        |r| r.get(0),
    )?;
    Ok(rev)
}

pub fn get_space_revision_in_tx(conn: &Connection, space_id: &str) -> AppResult<i64> {
    let rev: Option<i64> = conn
        .query_row(
            "SELECT revision FROM one_space_revisions WHERE space_id = ?1",
            params![space_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(rev.unwrap_or(0))
}

pub fn is_run_frozen_in_tx(
    conn: &Connection,
    space_id: &str,
    source_kind: &str,
    source_id: &str,
) -> AppResult<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_deletion_scopes
         WHERE space_id = ?1
           AND (scope_kind = 'space' OR (scope_kind = ?2 AND scope_id = ?3))",
        params![space_id, source_kind, source_id],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

/// Check idempotency receipt for `(space_id, source, request_id)` (02#command-origin / N-P1-04).
pub fn lookup_command_receipt_in_tx(
    conn: &Connection,
    space_id: &str,
    source: &str,
    request_id: &str,
    actor_id: &str,
    command: &str,
    payload_key: &str,
) -> AppResult<Option<CommandResult>> {
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT actor_id, command, payload_key, result_json
             FROM one_command_receipts
             WHERE space_id = ?1 AND source = ?2 AND request_id = ?3",
            params![space_id, source, request_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;

    let Some((stored_actor, stored_cmd, stored_payload, result_json)) = row else {
        return Ok(None);
    };
    if stored_actor != actor_id {
        return Err(AppError::forbidden("work.scope_denied"));
    }
    if stored_cmd != command || stored_payload != payload_key {
        return Err(AppError::conflict("work.request_conflict"));
    }
    let decoded: CommandResult = decode_strict_str(&result_json)
        .map_err(|e| AppError::internal(format!("decode command receipt: {e}")))?;
    Ok(Some(decoded))
}

#[allow(clippy::too_many_arguments)]
pub fn write_command_receipt_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    source: &str,
    request_id: &str,
    actor_id: &str,
    command: &str,
    payload_key: &str,
    owner_kind: &str,
    owner_id: &str,
    result: &CommandResult,
    now: f64,
) -> AppResult<()> {
    let result_json = encode_strict(result)?;
    tx.execute(
        "INSERT INTO one_command_receipts
            (space_id, source, request_id, actor_id, command, payload_key, result_json, committed_at, owner_kind, owner_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            space_id,
            source,
            request_id,
            actor_id,
            command,
            payload_key,
            result_json,
            now,
            owner_kind,
            owner_id
        ],
    )?;
    Ok(())
}

pub fn load_run_record_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<Option<RunRecord>> {
    let row = conn
        .query_row(
            "SELECT run_id, space_id, source_kind, source_id, request_id, previous_run_id, parent_run_id,
                    plan_version, status, revision, scope_json, inputs_json, config_json,
                    result_json, pause_sources_json, next_check_at, created_at, updated_at
             FROM execution_runs
             WHERE run_id = ?1 AND space_id = ?2",
            params![run_id, space_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, String>(11)?,
                    r.get::<_, String>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, String>(14)?,
                    r.get::<_, Option<f64>>(15)?,
                    r.get::<_, f64>(16)?,
                    r.get::<_, f64>(17)?,
                ))
            },
        )
        .optional()?;

    let Some((
        run_id,
        space_id,
        source_kind,
        source_id,
        request_id,
        previous_run_id,
        parent_run_id,
        plan_version,
        status_str,
        revision,
        scope_json,
        inputs_json,
        config_json,
        result_json,
        pause_sources_json,
        next_check_at,
        created_at,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };

    let scope: RunScope = decode_strict_str(&scope_json)
        .map_err(|e| AppError::internal(format!("decode execution_runs.scope_json: {e}")))?;
    let inputs: Inputs = decode_strict_str(&inputs_json)
        .map_err(|e| AppError::internal(format!("decode execution_runs.inputs_json: {e}")))?;
    let config: RunConfig = decode_strict_str(&config_json)
        .map_err(|e| AppError::internal(format!("decode execution_runs.config_json: {e}")))?;
    let result: Option<RunResult> = match result_json {
        Some(raw) => Some(
            decode_strict_str(&raw)
                .map_err(|e| AppError::internal(format!("decode execution_runs.result_json: {e}")))?,
        ),
        None => None,
    };
    let pause_sources: Vec<PauseSource> = decode_strict_str(&pause_sources_json)
        .map_err(|e| AppError::internal(format!("decode execution_runs.pause_sources_json: {e}")))?;

    Ok(Some(RunRecord {
        run_id,
        space_id,
        source_kind,
        source_id,
        request_id,
        previous_run_id,
        parent_run_id,
        plan_version,
        status: execution_status_from_str(&status_str),
        revision,
        scope,
        inputs,
        config,
        result,
        pause_sources,
        next_check_at,
        created_at,
        updated_at,
    }))
}

pub fn load_plan_in_tx(
    conn: &Connection,
    run_id: &str,
    plan_version: i64,
) -> AppResult<(ExecutionPlan, PlanDecision)> {
    let (format_version, plan_json, decision_json): (i64, String, String) = conn.query_row(
        "SELECT format_version, plan_json, decision_json
         FROM execution_plans
         WHERE run_id = ?1 AND plan_version = ?2",
        params![run_id, plan_version],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if format_version != 1 && format_version != 2 {
        return Err(AppError::with_detail(
            "execution.unsupported_plan_format",
            format!("unsupported plan format_version={format_version}"),
        ));
    }
    let plan: ExecutionPlan = decode_strict_str(&plan_json)
        .map_err(|e| AppError::with_detail("execution.plan_decode_failed", e.to_string()))?;
    if i64::from(u32::from(plan.format_version)) != format_version {
        return Err(AppError::with_detail(
            "execution.plan_format_mismatch",
            format!(
                "plan_json format_version={} does not match column format_version={format_version}",
                u32::from(plan.format_version)
            ),
        ));
    }
    let decision: PlanDecision = decode_strict_str(&decision_json)
        .map_err(|e| AppError::with_detail("execution.decision_decode_failed", e.to_string()))?;
    Ok((plan, decision))
}

pub fn load_nodes_in_tx(
    conn: &Connection,
    run_id: &str,
) -> AppResult<BTreeMap<String, NodeRunRecord>> {
    let mut stmt = conn.prepare(
        "SELECT run_id, node_id, generation, revision, status, current_attempt_id,
                effective_attempt_id, wait_id, wait_seq, reason_json, next_check_at, updated_at
         FROM execution_node_runs
         WHERE run_id = ?1
         ORDER BY node_id ASC",
    )?;
    let rows = stmt.query_map(params![run_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<f64>>(10)?,
            r.get::<_, f64>(11)?,
        ))
    })?;
    let mut map = BTreeMap::new();
    for item in rows {
        let (
            run_id,
            node_id,
            generation,
            revision,
            status,
            current_attempt_id,
            effective_attempt_id,
            wait_id,
            wait_seq,
            reason_json,
            next_check_at,
            updated_at,
        ) = item?;
        let reason = match reason_json {
            Some(raw) => Some(decode_strict_str(&raw).map_err(|e| {
                AppError::internal(format!("decode execution_node_runs.reason_json: {e}"))
            })?),
            None => None,
        };
        map.insert(
            node_id.clone(),
            NodeRunRecord {
                run_id,
                node_id,
                generation,
                revision,
                status,
                current_attempt_id,
                effective_attempt_id,
                wait_id,
                wait_seq,
                reason,
                next_check_at,
                updated_at,
            },
        );
    }
    Ok(map)
}

pub fn load_attempts_in_tx(conn: &Connection, run_id: &str) -> AppResult<Vec<AttemptRecord>> {
    let mut stmt = conn.prepare(
        "SELECT attempt_id, run_id, node_id, attempt_no, plan_version, generation, phase, actor_id,
                inputs_json, resources_json, progress_seq, progress_json, repair_count,
                result_json, error_json, owner_instance, fence, claimed_at, started_at, finished_at
         FROM execution_attempts
         WHERE run_id = ?1
         ORDER BY claimed_at ASC, attempt_no ASC",
    )?;
    let rows = stmt.query_map(params![run_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, i64>(12)?,
            r.get::<_, Option<String>>(13)?,
            r.get::<_, Option<String>>(14)?,
            r.get::<_, Option<String>>(15)?,
            r.get::<_, i64>(16)?,
            r.get::<_, f64>(17)?,
            r.get::<_, Option<f64>>(18)?,
            r.get::<_, Option<f64>>(19)?,
        ))
    })?;
    let mut out = Vec::new();
    for item in rows {
        let (
            attempt_id,
            run_id,
            node_id,
            attempt_no,
            plan_version,
            generation,
            phase,
            actor_id,
            inputs_json,
            resources_json,
            progress_seq,
            progress_json,
            repair_count,
            result_json,
            error_json,
            owner_instance,
            fence,
            claimed_at,
            started_at,
            finished_at,
        ) = item?;
        let inputs: Inputs = decode_strict_str(&inputs_json)?;
        let resources: Resources = decode_strict_str(&resources_json)?;
        let progress: Progress = decode_strict_str(&progress_json)?;
        let result: Option<AttemptResult> = match result_json {
            Some(raw) => Some(decode_strict_str(&raw)?),
            None => None,
        };
        let error: Option<Failure> = match error_json {
            Some(raw) => Some(decode_strict_str(&raw)?),
            None => None,
        };
        out.push(AttemptRecord {
            attempt_id,
            run_id,
            node_id,
            attempt_no,
            plan_version,
            generation,
            phase,
            actor_id,
            inputs,
            resources,
            progress_seq,
            progress,
            repair_count,
            result,
            error,
            owner_instance,
            fence,
            claimed_at,
            started_at,
            finished_at,
        });
    }
    Ok(out)
}

pub fn load_open_waits_in_tx(conn: &Connection, run_id: &str) -> AppResult<Vec<WaitRecord>> {
    let mut stmt = conn.prepare(
        "SELECT wait_id, run_id, node_id, attempt_id, generation, reason, request_key,
                target_kind, target_id, scope_json, status, answer_json,
                created_at, consumed_at, next_check_at
         FROM execution_waits
         WHERE run_id = ?1 AND status = 'open'
         ORDER BY created_at ASC, wait_id ASC",
    )?;
    let rows = stmt.query_map(params![run_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, String>(10)?,
            r.get::<_, Option<String>>(11)?,
            r.get::<_, f64>(12)?,
            r.get::<_, Option<f64>>(13)?,
            r.get::<_, Option<f64>>(14)?,
        ))
    })?;
    let mut out = Vec::new();
    for item in rows {
        let (
            wait_id,
            run_id,
            node_id,
            attempt_id,
            generation,
            reason,
            request_key,
            target_kind,
            target_id,
            scope_json,
            status,
            answer_json,
            created_at,
            consumed_at,
            next_check_at,
        ) = item?;
        let scope: WaitScope = decode_strict_str(&scope_json)?;
        let answer: Option<Answer> = match answer_json {
            Some(raw) => Some(decode_strict_str(&raw)?),
            None => None,
        };
        out.push(WaitRecord {
            wait_id,
            run_id,
            node_id,
            attempt_id,
            generation,
            reason,
            request_key,
            target_kind,
            target_id,
            scope,
            status,
            answer,
            created_at,
            consumed_at,
            next_check_at,
        });
    }
    Ok(out)
}

pub fn load_run_operations_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<Vec<OperationRecord>> {
    let mut stmt = conn.prepare(
        "SELECT operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
         FROM execution_operations
         WHERE space_id = ?1
           AND ((owner_kind = 'run' AND owner_id = ?2)
                OR (owner_kind = 'attempt' AND owner_id IN (
                    SELECT attempt_id FROM execution_attempts WHERE run_id = ?2
                )))
         ORDER BY created_at ASC, operation_id ASC",
    )?;
    let rows = stmt.query_map(params![space_id, run_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
            r.get::<_, String>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, Option<String>>(11)?,
            r.get::<_, Option<String>>(12)?,
            r.get::<_, Option<f64>>(13)?,
            r.get::<_, f64>(14)?,
            r.get::<_, f64>(15)?,
        ))
    })?;
    let mut out = Vec::new();
    for item in rows {
        let (
            operation_id,
            space_id,
            owner_kind,
            owner_id,
            operation_key,
            handler,
            target_kind,
            target_id,
            input_json,
            status,
            revision,
            owner_instance,
            receipt_json,
            next_check_at,
            created_at,
            updated_at,
        ) = item?;
        let input: OperationInput = decode_strict_str(&input_json)?;
        let receipt: Option<OperationReceipt> = match receipt_json {
            Some(raw) => Some(decode_strict_str(&raw)?),
            None => None,
        };
        out.push(OperationRecord {
            operation_id,
            space_id,
            owner_kind,
            owner_id,
            operation_key,
            handler,
            target_kind,
            target_id,
            input,
            status,
            revision,
            owner_instance,
            receipt,
            next_check_at,
            created_at,
            updated_at,
        });
    }
    Ok(out)
}

/// Read an isolated consistent `RunSnapshot` strictly scoped to `space_id` (D84).
pub fn load_run_snapshot_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<Option<RunSnapshot>> {
    let Some(run) = load_run_record_in_tx(conn, space_id, run_id)? else {
        return Ok(None);
    };
    let (plan, plan_decision) = load_plan_in_tx(conn, &run.run_id, run.plan_version)?;
    let nodes = load_nodes_in_tx(conn, &run.run_id)?;
    let attempts = load_attempts_in_tx(conn, &run.run_id)?;
    let open_waits = load_open_waits_in_tx(conn, &run.run_id)?;
    let operations = load_run_operations_in_tx(conn, space_id, &run.run_id)?;
    let space_revision = get_space_revision_in_tx(conn, space_id)?;
    Ok(Some(RunSnapshot {
        run,
        plan,
        plan_decision,
        nodes,
        attempts,
        open_waits,
        operations,
        space_revision,
    }))
}

fn load_effective_results_by_node_in_tx(
    conn: &Connection,
    run_id: &str,
) -> AppResult<(BTreeMap<String, Materials>, BTreeMap<String, ConditionDecisionFact>)> {
    let mut stmt = conn.prepare(
        "SELECT n.node_id, n.effective_attempt_id, a.result_json
         FROM execution_node_runs AS n
         JOIN execution_attempts AS a
           ON a.attempt_id = n.effective_attempt_id
         WHERE n.run_id = ?1 AND n.effective_attempt_id IS NOT NULL AND a.result_json IS NOT NULL",
    )?;
    let rows = stmt.query_map(params![run_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut outputs_by_node = BTreeMap::new();
    let mut route_by_node = BTreeMap::new();
    for item in rows {
        let (node_id, attempt_id, raw) = item?;
        let res: AttemptResult = decode_strict_str(&raw)?;
        if let Some(sel) = res.route_selection {
            route_by_node.insert(
                node_id.clone(),
                ConditionDecisionFact {
                    route_id: sel.route_id,
                    attempt_id,
                },
            );
        }
        outputs_by_node.insert(node_id, res.outputs);
    }
    Ok((outputs_by_node, route_by_node))
}

fn build_run_facts_in_tx(
    conn: &Connection,
    run: &RunRecord,
    nodes: &BTreeMap<String, NodeRunRecord>,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<(RunFacts, BTreeMap<String, Materials>)> {
    let (effective_outputs, effective_routes) =
        load_effective_results_by_node_in_tx(conn, &run.run_id)?;

    let mut initial_inputs = BTreeSet::new();
    for k in run.inputs.values.keys() {
        initial_inputs.insert(k.clone());
    }
    if let Some(init) = &run.inputs.initial_values {
        for k in init.keys() {
            initial_inputs.insert(k.clone());
        }
    }
    let mut replaced_outputs_by_node: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for k in run.scope.replacements.keys() {
        initial_inputs.insert(k.clone());
        if let Some((nid, out_name)) = k.split_once('.') {
            if !nid.is_empty() && !out_name.is_empty() {
                replaced_outputs_by_node
                    .entry(nid.to_string())
                    .or_default()
                    .insert(out_name.to_string());
            }
        }
    }

    let allowed_nodes = if run.scope.allowed_nodes.is_empty() {
        None
    } else {
        Some(run.scope.allowed_nodes.clone())
    };

    let mut node_facts = BTreeMap::new();
    for (nid, nr) in nodes {
        let outputs_map = effective_outputs.get(nid);
        let mut available_outputs: BTreeSet<String> = outputs_map
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let mut status = node_fact_status_from_str(&nr.status);

        // D54/D55: Out-of-scope upstream nodes supplied via `scope.replacements` act as satisfied
        // virtual outputs for the partial run without executing those upstream steps.
        if let Some(ref allowed) = allowed_nodes {
            if !allowed.contains(nid) {
                if let Some(rep_outs) = replaced_outputs_by_node.get(nid) {
                    available_outputs.extend(rep_outs.iter().cloned());
                    status = NodeFactStatus::Completed;
                }
            }
        }

        let approved_materials = available_outputs.clone();
        node_facts.insert(
            nid.clone(),
            NodeFact {
                status: Some(status),
                available_outputs,
                approved_materials,
                selected_route: effective_routes.get(nid).cloned(),
            },
        );
    }

    Ok((
        RunFacts {
            initial_inputs,
            nodes: node_facts,
            registered_executors: registered_executors.clone(),
            allowed_nodes,
        },
        effective_outputs,
    ))
}

/// Recompute DAG eligibility, propagate permanent failures (`DependencyFailed`), isolate
/// `MissingExecutor` per node, and refresh `execution_runs.status` / terminal `result_json`.
pub fn recompute_graph_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    run_id: &str,
    now: f64,
    boot_instance: &str,
    action_id: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<(ExecutionStatus, Vec<String>)> {
    let Some(run) = load_run_record_in_tx(tx, space_id, run_id)? else {
        return Err(AppError::not_found("execution.run_not_found"));
    };
    if is_terminal_run_status(run.status) {
        return Ok((run.status, Vec::new()));
    }

    let (plan, _) = load_plan_in_tx(tx, run_id, run.plan_version)?;
    let caps = Capabilities {
        registered_kinds: registered_executors.clone(),
        allow_unregistered_kinds: true,
        initial_input_keys: None,
    };
    let graph = plan::validate(&plan, &caps).map_err(|issues| {
        AppError::with_detail("execution.plan_invalid", format!("{:?}", issues))
    })?;

    let mut nodes = load_nodes_in_tx(tx, run_id)?;
    let (mut facts, effective_outputs) =
        build_run_facts_in_tx(tx, &run, &nodes, registered_executors)?;
    let open_waits = load_open_waits_in_tx(tx, run_id)?;

    let mut node_has_non_missing_exec_wait: BTreeSet<String> = BTreeSet::new();
    let mut node_missing_exec_wait: BTreeMap<String, String> = BTreeMap::new();
    for w in &open_waits {
        if let Some(nid) = &w.node_id {
            if w.reason == "missing_executor" {
                node_missing_exec_wait.insert(nid.clone(), w.wait_id.clone());
            } else {
                node_has_non_missing_exec_wait.insert(nid.clone());
            }
        }
    }

    let mut affected_nodes = Vec::new();

    for node_id in &graph.topo_order {
        let Some(spec_node) = graph.nodes.get(node_id) else {
            continue;
        };
        let Some(nr) = nodes.get(node_id).cloned() else {
            continue;
        };

        // Never override active/settled nodes unless they are waiting solely for a missing executor
        let can_recompute = nr.status == "unready"
            || nr.status == "ready"
            || (nr.status == "waiting"
                && node_missing_exec_wait.contains_key(node_id)
                && !node_has_non_missing_exec_wait.contains(node_id)
                && nr.current_attempt_id.is_none());
        if !can_recompute {
            continue;
        }

        let elig = plan::before_node(spec_node, &facts);
        match elig {
            Eligibility::Ready => {
                // Close any previously open missing_executor wait now that the executor is registered
                if let Some(wait_id) = node_missing_exec_wait.remove(node_id) {
                    tx.execute(
                        "UPDATE execution_waits SET status='consumed', consumed_at=?1 WHERE wait_id=?2 AND status='open'",
                        params![now, wait_id],
                    )?;
                }
                if nr.status != "ready" {
                    let reason = NodeReason::Ready {
                        v: V1,
                        dispatch_boot: boot_instance.to_string(),
                        action_id: format!("{action_id}:{node_id}"),
                    };
                    let reason_json = encode_strict(&reason)?;
                    tx.execute(
                        "UPDATE execution_node_runs
                         SET status='ready', wait_id=NULL, reason_json=?1,
                             revision=revision+1, next_check_at=?2, updated_at=?2
                         WHERE run_id=?3 AND node_id=?4",
                        params![reason_json, now, run_id, node_id],
                    )?;
                    affected_nodes.push(node_id.clone());
                    if let Some(f) = facts.nodes.get_mut(node_id) {
                        f.status = Some(NodeFactStatus::Ready);
                    }
                    if let Some(entry) = nodes.get_mut(node_id) {
                        entry.status = "ready".to_string();
                        entry.wait_id = None;
                        entry.reason = Some(reason);
                    }
                }
            }
            Eligibility::BlockedByFailure { root_node_id } => {
                let reason = NodeReason::DependencyFailed {
                    v: V1,
                    root_node_id: root_node_id.clone(),
                    required_version: None,
                };
                let reason_json = encode_strict(&reason)?;
                tx.execute(
                    "UPDATE execution_waits SET status='obsolete'
                     WHERE run_id=?1 AND node_id=?2 AND status='open'",
                    params![run_id, node_id],
                )?;
                tx.execute(
                    "UPDATE execution_node_runs
                     SET status='failed', wait_id=NULL, reason_json=?1,
                         revision=revision+1, next_check_at=NULL, updated_at=?2
                     WHERE run_id=?3 AND node_id=?4",
                    params![reason_json, now, run_id, node_id],
                )?;
                affected_nodes.push(node_id.clone());
                if let Some(f) = facts.nodes.get_mut(node_id) {
                    f.status = Some(NodeFactStatus::Failed);
                }
                if let Some(entry) = nodes.get_mut(node_id) {
                    entry.status = "failed".to_string();
                    entry.wait_id = None;
                    entry.reason = Some(reason);
                }
            }
            Eligibility::SkippedByCondition {
                condition_id,
                condition_attempt_id,
                selected_route_id,
                node_route_id,
            } => {
                // D82 rule 2: unselected branch nodes transition to `skipped` with zero attempts,
                // zero capacity reservations, zero external calls, and full provenance in `reason_json`.
                let reason = NodeReason::BranchUnselected {
                    v: V1,
                    condition_id,
                    condition_attempt_id,
                    selected_route_id,
                    node_route_id,
                };
                let reason_json = encode_strict(&reason)?;
                tx.execute(
                    "UPDATE execution_waits SET status='obsolete'
                     WHERE run_id=?1 AND node_id=?2 AND status='open'",
                    params![run_id, node_id],
                )?;
                tx.execute(
                    "UPDATE execution_node_runs
                     SET status='skipped', wait_id=NULL, reason_json=?1,
                         revision=revision+1, next_check_at=NULL, updated_at=?2
                     WHERE run_id=?3 AND node_id=?4",
                    params![reason_json, now, run_id, node_id],
                )?;
                affected_nodes.push(node_id.clone());
                if let Some(f) = facts.nodes.get_mut(node_id) {
                    f.status = Some(NodeFactStatus::Skipped);
                }
                if let Some(entry) = nodes.get_mut(node_id) {
                    entry.status = "skipped".to_string();
                    entry.wait_id = None;
                    entry.reason = Some(reason);
                }
            }
            Eligibility::MissingExecutor { kind } => {
                if !node_missing_exec_wait.contains_key(node_id) {
                    let wait_id = uid("ew");
                    let req_key = format!("missing_executor:{node_id}:{}", kind.as_str());
                    let scope = WaitScope::MissingExecutor {
                        v: V1,
                        node_id: node_id.clone(),
                        executor_kind: kind.as_str().to_string(),
                        format_version: u32::from(plan.format_version),
                    };
                    let scope_json = encode_strict(&scope)?;
                    tx.execute(
                        "INSERT INTO execution_waits
                            (wait_id, run_id, node_id, attempt_id, generation, reason, request_key,
                             target_kind, target_id, scope_json, status, created_at, next_check_at)
                         VALUES (?1, ?2, ?3, NULL, ?4, 'missing_executor', ?5, 'node', ?3, ?6, 'open', ?7, ?8)",
                        params![
                            wait_id,
                            run_id,
                            node_id,
                            nr.generation,
                            req_key,
                            scope_json,
                            now,
                            now + 15.0
                        ],
                    )?;
                    tx.execute(
                        "UPDATE execution_node_runs
                         SET status='waiting', wait_id=?1, wait_seq=wait_seq+1,
                             revision=revision+1, next_check_at=?2, updated_at=?3
                         WHERE run_id=?4 AND node_id=?5",
                        params![wait_id, now + 15.0, now, run_id, node_id],
                    )?;
                    affected_nodes.push(node_id.clone());
                    if let Some(f) = facts.nodes.get_mut(node_id) {
                        f.status = Some(NodeFactStatus::Waiting);
                    }
                    if let Some(entry) = nodes.get_mut(node_id) {
                        entry.status = "waiting".to_string();
                        entry.wait_id = Some(wait_id);
                    }
                }
            }
            Eligibility::Waiting { .. } => {
                if nr.status == "ready" {
                    tx.execute(
                        "UPDATE execution_node_runs
                         SET status='unready', reason_json=NULL, revision=revision+1, updated_at=?1
                         WHERE run_id=?2 AND node_id=?3",
                        params![now, run_id, node_id],
                    )?;
                    affected_nodes.push(node_id.clone());
                    if let Some(f) = facts.nodes.get_mut(node_id) {
                        f.status = Some(NodeFactStatus::Unready);
                    }
                    if let Some(entry) = nodes.get_mut(node_id) {
                        entry.status = "unready".to_string();
                    }
                }
            }
            Eligibility::OutOfScope => {}
        }
    }

    // Refresh open waits after graph updates
    let open_waits = load_open_waits_in_tx(tx, run_id)?;
    let has_run_level_wait = open_waits.iter().any(|w| w.node_id.is_none());
    let has_any_open_wait = !open_waits.is_empty();

    // Determine in-scope active nodes
    let in_scope_nodes: Vec<&NodeRunRecord> = graph
        .topo_order
        .iter()
        .filter(|nid| run.scope.allowed_nodes.is_empty() || run.scope.allowed_nodes.contains(*nid))
        .filter_map(|nid| nodes.get(nid))
        .collect();

    let any_running = in_scope_nodes.iter().any(|n| n.status == "running");
    let any_ready = in_scope_nodes.iter().any(|n| n.status == "ready");
    let any_waiting = in_scope_nodes.iter().any(|n| n.status == "waiting");
    let any_unready = in_scope_nodes.iter().any(|n| n.status == "unready");
    let any_completed = in_scope_nodes.iter().any(|n| n.status == "completed");

    let new_status = if !run.pause_sources.is_empty() {
        ExecutionStatus::Paused
    } else if any_running {
        ExecutionStatus::Running
    } else if has_run_level_wait {
        ExecutionStatus::Waiting
    } else if any_ready {
        if any_completed {
            ExecutionStatus::Running
        } else {
            ExecutionStatus::Queued
        }
    } else if any_waiting || has_any_open_wait {
        ExecutionStatus::Waiting
    } else {
        // No running, ready, or waiting nodes remain -> check terminal completion or failure!
        let (all_required_ok, collected_outputs, first_failure) = evaluate_run_completion(
            &plan,
            &nodes,
            &in_scope_nodes,
            &run,
            &facts,
            &effective_outputs,
        );

        if all_required_ok {
            let run_result = RunResult {
                v: V1,
                outputs: collected_outputs,
                decision_refs: Vec::new(),
                failure: None,
            };
            let result_json = encode_strict(&run_result)?;
            tx.execute(
                "UPDATE execution_runs
                 SET status='completed', result_json=?1, revision=revision+1,
                     next_check_at=NULL, updated_at=?2
                 WHERE run_id=?3",
                params![result_json, now, run_id],
            )?;
            return Ok((ExecutionStatus::Completed, affected_nodes));
        } else if let Some(failure) = first_failure {
            let run_result = RunResult {
                v: V1,
                outputs: collected_outputs,
                decision_refs: Vec::new(),
                failure: Some(failure),
            };
            let result_json = encode_strict(&run_result)?;
            tx.execute(
                "UPDATE execution_runs
                 SET status='failed', result_json=?1, revision=revision+1,
                     next_check_at=NULL, updated_at=?2
                 WHERE run_id=?3",
                params![result_json, now, run_id],
            )?;
            return Ok((ExecutionStatus::Failed, affected_nodes));
        } else if any_unready {
            // 02#blocked-graph rule 4: stuck unready nodes with 0 waits -> register plan_invalid
            let stuck_ids: Vec<String> = in_scope_nodes
                .iter()
                .filter(|n| n.status == "unready")
                .map(|n| n.node_id.clone())
                .collect();
            let wait_id = uid("ew");
            let scope = WaitScope::PlanInvalid {
                v: V1,
                issue_codes: vec!["graph.no_progress_without_wait".to_string()],
                node_ids: stuck_ids,
            };
            let scope_json = encode_strict(&scope)?;
            tx.execute(
                "INSERT INTO execution_waits
                    (wait_id, run_id, node_id, attempt_id, generation, reason, request_key,
                     target_kind, target_id, scope_json, status, created_at)
                 VALUES (?1, ?2, NULL, NULL, NULL, 'plan_invalid', ?3, 'run', ?2, ?4, 'open', ?5)",
                params![
                    wait_id,
                    run_id,
                    format!("plan_invalid:v{}", run.plan_version),
                    scope_json,
                    now
                ],
            )?;
            ExecutionStatus::Waiting
        } else {
            ExecutionStatus::Waiting
        }
    };

    if new_status != run.status {
        // Notice: routine queued/running/waiting transitions do NOT bump execution_runs.revision
        // (P2-6), whereas entering terminal or pause/run-wait explicitly bumped it above or in caller.
        let next_check = if matches!(
            new_status,
            ExecutionStatus::Queued | ExecutionStatus::Running | ExecutionStatus::Waiting
        ) {
            Some(now)
        } else {
            None
        };
        tx.execute(
            "UPDATE execution_runs SET status=?1, next_check_at=?2, updated_at=?3 WHERE run_id=?4",
            params![execution_status_as_str(new_status), next_check, now, run_id],
        )?;
    }

    Ok((new_status, affected_nodes))
}

fn resolve_input_ref_for_completion(
    out_key: &str,
    input_ref: &InputRef,
    nodes: &BTreeMap<String, NodeRunRecord>,
    run: &RunRecord,
    facts: &RunFacts,
    effective_outputs: &BTreeMap<String, Materials>,
) -> Result<Option<MaterialVersion>, Option<Failure>> {
    match input_ref {
        InputRef::Initial { input_key } => {
            if let Some(m) = run
                .scope
                .replacements
                .get(input_key)
                .or_else(|| run.inputs.values.get(input_key))
            {
                Ok(Some(m.clone()))
            } else {
                Err(Some(Failure {
                    v: V1,
                    code: "run.missing_required_output".to_string(),
                    detail: Some(format!("missing initial input {input_key}")),
                    evidence_ids: Vec::new(),
                }))
            }
        }
        InputRef::Upstream { node_id, output } => {
            let nr = nodes.get(node_id);
            if nr.map(|n| n.status.as_str()) == Some("completed") {
                if let Some(mat) = effective_outputs
                    .get(node_id)
                    .and_then(|m| m.get(output))
                {
                    Ok(Some(mat.clone()))
                } else {
                    Err(Some(Failure {
                        v: V1,
                        code: "run.missing_required_output".to_string(),
                        detail: Some(format!("node {node_id} did not emit output {output}")),
                        evidence_ids: Vec::new(),
                    }))
                }
            } else if matches!(nr.map(|n| n.status.as_str()), Some("failed" | "cancelled")) {
                Err(Some(Failure {
                    v: V1,
                    code: "run.required_node_failed".to_string(),
                    detail: Some(format!("required upstream node {node_id} failed")),
                    evidence_ids: Vec::new(),
                }))
            } else {
                Err(None)
            }
        }
        InputRef::ByRoute {
            condition_id,
            cases,
        } => {
            let cond_fact = facts.nodes.get(condition_id);
            match cond_fact.and_then(|f| f.status) {
                Some(NodeFactStatus::Failed | NodeFactStatus::Cancelled) => Err(Some(Failure {
                    v: V1,
                    code: "run.required_node_failed".to_string(),
                    detail: Some(format!("condition node {condition_id} failed for output {out_key}")),
                    evidence_ids: Vec::new(),
                })),
                Some(NodeFactStatus::Completed) => {
                    let Some(sel) = cond_fact.and_then(|f| f.selected_route.as_ref()) else {
                        return Err(None);
                    };
                    match cases.get(&sel.route_id) {
                        Some(inner) => resolve_input_ref_for_completion(
                            out_key,
                            inner,
                            nodes,
                            run,
                            facts,
                            effective_outputs,
                        ),
                        // Empty route omitted from `cases` has no output to collect
                        None => Ok(None),
                    }
                }
                _ => Err(None),
            }
        }
    }
}

fn evaluate_run_completion(
    plan: &ExecutionPlan,
    nodes: &BTreeMap<String, NodeRunRecord>,
    in_scope_nodes: &[&NodeRunRecord],
    run: &RunRecord,
    facts: &RunFacts,
    effective_outputs: &BTreeMap<String, Materials>,
) -> (bool, Materials, Option<Failure>) {
    let mut outputs = BTreeMap::new();
    let mut missing_or_failed = None;

    // D54/D55: Partial/scoped runs settle strictly by their authorized `scope.end_nodes`
    // (never waiting on or requiring out-of-scope steps beyond `end_nodes`).
    if !run.scope.allowed_nodes.is_empty() && !run.scope.end_nodes.is_empty() {
        for end_id in &run.scope.end_nodes {
            match nodes.get(end_id).map(|n| n.status.as_str()) {
                Some("completed") => {
                    if let Some(node_outs) = effective_outputs.get(end_id) {
                        for (k, mat) in node_outs {
                            outputs.insert(format!("{end_id}.{k}"), mat.clone());
                        }
                    }
                }
                Some("skipped") => {}
                Some("failed" | "cancelled") => {
                    missing_or_failed = Some(Failure {
                        v: V1,
                        code: "run.required_node_failed".to_string(),
                        detail: Some(format!("scoped end node {end_id} failed")),
                        evidence_ids: Vec::new(),
                    });
                }
                _ => {
                    return (false, outputs, None);
                }
            }
        }
        return (missing_or_failed.is_none(), outputs, missing_or_failed);
    }

    // D82 v2: check `completion_requirements` (route-selected exit requirements) when present.
    for req in &plan.completion_requirements {
        match plan::evaluate_requirement(req, facts) {
            RequirementStatus::Satisfied => {}
            RequirementStatus::BlockedByFailure(root) => {
                missing_or_failed = Some(Failure {
                    v: V1,
                    code: "run.required_node_failed".to_string(),
                    detail: Some(format!("completion requirement blocked by failed node {root}")),
                    evidence_ids: Vec::new(),
                });
            }
            RequirementStatus::Waiting(_) => {
                return (false, outputs, None);
            }
        }
    }

    if !plan.required_outputs.is_empty() {
        for (out_key, input_ref) in &plan.required_outputs {
            match resolve_input_ref_for_completion(
                out_key,
                input_ref,
                nodes,
                run,
                facts,
                effective_outputs,
            ) {
                Ok(Some(mat)) => {
                    outputs.insert(out_key.clone(), mat);
                }
                Ok(None) => {}
                Err(Some(failure)) => {
                    missing_or_failed = Some(failure);
                }
                Err(None) => {
                    return (false, outputs, None);
                }
            }
        }
        return (missing_or_failed.is_none(), outputs, missing_or_failed);
    }

    if let Some(failure) = missing_or_failed {
        return (false, outputs, Some(failure));
    }

    // No explicit required_outputs: succeed when all in-scope nodes completed/skipped with 0 failed
    let failed_node = in_scope_nodes
        .iter()
        .find(|n| n.status == "failed" || n.status == "cancelled");
    if let Some(fnr) = failed_node {
        return (
            false,
            outputs,
            Some(Failure {
                v: V1,
                code: "run.node_failed".to_string(),
                detail: Some(format!("node {} ended with {}", fnr.node_id, fnr.status)),
                evidence_ids: Vec::new(),
            }),
        );
    }
    let all_done = in_scope_nodes
        .iter()
        .all(|n| n.status == "completed" || n.status == "skipped");
    if all_done {
        for (nid, mats) in effective_outputs {
            for (k, v) in mats {
                outputs.insert(format!("{nid}.{k}"), v.clone());
            }
        }
    }
    (all_done, outputs, None)
}

/// Execute any `EngineCommand` inside a single `BEGIN IMMEDIATE` transaction.
#[allow(clippy::too_many_arguments)]
pub fn apply_command_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<CommitReceipt> {
    let (cmd_name, payload_key) = command_fingerprint(cmd)?;
    if let Some(existing) = lookup_command_receipt_in_tx(
        tx,
        &cmd.space_id,
        SOURCE_ENGINE_CMD,
        &cmd.request_id,
        &cmd.actor_id,
        cmd_name,
        &payload_key,
    )? {
        if let CommandResult::Committed {
            run_id, revision, ..
        } = existing
        {
            let resolved_run_id = run_id.unwrap_or_else(|| cmd.run_id.clone());
            let plan_version = load_run_record_in_tx(tx, &cmd.space_id, &resolved_run_id)?
                .map(|r| r.plan_version)
                .unwrap_or(1);
            return Ok(CommitReceipt {
                request_id: cmd.request_id.clone(),
                run_id: resolved_run_id,
                plan_version,
                revision,
                affected_nodes: Vec::new(),
                wait_ids: Vec::new(),
            });
        }
    }

    let receipt = match &cmd.action {
        EngineAction::SubmitPlan {
            source_kind,
            source_id,
            plan,
            decision,
            scope,
            inputs,
            config,
        } => submit_plan_in_tx(
            tx,
            cmd,
            source_kind,
            source_id,
            plan,
            decision,
            scope,
            inputs,
            config,
            now,
            boot_instance,
            registered_executors,
        )?,
        EngineAction::UpdatePlan {
            base_version,
            candidate,
            decision,
        } => update_plan_in_tx(
            tx,
            cmd,
            *base_version,
            candidate,
            decision,
            now,
            boot_instance,
            registered_executors,
        )?,
        EngineAction::Pause(pause_source) => pause_run_in_tx(tx, cmd, pause_source, now)?,
        EngineAction::Resume { pause_id } => {
            resume_run_in_tx(tx, cmd, pause_id, now, boot_instance, registered_executors)?
        }
        EngineAction::Cancel { cause_ref } => cancel_run_in_tx(tx, cmd, cause_ref, now)?,
        EngineAction::AnswerWait { wait_id, answer } => answer_wait_in_tx(
            tx,
            cmd,
            wait_id,
            answer,
            now,
            boot_instance,
            registered_executors,
        )?,
        EngineAction::ReopenNodes { decision_id, nodes } => reopen_nodes_in_tx(
            tx,
            cmd,
            decision_id,
            nodes,
            now,
            boot_instance,
            registered_executors,
        )?,
    };

    let space_rev = bump_space_revision_in_tx(tx, &cmd.space_id)?;
    let cmd_res = CommandResult::Committed {
        v: V1,
        business_id: receipt.run_id.clone(),
        revision: space_rev,
        decision_id: None,
        run_id: Some(receipt.run_id.clone()),
        operation_ids: Vec::new(),
    };
    write_command_receipt_in_tx(
        tx,
        &cmd.space_id,
        SOURCE_ENGINE_CMD,
        &cmd.request_id,
        &cmd.actor_id,
        cmd_name,
        &payload_key,
        "run",
        &receipt.run_id,
        &cmd_res,
        now,
    )?;

    Ok(receipt)
}

fn command_fingerprint(cmd: &EngineCommand) -> AppResult<(&'static str, String)> {
    let (name, body) = match &cmd.action {
        EngineAction::SubmitPlan {
            source_kind,
            source_id,
            plan,
            scope,
            inputs,
            config,
            ..
        } => (
            "submit_plan",
            serde_json::to_string(&(source_kind, source_id, plan, scope, inputs, config))?,
        ),
        EngineAction::UpdatePlan {
            base_version,
            candidate,
            decision,
        } => (
            "update_plan",
            serde_json::to_string(&(&cmd.run_id, base_version, candidate, decision))?,
        ),
        EngineAction::Pause(ps) => ("pause", serde_json::to_string(&(&cmd.run_id, ps))?),
        EngineAction::Resume { pause_id } => {
            ("resume", serde_json::to_string(&(&cmd.run_id, pause_id))?)
        }
        EngineAction::Cancel { cause_ref } => {
            ("cancel", serde_json::to_string(&(&cmd.run_id, cause_ref))?)
        }
        EngineAction::AnswerWait { wait_id, answer } => (
            "answer_wait",
            serde_json::to_string(&(
                &cmd.run_id,
                wait_id,
                &answer.action,
                &answer.materials,
                &answer.feedback,
                &answer.material_set_id,
            ))?,
        ),
        EngineAction::ReopenNodes { decision_id, nodes } => (
            "reopen_nodes",
            serde_json::to_string(&(&cmd.run_id, decision_id, nodes))?,
        ),
    };
    Ok((name, body))
}

#[allow(clippy::too_many_arguments)]
fn submit_plan_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    source_kind: &str,
    source_id: &str,
    plan: &ExecutionPlan,
    decision: &PlanDecision,
    scope: &RunScope,
    inputs: &Inputs,
    config: &RunConfig,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<CommitReceipt> {
    if is_run_frozen_in_tx(tx, &cmd.space_id, source_kind, source_id)? {
        return Err(AppError::conflict("execution.scope_frozen_for_deletion"));
    }

    let caps = Capabilities {
        registered_kinds: registered_executors.clone(),
        allow_unregistered_kinds: true,
        initial_input_keys: None,
    };
    let graph = plan::validate(plan, &caps).map_err(|issues| {
        AppError::with_detail("execution.plan_invalid", format!("{:?}", issues))
    })?;

    let scope_json = encode_strict(scope)?;
    let inputs_json = encode_strict(inputs)?;
    let config_json = encode_strict(config)?;
    let plan_json = encode_strict(plan)?;
    let decision_json = encode_strict(decision)?;

    tx.execute(
        "INSERT INTO execution_runs
            (run_id, space_id, source_kind, source_id, request_id, previous_run_id, parent_run_id,
             plan_version, status, revision, scope_json, inputs_json, config_json,
             result_json, pause_sources_json, next_check_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, 1, 'queued', 1, ?6, ?7, ?8, NULL, '[]', ?9, ?9, ?9)",
        params![
            cmd.run_id,
            cmd.space_id,
            source_kind,
            source_id,
            cmd.request_id,
            scope_json,
            inputs_json,
            config_json,
            now
        ],
    )?;

    tx.execute(
        "INSERT INTO execution_plans
            (run_id, plan_version, format_version, base_version, plan_json, decision_json, created_at)
         VALUES (?1, 1, ?2, NULL, ?3, ?4, ?5)",
        params![
            cmd.run_id,
            i64::from(u32::from(plan.format_version)),
            plan_json,
            decision_json,
            now
        ],
    )?;

    for node_id in &graph.topo_order {
        tx.execute(
            "INSERT INTO execution_node_runs
                (run_id, node_id, generation, revision, status, wait_seq, next_check_at, updated_at)
             VALUES (?1, ?2, 1, 1, 'unready', 0, ?3, ?3)",
            params![cmd.run_id, node_id, now],
        )?;
    }

    let (_, affected_nodes) = recompute_graph_in_tx(
        tx,
        &cmd.space_id,
        &cmd.run_id,
        now,
        boot_instance,
        &format!("submit:{}", cmd.request_id),
        registered_executors,
    )?;

    let wait_ids: Vec<String> = load_open_waits_in_tx(tx, &cmd.run_id)?
        .into_iter()
        .map(|w| w.wait_id)
        .collect();

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: cmd.run_id.clone(),
        plan_version: 1,
        revision: 1,
        affected_nodes,
        wait_ids,
    })
}

/// Settle or drain active attempts & waits when a node is superseded by `update_plan`,
/// `reopen_nodes`, or `cancel` (02#settle-superseded / T-P0-03).
/// Returns `true` if an old attempt is still draining and blocks immediate re-claim.
fn settle_superseded_node_in_tx(
    tx: &Transaction<'_>,
    run_id: &str,
    node_id: &str,
    new_generation: i64,
    now: f64,
) -> AppResult<bool> {
    // 1. Mark all open waits on this node obsolete & clear main wait pointer.
    tx.execute(
        "UPDATE execution_waits SET status='obsolete'
         WHERE run_id=?1 AND node_id=?2 AND status='open'",
        params![run_id, node_id],
    )?;

    // 2. Inspect any active attempts on this node across prior generations.
    let mut stmt = tx.prepare(
        "SELECT attempt_id, phase, resources_json, fence
         FROM execution_attempts
         WHERE run_id=?1 AND node_id=?2 AND phase IN ('claimed','started','waiting','unknown')",
    )?;
    let active: Vec<(String, String, String, i64)> = stmt
        .query_map(params![run_id, node_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut blocking_attempt: Option<(String, Vec<crate::execution::wire::WriteTarget>)> = None;

    for (attempt_id, phase, resources_json, fence) in active {
        let resources: Resources = decode_strict_str(&resources_json)?;
        let open_ops: i64 = tx.query_row(
            "SELECT COUNT(1) FROM execution_operations
             WHERE owner_kind='attempt' AND owner_id=?1 AND status NOT IN ('done','void')",
            params![attempt_id],
            |r| r.get(0),
        )?;

        // T-P0-03 rule 2: pure waiting/claimed attempt with 0 processes, 0 write targets, 0 open ops
        // can be settled immediately in the same transaction!
        let can_settle_immediately = resources.processes.is_empty()
            && resources.write_targets.is_empty()
            && open_ops == 0
            && (phase == "claimed" || phase == "waiting");

        if can_settle_immediately {
            tx.execute(
                "UPDATE execution_attempts
                 SET phase='settled', finished_at=?1
                 WHERE attempt_id=?2 AND phase=?3 AND fence=?4",
                params![now, attempt_id, phase, fence],
            )?;
        } else {
            // T-P0-03 rule 3: void provably unissued pending ops; keep old attempt active to block claim!
            tx.execute(
                "UPDATE execution_operations
                 SET status='void', revision=revision+1, updated_at=?1
                 WHERE owner_kind='attempt' AND owner_id=?2 AND status='pending'",
                params![now, attempt_id],
            )?;
            blocking_attempt = Some((attempt_id, resources.write_targets));
        }
    }

    if let Some((old_attempt_id, targets)) = blocking_attempt {
        let wait_id = uid("ew");
        let scope = WaitScope::ResourceBusy { v: V1, targets };
        let scope_json = encode_strict(&scope)?;
        let req_key = format!("drain:{node_id}:g{new_generation}:{old_attempt_id}");
        tx.execute(
            "INSERT INTO execution_waits
                (wait_id, run_id, node_id, attempt_id, generation, reason, request_key,
                 target_kind, target_id, scope_json, status, created_at, next_check_at)
             VALUES (?1, ?2, ?3, NULL, ?4, 'resource_busy', ?5, 'attempt', ?6, ?7, 'open', ?8, ?9)",
            params![
                wait_id,
                run_id,
                node_id,
                new_generation,
                req_key,
                old_attempt_id,
                scope_json,
                now,
                now + 5.0
            ],
        )?;
        tx.execute(
            "UPDATE execution_node_runs
             SET status='waiting', generation=?1, current_attempt_id=NULL, effective_attempt_id=NULL,
                 wait_id=?2, wait_seq=wait_seq+1, reason_json=NULL, revision=revision+1,
                 next_check_at=?3, updated_at=?4
             WHERE run_id=?5 AND node_id=?6",
            params![new_generation, wait_id, now + 5.0, now, run_id, node_id],
        )?;
        Ok(true)
    } else {
        tx.execute(
            "UPDATE execution_node_runs
             SET status='unready', generation=?1, current_attempt_id=NULL, effective_attempt_id=NULL,
                 wait_id=NULL, reason_json=NULL, revision=revision+1,
                 next_check_at=?2, updated_at=?2
             WHERE run_id=?3 AND node_id=?4",
            params![new_generation, now, run_id, node_id],
        )?;
        Ok(false)
    }
}

#[allow(clippy::too_many_arguments)]
fn update_plan_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    base_version: i64,
    candidate: &ExecutionPlan,
    decision: &PlanDecision,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<CommitReceipt> {
    let Some(run) = load_run_record_in_tx(tx, &cmd.space_id, &cmd.run_id)? else {
        return Err(AppError::not_found("execution.run_not_found"));
    };
    if is_run_frozen_in_tx(tx, &run.space_id, &run.source_kind, &run.source_id)? {
        return Err(AppError::conflict("execution.scope_frozen_for_deletion"));
    }
    if is_terminal_run_status(run.status) {
        return Err(AppError::conflict("execution.run_already_terminal"));
    }
    if run.plan_version != base_version {
        return Err(AppError::conflict("work.plan_conflict"));
    }
    if let Some(exp) = cmd.expected_revision {
        if run.revision != exp {
            return Err(AppError::conflict("execution.revision_conflict"));
        }
    }

    let (old_plan, _) = load_plan_in_tx(tx, &run.run_id, run.plan_version)?;
    let caps = Capabilities {
        registered_kinds: registered_executors.clone(),
        allow_unregistered_kinds: true,
        initial_input_keys: None,
    };
    let new_graph = plan::validate(candidate, &caps).map_err(|issues| {
        AppError::with_detail("execution.plan_invalid", format!("{:?}", issues))
    })?;

    // Compute changed + transitively invalidated nodes vs old_plan
    let old_map: BTreeMap<String, ExecutionNode> = old_plan
        .nodes
        .into_iter()
        .map(|n| (n.node_id.clone(), n))
        .collect();
    let new_map: BTreeMap<String, ExecutionNode> = candidate
        .nodes
        .iter()
        .map(|n| (n.node_id.clone(), n.clone()))
        .collect();

    let mut directly_changed = BTreeSet::new();
    let mut added_nodes = BTreeSet::new();
    let mut removed_nodes = BTreeSet::new();

    for (nid, node) in &new_map {
        match old_map.get(nid) {
            None => {
                added_nodes.insert(nid.clone());
                directly_changed.insert(nid.clone());
            }
            Some(prev) => {
                if !plan::nodes_semantically_equivalent(prev, node) {
                    directly_changed.insert(nid.clone());
                }
            }
        }
    }
    for nid in old_map.keys() {
        if !new_map.contains_key(nid) {
            removed_nodes.insert(nid.clone());
        }
    }

    // Transitive downstream invalidation
    let mut invalidated = BTreeSet::new();
    let mut q: VecDeque<String> = directly_changed.iter().cloned().collect();
    while let Some(id) = q.pop_front() {
        if !invalidated.insert(id.clone()) {
            continue;
        }
        if let Some(children) = new_graph.downstream.get(&id) {
            for c in children {
                if !invalidated.contains(c) {
                    q.push_back(c.clone());
                }
            }
        }
    }

    let next_plan_version = run.plan_version + 1;
    let next_run_rev = run.revision + 1;
    let plan_json = encode_strict(candidate)?;
    let decision_json = encode_strict(decision)?;

    tx.execute(
        "INSERT INTO execution_plans
            (run_id, plan_version, format_version, base_version, plan_json, decision_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run.run_id,
            next_plan_version,
            i64::from(u32::from(candidate.format_version)),
            base_version,
            plan_json,
            decision_json,
            now
        ],
    )?;
    tx.execute(
        "UPDATE execution_runs SET plan_version=?1, revision=?2, updated_at=?3 WHERE run_id=?4",
        params![next_plan_version, next_run_rev, now, run.run_id],
    )?;

    let existing_nodes = load_nodes_in_tx(tx, &run.run_id)?;
    let mut affected = Vec::new();

    for nid in &added_nodes {
        if existing_nodes.contains_key(nid) {
            return Err(AppError::conflict("execution.retired_node_id_reused"));
        }
        tx.execute(
            "INSERT INTO execution_node_runs
                (run_id, node_id, generation, revision, status, wait_seq, next_check_at, updated_at)
             VALUES (?1, ?2, 1, 1, 'unready', 0, ?3, ?3)",
            params![run.run_id, nid, now],
        )?;
        affected.push(nid.clone());
    }

    for nid in &removed_nodes {
        if let Some(nr) = existing_nodes.get(nid) {
            let _ = settle_superseded_node_in_tx(tx, &run.run_id, nid, nr.generation + 1, now)?;
            tx.execute(
                "UPDATE execution_node_runs SET status='cancelled', revision=revision+1, updated_at=?1
                 WHERE run_id=?2 AND node_id=?3",
                params![now, run.run_id, nid],
            )?;
            affected.push(nid.clone());
        }
    }

    for nid in &invalidated {
        if added_nodes.contains(nid) {
            continue;
        }
        if let Some(nr) = existing_nodes.get(nid) {
            let _ = settle_superseded_node_in_tx(tx, &run.run_id, nid, nr.generation + 1, now)?;
            affected.push(nid.clone());
        }
    }

    let (_, recomputed) = recompute_graph_in_tx(
        tx,
        &run.space_id,
        &run.run_id,
        now,
        boot_instance,
        &format!("update_plan:{next_plan_version}"),
        registered_executors,
    )?;
    for n in recomputed {
        if !affected.contains(&n) {
            affected.push(n);
        }
    }

    let wait_ids: Vec<String> = load_open_waits_in_tx(tx, &run.run_id)?
        .into_iter()
        .map(|w| w.wait_id)
        .collect();

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: run.run_id,
        plan_version: next_plan_version,
        revision: next_run_rev,
        affected_nodes: affected,
        wait_ids,
    })
}

fn reopen_nodes_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    decision_id: &str,
    target_nodes: &BTreeSet<String>,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<CommitReceipt> {
    let Some(run) = load_run_record_in_tx(tx, &cmd.space_id, &cmd.run_id)? else {
        return Err(AppError::not_found("execution.run_not_found"));
    };
    if is_terminal_run_status(run.status) {
        return Err(AppError::conflict("execution.run_already_terminal"));
    }
    if let Some(exp) = cmd.expected_revision {
        if run.revision != exp {
            return Err(AppError::conflict("execution.revision_conflict"));
        }
    }

    let (plan, _) = load_plan_in_tx(tx, &run.run_id, run.plan_version)?;
    let caps = Capabilities {
        registered_kinds: registered_executors.clone(),
        allow_unregistered_kinds: true,
        initial_input_keys: None,
    };
    let graph = plan::validate(&plan, &caps).map_err(|issues| {
        AppError::with_detail("execution.plan_invalid", format!("{:?}", issues))
    })?;

    // Compute transitive downstream closure of target_nodes
    let mut closure = BTreeSet::new();
    let mut q: VecDeque<String> = target_nodes.iter().cloned().collect();
    while let Some(id) = q.pop_front() {
        if !graph.nodes.contains_key(&id) {
            return Err(AppError::invalid("execution.unknown_reopen_node"));
        }
        if !closure.insert(id.clone()) {
            continue;
        }
        if let Some(children) = graph.downstream.get(&id) {
            for c in children {
                if !closure.contains(c) {
                    q.push_back(c.clone());
                }
            }
        }
    }

    let existing_nodes = load_nodes_in_tx(tx, &run.run_id)?;
    let mut affected = Vec::new();
    for nid in &closure {
        if let Some(nr) = existing_nodes.get(nid) {
            let _ = settle_superseded_node_in_tx(tx, &run.run_id, nid, nr.generation + 1, now)?;
            affected.push(nid.clone());
        }
    }

    let next_run_rev = run.revision + 1;
    tx.execute(
        "UPDATE execution_runs SET revision=?1, updated_at=?2 WHERE run_id=?3",
        params![next_run_rev, now, run.run_id],
    )?;

    let (_, recomputed) = recompute_graph_in_tx(
        tx,
        &run.space_id,
        &run.run_id,
        now,
        boot_instance,
        &format!("reopen:{decision_id}"),
        registered_executors,
    )?;
    for n in recomputed {
        if !affected.contains(&n) {
            affected.push(n);
        }
    }

    let wait_ids: Vec<String> = load_open_waits_in_tx(tx, &run.run_id)?
        .into_iter()
        .map(|w| w.wait_id)
        .collect();

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: run.run_id,
        plan_version: run.plan_version,
        revision: next_run_rev,
        affected_nodes: affected,
        wait_ids,
    })
}

fn pause_run_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    pause_source: &PauseSource,
    now: f64,
) -> AppResult<CommitReceipt> {
    let Some(mut run) = load_run_record_in_tx(tx, &cmd.space_id, &cmd.run_id)? else {
        return Err(AppError::not_found("execution.run_not_found"));
    };
    if is_terminal_run_status(run.status) {
        return Err(AppError::conflict("execution.run_already_terminal"));
    }

    let mut upgraded = false;
    let mut found = false;
    for existing in &mut run.pause_sources {
        if existing.pause_id == pause_source.pause_id {
            found = true;
            if existing.mode == PauseMode::Graceful && pause_source.mode == PauseMode::Immediate {
                existing.mode = PauseMode::Immediate;
                upgraded = true;
            }
        }
    }
    if !found {
        run.pause_sources.push(pause_source.clone());
        upgraded = pause_source.mode == PauseMode::Immediate;
    }

    let pause_json = encode_strict(&run.pause_sources)?;
    let next_rev = run.revision + 1;
    tx.execute(
        "UPDATE execution_runs
         SET status='paused', pause_sources_json=?1, revision=?2, updated_at=?3
         WHERE run_id=?4",
        params![pause_json, next_rev, now, run.run_id],
    )?;

    if upgraded {
        record_interrupt_operations_for_active_attempts_in_tx(
            tx,
            &run.space_id,
            &run.run_id,
            &pause_source.pause_id,
            now,
        )?;
    }

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: run.run_id,
        plan_version: run.plan_version,
        revision: next_rev,
        affected_nodes: Vec::new(),
        wait_ids: Vec::new(),
    })
}

fn resume_run_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    pause_id: &str,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<CommitReceipt> {
    let Some(mut run) = load_run_record_in_tx(tx, &cmd.space_id, &cmd.run_id)? else {
        return Err(AppError::not_found("execution.run_not_found"));
    };
    if is_terminal_run_status(run.status) {
        return Err(AppError::conflict("execution.run_already_terminal"));
    }

    run.pause_sources.retain(|p| p.pause_id != pause_id);
    let pause_json = encode_strict(&run.pause_sources)?;
    let next_rev = run.revision + 1;
    let interim_status = if run.pause_sources.is_empty() {
        "waiting"
    } else {
        "paused"
    };
    tx.execute(
        "UPDATE execution_runs
         SET status=?1, pause_sources_json=?2, revision=?3, next_check_at=?4, updated_at=?4
         WHERE run_id=?5",
        params![interim_status, pause_json, next_rev, now, run.run_id],
    )?;

    let (_, affected) = if run.pause_sources.is_empty() {
        recompute_graph_in_tx(
            tx,
            &run.space_id,
            &run.run_id,
            now,
            boot_instance,
            &format!("resume:{pause_id}"),
            registered_executors,
        )?
    } else {
        (ExecutionStatus::Paused, Vec::new())
    };

    let wait_ids: Vec<String> = load_open_waits_in_tx(tx, &run.run_id)?
        .into_iter()
        .map(|w| w.wait_id)
        .collect();

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: run.run_id,
        plan_version: run.plan_version,
        revision: next_rev,
        affected_nodes: affected,
        wait_ids,
    })
}

fn cancel_run_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    cause_ref: &str,
    now: f64,
) -> AppResult<CommitReceipt> {
    let Some(run) = load_run_record_in_tx(tx, &cmd.space_id, &cmd.run_id)? else {
        return Err(AppError::not_found("execution.run_not_found"));
    };
    if is_terminal_run_status(run.status) {
        return Ok(CommitReceipt {
            request_id: cmd.request_id.clone(),
            run_id: run.run_id,
            plan_version: run.plan_version,
            revision: run.revision,
            affected_nodes: Vec::new(),
            wait_ids: Vec::new(),
        });
    }

    let next_rev = run.revision + 1;
    tx.execute(
        "UPDATE execution_waits SET status='obsolete' WHERE run_id=?1 AND status='open'",
        params![run.run_id],
    )?;

    let nodes = load_nodes_in_tx(tx, &run.run_id)?;
    let mut affected = Vec::new();
    for (nid, nr) in &nodes {
        if !matches!(nr.status.as_str(), "completed" | "failed" | "skipped" | "cancelled") {
            tx.execute(
                "UPDATE execution_node_runs
                 SET status='cancelled', wait_id=NULL, revision=revision+1, next_check_at=NULL, updated_at=?1
                 WHERE run_id=?2 AND node_id=?3",
                params![now, run.run_id, nid],
            )?;
            affected.push(nid.clone());
        }
    }

    // Record Interrupt operations for active attempts; preserve sent/unknown external ops!
    record_interrupt_operations_for_active_attempts_in_tx(
        tx,
        &run.space_id,
        &run.run_id,
        cause_ref,
        now,
    )?;

    let result = RunResult {
        v: V1,
        outputs: BTreeMap::new(),
        decision_refs: vec![cause_ref.to_string()],
        failure: Some(Failure {
            v: V1,
            code: "execution.cancelled".to_string(),
            detail: Some(cause_ref.to_string()),
            evidence_ids: Vec::new(),
        }),
    };
    let result_json = encode_strict(&result)?;
    tx.execute(
        "UPDATE execution_runs
         SET status='cancelled', result_json=?1, revision=?2, next_check_at=NULL, updated_at=?3
         WHERE run_id=?4",
        params![result_json, next_rev, now, run.run_id],
    )?;

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: run.run_id,
        plan_version: run.plan_version,
        revision: next_rev,
        affected_nodes: affected,
        wait_ids: Vec::new(),
    })
}

fn record_interrupt_operations_for_active_attempts_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    run_id: &str,
    cause_ref: &str,
    now: f64,
) -> AppResult<()> {
    let mut stmt = tx.prepare(
        "SELECT attempt_id, owner_instance, fence
         FROM execution_attempts
         WHERE run_id=?1 AND phase IN ('claimed','started','waiting','unknown')",
    )?;
    let rows: Vec<(String, Option<String>, i64)> = stmt
        .query_map(params![run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for (attempt_id, owner_instance, fence) in rows {
        let op_id = uid("op");
        let input = OperationInput::Interrupt {
            v: V1,
            owner_instance: owner_instance.clone().unwrap_or_default(),
            attempt_id: Some(attempt_id.clone()),
            turn_id: None,
            fence,
            cause_ref: cause_ref.to_string(),
        };
        let input_json = encode_strict(&input)?;
        tx.execute(
            "INSERT OR IGNORE INTO execution_operations
                (operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                 target_kind, target_id, input_json, status, revision, owner_instance,
                 next_check_at, created_at, updated_at)
             VALUES (?1, ?2, 'attempt', ?3, ?4, 'interrupt', 'attempt', ?3, ?5, 'pending', 1, ?6, ?7, ?7, ?7)",
            params![
                op_id,
                space_id,
                attempt_id,
                format!("interrupt:{cause_ref}"),
                input_json,
                owner_instance,
                now
            ],
        )?;
    }
    Ok(())
}

/// Conditionally answer an open wait (02#space-runtime + D83 + T-P0-01).
fn answer_wait_in_tx(
    tx: &Transaction<'_>,
    cmd: &EngineCommand,
    wait_id: &str,
    answer: &Answer,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<CommitReceipt> {
    // D84 exact scoped open-run query
    let wait_row: Option<(String, Option<String>, Option<String>, Option<i64>, String, i64, i64)> = tx
        .query_row(
            "SELECT w.reason, w.node_id, w.attempt_id, w.generation, w.scope_json, r.revision, r.plan_version
             FROM execution_open_runs AS r
             JOIN execution_waits AS w ON w.run_id = r.run_id
             WHERE r.space_id = ?1 AND r.run_id = ?2
               AND r.status IN ('queued', 'running', 'waiting', 'paused')
               AND w.wait_id = ?3 AND w.status = 'open'",
            params![cmd.space_id, cmd.run_id, wait_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;

    let Some((reason, node_id, attempt_id, _generation, scope_json, run_rev, plan_version)) =
        wait_row
    else {
        return Err(AppError::not_found("execution.wait_not_available"));
    };

    if let Some(exp) = cmd.expected_revision {
        if run_rev != exp {
            return Err(AppError::conflict("execution.revision_conflict"));
        }
    }

    let scope: WaitScope = decode_strict_str(&scope_json)?;
    match &scope {
        WaitScope::Approval {
            actor_ids, actions, ..
        } => {
            if !actor_ids.is_empty() && !actor_ids.contains(&answer.actor_id) {
                return Err(AppError::forbidden("execution.wait_actor_not_allowed"));
            }
            if !actions.is_empty() && !actions.contains(&answer.action) {
                return Err(AppError::invalid("execution.wait_action_not_allowed"));
            }
        }
        WaitScope::Interrupted { actions, .. } => {
            if !actions.is_empty() && !actions.contains(&answer.action) {
                return Err(AppError::invalid("execution.wait_action_not_allowed"));
            }
        }
        _ => {}
    }

    let answer_json = encode_strict(answer)?;
    let updated = tx.execute(
        "UPDATE execution_waits
         SET status='consumed', answer_json=?1, consumed_at=?2
         WHERE wait_id=?3 AND run_id=?4 AND status='open'",
        params![answer_json, now, wait_id, cmd.run_id],
    )?;
    if updated != 1 {
        return Err(AppError::conflict("execution.wait_already_consumed"));
    }

    let mut affected = Vec::new();
    let next_rev = run_rev + 1;

    if reason == "interrupted" && node_id.is_none() {
        if answer.action == "abandon_run" || answer.action == "cancel" {
            return cancel_run_in_tx(tx, cmd, &format!("wait:{wait_id}:abandon"), now);
        }
        // T-P0-01: continue_run hands over dispatch_boot of all ready nodes to current boot_instance
        // while preserving original action_id!
        let nodes = load_nodes_in_tx(tx, &cmd.run_id)?;
        for (nid, nr) in nodes {
            if nr.status == "ready" {
                if let Some(NodeReason::Ready { action_id, .. }) = nr.reason {
                    let handed_over = NodeReason::Ready {
                        v: V1,
                        dispatch_boot: boot_instance.to_string(),
                        action_id,
                    };
                    let reason_json = encode_strict(&handed_over)?;
                    tx.execute(
                        "UPDATE execution_node_runs
                         SET reason_json=?1, revision=revision+1, next_check_at=?2, updated_at=?2
                         WHERE run_id=?3 AND node_id=?4",
                        params![reason_json, now, cmd.run_id, nid],
                    )?;
                    affected.push(nid);
                }
            }
        }
        tx.execute(
            "UPDATE execution_runs SET revision=?1, next_check_at=?2, updated_at=?2 WHERE run_id=?3",
            params![next_rev, now, cmd.run_id],
        )?;
    } else if let Some(nid) = node_id {
        if let Some(att_id) = attempt_id {
            // Check whether this wait should re-dispatch the node executor on the SAME generation:
            // 1. Dependency wakeup (`answer.action == "recheck"` on `WaitScope::Dependency`)
            // 2. Runtime start confirmation on a `NodeSpec::Task` (`Purpose::Decision` approved ->
            //    executor creates & binds the delegated work order cleanly!)
            let is_dependency_recheck =
                matches!(scope, WaitScope::Dependency { .. }) && answer.action == "recheck";
            let is_task_start_approval = matches!(
                scope,
                WaitScope::Approval {
                    purpose: crate::execution::wire::Purpose::Decision,
                    ..
                }
            ) && matches!(
                answer.action.as_str(),
                "approve" | "confirm" | "proceed" | "accept" | "continue"
            ) && load_plan_in_tx(tx, &cmd.run_id, plan_version)
                .ok()
                .and_then(|(plan, _)| {
                    plan.nodes
                        .into_iter()
                        .find(|n| n.node_id == nid)
                        .map(|n| matches!(n.spec, NodeSpec::Task(_)))
                })
                .unwrap_or(false);

            // D82 / A261: If the waiting node is a `Condition` node awaiting user branch selection
            // and `answer.action` matches a declared `route_id`, settle the condition with that choice!
            let condition_route_match = load_plan_in_tx(tx, &cmd.run_id, plan_version)
                .ok()
                .and_then(|(plan, _)| {
                    plan.nodes
                        .into_iter()
                        .find(|n| n.node_id == nid)
                        .and_then(|n| match n.spec {
                            NodeSpec::Condition(cond) => cond
                                .routes
                                .into_iter()
                                .find(|r| r.route_id == answer.action)
                                .map(|r| (cond.mode, r)),
                            _ => None,
                        })
                });

            if is_dependency_recheck || is_task_start_approval {
                tx.execute(
                    "UPDATE execution_attempts
                     SET phase='settled', finished_at=?1
                     WHERE attempt_id=?2",
                    params![now, att_id],
                )?;
                tx.execute(
                    "UPDATE execution_node_runs
                     SET status='unready', current_attempt_id=NULL, wait_id=NULL,
                         revision=revision+1, next_check_at=?1, updated_at=?1
                     WHERE run_id=?2 AND node_id=?3",
                    params![now, cmd.run_id, nid],
                )?;
                affected.push(nid);
            } else if let Some((cond_mode, chosen_route)) = condition_route_match {
                let mut outputs = answer.materials.clone();
                if outputs.is_empty() {
                    outputs.insert(
                        "decision".to_string(),
                        MaterialVersion {
                            resource_kind: "route_selection".to_string(),
                            resource_id: chosen_route.route_id.clone(),
                            version: format!("g{}", _generation.unwrap_or(1)),
                            unit_id: Some(nid.clone()),
                            origin: Some(OutputOrigin {
                                run_id: cmd.run_id.clone(),
                                node_id: nid.clone(),
                                generation: _generation.unwrap_or(1),
                                attempt_id: att_id.clone(),
                                output: "decision".to_string(),
                            }),
                            verification_ids: Vec::new(),
                        },
                    );
                }
                let result = AttemptResult {
                    v: V1,
                    outputs,
                    summary: format!("User selected route: {}", chosen_route.label),
                    evidence_ids: vec![format!("wait:{wait_id}")],
                    route_selection: Some(RouteSelection {
                        route_id: chosen_route.route_id,
                        label: chosen_route.label,
                        mode: cond_mode,
                        matched_default: chosen_route.is_default,
                        rationale: answer.feedback.clone(),
                        turn_id: None,
                    }),
                };
                let result_json = encode_strict(&result)?;
                tx.execute(
                    "UPDATE execution_attempts
                     SET phase='settled', result_json=?1, finished_at=?2
                     WHERE attempt_id=?3",
                    params![result_json, now, att_id],
                )?;
                tx.execute(
                    "UPDATE execution_node_runs
                     SET status='completed', effective_attempt_id=?1, wait_id=NULL,
                         revision=revision+1, next_check_at=NULL, updated_at=?2
                     WHERE run_id=?3 AND node_id=?4",
                    params![att_id, now, cmd.run_id, nid],
                )?;
                affected.push(nid);
            } else if matches!(
                answer.action.as_str(),
                "approve" | "confirm" | "proceed" | "accept" | "continue"
            ) {
                let mut outputs = answer.materials.clone();
                if outputs.is_empty() {
                    outputs.insert(
                        "approval".to_string(),
                        MaterialVersion {
                            resource_kind: "human_decision".to_string(),
                            resource_id: wait_id.to_string(),
                            version: answer.revision.to_string(),
                            unit_id: None,
                            origin: Some(OutputOrigin {
                                run_id: cmd.run_id.clone(),
                                node_id: nid.clone(),
                                generation: _generation.unwrap_or(1),
                                attempt_id: att_id.clone(),
                                output: "approval".to_string(),
                            }),
                            verification_ids: Vec::new(),
                        },
                    );
                }
                let result = AttemptResult {
                    v: V1,
                    outputs,
                    summary: answer
                        .feedback
                        .clone()
                        .unwrap_or_else(|| format!("approved: {}", answer.action)),
                    evidence_ids: vec![format!("wait:{wait_id}")],
                    route_selection: None,
                };
                let result_json = encode_strict(&result)?;
                tx.execute(
                    "UPDATE execution_attempts
                     SET phase='settled', result_json=?1, finished_at=?2
                     WHERE attempt_id=?3",
                    params![result_json, now, att_id],
                )?;
                tx.execute(
                    "UPDATE execution_node_runs
                     SET status='completed', effective_attempt_id=?1, wait_id=NULL,
                         revision=revision+1, next_check_at=NULL, updated_at=?2
                     WHERE run_id=?3 AND node_id=?4",
                    params![att_id, now, cmd.run_id, nid],
                )?;
                affected.push(nid);
            } else {
                let failure = Failure {
                    v: V1,
                    code: format!("human.{}", answer.action),
                    detail: answer.feedback.clone(),
                    evidence_ids: vec![format!("wait:{wait_id}")],
                };
                let error_json = encode_strict(&failure)?;
                tx.execute(
                    "UPDATE execution_attempts
                     SET phase='settled', error_json=?1, finished_at=?2
                     WHERE attempt_id=?3",
                    params![error_json, now, att_id],
                )?;
                tx.execute(
                    "UPDATE execution_node_runs
                     SET status='failed', wait_id=NULL, revision=revision+1,
                         next_check_at=NULL, updated_at=?1
                     WHERE run_id=?2 AND node_id=?3",
                    params![now, cmd.run_id, nid],
                )?;
                affected.push(nid);
            }
        } else {
            tx.execute(
                "UPDATE execution_node_runs
                 SET wait_id=NULL, revision=revision+1, next_check_at=?1, updated_at=?1
                 WHERE run_id=?2 AND node_id=?3",
                params![now, cmd.run_id, nid],
            )?;
            affected.push(nid);
        }
        tx.execute(
            "UPDATE execution_runs SET revision=?1, next_check_at=?2, updated_at=?2 WHERE run_id=?3",
            params![next_rev, now, cmd.run_id],
        )?;
    }

    let (_, recomputed) = recompute_graph_in_tx(
        tx,
        &cmd.space_id,
        &cmd.run_id,
        now,
        boot_instance,
        &format!("answer_wait:{wait_id}"),
        registered_executors,
    )?;
    for n in recomputed {
        if !affected.contains(&n) {
            affected.push(n);
        }
    }

    let wait_ids: Vec<String> = load_open_waits_in_tx(tx, &cmd.run_id)?
        .into_iter()
        .map(|w| w.wait_id)
        .collect();

    Ok(CommitReceipt {
        request_id: cmd.request_id.clone(),
        run_id: cmd.run_id.clone(),
        plan_version,
        revision: next_rev,
        affected_nodes: affected,
        wait_ids,
    })
}

/// Exact conditional node claim SQL from `02#engine` (P2-6: parallel independent nodes share
/// `execution_runs.revision` without conflict; active attempts across ANY generation block claim).
#[allow(clippy::too_many_arguments)]
pub fn claim_ready_node_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    run_id: &str,
    node_id: &str,
    expected_run_rev: i64,
    expected_plan_ver: i64,
    expected_node_rev: i64,
    expected_generation: i64,
    owner_instance: &str,
    fence: i64,
    now: f64,
) -> AppResult<Option<ClaimedAttempt>> {
    let Some(run) = load_run_record_in_tx(tx, space_id, run_id)? else {
        return Ok(None);
    };
    let (plan, _) = load_plan_in_tx(tx, run_id, expected_plan_ver)?;
    let Some(spec_node) = plan.nodes.into_iter().find(|n| n.node_id == node_id) else {
        return Ok(None);
    };

    let attempt_id = uid("att");
    let check_at = now + 15.0;

    let affected = tx.execute(
        "UPDATE execution_node_runs AS n
         SET status='running', current_attempt_id=?1, revision=revision+1,
             wait_id=NULL, reason_json=NULL, next_check_at=?2, updated_at=?3
         WHERE n.run_id=?4 AND n.node_id=?5 AND n.status='ready'
           AND n.revision=?6 AND n.generation=?7
           AND NOT EXISTS (
               SELECT 1 FROM execution_attempts a
               WHERE a.run_id=n.run_id AND a.node_id=n.node_id
                 AND a.phase IN ('claimed','started','waiting','unknown')
           )
           AND NOT EXISTS (
               SELECT 1 FROM execution_waits w
               WHERE w.run_id=n.run_id
                 AND (w.node_id=n.node_id OR w.node_id IS NULL)
                 AND w.status='open'
           )
           AND EXISTS (
               SELECT 1 FROM execution_open_runs r
               WHERE r.run_id=n.run_id AND r.space_id=?8
                 AND r.plan_version=?9 AND r.revision=?10
                 AND r.status IN ('queued','running','waiting')
                 AND json_array_length(r.pause_sources_json) = 0
           )",
        params![
            attempt_id,
            check_at,
            now,
            run_id,
            node_id,
            expected_node_rev,
            expected_generation,
            space_id,
            expected_plan_ver,
            expected_run_rev
        ],
    )?;

    if affected != 1 {
        return Ok(None);
    }

    let next_attempt_no: i64 = tx.query_row(
        "SELECT COALESCE(MAX(attempt_no), 0) + 1
         FROM execution_attempts
         WHERE run_id=?1 AND node_id=?2",
        params![run_id, node_id],
        |r| r.get(0),
    )?;

    let frozen_inputs = resolve_node_inputs_in_tx(tx, &run, &spec_node)?;
    let inputs_json = encode_strict(&frozen_inputs)?;
    let resources_json = encode_strict(&Resources::empty())?;
    let progress_json = encode_strict(&Progress::initial(now))?;

    tx.execute(
        "INSERT INTO execution_attempts
            (attempt_id, run_id, node_id, attempt_no, plan_version, generation, phase, actor_id,
             inputs_json, resources_json, progress_seq, progress_json, repair_count,
             owner_instance, fence, claimed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'claimed', NULL, ?7, ?8, 0, ?9, 0, ?10, ?11, ?12)",
        params![
            attempt_id,
            run_id,
            node_id,
            next_attempt_no,
            expected_plan_ver,
            expected_generation,
            inputs_json,
            resources_json,
            progress_json,
            owner_instance,
            fence,
            now
        ],
    )?;

    // Update run summary to 'running' WITHOUT bumping execution_runs.revision (P2-6).
    tx.execute(
        "UPDATE execution_runs SET status='running', updated_at=?1
         WHERE run_id=?2 AND status IN ('queued','waiting')",
        params![now, run_id],
    )?;
    bump_space_revision_in_tx(tx, space_id)?;

    Ok(Some(ClaimedAttempt {
        key: AttemptKey {
            run_id: run_id.to_string(),
            node_id: node_id.to_string(),
            generation: expected_generation,
            attempt_id,
            owner_instance: owner_instance.to_string(),
            fence,
        },
        space_id: space_id.to_string(),
        node: spec_node,
        inputs: frozen_inputs,
        plan_version: expected_plan_ver,
        run_revision: expected_run_rev,
    }))
}

fn resolve_input_ref_into_attempt(
    in_key: &str,
    input_ref: &InputRef,
    run: &RunRecord,
    effective_outputs: &BTreeMap<String, Materials>,
    effective_routes: &BTreeMap<String, ConditionDecisionFact>,
    values: &mut BTreeMap<String, MaterialVersion>,
    initial_values: &mut BTreeMap<String, InitialValue>,
) {
    match input_ref {
        InputRef::Initial { input_key } => {
            if let Some(m) = run
                .scope
                .replacements
                .get(input_key)
                .or_else(|| run.inputs.values.get(input_key))
            {
                values.insert(in_key.to_string(), m.clone());
            }
            if let Some(iv) = run
                .inputs
                .initial_values
                .as_ref()
                .and_then(|m| m.get(input_key))
            {
                initial_values.insert(in_key.to_string(), iv.clone());
            }
        }
        InputRef::Upstream { node_id, output } => {
            let replacement_key = format!("{node_id}.{output}");
            if let Some(m) = run.scope.replacements.get(&replacement_key) {
                values.insert(in_key.to_string(), m.clone());
            } else if let Some(m) = effective_outputs
                .get(node_id)
                .and_then(|outs| outs.get(output))
            {
                values.insert(in_key.to_string(), m.clone());
            }
        }
        InputRef::ByRoute {
            condition_id,
            cases,
        } => {
            if let Some(sel) = effective_routes.get(condition_id) {
                // D82 rule 3: freeze the effective condition decision attempt alongside the chosen
                // branch material so join provenance is 100% auditable!
                values.insert(
                    format!("_cond_route:{condition_id}"),
                    MaterialVersion {
                        resource_kind: "route_selection".to_string(),
                        resource_id: sel.route_id.clone(),
                        version: sel.attempt_id.clone(),
                        unit_id: Some(condition_id.clone()),
                        origin: Some(OutputOrigin {
                            run_id: run.run_id.clone(),
                            node_id: condition_id.clone(),
                            generation: 1,
                            attempt_id: sel.attempt_id.clone(),
                            output: "decision".to_string(),
                        }),
                        verification_ids: Vec::new(),
                    },
                );
                if let Some(inner) = cases.get(&sel.route_id) {
                    resolve_input_ref_into_attempt(
                        in_key,
                        inner,
                        run,
                        effective_outputs,
                        effective_routes,
                        values,
                        initial_values,
                    );
                }
            }
        }
    }
}

fn resolve_node_inputs_in_tx(
    conn: &Connection,
    run: &RunRecord,
    node: &ExecutionNode,
) -> AppResult<Inputs> {
    let (effective_outputs, effective_routes) =
        load_effective_results_by_node_in_tx(conn, &run.run_id)?;
    let mut values = BTreeMap::new();
    let mut initial_values: BTreeMap<String, InitialValue> = BTreeMap::new();

    for (in_key, input_ref) in &node.inputs {
        resolve_input_ref_into_attempt(
            in_key,
            input_ref,
            run,
            &effective_outputs,
            &effective_routes,
            &mut values,
            &mut initial_values,
        );
    }

    // Also freeze active `ConditionRoute` decisions governing this node for auditability (D82 rule 3)
    for req in &node.prerequisites {
        if let crate::execution::wire::Requirement::ConditionRoute { condition_id, .. } = req {
            if let Some(sel) = effective_routes.get(condition_id) {
                values
                    .entry(format!("_cond_route:{condition_id}"))
                    .or_insert_with(|| MaterialVersion {
                        resource_kind: "route_selection".to_string(),
                        resource_id: sel.route_id.clone(),
                        version: sel.attempt_id.clone(),
                        unit_id: Some(condition_id.clone()),
                        origin: Some(OutputOrigin {
                            run_id: run.run_id.clone(),
                            node_id: condition_id.clone(),
                            generation: 1,
                            attempt_id: sel.attempt_id.clone(),
                            output: "decision".to_string(),
                        }),
                        verification_ids: Vec::new(),
                    });
            }
        }
    }

    Ok(Inputs {
        v: V1,
        values,
        initial_values: if initial_values.is_empty() {
            None
        } else {
            Some(initial_values)
        },
    })
}

/// Separate first-start commit (`claimed -> started`), strictly re-checking pause, open waits,
/// and deletion freeze (02#engine step 2 & T-P1-01).
pub fn mark_attempt_started_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    key: &AttemptKey,
    now: f64,
) -> AppResult<bool> {
    let affected = tx.execute(
        "UPDATE execution_attempts
         SET phase='started', started_at=COALESCE(started_at, ?1)
         WHERE attempt_id=?2 AND run_id=?3 AND node_id=?4 AND generation=?5
           AND phase='claimed' AND owner_instance=?6 AND fence=?7
           AND EXISTS (
               SELECT 1 FROM execution_node_runs n
               JOIN execution_open_runs r ON r.run_id=n.run_id
               WHERE n.run_id=?3 AND n.node_id=?4 AND n.current_attempt_id=?2
                 AND n.generation=?5 AND n.status='running'
                 AND r.space_id=?8 AND r.status IN ('queued','running','waiting')
                 AND json_array_length(r.pause_sources_json) = 0
                 AND NOT EXISTS (
                     SELECT 1 FROM execution_waits w
                     WHERE w.run_id=r.run_id
                       AND (w.node_id IS NULL OR w.node_id=n.node_id)
                       AND w.status='open'
                 )
           )",
        params![
            now,
            key.attempt_id,
            key.run_id,
            key.node_id,
            key.generation,
            key.owner_instance,
            key.fence,
            space_id
        ],
    )?;
    Ok(affected == 1)
}

/// Persist attempt outcome (`Completed / Waiting / Failed`) with evidence deduplication and
/// strict generation/fence stale-callback protection (02#engine step 4).
#[allow(clippy::too_many_arguments)]
pub fn report_attempt_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    key: &AttemptKey,
    evidence_id: &str,
    outcome: &NodeOutcome,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<ReportApplied> {
    // 1. Deduplicate by (attempt_id, evidence_id)
    let dup: i64 = tx.query_row(
        "SELECT COUNT(1) FROM execution_evidence WHERE attempt_id=?1 AND evidence_id=?2",
        params![key.attempt_id, evidence_id],
        |r| r.get(0),
    )?;
    if dup > 0 {
        return Ok(ReportApplied::DuplicateEvidence);
    }

    let report_payload = match outcome {
        NodeOutcome::Completed(out) => Report::Completed(out.clone()),
        NodeOutcome::Waiting(ws) => Report::Waiting(ws.clone()),
        NodeOutcome::Failed(err) => Report::Failed(err.clone()),
    };
    let evidence = Evidence::Report {
        v: V1,
        generation: key.generation,
        fence: key.fence,
        result: report_payload,
    };
    let body_json = encode_strict(&evidence)?;
    tx.execute(
        "INSERT INTO execution_evidence(attempt_id, evidence_id, kind, body_json, observed_at)
         VALUES (?1, ?2, 'report', ?3, ?4)",
        params![key.attempt_id, evidence_id, body_json, now],
    )?;

    // 2. Verify whether this attempt is still the live current attempt for the node & run
    let Some(run) = load_run_record_in_tx(tx, space_id, &key.run_id)? else {
        return Ok(ReportApplied::StaleHistoryOnly);
    };
    let node_row: Option<(i64, Option<String>, i64)> = tx
        .query_row(
            "SELECT generation, current_attempt_id, wait_seq
             FROM execution_node_runs
             WHERE run_id=?1 AND node_id=?2",
            params![key.run_id, key.node_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let attempt_fence: Option<i64> = tx
        .query_row(
            "SELECT fence FROM execution_attempts WHERE attempt_id=?1",
            params![key.attempt_id],
            |r| r.get(0),
        )
        .optional()?;

    let is_current = !is_terminal_run_status(run.status)
        && attempt_fence == Some(key.fence)
        && matches!(
            node_row,
            Some((gen, Some(ref cur_att), _)) if gen == key.generation && cur_att == &key.attempt_id
        );

    if !is_current {
        // Stale callback: evidence preserved in history, settle attempt if still active, never overwrite node!
        tx.execute(
            "UPDATE execution_attempts
             SET phase='settled', finished_at=COALESCE(finished_at, ?1)
             WHERE attempt_id=?2 AND phase IN ('claimed','started','waiting','unknown')",
            params![now, key.attempt_id],
        )?;
        return Ok(ReportApplied::StaleHistoryOnly);
    }

    let (_, _, wait_seq) = node_row.unwrap();
    match outcome {
        NodeOutcome::Completed(outputs) => {
            // D82 / A261 in-tx guardrail: Condition nodes MUST report a declared `route_id`!
            if let Ok((plan, _)) = load_plan_in_tx(tx, &key.run_id, run.plan_version) {
                if let Some(NodeSpec::Condition(cond_spec)) = plan
                    .nodes
                    .iter()
                    .find(|n| n.node_id == key.node_id)
                    .map(|n| &n.spec)
                {
                    let valid_route = outputs.route_selection.as_ref().is_some_and(|sel| {
                        cond_spec
                            .routes
                            .iter()
                            .any(|r| r.route_id == sel.route_id)
                    });
                    if !valid_route {
                        return Err(AppError::with_detail(
                            "condition.invalid_route_selection",
                            format!(
                                "Condition node `{}` completed without a declared route_id",
                                key.node_id
                            ),
                        ));
                    }
                }
            }
            let result_json = encode_strict(outputs)?;
            tx.execute(
                "UPDATE execution_attempts
                 SET phase='settled', result_json=?1, finished_at=?2
                 WHERE attempt_id=?3",
                params![result_json, now, key.attempt_id],
            )?;
            tx.execute(
                "UPDATE execution_node_runs
                 SET status='completed', effective_attempt_id=?1, wait_id=NULL,
                     revision=revision+1, next_check_at=NULL, updated_at=?2
                 WHERE run_id=?3 AND node_id=?4",
                params![key.attempt_id, now, key.run_id, key.node_id],
            )?;
        }
        NodeOutcome::Waiting(wait_scope) => {
            let wait_id = uid("ew");
            let next_wait_seq = wait_seq + 1;
            let (reason, target_kind, target_id, req_key) =
                classify_wait_scope(&key.node_id, key.generation, &key.attempt_id, next_wait_seq, wait_scope);
            let scope_json = encode_strict(wait_scope)?;
            tx.execute(
                "UPDATE execution_attempts SET phase='waiting' WHERE attempt_id=?1",
                params![key.attempt_id],
            )?;
            tx.execute(
                "INSERT INTO execution_waits
                    (wait_id, run_id, node_id, attempt_id, generation, reason, request_key,
                     target_kind, target_id, scope_json, status, created_at, next_check_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'open', ?11, ?12)",
                params![
                    wait_id,
                    key.run_id,
                    key.node_id,
                    key.attempt_id,
                    key.generation,
                    reason,
                    req_key,
                    target_kind,
                    target_id,
                    scope_json,
                    now,
                    if reason == "approval" { None } else { Some(now + 15.0) }
                ],
            )?;
            tx.execute(
                "UPDATE execution_node_runs
                 SET status='waiting', wait_id=?1, wait_seq=?2, revision=revision+1,
                     next_check_at=?3, updated_at=?4
                 WHERE run_id=?5 AND node_id=?6",
                params![
                    wait_id,
                    next_wait_seq,
                    if reason == "approval" { None } else { Some(now + 15.0) },
                    now,
                    key.run_id,
                    key.node_id
                ],
            )?;
        }
        NodeOutcome::Failed(failure) => {
            let error_json = encode_strict(failure)?;
            tx.execute(
                "UPDATE execution_attempts
                 SET phase='settled', error_json=?1, finished_at=?2
                 WHERE attempt_id=?3",
                params![error_json, now, key.attempt_id],
            )?;
            tx.execute(
                "UPDATE execution_node_runs
                 SET status='failed', wait_id=NULL, revision=revision+1,
                     next_check_at=NULL, updated_at=?1
                 WHERE run_id=?2 AND node_id=?3",
                params![now, key.run_id, key.node_id],
            )?;
        }
    }

    let (run_status, _) = recompute_graph_in_tx(
        tx,
        space_id,
        &key.run_id,
        now,
        boot_instance,
        &format!("report:{}:{}", key.node_id, key.attempt_id),
        registered_executors,
    )?;
    bump_space_revision_in_tx(tx, space_id)?;

    Ok(ReportApplied::Applied { run_status })
}

fn classify_wait_scope(
    node_id: &str,
    generation: i64,
    attempt_id: &str,
    wait_seq: i64,
    scope: &WaitScope,
) -> (&'static str, &'static str, String, String) {
    match scope {
        WaitScope::Approval { round_id, .. } => (
            "approval",
            "node",
            node_id.to_string(),
            format!(
                "approval:{node_id}:g{generation}:{}:s{wait_seq}",
                round_id.as_deref().unwrap_or(attempt_id)
            ),
        ),
        WaitScope::Capacity {
            turn_id,
            action_id,
            ..
        } => {
            let reason = if action_id.ends_with(":global_limit") {
                "global_limit"
            } else if action_id.ends_with(":session_busy") {
                "session_busy"
            } else {
                "member_limit"
            };
            (
                reason,
                "turn",
                turn_id.clone(),
                format!("capacity:{node_id}:g{generation}:{attempt_id}:{turn_id}:s{wait_seq}"),
            )
        }
        WaitScope::Interrupted { .. } => (
            "interrupted",
            "run",
            attempt_id.to_string(),
            format!("interrupted:{node_id}:g{generation}:{attempt_id}:s{wait_seq}"),
        ),
        WaitScope::Retry {
            failed_attempt_id,
            decision_id,
            ..
        } => (
            "retry",
            "attempt",
            failed_attempt_id.clone(),
            format!("retry:{node_id}:g{generation}:{failed_attempt_id}:{decision_id}:s{wait_seq}"),
        ),
        WaitScope::ResourceBusy { .. } => (
            "resource_busy",
            "attempt",
            attempt_id.to_string(),
            format!("resource_busy:{node_id}:g{generation}:{attempt_id}:s{wait_seq}"),
        ),
        WaitScope::OutcomeUnknown { operation_id, .. } => (
            "outcome_unknown",
            "operation",
            operation_id.clone(),
            format!("outcome_unknown:{node_id}:g{generation}:{operation_id}:s{wait_seq}"),
        ),
        WaitScope::Dependency { source_ids, .. } => (
            "dependency",
            "node",
            source_ids.first().cloned().unwrap_or_else(|| node_id.to_string()),
            format!("dependency:{node_id}:g{generation}:s{wait_seq}"),
        ),
        WaitScope::PlanInvalid { .. } => (
            "plan_invalid",
            "node",
            node_id.to_string(),
            format!("plan_invalid:{node_id}:g{generation}:s{wait_seq}"),
        ),
        WaitScope::MissingExecutor { executor_kind, .. } => (
            "missing_executor",
            "node",
            node_id.to_string(),
            format!("missing_executor:{node_id}:{executor_kind}"),
        ),
    }
}

/// Complete draining of an old superseded/cancelled attempt and unblock waiting new generation
/// (02#drain-attempt / N-P0-02).
pub fn drain_attempt_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    key: &AttemptKey,
    final_phase: &str,
    now: f64,
    boot_instance: &str,
    registered_executors: &BTreeSet<NodeKind>,
) -> AppResult<bool> {
    let updated = tx.execute(
        "UPDATE execution_attempts
         SET phase=?1, finished_at=COALESCE(finished_at, ?2)
         WHERE attempt_id=?3 AND fence=?4 AND phase IN ('claimed','started','waiting','unknown')",
        params![final_phase, now, key.attempt_id, key.fence],
    )?;
    if updated == 0 {
        return Ok(false);
    }

    // Consume any resource_busy wait waiting on this old attempt
    let mut stmt = tx.prepare(
        "SELECT wait_id, node_id FROM execution_waits
         WHERE run_id=?1 AND target_kind='attempt' AND target_id=?2
           AND reason='resource_busy' AND status='open'",
    )?;
    let waits: Vec<(String, Option<String>)> = stmt
        .query_map(params![key.run_id, key.attempt_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for (wait_id, nid) in waits {
        tx.execute(
            "UPDATE execution_waits SET status='consumed', consumed_at=?1 WHERE wait_id=?2",
            params![now, wait_id],
        )?;
        if let Some(node_id) = nid {
            tx.execute(
                "UPDATE execution_node_runs
                 SET status='unready', wait_id=NULL, revision=revision+1, next_check_at=?1, updated_at=?1
                 WHERE run_id=?2 AND node_id=?3 AND wait_id=?4",
                params![now, key.run_id, node_id, wait_id],
            )?;
        }
    }

    let _ = recompute_graph_in_tx(
        tx,
        space_id,
        &key.run_id,
        now,
        boot_instance,
        &format!("drain:{}", key.attempt_id),
        registered_executors,
    )?;
    bump_space_revision_in_tx(tx, space_id)?;
    Ok(true)
}

/// Record or merge a run-level manual-mode interruption wait (`D83` / `T-P0-01`).
/// Guaranteed to obey `execution_one_interruption` and reopen with a fresh `wait_id` after
/// previous interruptions were consumed.
pub fn record_interruption_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    run_id: &str,
    sources: Vec<Interruption>,
    now: f64,
) -> AppResult<Option<String>> {
    if sources.is_empty() {
        return Ok(None);
    }
    let Some(run) = load_run_record_in_tx(tx, space_id, run_id)? else {
        return Ok(None);
    };
    if is_terminal_run_status(run.status) {
        return Ok(None);
    }

    // Check if an open run-level interruption wait already exists
    let existing: Option<(String, String)> = tx
        .query_row(
            "SELECT wait_id, scope_json FROM execution_waits
             WHERE run_id=?1 AND reason='interrupted' AND status='open' AND node_id IS NULL",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    if let Some((wait_id, raw_scope)) = existing {
        let mut scope: WaitScope = decode_strict_str(&raw_scope)?;
        if let WaitScope::Interrupted {
            sources: ref mut existing_sources,
            ..
        } = scope
        {
            for src in sources {
                if !existing_sources.contains(&src) {
                    existing_sources.push(src);
                }
            }
            let updated_json = encode_strict(&scope)?;
            tx.execute(
                "UPDATE execution_waits SET scope_json=?1 WHERE wait_id=?2",
                params![updated_json, wait_id],
            )?;
        }
        return Ok(Some(wait_id));
    }

    let first = &sources[0];
    let req_key = if let Some(att_id) = &first.attempt_id {
        format!(
            "interrupted:{}:{}:{}:f{}",
            first.owner_instance,
            first.node_id,
            att_id,
            first.fence.unwrap_or(1)
        )
    } else {
        format!(
            "interrupted:{}:{}:g{}:{}",
            first.owner_instance, first.node_id, first.generation, first.action_id
        )
    };

    let wait_id = uid("ew");
    let scope = WaitScope::Interrupted {
        v: V1,
        plan_version: run.plan_version,
        sources,
        actions: vec!["continue_run".to_string(), "abandon_run".to_string()],
    };
    let scope_json = encode_strict(&scope)?;

    tx.execute(
        "INSERT INTO execution_waits
            (wait_id, run_id, node_id, attempt_id, generation, reason, request_key,
             target_kind, target_id, scope_json, status, created_at)
         VALUES (?1, ?2, NULL, NULL, NULL, 'interrupted', ?3, 'run', ?2, ?4, 'open', ?5)",
        params![wait_id, run_id, req_key, scope_json, now],
    )?;

    // Bump run revision so stale claims fail; keep paused if paused, else waiting unless running attempts remain.
    let new_status = if !run.pause_sources.is_empty() {
        ExecutionStatus::Paused
    } else {
        ExecutionStatus::Waiting
    };
    tx.execute(
        "UPDATE execution_runs
         SET status=?1, revision=revision+1, updated_at=?2
         WHERE run_id=?3",
        params![execution_status_as_str(new_status), now, run_id],
    )?;
    bump_space_revision_in_tx(tx, space_id)?;

    Ok(Some(wait_id))
}

/// Hand over a ready node's `dispatch_boot` to `boot_instance` (used by `SmartAuto` recovery).
pub fn handover_ready_node_boot_in_tx(
    tx: &Transaction<'_>,
    run_id: &str,
    node_id: &str,
    action_id: &str,
    boot_instance: &str,
    now: f64,
) -> AppResult<()> {
    let reason = NodeReason::Ready {
        v: V1,
        dispatch_boot: boot_instance.to_string(),
        action_id: action_id.to_string(),
    };
    let reason_json = encode_strict(&reason)?;
    tx.execute(
        "UPDATE execution_node_runs
         SET reason_json=?1, revision=revision+1, next_check_at=?2, updated_at=?2
         WHERE run_id=?3 AND node_id=?4 AND status='ready'",
        params![reason_json, now, run_id, node_id],
    )?;
    Ok(())
}

/// Cursor-paginated due-node scan using `COALESCE(next_check_at, 0)` (02#due-scan / N-P1-03).
pub fn scan_due_nodes_in_tx(
    conn: &Connection,
    now: f64,
    cursor: Option<&DueNodeCursor>,
    limit: usize,
) -> AppResult<Vec<DueNodeCursor>> {
    let cap = limit.max(1) as i64;
    let mut out = Vec::new();
    if let Some(c) = cursor {
        let mut stmt = conn.prepare(
            "SELECT n.run_id, n.node_id, COALESCE(n.next_check_at, 0) AS due
             FROM execution_node_runs AS n
             JOIN execution_open_runs AS r ON r.run_id = n.run_id
             WHERE n.status IN ('unready','ready','running','waiting')
               AND COALESCE(n.next_check_at, 0) <= ?1
               AND (COALESCE(n.next_check_at, 0), n.run_id, n.node_id) > (?2, ?3, ?4)
             ORDER BY COALESCE(n.next_check_at, 0), n.run_id, n.node_id
             LIMIT ?5",
        )?;
        let rows = stmt.query_map(params![now, c.due, c.run_id, c.node_id, cap], |r| {
            Ok(DueNodeCursor {
                run_id: r.get(0)?,
                node_id: r.get(1)?,
                due: r.get(2)?,
            })
        })?;
        for item in rows {
            out.push(item?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT n.run_id, n.node_id, COALESCE(n.next_check_at, 0) AS due
             FROM execution_node_runs AS n
             JOIN execution_open_runs AS r ON r.run_id = n.run_id
             WHERE n.status IN ('unready','ready','running','waiting')
               AND COALESCE(n.next_check_at, 0) <= ?1
             ORDER BY COALESCE(n.next_check_at, 0), n.run_id, n.node_id
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![now, cap], |r| {
            Ok(DueNodeCursor {
                run_id: r.get(0)?,
                node_id: r.get(1)?,
                due: r.get(2)?,
            })
        })?;
        for item in rows {
            out.push(item?);
        }
    }
    Ok(out)
}

/// Independent drain scan over ALL active attempts across all runs (including paused, cancelled,
/// deletion-frozen, and superseded attempts per 02#drain-scan / T-P2-04).
pub fn scan_active_attempts_in_tx(
    conn: &Connection,
    limit: usize,
) -> AppResult<Vec<ActiveAttemptScanItem>> {
    let mut stmt = conn.prepare(
        "SELECT r.space_id, a.run_id, a.node_id, a.attempt_id, a.generation,
                a.phase, a.owner_instance, a.fence, r.status
         FROM execution_attempts AS a
         JOIN execution_runs AS r ON r.run_id = a.run_id
         WHERE a.phase IN ('claimed','started','waiting','unknown')
         ORDER BY a.claimed_at ASC, a.attempt_id ASC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit.max(1) as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for item in rows {
        let (
            space_id,
            run_id,
            node_id,
            attempt_id,
            generation,
            phase,
            owner_instance,
            fence,
            status_str,
        ) = item?;
        out.push(ActiveAttemptScanItem {
            space_id,
            run_id,
            node_id,
            attempt_id,
            generation,
            phase,
            owner_instance,
            fence,
            run_status: execution_status_from_str(&status_str),
        });
    }
    Ok(out)
}

/// Scan ready nodes whose `NodeReason::Ready.dispatch_boot` belongs to a previous dead Core instance
/// (D83 between-step interruption detection & T-P0-01).
pub fn scan_stale_ready_nodes_in_tx(
    conn: &Connection,
    current_boot_instance: &str,
) -> AppResult<Vec<ReadyBootScanItem>> {
    let mut stmt = conn.prepare(
        "SELECT r.space_id, n.run_id, n.node_id, n.generation, n.reason_json, r.plan_version, r.config_json
         FROM execution_node_runs AS n
         JOIN execution_open_runs AS r ON r.run_id = n.run_id
         WHERE n.status = 'ready'
           AND n.reason_json IS NOT NULL
           AND r.status IN ('queued','running','waiting','paused')",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for item in rows {
        let (space_id, run_id, node_id, generation, reason_json, plan_version, config_json) =
            item?;
        let Ok(NodeReason::Ready {
            dispatch_boot,
            action_id,
            ..
        }) = decode_strict_str::<NodeReason>(&reason_json)
        else {
            continue;
        };
        if dispatch_boot == current_boot_instance {
            continue;
        }
        let config: RunConfig = decode_strict_str(&config_json)?;
        out.push(ReadyBootScanItem {
            space_id,
            run_id,
            node_id,
            generation,
            dispatch_boot,
            action_id,
            plan_version,
            recovery_mode: config.recovery.mode,
        });
    }
    Ok(out)
}

/// Bind `parent_run_id` onto an existing `execution_runs` row inside `space_id` (`D11` / `A258`)
/// and optionally inherit active `PauseSource`s from the parent run atomically.
pub fn set_parent_run_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    child_run_id: &str,
    parent_run_id: &str,
    now: f64,
) -> AppResult<()> {
    let parent_pauses_raw: Option<String> = tx
        .query_row(
            "SELECT pause_sources_json FROM execution_runs
             WHERE space_id = ?1 AND run_id = ?2",
            params![space_id, parent_run_id],
            |r| r.get(0),
        )
        .optional()?;
    let parent_pauses: Vec<PauseSource> = match parent_pauses_raw {
        Some(raw) => decode_strict_str(&raw)?,
        None => Vec::new(),
    };
    if parent_pauses.is_empty() {
        tx.execute(
            "UPDATE execution_runs SET parent_run_id = ?1, updated_at = ?2
             WHERE space_id = ?3 AND run_id = ?4",
            params![parent_run_id, now, space_id, child_run_id],
        )?;
    } else {
        let encoded = encode_strict(&parent_pauses)?;
        tx.execute(
            "UPDATE execution_runs
             SET parent_run_id = ?1, status = 'paused', pause_sources_json = ?2,
                 revision = revision + 1, updated_at = ?3
             WHERE space_id = ?4 AND run_id = ?5",
            params![parent_run_id, encoded, now, space_id, child_run_id],
        )?;
    }
    Ok(())
}

/// Idempotent lookup of an existing run created by `(space_id, source_kind, source_id, request_id)` (`A147`).
pub fn find_run_by_request_in_tx(
    conn: &Connection,
    space_id: &str,
    source_kind: &str,
    source_id: &str,
    request_id: &str,
) -> AppResult<Option<String>> {
    conn.query_row(
        "SELECT run_id FROM execution_runs
         WHERE space_id = ?1 AND source_kind = ?2 AND source_id = ?3 AND request_id = ?4",
        params![space_id, source_kind, source_id, request_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(AppError::from)
}

/// List direct child run IDs whose `parent_run_id == parent_run_id` inside `space_id`.
pub fn list_child_runs_in_tx(
    conn: &Connection,
    space_id: &str,
    parent_run_id: &str,
) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT run_id FROM execution_runs
         WHERE space_id = ?1 AND parent_run_id = ?2",
    )?;
    let rows = stmt.query_map(params![space_id, parent_run_id], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Find all open `WaitScope::Dependency` waits in `space_id` waiting on `source_id`
/// (e.g. a child workflow `run_id` or delegated `work_order_id`).
pub fn find_open_dependency_waits_for_source_in_tx(
    conn: &Connection,
    space_id: &str,
    source_id: &str,
) -> AppResult<Vec<(String, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT w.run_id, w.wait_id, r.revision, w.scope_json
         FROM execution_waits AS w
         JOIN execution_open_runs AS r ON r.run_id = w.run_id
         WHERE r.space_id = ?1
           AND w.reason = 'dependency'
           AND w.status = 'open'
           AND r.status IN ('queued','running','waiting')",
    )?;
    let rows = stmt.query_map(params![space_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (run_id, wait_id, rev, scope_json) = row?;
        if let Ok(WaitScope::Dependency { source_ids, .. }) =
            decode_strict_str::<WaitScope>(&scope_json)
        {
            if source_ids.iter().any(|s| s == source_id) {
                out.push((run_id, wait_id, rev));
            }
        }
    }
    Ok(out)
}
