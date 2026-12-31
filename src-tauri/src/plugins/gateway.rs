//! Independent External Plugin Gateway (`D09` / `N-P1-06` / `A04` / `A06`).
//!
//! Decouples third-party MCP plugin execution from `OnePlatformMcpServer`'s built-in core tools:
//! 1. **Slow-Call Async Acceptance (`N-P1-06`)**: external calls that exceed `sync_wait_threshold`
//!    immediately return `GatewayInvocationResponse::Accepted { operation_id }` while continuing in
//!    the background under a dedicated bounded semaphore, so slow external MCP servers never stall
//!    built-in platform tools (`read_room_doc`, `one_plugin_discover`, etc.).
//! 2. **Write-Class Idempotency & `OutcomeUnknown` Verification (`A06`)**: every external operation
//!    is recorded in `one_plugin_operations`. If a write-class tool times out, disconnects, or is
//!    cancelled after transmission, it transitions to `outcome_unknown` (0 blind retries!). Any
//!    subsequent retry with the same `idempotency_key` or explicit `reconcile_operation` probes the
//!    plugin's read-only `verify_tool` first to confirm whether the external side effect already
//!    landed, preventing duplicate external writes.
//! 3. **Structured Offline Diagnostics & One-Click Reconnect (`A04`)**: offline/spawn/timeout
//!    failures persist `connection_status = 'offline'` on `one_space_plugins` and return actionable
//!    structured diagnostics (`PluginConnectionDiagnostic`) paired with `reconnect_plugin`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::{oneshot, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::infra::sqlite::Database;
use crate::plugins::manifest::{
    LocalMcpRuntimeSpec, McpLifecyclePolicy, PluginCapability, PluginCapabilityKind,
};
use crate::plugins::runtime::{
    apply_space_config_to_runtime, McpInstanceKey, PluginRuntimePool,
};
use crate::plugins::store::{self, PluginRecord};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

const STEP_P2_PLUGIN_GATEWAY: &str = "p2_plugin_gateway_v1";

/// Default synchronous wait budget before converting a slow external call into an async
/// `operation_id` receipt so `OnePlatformMcpServer` stays responsive (`N-P1-06`).
pub const DEFAULT_GATEWAY_SYNC_WAIT_MS: u64 = 3_000;

/// Default maximum number of concurrent in-flight external plugin calls managed by the gateway.
pub const DEFAULT_GATEWAY_MAX_CONCURRENCY: usize = 16;

/// Apply idempotent P2 Plugin Gateway ledger schema (`one_plugin_operations`).
pub fn apply_p2_plugin_gateway_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P2_PLUGIN_GATEWAY],
        |row| row.get(0),
    )?;
    if done > 0 {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_plugin_operations (
            operation_id TEXT PRIMARY KEY NOT NULL,
            idempotency_key TEXT NOT NULL DEFAULT '',
            space_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            plugin_id TEXT NOT NULL,
            capability_id TEXT NOT NULL,
            tool_name TEXT NOT NULL,
            risk_level TEXT NOT NULL DEFAULT 'read_only',
            is_write INTEGER NOT NULL DEFAULT 0 CHECK(is_write IN (0, 1)),
            arguments_json TEXT NOT NULL DEFAULT '{}',
            status TEXT NOT NULL CHECK(status IN (
                'running', 'completed', 'failed', 'cancelled', 'outcome_unknown'
            )),
            result_text TEXT,
            error_code TEXT,
            error_detail TEXT,
            external_receipt TEXT,
            verify_attempts INTEGER NOT NULL DEFAULT 0,
            started_at REAL NOT NULL,
            updated_at REAL NOT NULL,
            finished_at REAL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS uq_one_plugin_ops_idempotency
            ON one_plugin_operations(space_id, idempotency_key)
            WHERE idempotency_key != '';
        CREATE INDEX IF NOT EXISTS idx_one_plugin_ops_space_status
            ON one_plugin_operations(space_id, status, updated_at DESC);
        "#,
    )?;

    conn.execute(
        "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
         VALUES (?1, ?2, ?3)",
        params![
            STEP_P2_PLUGIN_GATEWAY,
            now_epoch(),
            r#"{"v":1,"tables":["one_plugin_operations"]}"#
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PluginGatewayConfig {
    pub sync_wait_threshold: Duration,
    pub max_concurrent_external_calls: usize,
}

impl Default for PluginGatewayConfig {
    fn default() -> Self {
        Self {
            sync_wait_threshold: Duration::from_millis(DEFAULT_GATEWAY_SYNC_WAIT_MS),
            max_concurrent_external_calls: DEFAULT_GATEWAY_MAX_CONCURRENCY,
        }
    }
}

/// Persisted external plugin operation record supporting async polling, cancellation, and `A06`
/// write-class reconciliation across timeouts/disconnects/restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginOperationRecord {
    pub operation_id: String,
    pub idempotency_key: String,
    pub space_id: String,
    pub agent_id: String,
    pub plugin_id: String,
    pub capability_id: String,
    pub tool_name: String,
    pub risk_level: String,
    pub is_write: bool,
    pub arguments_json: String,
    /// `"running"` | `"completed"` | `"failed"` | `"cancelled"` | `"outcome_unknown"`
    pub status: String,
    pub result_text: Option<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub external_receipt: Option<String>,
    pub verify_attempts: i64,
    pub started_at: f64,
    pub updated_at: f64,
    pub finished_at: Option<f64>,
}

/// Structured connection diagnostic returned when a plugin MCP service is offline or probed (`A04`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginConnectionDiagnostic {
    pub space_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    /// `"healthy"` | `"offline"` | `"spawn_failed"` | `"timeout"` | `"disabled"` | `"no_runtime"`
    pub status: String,
    pub reachable: bool,
    pub error_code: Option<String>,
    pub summary: String,
    pub suggestion: String,
    pub can_reconnect: bool,
    pub transport: String,
    pub endpoint_or_command: String,
    pub checked_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GatewayInvokeRequest {
    #[serde(default)]
    pub space_id: Option<String>,
    pub agent_id: String,
    pub capability_id: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub sync_wait_ms: Option<u64>,
}

/// Structured outcome from `PluginGateway::invoke`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum GatewayInvocationResponse {
    Completed {
        operation_id: String,
        capability_id: String,
        result_text: String,
        idempotent_replay: bool,
        verified_externally: bool,
    },
    Accepted {
        operation_id: String,
        capability_id: String,
        status: String,
        idempotent_replay: bool,
        message: String,
    },
    OutcomeUnknown {
        operation_id: String,
        capability_id: String,
        message: String,
        requires_verification: bool,
        diagnostic: Option<PluginConnectionDiagnostic>,
    },
    Offline {
        operation_id: String,
        capability_id: String,
        diagnostic: PluginConnectionDiagnostic,
    },
    Failed {
        operation_id: String,
        capability_id: String,
        error_code: String,
        error_detail: String,
    },
    Cancelled {
        operation_id: String,
        capability_id: String,
    },
}

/// Authorized target bundle passed from `PluginService` into `PluginGateway`.
#[derive(Debug, Clone)]
pub struct AuthorizedGatewayTarget {
    pub space_id: String,
    pub agent_id: String,
    pub record: PluginRecord,
    pub capability: PluginCapability,
    pub config_json: String,
    pub runtime: LocalMcpRuntimeSpec,
}

/// Decoupled external MCP proxy managing async slow-call acceptance, write-class `OutcomeUnknown`
/// verification, bounded external concurrency, and structured offline diagnostics (`A04` / `A06`).
#[derive(Clone)]
pub struct PluginGateway {
    db: Database,
    runtime_pool: Arc<PluginRuntimePool>,
    config: PluginGatewayConfig,
    external_semaphore: Arc<Semaphore>,
    active_tokens: Arc<StdMutex<HashMap<String, CancellationToken>>>,
}

impl PluginGateway {
    pub fn new(db: Database, runtime_pool: Arc<PluginRuntimePool>) -> Self {
        Self::with_config(db, runtime_pool, PluginGatewayConfig::default())
    }

    pub fn with_config(
        db: Database,
        runtime_pool: Arc<PluginRuntimePool>,
        config: PluginGatewayConfig,
    ) -> Self {
        let permits = config.max_concurrent_external_calls.max(1);
        Self {
            db,
            runtime_pool,
            config,
            external_semaphore: Arc::new(Semaphore::new(permits)),
            active_tokens: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Invoke an authorized external MCP capability through the decoupled gateway plane.
    /// - Fast calls complete synchronously within `sync_wait_threshold`.
    /// - Slow calls return `Accepted { operation_id }` immediately without blocking callers or
    ///   `OnePlatformMcpServer`, continuing execution in the background.
    /// - Write-class calls enforce idempotency and transition timeouts/disconnects to
    ///   `OutcomeUnknown` (never blindly retrying!).
    pub async fn invoke(
        &self,
        target: AuthorizedGatewayTarget,
        arguments: Value,
        idempotency_key: Option<&str>,
        sync_wait_override: Option<Duration>,
        external_cancel: Option<CancellationToken>,
    ) -> AppResult<GatewayInvocationResponse> {
        let is_write = is_write_risk_level(&target.capability.risk_level);
        let clean_idem = idempotency_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_default();

        // 1. Idempotency & write-class anti-duplicate check (`A06`)
        if !clean_idem.is_empty() {
            if let Some(existing) = self
                .db
                .read_snapshot(|conn| get_op_by_idempotency_in_tx(conn, &target.space_id, &clean_idem))?
            {
                match existing.status.as_str() {
                    "completed" => {
                        return Ok(GatewayInvocationResponse::Completed {
                            operation_id: existing.operation_id,
                            capability_id: existing.capability_id,
                            result_text: existing.result_text.unwrap_or_default(),
                            idempotent_replay: true,
                            verified_externally: existing.verify_attempts > 0,
                        });
                    }
                    "running" => {
                        return Ok(GatewayInvocationResponse::Accepted {
                            operation_id: existing.operation_id,
                            capability_id: existing.capability_id,
                            status: "running".to_string(),
                            idempotent_replay: true,
                            message: "Operation is already running asynchronously; poll or cancel via operation_id.".to_string(),
                        });
                    }
                    "outcome_unknown" => {
                        // A06: NEVER blindly re-dispatch a write whose prior outcome is unknown!
                        // Probe read-only verification tool first.
                        let reconciled = self
                            .reconcile_operation_with_target(&existing, &target)
                            .await?;
                        if reconciled.status == "completed" {
                            return Ok(GatewayInvocationResponse::Completed {
                                operation_id: reconciled.operation_id,
                                capability_id: reconciled.capability_id,
                                result_text: reconciled.result_text.unwrap_or_default(),
                                idempotent_replay: true,
                                verified_externally: true,
                            });
                        }
                        if reconciled.status == "outcome_unknown" {
                            let diag = self
                                .build_diagnostic_snapshot(
                                    &target.space_id,
                                    &target.record,
                                    Some(&target.runtime),
                                    reconciled.error_code.as_deref(),
                                    reconciled.error_detail.as_deref(),
                                    true,
                                );
                            return Ok(GatewayInvocationResponse::OutcomeUnknown {
                                operation_id: reconciled.operation_id,
                                capability_id: reconciled.capability_id,
                                message: "Prior write operation timed out or lost connection; automatic retry is blocked until external state is verified.".to_string(),
                                requires_verification: true,
                                diagnostic: Some(diag),
                            });
                        }
                        // If verified `not_applied` (transitioned to `failed`), clear its idempotency
                        // key suffix so a fresh controlled attempt can proceed cleanly if requested.
                        self.release_failed_idempotency_key(&reconciled.operation_id)?;
                    }
                    "failed" | "cancelled" => {
                        // Prior attempt is confirmed failed/cancelled without external write ambiguity;
                        // release unique key on the terminal record so an explicit retry can allocate a new op.
                        self.release_failed_idempotency_key(&existing.operation_id)?;
                    }
                    _ => {}
                }
            }
        }

        // 2. Insert new persisted `running` operation record BEFORE sending bytes to external MCP!
        let operation_id = uid("pop");
        let now = now_epoch();
        let forwarded_args = inject_idempotency_fields(
            &arguments,
            &target.capability.input_schema,
            &operation_id,
            &clean_idem,
        );
        let args_json = serde_json::to_string(&forwarded_args).unwrap_or_else(|_| "{}".to_string());

        self.db.write_tx(|tx| {
            tx.execute(
                "INSERT INTO one_plugin_operations (
                    operation_id, idempotency_key, space_id, agent_id, plugin_id,
                    capability_id, tool_name, risk_level, is_write, arguments_json,
                    status, started_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'running', ?11, ?11
                 )",
                params![
                    operation_id,
                    clean_idem,
                    target.space_id,
                    target.agent_id,
                    target.record.plugin_id,
                    target.capability.id,
                    target.capability.name,
                    target.capability.risk_level,
                    if is_write { 1 } else { 0 },
                    args_json,
                    now,
                ],
            )?;
            Ok(())
        })?;

        // 3. Register request-scoped CancellationToken so callers can cancel via `operation_id`
        let op_cancel = CancellationToken::new();
        {
            let mut map = self.active_tokens.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(operation_id.clone(), op_cancel.clone());
        }
        if let Some(ext_tok) = external_cancel {
            let child_tok = op_cancel.clone();
            self.runtime_pool.runtime_handle().spawn(async move {
                ext_tok.cancelled().await;
                child_tok.cancel();
            });
        }

        // 4. Dispatch actual external MCP call on the decoupled gateway background task
        let (done_tx, done_rx) = oneshot::channel::<GatewayInvocationResponse>();
        let gw = self.clone();
        let op_id_bg = operation_id.clone();
        let cap_id_bg = target.capability.id.clone();
        let target_bg = target.clone();
        let cancel_bg = op_cancel.clone();

        self.runtime_pool.runtime_handle().spawn(async move {
            let response = gw
                .execute_background_operation(op_id_bg.clone(), target_bg, forwarded_args, is_write, cancel_bg)
                .await;
            {
                let mut map = gw.active_tokens.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(&op_id_bg);
            }
            let _ = done_tx.send(response);
        });

        // 5. Wait up to `sync_wait_threshold`; if still running, return `Accepted { operation_id }`
        //    immediately so `OnePlatformMcpServer` & built-in tools NEVER stall (`N-P1-06`)!
        let sync_wait = sync_wait_override.unwrap_or(self.config.sync_wait_threshold);
        match tokio::time::timeout(sync_wait, done_rx).await {
            Ok(Ok(final_resp)) => Ok(final_resp),
            Ok(Err(_)) => {
                let rec = self.get_operation(&target.space_id, &operation_id)?;
                if let Some(r) = rec {
                    Ok(record_to_response(r, None))
                } else {
                    Ok(GatewayInvocationResponse::Failed {
                        operation_id,
                        capability_id: cap_id_bg,
                        error_code: "plugin.gateway_aborted".to_string(),
                        error_detail: "Gateway background worker terminated unexpectedly".to_string(),
                    })
                }
            }
            Err(_) => Ok(GatewayInvocationResponse::Accepted {
                operation_id,
                capability_id: cap_id_bg,
                status: "running".to_string(),
                idempotent_replay: false,
                message: "External tool exceeded synchronous wait window and was accepted asynchronously; use operation_id to poll or cancel.".to_string(),
            }),
        }
    }

    /// Blocking bridge for synchronous callers (`PluginPlatformToolGroup::call_tool`).
    pub fn invoke_blocking(
        &self,
        target: AuthorizedGatewayTarget,
        arguments: Value,
        idempotency_key: Option<&str>,
        sync_wait_override: Option<Duration>,
    ) -> AppResult<GatewayInvocationResponse> {
        let gw = self.clone();
        let idem_owned = idempotency_key.map(str::to_string);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) {
                return tokio::task::block_in_place(|| {
                    handle.block_on(gw.invoke(
                        target,
                        arguments,
                        idem_owned.as_deref(),
                        sync_wait_override,
                        None,
                    ))
                });
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let fb = self.runtime_pool.runtime_handle();
            fb.spawn(async move {
                let res = gw
                    .invoke(
                        target,
                        arguments,
                        idem_owned.as_deref(),
                        sync_wait_override,
                        None,
                    )
                    .await;
                let _ = tx.send(res);
            });
            return rx
                .recv()
                .map_err(|_| AppError::internal("PluginGateway blocking channel closed"))?;
        }
        let handle = self.runtime_pool.runtime_handle();
        handle.block_on(gw.invoke(
            target,
            arguments,
            idem_owned.as_deref(),
            sync_wait_override,
            None,
        ))
    }

    async fn execute_background_operation(
        &self,
        operation_id: String,
        target: AuthorizedGatewayTarget,
        forwarded_args: Value,
        is_write: bool,
        cancel: CancellationToken,
    ) -> GatewayInvocationResponse {
        // Acquire bounded external concurrency slot (selecting against cancel so queued ops cancel fast)
        let _permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = self.finish_op_status(&operation_id, "cancelled", None, Some("plugin.mcp_cancelled"), Some("Cancelled before dispatch"), None);
                return GatewayInvocationResponse::Cancelled {
                    operation_id,
                    capability_id: target.capability.id,
                };
            }
            p = self.external_semaphore.clone().acquire_owned() => match p {
                Ok(permit) => permit,
                Err(_) => {
                    let _ = self.finish_op_status(&operation_id, "failed", None, Some("plugin.gateway_closed"), Some("Gateway semaphore closed"), None);
                    return GatewayInvocationResponse::Failed {
                        operation_id,
                        capability_id: target.capability.id,
                        error_code: "plugin.gateway_closed".to_string(),
                        error_detail: "Gateway semaphore closed".to_string(),
                    };
                }
            }
        };

        let effective_runtime =
            apply_space_config_to_runtime(&target.space_id, &target.runtime, &target.config_json);
        let key = McpInstanceKey::build(
            &target.space_id,
            &target.record.plugin_id,
            &target.record.version,
            &target.config_json,
            &effective_runtime,
            Some(&target.agent_id),
        );

        let res = self
            .runtime_pool
            .invoke_tool(
                key,
                &effective_runtime,
                &target.capability.name,
                forwarded_args,
                Some(cancel),
            )
            .await;

        match res {
            Ok(text) => {
                let _ = self.update_space_connection_status(
                    &target.space_id,
                    &target.record.plugin_id,
                    "ready",
                );
                let _ = self.finish_op_status(
                    &operation_id,
                    "completed",
                    Some(&text),
                    None,
                    None,
                    None,
                );
                GatewayInvocationResponse::Completed {
                    operation_id,
                    capability_id: target.capability.id,
                    result_text: text,
                    idempotent_replay: false,
                    verified_externally: false,
                }
            }
            Err(err) => {
                let err_code = err.code.clone();
                let err_detail = if err.detail.is_empty() {
                    err.to_string()
                } else {
                    err.detail.clone()
                };

                let offline = is_offline_error_code(&err_code);
                if offline {
                    let _ = self.update_space_connection_status(
                        &target.space_id,
                        &target.record.plugin_id,
                        "offline",
                    );
                }

                // A06: Write-class timeout / mid-flight disconnect / post-send cancel ->
                // strictly `outcome_unknown` (ZERO blind automatic retries!).
                if is_write && is_ambiguous_write_error(&err_code) {
                    let _ = self.finish_op_status(
                        &operation_id,
                        "outcome_unknown",
                        None,
                        Some(&err_code),
                        Some(&err_detail),
                        None,
                    );
                    let diag = self.build_diagnostic_snapshot(
                        &target.space_id,
                        &target.record,
                        Some(&target.runtime),
                        Some(&err_code),
                        Some(&err_detail),
                        true,
                    );
                    return GatewayInvocationResponse::OutcomeUnknown {
                        operation_id,
                        capability_id: target.capability.id,
                        message: "Write operation outcome is unknown after timeout or disconnect; verify external state before retrying.".to_string(),
                        requires_verification: true,
                        diagnostic: Some(diag),
                    };
                }

                if err_code == "plugin.mcp_cancelled" {
                    let _ = self.finish_op_status(
                        &operation_id,
                        "cancelled",
                        None,
                        Some(&err_code),
                        Some(&err_detail),
                        None,
                    );
                    return GatewayInvocationResponse::Cancelled {
                        operation_id,
                        capability_id: target.capability.id,
                    };
                }

                let _ = self.finish_op_status(
                    &operation_id,
                    "failed",
                    None,
                    Some(&err_code),
                    Some(&err_detail),
                    None,
                );

                if offline {
                    let diag = self.build_diagnostic_snapshot(
                        &target.space_id,
                        &target.record,
                        Some(&target.runtime),
                        Some(&err_code),
                        Some(&err_detail),
                        true,
                    );
                    return GatewayInvocationResponse::Offline {
                        operation_id,
                        capability_id: target.capability.id,
                        diagnostic: diag,
                    };
                }

                GatewayInvocationResponse::Failed {
                    operation_id,
                    capability_id: target.capability.id,
                    error_code: err_code,
                    error_detail: err_detail,
                }
            }
        }
    }

    pub fn get_operation(
        &self,
        space_id: &str,
        operation_id: &str,
    ) -> AppResult<Option<PluginOperationRecord>> {
        self.db.read_snapshot(|conn| {
            let rec = get_op_in_tx(conn, operation_id)?;
            Ok(rec.filter(|r| r.space_id == space_id))
        })
    }

    pub fn list_operations(
        &self,
        space_id: &str,
        status: Option<&str>,
    ) -> AppResult<Vec<PluginOperationRecord>> {
        let clean_status = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.db
            .read_snapshot(|conn| list_ops_in_tx(conn, space_id, clean_status.as_deref()))
    }

    /// Explicitly cancel an in-flight async plugin operation (`N-P1-06` / `A21`).
    /// Sends MCP `notifications/cancelled` ONLY for that request without killing shared processes.
    pub fn cancel_operation(
        &self,
        space_id: &str,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        let existing = self
            .get_operation(space_id, operation_id)?
            .ok_or_else(|| AppError::not_found("plugin.operation_not_found"))?;

        if matches!(
            existing.status.as_str(),
            "completed" | "failed" | "cancelled"
        ) {
            return Ok(existing);
        }

        if let Some(tok) = self
            .active_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(operation_id)
            .cloned()
        {
            tok.cancel();
        }

        // Write-class ops that were already running transition to `outcome_unknown` on cancel
        // so callers verify whether the external write landed before retrying; read-only ops become `cancelled`.
        let next_status = if existing.is_write {
            "outcome_unknown"
        } else {
            "cancelled"
        };
        self.finish_op_status(
            operation_id,
            next_status,
            None,
            Some("plugin.mcp_cancelled"),
            Some("Operation cancelled by caller"),
            None,
        )?;

        self.get_operation(space_id, operation_id)?
            .ok_or_else(|| AppError::internal("Cancelled operation disappeared"))
    }

    /// Immediately cancel all running gateway operations matching `(space_id_opt, agent_id_opt, plugin_id)`
    /// upon dynamic revocation, space disable, config rotation, or plugin uninstall (`A05` / `A273`).
    /// Read-only ops transition to `cancelled`; write-class ops transition to `outcome_unknown`
    /// so external state verification is never bypassed (`A06`).
    pub fn cancel_matching_operations(
        &self,
        space_id: Option<&str>,
        agent_id: Option<&str>,
        plugin_id: &str,
        reason: &str,
    ) -> AppResult<usize> {
        let running: Vec<(String, bool)> = self.db.read_snapshot(|conn| {
            let mut stmt = conn.prepare(
                "SELECT operation_id, is_write
                 FROM one_plugin_operations
                 WHERE status = 'running'
                   AND plugin_id = ?1
                   AND (?2 IS NULL OR space_id = ?2)
                   AND (?3 IS NULL OR agent_id = ?3)",
            )?;
            let rows = stmt.query_map(params![plugin_id, space_id, agent_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })?;

        if running.is_empty() {
            return Ok(0);
        }

        {
            let map = self.active_tokens.lock().unwrap_or_else(|e| e.into_inner());
            for (op_id, _) in &running {
                if let Some(tok) = map.get(op_id) {
                    tok.cancel();
                }
            }
        }

        for (op_id, is_write) in &running {
            let next_status = if *is_write {
                "outcome_unknown"
            } else {
                "cancelled"
            };
            let _ = self.finish_op_status_guarded(
                op_id,
                next_status,
                None,
                Some("plugin.revoked"),
                Some(reason),
                None,
                true,
            );
        }
        Ok(running.len())
    }

    /// Reconcile an operation by globally unique `operation_id` when caller does not carry `space_id`
    /// (e.g. `ToolNodeExecutor::reconcile` receiving an engine `Probe`).
    pub async fn reconcile_operation_by_id(
        &self,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        let existing = self
            .db
            .read_snapshot(|conn| get_op_in_tx(conn, operation_id))?
            .ok_or_else(|| AppError::not_found("plugin.operation_not_found"))?;
        self.reconcile_operation(&existing.space_id, &existing.operation_id)
            .await
    }

    /// Reconcile an `outcome_unknown` (or stale `running`) write operation by probing the plugin's
    /// read-only `verify_tool` before allowing any retry (`A06` / `D83`).
    pub async fn reconcile_operation(
        &self,
        space_id: &str,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        let existing = self
            .get_operation(space_id, operation_id)?
            .ok_or_else(|| AppError::not_found("plugin.operation_not_found"))?;
        if matches!(existing.status.as_str(), "completed" | "cancelled") {
            return Ok(existing);
        }

        let target_opt = self.db.read_snapshot(|conn| {
            let Some(rec) = store::get_plugin_in_tx(conn, &existing.plugin_id)? else {
                return Ok(None);
            };
            let sp = store::get_space_plugin_in_tx(conn, space_id, &existing.plugin_id)?;
            let Some(cap) = rec
                .manifest
                .capabilities
                .iter()
                .find(|c| c.id == existing.capability_id)
                .cloned()
            else {
                return Ok(None);
            };
            let Some(runtime) = rec.manifest.contributes.mcp_runtime.clone() else {
                return Ok(None);
            };
            Ok(Some(AuthorizedGatewayTarget {
                space_id: space_id.to_string(),
                agent_id: existing.agent_id.clone(),
                record: rec,
                capability: cap,
                config_json: sp
                    .map(|r| r.config_json)
                    .unwrap_or_else(|| "{}".to_string()),
                runtime,
            }))
        })?;

        let Some(target) = target_opt else {
            return Ok(existing);
        };
        self.reconcile_operation_with_target(&existing, &target).await
    }

    async fn reconcile_operation_with_target(
        &self,
        existing: &PluginOperationRecord,
        target: &AuthorizedGatewayTarget,
    ) -> AppResult<PluginOperationRecord> {
        let Some(verify_tool) = target
            .capability
            .verify_tool
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            self.bump_verify_attempts(&existing.operation_id)?;
            return self
                .get_operation(&existing.space_id, &existing.operation_id)?
                .ok_or_else(|| AppError::internal("Operation disappeared"));
        };

        let effective_runtime =
            apply_space_config_to_runtime(&target.space_id, &target.runtime, &target.config_json);
        let key = McpInstanceKey::build(
            &target.space_id,
            &target.record.plugin_id,
            &target.record.version,
            &target.config_json,
            &effective_runtime,
            Some(&target.agent_id),
        );
        let probe_args = json!({
            "operation_id": existing.operation_id,
            "idempotency_key": existing.idempotency_key,
            "capability_id": existing.capability_id,
        });

        let probe_res = self
            .runtime_pool
            .invoke_tool(key, &effective_runtime, verify_tool, probe_args, None)
            .await;

        self.bump_verify_attempts(&existing.operation_id)?;

        match probe_res {
            Ok(raw_text) => {
                let _ = self.update_space_connection_status(
                    &target.space_id,
                    &target.record.plugin_id,
                    "ready",
                );
                let parsed = parse_external_verify_outcome(&raw_text);
                match parsed {
                    ExternalVerifyOutcome::Applied { receipt, result } => {
                        self.finish_op_status_guarded(
                            &existing.operation_id,
                            "completed",
                            Some(&result),
                            None,
                            None,
                            receipt.as_deref(),
                            false,
                        )?;
                    }
                    ExternalVerifyOutcome::NotApplied => {
                        self.finish_op_status_guarded(
                            &existing.operation_id,
                            "failed",
                            None,
                            Some("plugin.verified_not_applied"),
                            Some("External verification confirmed the write was not applied"),
                            None,
                            false,
                        )?;
                    }
                    ExternalVerifyOutcome::StillUnknown => {}
                }
            }
            Err(err) => {
                if is_offline_error_code(&err.code) {
                    let _ = self.update_space_connection_status(
                        &target.space_id,
                        &target.record.plugin_id,
                        "offline",
                    );
                }
            }
        }

        self.get_operation(&existing.space_id, &existing.operation_id)?
            .ok_or_else(|| AppError::internal("Operation disappeared after reconcile"))
    }

    /// Run a live structured connection diagnostic for `(space_id, plugin_id)` (`A04`).
    pub async fn diagnose_plugin(
        &self,
        space_id: &str,
        plugin_id: &str,
    ) -> AppResult<PluginConnectionDiagnostic> {
        let (rec, sp) = self.db.read_snapshot(|conn| {
            let rec = store::get_plugin_in_tx(conn, plugin_id)?
                .ok_or_else(|| AppError::not_found(format!("Plugin `{plugin_id}` not found")))?;
            let sp = store::get_space_plugin_in_tx(conn, space_id, plugin_id)?;
            Ok((rec, sp))
        })?;

        let enabled = sp.as_ref().is_some_and(|r| r.enabled);
        let cfg_json = sp
            .as_ref()
            .map(|r| r.config_json.as_str())
            .unwrap_or("{}");
        let Some(ref rt) = rec.manifest.contributes.mcp_runtime else {
            return Ok(self.build_diagnostic_snapshot(
                space_id, &rec, None, None, None, enabled,
            ));
        };
        if !enabled {
            return Ok(self.build_diagnostic_snapshot(
                space_id,
                &rec,
                Some(rt),
                Some("plugin.disabled_in_space"),
                Some("Plugin is disabled in this space"),
                false,
            ));
        }

        let effective_rt = apply_space_config_to_runtime(space_id, rt, cfg_json);
        let key = McpInstanceKey::build(
            space_id,
            &rec.plugin_id,
            &rec.version,
            cfg_json,
            &effective_rt,
            None,
        );
        match self.runtime_pool.probe_connection(&key, &effective_rt).await {
            Ok(()) => {
                let _ = self.update_space_connection_status(space_id, plugin_id, "ready");
                Ok(self.build_diagnostic_snapshot(space_id, &rec, Some(rt), None, None, true))
            }
            Err(err) => {
                let _ = self.update_space_connection_status(space_id, plugin_id, "offline");
                let detail = if err.detail.is_empty() {
                    err.to_string()
                } else {
                    err.detail.clone()
                };
                Ok(self.build_diagnostic_snapshot(
                    space_id,
                    &rec,
                    Some(rt),
                    Some(&err.code),
                    Some(&detail),
                    true,
                ))
            }
        }
    }

    /// One-click reconnect for an offline/degraded MCP plugin (`A04`):
    /// stops stale pooled handles/supervisors, probes fresh connectivity, restores persistent
    /// listeners if configured, and updates `one_space_plugins.connection_status`.
    pub async fn reconnect_plugin(
        &self,
        space_id: &str,
        plugin_id: &str,
    ) -> AppResult<PluginConnectionDiagnostic> {
        let _ = self
            .runtime_pool
            .stop_plugin_instances(Some(space_id), plugin_id)
            .await;

        let diag = self.diagnose_plugin(space_id, plugin_id).await?;
        if diag.reachable {
            let persistent_info = self.db.read_snapshot(|conn| {
                let Some(rec) = store::get_plugin_in_tx(conn, plugin_id)? else {
                    return Ok(None);
                };
                let sp = store::get_space_plugin_in_tx(conn, space_id, plugin_id)?;
                let cfg = sp
                    .as_ref()
                    .map(|r| r.config_json.as_str())
                    .unwrap_or("{}");
                Ok(rec
                    .manifest
                    .contributes
                    .mcp_runtime
                    .as_ref()
                    .filter(|rt| rt.lifecycle == McpLifecyclePolicy::Persistent)
                    .map(|rt| {
                        let effective_rt = apply_space_config_to_runtime(space_id, rt, cfg);
                        (
                            McpInstanceKey::build(
                                space_id,
                                &rec.plugin_id,
                                &rec.version,
                                cfg,
                                &effective_rt,
                                None,
                            ),
                            effective_rt,
                        )
                    }))
            })?;
            if let Some((key, spec)) = persistent_info {
                self.runtime_pool
                    .ensure_persistent_listener(key, spec, None);
            }
        }
        Ok(diag)
    }

    fn build_diagnostic_snapshot(
        &self,
        space_id: &str,
        rec: &PluginRecord,
        runtime: Option<&LocalMcpRuntimeSpec>,
        error_code: Option<&str>,
        error_detail: Option<&str>,
        enabled: bool,
    ) -> PluginConnectionDiagnostic {
        let now = now_epoch();
        let Some(rt) = runtime else {
            return PluginConnectionDiagnostic {
                space_id: space_id.to_string(),
                plugin_id: rec.plugin_id.clone(),
                plugin_name: rec.name.clone(),
                status: "no_runtime".to_string(),
                reachable: true,
                error_code: None,
                summary: "纯 Skill / 声明式插件，无需外部 MCP 进程连接。".to_string(),
                suggestion: String::new(),
                can_reconnect: false,
                transport: "none".to_string(),
                endpoint_or_command: String::new(),
                checked_at: now,
            };
        };

        let endpoint_or_command = if rt.transport.eq_ignore_ascii_case("tcp") {
            rt.external_endpoint.clone().unwrap_or_default()
        } else if rt.args.is_empty() {
            rt.command.clone()
        } else {
            format!("{} {}", rt.command, rt.args.join(" "))
        };

        if !enabled {
            return PluginConnectionDiagnostic {
                space_id: space_id.to_string(),
                plugin_id: rec.plugin_id.clone(),
                plugin_name: rec.name.clone(),
                status: "disabled".to_string(),
                reachable: false,
                error_code: Some("plugin.disabled_in_space".to_string()),
                summary: "插件在当前空间未启用。".to_string(),
                suggestion: "请先在应用中心开启该插件，再进行连接检测。".to_string(),
                can_reconnect: false,
                transport: rt.transport.clone(),
                endpoint_or_command,
                checked_at: now,
            };
        }

        let Some(code) = error_code else {
            return PluginConnectionDiagnostic {
                space_id: space_id.to_string(),
                plugin_id: rec.plugin_id.clone(),
                plugin_name: rec.name.clone(),
                status: "healthy".to_string(),
                reachable: true,
                error_code: None,
                summary: "MCP 服务握手正常，可随时调用。".to_string(),
                suggestion: String::new(),
                can_reconnect: true,
                transport: rt.transport.clone(),
                endpoint_or_command,
                checked_at: now,
            };
        };

        let (status, summary, suggestion) = match code {
            "plugin.mcp_spawn_failed" => (
                "spawn_failed",
                format!(
                    "本地 MCP 命令启动失败：{}",
                    error_detail.unwrap_or("可执行文件不存在或无权限")
                ),
                "请检查本地程序路径与运行环境，修复后点击「重新连接」。",
            ),
            "plugin.mcp_connect_failed"
            | "plugin.mcp_connect_timeout"
            | "plugin.mcp_eof"
            | "plugin.mcp_disconnected" => (
                "offline",
                format!(
                    "外部 MCP 服务当前离线或连接中断：{}",
                    error_detail.unwrap_or("目标服务未响应")
                ),
                "请确认外部服务/桌面应用已启动且监听端口正常，然后点击「重新连接」。",
            ),
            "plugin.mcp_timeout" => (
                "timeout",
                format!(
                    "MCP 服务握手或响应超时：{}",
                    error_detail.unwrap_or("请求超过等待时限")
                ),
                "请检查服务负载后重试，写类操作请先核实外部结果再决定是否重发。",
            ),
            _ => (
                "offline",
                format!("插件连接异常（{code}）：{}", error_detail.unwrap_or("")),
                "可点击「重新连接」重新握手检测。",
            ),
        };

        PluginConnectionDiagnostic {
            space_id: space_id.to_string(),
            plugin_id: rec.plugin_id.clone(),
            plugin_name: rec.name.clone(),
            status: status.to_string(),
            reachable: false,
            error_code: Some(code.to_string()),
            summary,
            suggestion: suggestion.to_string(),
            can_reconnect: true,
            transport: rt.transport.clone(),
            endpoint_or_command,
            checked_at: now,
        }
    }

    fn finish_op_status(
        &self,
        operation_id: &str,
        status: &str,
        result_text: Option<&str>,
        error_code: Option<&str>,
        error_detail: Option<&str>,
        external_receipt: Option<&str>,
    ) -> AppResult<()> {
        self.finish_op_status_guarded(
            operation_id,
            status,
            result_text,
            error_code,
            error_detail,
            external_receipt,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_op_status_guarded(
        &self,
        operation_id: &str,
        status: &str,
        result_text: Option<&str>,
        error_code: Option<&str>,
        error_detail: Option<&str>,
        external_receipt: Option<&str>,
        only_if_running: bool,
    ) -> AppResult<()> {
        let now = now_epoch();
        let finished = if matches!(status, "completed" | "failed" | "cancelled") {
            Some(now)
        } else {
            None
        };
        let sql = if only_if_running {
            "UPDATE one_plugin_operations
             SET status = ?1,
                 result_text = COALESCE(?2, result_text),
                 error_code = ?3,
                 error_detail = ?4,
                 external_receipt = COALESCE(?5, external_receipt),
                 updated_at = ?6,
                 finished_at = COALESCE(?7, finished_at)
             WHERE operation_id = ?8 AND status = 'running'"
        } else {
            "UPDATE one_plugin_operations
             SET status = ?1,
                 result_text = COALESCE(?2, result_text),
                 error_code = ?3,
                 error_detail = ?4,
                 external_receipt = COALESCE(?5, external_receipt),
                 updated_at = ?6,
                 finished_at = COALESCE(?7, finished_at)
             WHERE operation_id = ?8"
        };
        self.db.write_tx(|tx| {
            tx.execute(
                sql,
                params![
                    status,
                    result_text,
                    error_code,
                    error_detail,
                    external_receipt,
                    now,
                    finished,
                    operation_id
                ],
            )?;
            Ok(())
        })
    }

    fn bump_verify_attempts(&self, operation_id: &str) -> AppResult<()> {
        let now = now_epoch();
        self.db.write_tx(|tx| {
            tx.execute(
                "UPDATE one_plugin_operations
                 SET verify_attempts = verify_attempts + 1, updated_at = ?1
                 WHERE operation_id = ?2",
                params![now, operation_id],
            )?;
            Ok(())
        })
    }

    fn release_failed_idempotency_key(&self, operation_id: &str) -> AppResult<()> {
        self.db.write_tx(|tx| {
            tx.execute(
                "UPDATE one_plugin_operations
                 SET idempotency_key = ''
                 WHERE operation_id = ?1 AND status IN ('failed', 'cancelled')",
                params![operation_id],
            )?;
            Ok(())
        })
    }

    fn update_space_connection_status(
        &self,
        space_id: &str,
        plugin_id: &str,
        connection_status: &str,
    ) -> AppResult<()> {
        let now = now_epoch();
        self.db.write_tx(|tx| {
            tx.execute(
                "UPDATE one_space_plugins
                 SET connection_status = ?1, updated_at = ?2
                 WHERE space_id = ?3 AND plugin_id = ?4",
                params![connection_status, now, space_id, plugin_id],
            )?;
            Ok(())
        })
    }
}

pub fn is_write_risk_level(risk_level: &str) -> bool {
    !matches!(
        risk_level.trim().to_ascii_lowercase().as_str(),
        "" | "read_only" | "read" | "readonly"
    )
}

fn is_offline_error_code(code: &str) -> bool {
    matches!(
        code,
        "plugin.mcp_spawn_failed"
            | "plugin.mcp_connect_failed"
            | "plugin.mcp_connect_timeout"
            | "plugin.mcp_eof"
            | "plugin.mcp_disconnected"
            | "plugin.mcp_io_error"
    )
}

fn is_ambiguous_write_error(code: &str) -> bool {
    // Notice: pre-dispatch spawn/connect failures prove NO write bytes reached the remote server!
    // Timeout / EOF / mid-flight disconnect / post-send cancel leave external state ambiguous.
    matches!(
        code,
        "plugin.mcp_timeout"
            | "plugin.mcp_eof"
            | "plugin.mcp_disconnected"
            | "plugin.mcp_io_error"
            | "plugin.mcp_cancelled"
    )
}

fn inject_idempotency_fields(
    arguments: &Value,
    input_schema: &Value,
    operation_id: &str,
    idempotency_key: &str,
) -> Value {
    let mut obj = match arguments.as_object() {
        Some(m) => m.clone(),
        None => Map::new(),
    };
    let props = input_schema.get("properties").and_then(|v| v.as_object());
    let declares = |k: &str| props.is_some_and(|p| p.contains_key(k));

    if declares("operation_id") && !obj.contains_key("operation_id") {
        obj.insert("operation_id".to_string(), Value::String(operation_id.to_string()));
    }
    if !idempotency_key.is_empty()
        && declares("idempotency_key")
        && !obj.contains_key("idempotency_key")
    {
        obj.insert(
            "idempotency_key".to_string(),
            Value::String(idempotency_key.to_string()),
        );
    }
    Value::Object(obj)
}

enum ExternalVerifyOutcome {
    Applied {
        receipt: Option<String>,
        result: String,
    },
    NotApplied,
    StillUnknown,
}

fn parse_external_verify_outcome(raw_text: &str) -> ExternalVerifyOutcome {
    let trimmed = raw_text.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        let status = val
            .get("status")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let applied_flag = val.get("applied").and_then(|v| v.as_bool());
        if applied_flag == Some(true)
            || matches!(
                status.as_str(),
                "applied" | "completed" | "exists" | "succeeded" | "ok"
            )
        {
            let receipt = val
                .get("receipt")
                .or_else(|| val.get("external_receipt"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let result = val
                .get("result")
                .or_else(|| val.get("result_text"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| trimmed.to_string());
            return ExternalVerifyOutcome::Applied { receipt, result };
        }
        if applied_flag == Some(false)
            || matches!(status.as_str(), "not_found" | "not_applied" | "absent")
        {
            return ExternalVerifyOutcome::NotApplied;
        }
        return ExternalVerifyOutcome::StillUnknown;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "applied" || lower == "completed" {
        ExternalVerifyOutcome::Applied {
            receipt: None,
            result: trimmed.to_string(),
        }
    } else if lower == "not_found" || lower == "not_applied" {
        ExternalVerifyOutcome::NotApplied
    } else {
        ExternalVerifyOutcome::StillUnknown
    }
}

fn record_to_response(
    r: PluginOperationRecord,
    diag: Option<PluginConnectionDiagnostic>,
) -> GatewayInvocationResponse {
    match r.status.as_str() {
        "completed" => GatewayInvocationResponse::Completed {
            operation_id: r.operation_id,
            capability_id: r.capability_id,
            result_text: r.result_text.unwrap_or_default(),
            idempotent_replay: false,
            verified_externally: r.verify_attempts > 0,
        },
        "running" => GatewayInvocationResponse::Accepted {
            operation_id: r.operation_id,
            capability_id: r.capability_id,
            status: r.status,
            idempotent_replay: false,
            message: "Operation is running asynchronously".to_string(),
        },
        "outcome_unknown" => GatewayInvocationResponse::OutcomeUnknown {
            operation_id: r.operation_id,
            capability_id: r.capability_id,
            message: r
                .error_detail
                .unwrap_or_else(|| "Outcome unknown; verify before retry".to_string()),
            requires_verification: true,
            diagnostic: diag,
        },
        "cancelled" => GatewayInvocationResponse::Cancelled {
            operation_id: r.operation_id,
            capability_id: r.capability_id,
        },
        _ => GatewayInvocationResponse::Failed {
            operation_id: r.operation_id,
            capability_id: r.capability_id,
            error_code: r
                .error_code
                .unwrap_or_else(|| "plugin.mcp_error".to_string()),
            error_detail: r.error_detail.unwrap_or_default(),
        },
    }
}

fn get_op_in_tx(tx: &Connection, operation_id: &str) -> AppResult<Option<PluginOperationRecord>> {
    tx.query_row(
        "SELECT operation_id, idempotency_key, space_id, agent_id, plugin_id,
                capability_id, tool_name, risk_level, is_write, arguments_json,
                status, result_text, error_code, error_detail, external_receipt,
                verify_attempts, started_at, updated_at, finished_at
         FROM one_plugin_operations
         WHERE operation_id = ?1",
        params![operation_id],
        decode_op_row,
    )
    .optional()
    .map_err(Into::into)
}

fn get_op_by_idempotency_in_tx(
    tx: &Connection,
    space_id: &str,
    idempotency_key: &str,
) -> AppResult<Option<PluginOperationRecord>> {
    tx.query_row(
        "SELECT operation_id, idempotency_key, space_id, agent_id, plugin_id,
                capability_id, tool_name, risk_level, is_write, arguments_json,
                status, result_text, error_code, error_detail, external_receipt,
                verify_attempts, started_at, updated_at, finished_at
         FROM one_plugin_operations
         WHERE space_id = ?1 AND idempotency_key = ?2",
        params![space_id, idempotency_key],
        decode_op_row,
    )
    .optional()
    .map_err(Into::into)
}

fn list_ops_in_tx(
    tx: &Connection,
    space_id: &str,
    status: Option<&str>,
) -> AppResult<Vec<PluginOperationRecord>> {
    let mut out = Vec::new();
    if let Some(st) = status {
        let mut stmt = tx.prepare(
            "SELECT operation_id, idempotency_key, space_id, agent_id, plugin_id,
                    capability_id, tool_name, risk_level, is_write, arguments_json,
                    status, result_text, error_code, error_detail, external_receipt,
                    verify_attempts, started_at, updated_at, finished_at
             FROM one_plugin_operations
             WHERE space_id = ?1 AND status = ?2
             ORDER BY updated_at DESC
             LIMIT 100",
        )?;
        let rows = stmt.query_map(params![space_id, st], decode_op_row)?;
        for r in rows {
            out.push(r?);
        }
    } else {
        let mut stmt = tx.prepare(
            "SELECT operation_id, idempotency_key, space_id, agent_id, plugin_id,
                    capability_id, tool_name, risk_level, is_write, arguments_json,
                    status, result_text, error_code, error_detail, external_receipt,
                    verify_attempts, started_at, updated_at, finished_at
             FROM one_plugin_operations
             WHERE space_id = ?1
             ORDER BY updated_at DESC
             LIMIT 100",
        )?;
        let rows = stmt.query_map(params![space_id], decode_op_row)?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

fn decode_op_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PluginOperationRecord> {
    Ok(PluginOperationRecord {
        operation_id: row.get(0)?,
        idempotency_key: row.get(1)?,
        space_id: row.get(2)?,
        agent_id: row.get(3)?,
        plugin_id: row.get(4)?,
        capability_id: row.get(5)?,
        tool_name: row.get(6)?,
        risk_level: row.get(7)?,
        is_write: row.get::<_, i64>(8)? != 0,
        arguments_json: row.get(9)?,
        status: row.get(10)?,
        result_text: row.get(11)?,
        error_code: row.get(12)?,
        error_detail: row.get(13)?,
        external_receipt: row.get(14)?,
        verify_attempts: row.get(15)?,
        started_at: row.get(16)?,
        updated_at: row.get(17)?,
        finished_at: row.get(18)?,
    })
}

/// Helper to build a direct Skill result without touching external MCP queues.
pub fn skill_capability_kind(kind: PluginCapabilityKind) -> bool {
    kind == PluginCapabilityKind::Skill
}
