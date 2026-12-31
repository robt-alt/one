//! Workflow Runtime Control Module (`D46`, `D31/D90`, `D32`, `D34`, `D52`).
//!
//! Responsibilities:
//! 1. **D46 Hybrid Recovery & Idempotent Save (`A120`–`A122`, `A131`)**:
//!    - Classifies every node in an interrupted run into exact continuation disposition
//!      (`ReuseCompletedOutput`, `ResumeAttemptInPlace`, `ReconcileExistingOperation`,
//!       `PreserveOpenWait`, `RetryFreshAttempt`).
//!    - Atomic SQLite idempotent draft-save ledger via `execution_operations` (`workflow_draft_save`)
//!      so crash before commit rolls back cleanly and crash after commit recovers the exact same doc ID.
//! 2. **D31 / D90 Anomaly Classification, Root-Run Budget, & No-Progress Stop-Loss (`A09`, `A76`–`A78`)**:
//!    - Deterministic failure classification (0 LLM calls).
//!    - Atomic `write_tx` root-run recovery round ledger in `execution_operations`
//!      (`handler = 'workflow_recovery'`), surviving restarts/re-plans/Harness switches, serializing
//!      concurrent final-round races, enforcing no-progress stop-loss, and supporting idempotent
//!      user-approved extra rounds (`handler = 'workflow_recovery_grant'`).
//! 3. **D32 Run-Scoped Temporary Plugin Override (`A79`–`A81`)**:
//!    - Requires user approval, persists strictly to `(space_id, run_id, node_id)`, never mutates
//!      `one_workflows.definition_json`, and re-verifies live `PluginService` authorization before use.
//! 4. **D34 Strict Multi-Action Confirmation Validation & Targeted Rework (`A71`–`A74`)**:
//!    - Verifies `wait_id + material_set_id + expected_revision`, rejects unknown/duplicate/unauthorized
//!      action IDs, authorizes ONLY user-checked actions, and supports targeted node rework.
//! 5. **D52 Artifact Lifecycle, Cross-Run Leases, & Safe GC (`A142`–`A143`)**:
//!    - Preserves `final_deliverable`, `execution_record`, non-terminal runs, and actively-leased
//!      `shared_temp` files; purges only expired unreferenced intermediate/temp artifacts atomically
//!      while preserving history audit metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::execution::store::{self as exec_store, RunSnapshot};
use crate::execution::wire::{NodeSpec, RunConfig, WaitScope};
use crate::infra::sqlite::Database;
use crate::plugins::PluginService;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::model::{
    SubmitWorkflowConfirmInput, WorkflowArtifactRecord, WorkflowConfirmAction, WorkflowStep,
};
use crate::workflows::store as wf_store;

const HANDLER_WORKFLOW_RECOVERY: &str = "workflow_recovery";
const HANDLER_WORKFLOW_RECOVERY_GRANT: &str = "workflow_recovery_grant";
const HANDLER_WORKFLOW_TEMP_PLUGIN: &str = "workflow_temp_plugin_override";
const HANDLER_WORKFLOW_DRAFT_SAVE: &str = "workflow_draft_save";

pub const DEFAULT_MAX_REPAIRS_PER_RUN: u32 = 3;
pub const DEFAULT_INTERMEDIATE_RETENTION_SECS: f64 = 7.0 * 24.0 * 3600.0;

// ============================================================================
// 1. D46 Hybrid Recovery & Idempotent Save Reconciliation (A120-A122, A131)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum HybridNodeDisposition {
    ReuseCompletedOutput {
        node_id: String,
        attempt_id: Option<String>,
    },
    KeepSkipped {
        node_id: String,
    },
    PreserveOpenWait {
        node_id: String,
        wait_id: String,
        purpose: String,
    },
    ReconcileExistingOperation {
        node_id: String,
        attempt_id: Option<String>,
        operation_id: String,
        reason: String,
    },
    ResumeAttemptInPlace {
        node_id: String,
        attempt_id: String,
        checkpoint_ref: Option<String>,
        native_session_id: Option<String>,
        reason: String,
    },
    RetryFreshAttempt {
        node_id: String,
        reason: String,
    },
    PendingUpstream {
        node_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HybridRecoveryReport {
    pub space_id: String,
    pub run_id: String,
    pub run_status: String,
    pub reusable_node_count: usize,
    pub resumable_attempt_count: usize,
    pub reconcile_operation_count: usize,
    pub fresh_retry_count: usize,
    pub dispositions: Vec<HybridNodeDisposition>,
}

/// Inspect a workflow run's persisted state and classify every node under D46 hybrid recovery:
/// completed nodes reuse outputs, interrupted writing/agent attempts with checkpoint or native
/// session resume in-place, unknown writes reconcile first (NEVER blindly resent), and stateless
/// ended attempts retry cleanly.
pub fn inspect_hybrid_recovery(
    db: &Database,
    space_id: &str,
    run_id: &str,
) -> AppResult<HybridRecoveryReport> {
    db.read_snapshot(|conn| {
        let snap = exec_store::load_run_snapshot_in_tx(conn, space_id, run_id)?
            .ok_or_else(|| AppError::not_found(format!("Run `{run_id}` not found")))?;

        let mut dispositions = Vec::with_capacity(snap.plan.nodes.len());
        let mut reusable_node_count = 0usize;
        let mut resumable_attempt_count = 0usize;
        let mut reconcile_operation_count = 0usize;
        let mut fresh_retry_count = 0usize;

        for plan_node in &snap.plan.nodes {
            let nid = &plan_node.node_id;
            let nr = snap.nodes.get(nid);
            let status = nr.map(|n| n.status.as_str()).unwrap_or("unready");

            // Check open node-scoped waits first
            let open_wait = snap
                .open_waits
                .iter()
                .find(|w| w.node_id.as_deref() == Some(nid.as_str()));

            if let Some(wait) = open_wait {
                match &wait.scope {
                    WaitScope::OutcomeUnknown { operation_id, .. } => {
                        reconcile_operation_count += 1;
                        dispositions.push(HybridNodeDisposition::ReconcileExistingOperation {
                            node_id: nid.clone(),
                            attempt_id: wait.attempt_id.clone(),
                            operation_id: operation_id.clone(),
                            reason: "write_outcome_unknown_must_reconcile_first".to_string(),
                        });
                        continue;
                    }
                    WaitScope::Approval { purpose, .. } => {
                        dispositions.push(HybridNodeDisposition::PreserveOpenWait {
                            node_id: nid.clone(),
                            wait_id: wait.wait_id.clone(),
                            purpose: format!("{purpose:?}").to_lowercase(),
                        });
                        continue;
                    }
                    _ => {}
                }
            }

            match status {
                "completed" => {
                    reusable_node_count += 1;
                    dispositions.push(HybridNodeDisposition::ReuseCompletedOutput {
                        node_id: nid.clone(),
                        attempt_id: nr.and_then(|n| n.effective_attempt_id.clone()),
                    });
                }
                "skipped" => {
                    dispositions.push(HybridNodeDisposition::KeepSkipped {
                        node_id: nid.clone(),
                    });
                }
                "running" | "failed" | "ready" => {
                    let latest_att = snap
                        .attempts
                        .iter()
                        .rev()
                        .find(|a| a.node_id == *nid);

                    // Check if any persisted unknown/sent operation exists for this node
                    let existing_op: Option<String> = conn
                        .query_row(
                            "SELECT operation_id FROM execution_operations
                             WHERE space_id = ?1 AND owner_id = ?2
                               AND target_id = ?3
                               AND status IN ('sent', 'unknown', 'pending')
                             ORDER BY updated_at DESC LIMIT 1",
                            params![space_id, run_id, nid],
                            |r| r.get(0),
                        )
                        .optional()?;

                    if let Some(op_id) = existing_op {
                        reconcile_operation_count += 1;
                        dispositions.push(HybridNodeDisposition::ReconcileExistingOperation {
                            node_id: nid.clone(),
                            attempt_id: latest_att.map(|a| a.attempt_id.clone()),
                            operation_id: op_id,
                            reason: "persisted_operation_requires_receipt_check".to_string(),
                        });
                        continue;
                    }

                    // Agent / writing step with partial checkpoint or resumable native session -> ResumeAttemptInPlace (A120)
                    if matches!(plan_node.spec, NodeSpec::Agent(_)) {
                        if let Some(att) = latest_att {
                            let checkpoint_ref = att
                                .resources
                                .sandbox_id
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| {
                                    att.progress
                                        .activity_refs
                                        .first()
                                        .filter(|s| !s.trim().is_empty())
                                        .cloned()
                                });
                            let native_session_id = att
                                .resources
                                .session_ref_ids
                                .first()
                                .filter(|s| !s.trim().is_empty())
                                .cloned();
                            if checkpoint_ref.is_some() || native_session_id.is_some() {
                                resumable_attempt_count += 1;
                                let reason = if checkpoint_ref.is_some() {
                                    "resume_from_saved_checkpoint".to_string()
                                } else {
                                    "resume_compatible_harness_session".to_string()
                                };
                                dispositions.push(HybridNodeDisposition::ResumeAttemptInPlace {
                                    node_id: nid.clone(),
                                    attempt_id: att.attempt_id.clone(),
                                    checkpoint_ref,
                                    native_session_id,
                                    reason,
                                });
                                continue;
                            }
                        }
                    }

                    fresh_retry_count += 1;
                    dispositions.push(HybridNodeDisposition::RetryFreshAttempt {
                        node_id: nid.clone(),
                        reason: "no_checkpoint_or_unknown_write_safe_fresh_attempt".to_string(),
                    });
                }
                _ => {
                    dispositions.push(HybridNodeDisposition::PendingUpstream {
                        node_id: nid.clone(),
                    });
                }
            }
        }

        Ok(HybridRecoveryReport {
            space_id: space_id.to_string(),
            run_id: run_id.to_string(),
            run_status: format!("{:?}", snap.run.status).to_lowercase(),
            reusable_node_count,
            resumable_attempt_count,
            reconcile_operation_count,
            fresh_retry_count,
            dispositions,
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdempotentSaveReceipt {
    pub operation_id: String,
    pub doc_id: String,
    pub deduplicated: bool,
}

/// Atomic SQLite idempotent draft-save ledger (`D46` / `A122` / `A131`):
/// - Runs `create_draft_in_tx` and records `execution_operations(handler='workflow_draft_save')`
///   inside the **same** SQLite `write_tx`.
/// - Crash before commit rolls back BOTH draft and receipt; crash after commit or concurrent
///   replay/recovery finds the exact `doc_id` with **0 duplicate drafts**!
pub fn reconcile_or_record_workflow_save<F>(
    db: &Database,
    space_id: &str,
    run_id: &str,
    node_id: &str,
    operation_key: &str,
    target_project_id: &str,
    mut create_draft_in_tx: F,
) -> AppResult<IdempotentSaveReceipt>
where
    F: FnMut(&Transaction<'_>) -> AppResult<String>,
{
    let now = now_epoch();
    db.write_tx(|tx| {
        let existing: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT operation_id, receipt_json FROM execution_operations
                 WHERE space_id = ?1 AND owner_kind = 'workflow_run' AND owner_id = ?2
                   AND operation_key = ?3 AND handler = ?4
                   AND target_kind = 'project_doc' AND target_id = ?5",
                params![
                    space_id,
                    run_id,
                    operation_key,
                    HANDLER_WORKFLOW_DRAFT_SAVE,
                    target_project_id,
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        if let Some((op_id, Some(receipt_raw))) = existing {
            if let Ok(val) = serde_json::from_str::<Value>(&receipt_raw) {
                if let Some(doc_id) = val.get("doc_id").and_then(Value::as_str) {
                    return Ok(IdempotentSaveReceipt {
                        operation_id: op_id,
                        doc_id: doc_id.to_string(),
                        deduplicated: true,
                    });
                }
            }
        }

        let doc_id = create_draft_in_tx(tx)?;
        let op_id = uid("op_save");
        let input_json = json!({
            "run_id": run_id,
            "node_id": node_id,
            "target_project_id": target_project_id,
        })
        .to_string();
        let receipt_json = json!({ "doc_id": doc_id }).to_string();

        tx.execute(
            "INSERT INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'workflow_run', ?3, ?4, ?5, 'project_doc', ?6, ?7, 'done', 1, NULL, ?8, NULL, ?9, ?9)",
            params![
                op_id,
                space_id,
                run_id,
                operation_key,
                HANDLER_WORKFLOW_DRAFT_SAVE,
                target_project_id,
                input_json,
                receipt_json,
                now,
            ],
        )?;

        Ok(IdempotentSaveReceipt {
            operation_id: op_id,
            doc_id,
            deduplicated: false,
        })
    })
}

// ============================================================================
// 2. D31 / D90 Anomaly Classification & Root-Run Repair Budget (A09, A76-A78)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    WriteOutcomeUnknown,
    TransientNetworkOrRateLimit,
    AuthExpiredOrRevoked,
    MissingInputOrSchemaMismatch,
    PluginUnavailable,
    SemanticOrLogicFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecommendedRecoveryAction {
    ReconcileOriginalOperation,
    BoundedTechnicalRetry,
    RequestUserReauth,
    RequestUserInputOrConversion,
    ProposeTempPluginReplacementForUserConfirm,
    RequestOnDemandHarnessRepair,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureClassification {
    pub class: FailureClass,
    pub action: RecommendedRecoveryAction,
    pub consumes_cross_node_repair_budget: bool,
    pub requires_user_confirmation: bool,
    pub llm_required: bool,
}

/// Pure deterministic failure classifier (`D31` / `D90` — **0 LLM calls**).
pub fn classify_failure(
    failure_code: &str,
    detail: Option<&str>,
    has_unknown_write: bool,
) -> FailureClassification {
    if has_unknown_write {
        return FailureClassification {
            class: FailureClass::WriteOutcomeUnknown,
            action: RecommendedRecoveryAction::ReconcileOriginalOperation,
            consumes_cross_node_repair_budget: false,
            requires_user_confirmation: false,
            llm_required: false,
        };
    }

    let code = failure_code.trim().to_ascii_lowercase();
    let msg = detail.unwrap_or("").to_ascii_lowercase();

    if code.contains("outcome_unknown") || code.contains("receipt_missing") {
        FailureClassification {
            class: FailureClass::WriteOutcomeUnknown,
            action: RecommendedRecoveryAction::ReconcileOriginalOperation,
            consumes_cross_node_repair_budget: false,
            requires_user_confirmation: false,
            llm_required: false,
        }
    } else if code.contains("unauth")
        || code.contains("forbidden")
        || code.contains("grant_revoked")
        || code.contains("token_expired")
        || msg.contains("401")
        || msg.contains("403")
    {
        FailureClassification {
            class: FailureClass::AuthExpiredOrRevoked,
            action: RecommendedRecoveryAction::RequestUserReauth,
            consumes_cross_node_repair_budget: false,
            requires_user_confirmation: true,
            llm_required: false,
        }
    } else if code.contains("plugin.offline")
        || code.contains("plugin.not_installed")
        || code.contains("plugin.unavailable")
        || code.contains("mcp_connect_failed")
    {
        FailureClassification {
            class: FailureClass::PluginUnavailable,
            action: RecommendedRecoveryAction::ProposeTempPluginReplacementForUserConfirm,
            consumes_cross_node_repair_budget: false,
            requires_user_confirmation: true,
            llm_required: false,
        }
    } else if code.contains("timeout")
        || code.contains("rate_limit")
        || code.contains("network")
        || code.contains("429")
        || code.contains("503")
        || msg.contains("rate limit")
    {
        FailureClassification {
            class: FailureClass::TransientNetworkOrRateLimit,
            action: RecommendedRecoveryAction::BoundedTechnicalRetry,
            consumes_cross_node_repair_budget: false,
            requires_user_confirmation: false,
            llm_required: false,
        }
    } else if code.contains("missing_input")
        || code.contains("missing_required_output")
        || code.contains("schema")
        || code.contains("invalid_input")
    {
        FailureClassification {
            class: FailureClass::MissingInputOrSchemaMismatch,
            action: RecommendedRecoveryAction::RequestUserInputOrConversion,
            consumes_cross_node_repair_budget: false,
            requires_user_confirmation: true,
            llm_required: false,
        }
    } else {
        FailureClassification {
            class: FailureClass::SemanticOrLogicFailure,
            action: RecommendedRecoveryAction::RequestOnDemandHarnessRepair,
            consumes_cross_node_repair_budget: true,
            requires_user_confirmation: false,
            llm_required: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryRoundRequest {
    pub root_run_id: String,
    pub source_run_id: String,
    pub node_id: String,
    pub generation: i64,
    pub fault_fingerprint: String,
    /// Monotonic evidence / artifact version; if unchanged vs last round on same fault -> no-progress stop-loss!
    pub evidence_version: String,
    pub round_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RecoveryReservation {
    Reserved {
        operation_id: String,
        round_number: u32,
        limit: u32,
    },
    AlreadyRecorded {
        operation_id: String,
        used_rounds: u32,
        limit: u32,
    },
    NoProgressStopped {
        used_rounds: u32,
        limit: u32,
        reason: String,
    },
    BudgetExhausted {
        used_rounds: u32,
        limit: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryBudgetStatus {
    pub root_run_id: String,
    pub base_limit: u32,
    pub extra_granted: u32,
    pub effective_limit: u32,
    pub used_rounds: u32,
    pub remaining_rounds: u32,
}

fn load_recovery_limits_in_tx(
    tx: &Transaction<'_>,
    space_id: &str,
    root_run_id: &str,
) -> AppResult<(u32, u32, u32)> {
    let config_raw: Option<String> = tx
        .query_row(
            "SELECT config_json FROM execution_runs WHERE space_id = ?1 AND run_id = ?2",
            params![space_id, root_run_id],
            |r| r.get(0),
        )
        .optional()?;
    let base_limit = config_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<RunConfig>(s).ok())
        .and_then(|c| c.max_repairs_per_run)
        .unwrap_or(DEFAULT_MAX_REPAIRS_PER_RUN);

    // Sum user-approved extra recovery rounds (`handler = 'workflow_recovery_grant'`)
    let mut grant_stmt = tx.prepare(
        "SELECT input_json FROM execution_operations
         WHERE space_id = ?1 AND owner_kind = 'workflow_run' AND owner_id = ?2
           AND handler = ?3 AND status = 'done'",
    )?;
    let grant_rows = grant_stmt.query_map(
        params![space_id, root_run_id, HANDLER_WORKFLOW_RECOVERY_GRANT],
        |r| r.get::<_, String>(0),
    )?;
    let mut extra_granted: u32 = 0;
    for row in grant_rows {
        let s = row?;
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            if let Some(n) = v.get("extra_rounds").and_then(Value::as_u64) {
                extra_granted = extra_granted.saturating_add(n as u32);
            }
        }
    }

    // Count distinct recovery coordination rounds held on the root run
    let used_rounds: i64 = tx.query_row(
        "SELECT COUNT(1) FROM execution_operations
         WHERE space_id = ?1 AND owner_kind = 'workflow_run' AND owner_id = ?2
           AND handler = ?3 AND status != 'void'",
        params![space_id, root_run_id, HANDLER_WORKFLOW_RECOVERY],
        |r| r.get(0),
    )?;

    Ok((base_limit, extra_granted, used_rounds.max(0) as u32))
}

/// Atomically reserve one cross-node recovery coordination round on `root_run_id` (`D31`/`D90`, `A76`–`A78`).
/// - Idempotent by `round_key` (replay consumes 0 extra rounds).
/// - Serialized in SQLite `write_tx` so concurrent branches racing for the final round allow ONLY ONE.
/// - Enforces no-progress stop-loss when the same `(node_id, fault_fingerprint, evidence_version)` repeats.
pub fn reserve_recovery_round(
    db: &Database,
    space_id: &str,
    req: &RecoveryRoundRequest,
) -> AppResult<RecoveryReservation> {
    let now = now_epoch();
    db.write_tx(|tx| {
        let (base_limit, extra_granted, used_rounds) =
            load_recovery_limits_in_tx(tx, space_id, &req.root_run_id)?;
        let effective_limit = base_limit.saturating_add(extra_granted);

        // 1. Idempotent lookup by stable `round_key`
        let existing_id: Option<String> = tx
            .query_row(
                "SELECT operation_id FROM execution_operations
                 WHERE space_id = ?1 AND owner_kind = 'workflow_run' AND owner_id = ?2
                   AND operation_key = ?3 AND handler = ?4
                   AND target_kind = 'workflow_run' AND target_id = ?2",
                params![space_id, req.root_run_id, req.round_key, HANDLER_WORKFLOW_RECOVERY],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(op_id) = existing_id {
            return Ok(RecoveryReservation::AlreadyRecorded {
                operation_id: op_id,
                used_rounds,
                limit: effective_limit,
            });
        }

        // 2. No-progress stop-loss: reject repeating identical fault without new evidence progress
        let mut prev_stmt = tx.prepare(
            "SELECT input_json, receipt_json FROM execution_operations
             WHERE space_id = ?1 AND owner_kind = 'workflow_run' AND owner_id = ?2
               AND handler = ?3 AND status != 'void'
             ORDER BY created_at DESC LIMIT 5",
        )?;
        let prev_rows = prev_stmt.query_map(
            params![space_id, req.root_run_id, HANDLER_WORKFLOW_RECOVERY],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )?;
        for row in prev_rows {
            let (in_raw, rec_raw) = row?;
            if let Ok(prev_req) = serde_json::from_str::<RecoveryRoundRequest>(&in_raw) {
                let same_node = prev_req.node_id == req.node_id;
                let same_fault = prev_req.fault_fingerprint == req.fault_fingerprint;
                let same_evidence = prev_req.evidence_version == req.evidence_version;
                let prev_no_progress = rec_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| v.get("progress_advanced").and_then(Value::as_bool))
                    == Some(false);
                if same_node && same_fault && (same_evidence || prev_no_progress) {
                    return Ok(RecoveryReservation::NoProgressStopped {
                        used_rounds,
                        limit: effective_limit,
                        reason: format!(
                            "No progress detected on node `{}` fault `{}` (evidence `{}`); escalating to user decision",
                            req.node_id, req.fault_fingerprint, req.evidence_version
                        ),
                    });
                }
            }
        }
        drop(prev_stmt);

        // 3. Budget cap check
        if used_rounds >= effective_limit {
            return Ok(RecoveryReservation::BudgetExhausted {
                used_rounds,
                limit: effective_limit,
            });
        }

        // 4. Reserve slot atomically
        let op_id = uid("op_rec");
        let input_json = serde_json::to_string(req)
            .map_err(|e| AppError::internal(format!("Failed to serialize recovery round: {e}")))?;
        tx.execute(
            "INSERT INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'workflow_run', ?3, ?4, ?5, 'workflow_run', ?3, ?6, 'sent', 1, NULL, NULL, NULL, ?7, ?7)",
            params![
                op_id,
                space_id,
                req.root_run_id,
                req.round_key,
                HANDLER_WORKFLOW_RECOVERY,
                input_json,
                now,
            ],
        )?;

        Ok(RecoveryReservation::Reserved {
            operation_id: op_id,
            round_number: used_rounds + 1,
            limit: effective_limit,
        })
    })
}

/// Settle a reserved recovery round with its outcome (failed judgment still retains its used round per D31).
pub fn settle_recovery_round(
    db: &Database,
    space_id: &str,
    operation_id: &str,
    progress_advanced: bool,
    summary: &str,
) -> AppResult<()> {
    let now = now_epoch();
    let receipt = json!({
        "progress_advanced": progress_advanced,
        "summary": summary,
    })
    .to_string();
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE execution_operations
             SET status = 'done', receipt_json = ?3, revision = revision + 1, updated_at = ?4
             WHERE space_id = ?1 AND operation_id = ?2 AND handler = ?5",
            params![space_id, operation_id, receipt, now, HANDLER_WORKFLOW_RECOVERY],
        )?;
        Ok(())
    })
}

/// Idempotent user grant of finite extra recovery rounds (`D31` / `A78`).
/// Replaying the same `request_id` returns the exact budget without double-counting!
pub fn grant_extra_recovery_rounds(
    db: &Database,
    space_id: &str,
    root_run_id: &str,
    request_id: &str,
    extra_rounds: u32,
    actor_id: &str,
) -> AppResult<RecoveryBudgetStatus> {
    if extra_rounds == 0 || extra_rounds > 10 {
        return Err(AppError::validation(
            "extra_rounds must be a finite positive integer between 1 and 10",
        ));
    }
    let now = now_epoch();
    db.write_tx(|tx| {
        let input_json = json!({
            "request_id": request_id,
            "extra_rounds": extra_rounds,
            "actor_id": actor_id,
        })
        .to_string();
        let op_id = uid("op_grant");
        tx.execute(
            "INSERT OR IGNORE INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'workflow_run', ?3, ?4, ?5, 'workflow_run', ?3, ?6, 'done', 1, NULL, ?6, NULL, ?7, ?7)",
            params![
                op_id,
                space_id,
                root_run_id,
                request_id,
                HANDLER_WORKFLOW_RECOVERY_GRANT,
                input_json,
                now,
            ],
        )?;
        let (base_limit, extra_granted, used_rounds) =
            load_recovery_limits_in_tx(tx, space_id, root_run_id)?;
        let effective_limit = base_limit.saturating_add(extra_granted);
        Ok(RecoveryBudgetStatus {
            root_run_id: root_run_id.to_string(),
            base_limit,
            extra_granted,
            effective_limit,
            used_rounds,
            remaining_rounds: effective_limit.saturating_sub(used_rounds),
        })
    })
}

pub fn get_recovery_budget_status(
    db: &Database,
    space_id: &str,
    root_run_id: &str,
) -> AppResult<RecoveryBudgetStatus> {
    db.write_tx(|tx| {
        let (base_limit, extra_granted, used_rounds) =
            load_recovery_limits_in_tx(tx, space_id, root_run_id)?;
        let effective_limit = base_limit.saturating_add(extra_granted);
        Ok(RecoveryBudgetStatus {
            root_run_id: root_run_id.to_string(),
            base_limit,
            extra_granted,
            effective_limit,
            used_rounds,
            remaining_rounds: effective_limit.saturating_sub(used_rounds),
        })
    })
}

// ============================================================================
// 3. D32 Run-Scoped Temporary Plugin Replacement (A79-A81)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempPluginOverrideRecord {
    pub space_id: String,
    pub run_id: String,
    pub node_id: String,
    pub original_capability_id: String,
    pub replacement_capability_id: String,
    pub approval_wait_id: String,
    pub approved_by: String,
}

/// Record a user-confirmed temporary replacement plugin scoped strictly to `(run_id, node_id)` (`D32` / `A79`–`A81`).
/// NEVER mutates `one_workflows.definition_json` or affects other runs/nodes!
pub fn approve_temp_plugin_override(
    db: &Database,
    record: &TempPluginOverrideRecord,
) -> AppResult<()> {
    if record.approval_wait_id.trim().is_empty() {
        return Err(AppError::forbidden(
            "workflow.temp_plugin_requires_user_confirmation",
        ));
    }
    if record.replacement_capability_id.trim().is_empty() {
        return Err(AppError::validation(
            "Replacement capability ID cannot be empty",
        ));
    }
    let now = now_epoch();
    let payload = serde_json::to_string(record)
        .map_err(|e| AppError::internal(format!("Failed to serialize temp override: {e}")))?;
    let op_id = uid("op_plgovr");
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO execution_operations (
                operation_id, space_id, owner_kind, owner_id, operation_key, handler,
                target_kind, target_id, input_json, status, revision, owner_instance,
                receipt_json, next_check_at, created_at, updated_at
             ) VALUES (?1, ?2, 'workflow_run', ?3, ?4, ?5, 'workflow_node', ?4, ?6, 'done', 1, NULL, ?6, NULL, ?7, ?7)
             ON CONFLICT(space_id, owner_kind, owner_id, operation_key, handler, target_kind, target_id)
             DO UPDATE SET input_json = excluded.input_json, receipt_json = excluded.receipt_json,
                           revision = revision + 1, updated_at = excluded.updated_at",
            params![
                op_id,
                record.space_id,
                record.run_id,
                record.node_id,
                HANDLER_WORKFLOW_TEMP_PLUGIN,
                payload,
                now,
            ],
        )?;
        Ok(())
    })
}

/// Resolve and re-authorize any run-scoped temporary plugin override for `(space_id, run_id, node_id)`.
/// Re-verifies current `PluginService` space enablement & caller authorization before dispatch (`A81`)!
pub fn resolve_authorized_temp_plugin_override(
    db: &Database,
    plugins: &PluginService,
    space_id: &str,
    run_id: &str,
    node_id: &str,
    caller_agent_id: &str,
) -> AppResult<Option<TempPluginOverrideRecord>> {
    let raw: Option<String> = db.read_snapshot(|conn| {
        conn.query_row(
            "SELECT input_json FROM execution_operations
             WHERE space_id = ?1 AND owner_kind = 'workflow_run' AND owner_id = ?2
               AND operation_key = ?3 AND handler = ?4
               AND target_kind = 'workflow_node' AND target_id = ?3
               AND status = 'done'",
            params![space_id, run_id, node_id, HANDLER_WORKFLOW_TEMP_PLUGIN],
            |r| r.get(0),
        )
        .optional()
        .map_err(AppError::from)
    })?;

    let Some(json_str) = raw else {
        return Ok(None);
    };
    let rec: TempPluginOverrideRecord = serde_json::from_str(&json_str)
        .map_err(|e| AppError::internal(format!("Corrupt temp plugin override: {e}")))?;

    // Re-verify live authorization for the replacement capability in this space (A81)!
    let cap_id = rec.replacement_capability_id.trim();
    let plugin_id = cap_id.split(':').next().unwrap_or(cap_id);
    let enabled_plugins = plugins.list_plugins_for_space(Some(space_id))?;
    let is_enabled = enabled_plugins
        .iter()
        .any(|p| p.plugin_id == plugin_id && p.enabled);
    if !is_enabled {
        return Err(AppError::forbidden(format!(
            "workflow.temp_plugin_disabled_in_space:{plugin_id}"
        )));
    }
    let grants = plugins.list_agent_plugin_grants(Some(space_id), Some(caller_agent_id))?;
    if let Some(grant) = grants.iter().find(|g| g.plugin_id == plugin_id) {
        if grant.policy == crate::plugins::PluginGrantPolicy::Disabled {
            return Err(AppError::forbidden(format!(
                "workflow.temp_plugin_grant_revoked:{plugin_id}"
            )));
        }
    }

    Ok(Some(rec))
}

// ============================================================================
// 4. D34 Multi-Action Confirmation Card Validation (A71-A74)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedConfirmation {
    pub wait_id: String,
    pub wait_node_id: Option<String>,
    pub material_set_id: Option<String>,
    pub is_rework: bool,
    pub is_reject: bool,
    pub approved_action_ids: Vec<String>,
    pub skipped_action_ids: Vec<String>,
    pub rework_target_node_ids: BTreeSet<String>,
}

/// Strict host guardrail for D34 multi-action confirmation submissions (`A71`–`A74`, `A105`):
/// 1. Matches exact `wait_id` (if supplied), `expected_revision` (if supplied), and `material_set_id`.
/// 2. Rejects unknown action IDs, duplicate action IDs, and unauthorized external actions.
/// 3. Computes exact `approved_action_ids` vs `skipped_action_ids` (only checked actions execute).
/// 4. On `decision = "reject" | "rework"`, resolves targeted upstream nodes to reopen without
///    disturbing unaffected sibling branches.
pub fn validate_multi_action_confirmation(
    snap: &RunSnapshot,
    payload: &SubmitWorkflowConfirmInput,
    declared_step: Option<&WorkflowStep>,
    is_partial_test: bool,
) -> AppResult<ValidatedConfirmation> {
    if let Some(exp_rev) = payload.expected_revision {
        if snap.run.revision != exp_rev {
            return Err(AppError::conflict("execution.revision_conflict"));
        }
    }

    let wait = if let Some(ref req_wait_id) = payload.wait_id {
        snap.open_waits
            .iter()
            .find(|w| w.wait_id == *req_wait_id && matches!(w.scope, WaitScope::Approval { .. }))
            .ok_or_else(|| {
                AppError::conflict(format!(
                    "execution.wait_not_available:{req_wait_id}"
                ))
            })?
    } else {
        snap.open_waits
            .iter()
            .find(|w| matches!(w.scope, WaitScope::Approval { .. }))
            .ok_or_else(|| {
                AppError::with_detail(
                    "workflow.no_pending_approval",
                    "No open human confirmation gate on this workflow run",
                )
            })?
    };

    let wait_material_set_id = match &wait.scope {
        WaitScope::Approval {
            material_set_id, ..
        } => material_set_id.clone(),
        _ => None,
    };

    // Strict materialSetId validation: prevents stale draft confirmation releasing a newer draft!
    if let Some(ref req_ms) = payload.material_set_id {
        if let Some(ref actual_ms) = wait_material_set_id {
            if req_ms != actual_ms {
                return Err(AppError::conflict(format!(
                    "workflow.confirm_material_mismatch:expected={actual_ms},got={req_ms}"
                )));
            }
        }
    }

    // Validate submitted actions against declared catalog (no duplicates, no unknown IDs, no unauthorized external)
    let declared_catalog: Option<BTreeMap<String, &WorkflowConfirmAction>> = declared_step
        .and_then(|s| s.confirm_actions.as_ref())
        .filter(|acts| !acts.is_empty())
        .map(|acts| acts.iter().map(|a| (a.id.clone(), a)).collect());

    let mut seen_ids = BTreeSet::new();
    let mut approved_action_ids = Vec::new();
    let mut skipped_action_ids = Vec::new();

    for act in &payload.actions {
        let aid = act.id.trim();
        if aid.is_empty() {
            return Err(AppError::validation("workflow.confirm_empty_action_id"));
        }
        if !seen_ids.insert(aid.to_string()) {
            return Err(AppError::with_detail(
                "workflow.confirm_duplicate_action",
                format!("Duplicate confirmation action ID `{aid}`"),
            ));
        }

        if let Some(ref catalog) = declared_catalog {
            let Some(declared) = catalog.get(aid) else {
                return Err(AppError::with_detail(
                    "workflow.confirm_unknown_action",
                    format!("Unknown confirmation action ID `{aid}`"),
                ));
            };
            // Partial test runs guard against unauthorized external actions unless explicitly allowed
            if is_partial_test && act.checked && declared.external == Some(true) {
                return Err(AppError::forbidden(format!(
                    "workflow.confirm_action_unauthorized:{aid}"
                )));
            }
        } else if is_partial_test && act.checked && act.external == Some(true) {
            return Err(AppError::forbidden(format!(
                "workflow.confirm_action_unauthorized:{aid}"
            )));
        }

        if act.checked {
            approved_action_ids.push(aid.to_string());
        } else {
            skipped_action_ids.push(aid.to_string());
        }
    }

    // Any declared action omitted from payload is treated as unchecked/skipped (never implicitly approved!)
    if let Some(ref catalog) = declared_catalog {
        for declared_id in catalog.keys() {
            if !seen_ids.contains(declared_id) {
                skipped_action_ids.push(declared_id.clone());
            }
        }
    }

    let decision = payload
        .decision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("approve");

    let decision_lower = decision.to_ascii_lowercase();
    let is_task_wait = wait
        .node_id
        .as_deref()
        .and_then(|nid| snap.plan.nodes.iter().find(|n| n.node_id == nid))
        .map(|n| matches!(n.spec, NodeSpec::Task(_)))
        .unwrap_or(false);
    let has_explicit_rework_targets = payload
        .rework_target_node_ids
        .as_ref()
        .map(|v| !v.is_empty())
        .unwrap_or(false);

    // D14 / A35: Rejecting a `NodeSpec::Task` start approval (`ask_at_runtime`) without explicit
    // rework targets terminally rejects the delegation wait (0 work_orders created, downstream blocked).
    let is_reject = decision_lower == "reject" && is_task_wait && !has_explicit_rework_targets;
    let is_rework = !is_reject
        && matches!(
            decision_lower.as_str(),
            "reject" | "rework" | "request_changes"
        );
    if !is_rework
        && !is_reject
        && !matches!(
            decision_lower.as_str(),
            "approve" | "confirm" | "proceed" | "accept"
        )
    {
        return Err(AppError::with_detail(
            "workflow.confirm_invalid_decision",
            format!("Unsupported confirmation decision `{decision}`"),
        ));
    }

    let mut rework_target_node_ids = BTreeSet::new();
    if is_rework {
        if let Some(ref explicit_targets) = payload.rework_target_node_ids {
            for target_id in explicit_targets {
                let tid = target_id.trim();
                if !snap.plan.nodes.iter().any(|n| n.node_id == tid) {
                    return Err(AppError::with_detail(
                        "workflow.rework_target_missing",
                        format!("Rework target node `{tid}` not found in run plan"),
                    ));
                }
                rework_target_node_ids.insert(tid.to_string());
            }
        }
        if rework_target_node_ids.is_empty() {
            // Default: reopen immediate upstream prerequisite nodes of the confirmation gate
            if let Some(ref wait_nid) = wait.node_id {
                if let Some(plan_node) = snap.plan.nodes.iter().find(|n| n.node_id == *wait_nid) {
                    for req in &plan_node.prerequisites {
                        if let crate::execution::wire::Requirement::Succeeded { node_id } = req {
                            rework_target_node_ids.insert(node_id.clone());
                        }
                    }
                }
                if rework_target_node_ids.is_empty() {
                    rework_target_node_ids.insert(wait_nid.clone());
                }
            }
        }
    }

    Ok(ValidatedConfirmation {
        wait_id: wait.wait_id.clone(),
        wait_node_id: wait.node_id.clone(),
        material_set_id: wait_material_set_id,
        is_rework,
        is_reject,
        approved_action_ids,
        skipped_action_ids,
        rework_target_node_ids,
    })
}

// ============================================================================
// 5. D52 Artifact Lifecycle, Cross-Run Leases, & Safe GC (A142-A143)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactSweepSummary {
    pub purged_count: usize,
    pub skipped_active_ref_count: usize,
    pub skipped_non_terminal_count: usize,
    pub purged_artifact_ids: Vec<String>,
}

pub fn register_workflow_artifact(
    db: &Database,
    mut art: WorkflowArtifactRecord,
) -> AppResult<WorkflowArtifactRecord> {
    if art.artifact_id.trim().is_empty() {
        art.artifact_id = uid("wfart");
    }
    let now = now_epoch();
    if art.created_at <= 0.0 {
        art.created_at = now;
    }
    art.updated_at = now;
    if art.status.trim().is_empty() {
        art.status = "active".to_string();
    }
    // Final deliverables and execution records NEVER expire (D52)
    if matches!(art.kind.as_str(), "final_deliverable" | "execution_record") {
        art.expires_at = None;
    }
    db.write_tx(|tx| wf_store::insert_artifact_in_tx(tx, &art))?;
    Ok(art)
}

pub fn acquire_artifact_ref(
    db: &Database,
    artifact_id: &str,
    holder_kind: &str,
    holder_id: &str,
) -> AppResult<()> {
    let now = now_epoch();
    db.write_tx(|tx| {
        wf_store::acquire_artifact_ref_in_tx(tx, artifact_id, holder_kind, holder_id, now)
    })
}

pub fn release_artifact_ref(
    db: &Database,
    artifact_id: &str,
    holder_kind: &str,
    holder_id: &str,
) -> AppResult<bool> {
    let now = now_epoch();
    db.write_tx(|tx| {
        wf_store::release_artifact_ref_in_tx(tx, artifact_id, holder_kind, holder_id, now)
    })
}

pub fn promote_artifact_to_final(
    db: &Database,
    space_id: &str,
    artifact_id: &str,
    new_storage_path: Option<&str>,
) -> AppResult<bool> {
    let now = now_epoch();
    db.write_tx(|tx| {
        wf_store::promote_artifact_to_final_in_tx(tx, space_id, artifact_id, new_storage_path, now)
    })
}

/// Safe atomic GC for expired intermediate/shared_temp workflow artifacts (`D52`, `A142`–`A143`):
/// - NEVER purges `final_deliverable` or `execution_record`.
/// - NEVER purges artifacts on non-terminal runs (`queued`, `running`, `waiting`, `paused`).
/// - NEVER purges any artifact while ANY `one_workflow_artifact_refs` row has `released_at IS NULL`,
///   OR while its run still has open `execution_waits` or unknown `execution_operations`.
/// - Keeps the history metadata row (`status = 'purged'`, `purged_at = now`) so run history remains
///   auditable, and removes ONLY managed disk files strictly verified inside `managed_root`.
pub fn sweep_expired_artifacts(
    db: &Database,
    space_id: &str,
    now: f64,
    managed_root: Option<&Path>,
) -> AppResult<ArtifactSweepSummary> {
    let mut files_to_delete: Vec<String> = Vec::new();
    let mut summary = ArtifactSweepSummary {
        purged_count: 0,
        skipped_active_ref_count: 0,
        skipped_non_terminal_count: 0,
        purged_artifact_ids: Vec::new(),
    };

    db.write_tx(|tx| {
        let mut stmt = tx.prepare(
            "SELECT a.artifact_id, a.run_id, a.storage_path, r.status,
                    (SELECT COUNT(1) FROM one_workflow_artifact_refs rf
                     WHERE rf.artifact_id = a.artifact_id AND rf.released_at IS NULL) AS active_refs,
                    (SELECT COUNT(1) FROM execution_waits w
                     WHERE w.run_id = a.run_id AND w.status = 'open') AS open_waits,
                    (SELECT COUNT(1) FROM execution_operations op
                     WHERE op.owner_id = a.run_id AND op.status IN ('pending', 'sent', 'unknown')) AS unknown_ops
             FROM one_workflow_artifacts a
             JOIN execution_runs r ON r.run_id = a.run_id
             WHERE a.space_id = ?1
               AND a.status = 'active'
               AND a.kind IN ('intermediate', 'shared_temp')
               AND a.expires_at IS NOT NULL
               AND a.expires_at <= ?2
             ORDER BY a.expires_at ASC, a.artifact_id ASC",
        )?;

        let rows: Vec<(String, String, Option<String>, String, i64, i64, i64)> = stmt
            .query_map(params![space_id, now], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        for (artifact_id, _run_id, storage_path, run_status, active_refs, open_waits, unknown_ops) in
            rows
        {
            let is_terminal = matches!(
                run_status.as_str(),
                "completed" | "failed" | "cancelled"
            );
            if !is_terminal || open_waits > 0 || unknown_ops > 0 {
                summary.skipped_non_terminal_count += 1;
                continue;
            }
            if active_refs > 0 {
                summary.skipped_active_ref_count += 1;
                continue;
            }

            tx.execute(
                "UPDATE one_workflow_artifacts
                 SET status = 'purged', content_text = NULL, purged_at = ?2, updated_at = ?2
                 WHERE artifact_id = ?1 AND status = 'active'",
                params![artifact_id, now],
            )?;
            summary.purged_count += 1;
            summary.purged_artifact_ids.push(artifact_id);
            if let Some(p) = storage_path.filter(|s| !s.trim().is_empty()) {
                files_to_delete.push(p);
            }
        }
        Ok(())
    })?;

    // Safely unlink managed files AFTER SQLite commit, strictly verifying canonical path stays inside `managed_root`
    if let Some(root) = managed_root {
        if let Ok(canon_root) = root.canonicalize() {
            for raw_path in files_to_delete {
                let candidate = Path::new(&raw_path);
                if let Ok(canon_file) = candidate.canonicalize() {
                    if canon_file.starts_with(&canon_root) && canon_file.is_file() {
                        let _ = std::fs::remove_file(canon_file);
                    }
                }
            }
        }
    }

    Ok(summary)
}
