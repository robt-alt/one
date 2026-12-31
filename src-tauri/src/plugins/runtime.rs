//! Managed External MCP Process Pool & Lifecycle Runtime (`D09` / `A20` / `A21` / `A22`).
//!
//! Replaces single-shot spawn-and-kill execution with a multiplexed, lifecycle-governed runtime:
//! - **Dormant-by-Default + Idle Reap (`A20`)**: `IdleTimeout` and `OnDemand` plugins keep zero
//!   processes running during Core boot and catalog browsing. First actual invocation performs the
//!   JSON-RPC `initialize` / `notifications/initialized` handshake; subsequent calls within the idle
//!   window reuse the warm instance; after `idle_timeout` with zero active requests the instance
//!   is cleanly reaped and transparently re-awakened on the next call.
//! - **Shared Multiplexed Concurrency & Request-Scoped Cancel (`A21`)**: concurrent Agents invoking
//!   the same `Shared` `(space_id, plugin_id, version, config_fp)` instance share ONE process via
//!   single-flight initialization and multiplexed JSON-RPC request IDs. Cancelling one caller's
//!   request sends ONLY `notifications/cancelled` for that `requestId` without killing the shared
//!   process or interrupting sibling long-running tasks. Idle countdown begins ONLY after the last
//!   in-flight request finishes (`active_requests == 0`).
//! - **Persistent Listeners & Strict Ownership Boundaries (`A22`)**: `Persistent` plugins stay
//!   connected during idle periods (including after the Desktop UI disconnects from Core), receive
//!   server-pushed JSON-RPC notifications continuously, reconnect automatically with exponential
//!   backoff on disconnects, and stop immediately when disabled. Reaping or Core shutdown ONLY
//!   terminates `ManagedByOne` child processes — `ExternalAttached` user-launched apps/bridges
//!   only have their client stream closed and remain completely untouched.

use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as AsyncMutex};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::plugins::manifest::{
    LocalMcpRuntimeSpec, McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

/// Default idle TTL for `McpLifecyclePolicy::IdleTimeout` instances (5 minutes).
pub const DEFAULT_MCP_IDLE_TIMEOUT_SECS: u64 = 300;
const DEFAULT_MCP_CALL_TIMEOUT_SECS: u64 = 30;
const DEFAULT_HANDSHAKE_TIMEOUT_SECS: u64 = 15;
const DEFAULT_REAPER_POLL_MS: u64 = 1_000;
const DEFAULT_PERSISTENT_BASE_BACKOFF_MS: u64 = 500;
const DEFAULT_PERSISTENT_MAX_BACKOFF_MS: u64 = 30_000;
const MAX_RETAINED_NOTIFICATIONS: usize = 256;

/// Pool tuning parameters (customizable for deterministic millisecond-scale lifecycle tests).
#[derive(Debug, Clone)]
pub struct PluginRuntimePoolConfig {
    pub default_idle_timeout: Duration,
    pub reaper_poll_interval: Duration,
    pub persistent_base_backoff: Duration,
    pub persistent_max_backoff: Duration,
}

impl Default for PluginRuntimePoolConfig {
    fn default() -> Self {
        Self {
            default_idle_timeout: Duration::from_secs(DEFAULT_MCP_IDLE_TIMEOUT_SECS),
            reaper_poll_interval: Duration::from_millis(DEFAULT_REAPER_POLL_MS),
            persistent_base_backoff: Duration::from_millis(DEFAULT_PERSISTENT_BASE_BACKOFF_MS),
            persistent_max_backoff: Duration::from_millis(DEFAULT_PERSISTENT_MAX_BACKOFF_MS),
        }
    }
}

/// Unique instance identity honoring `D09` space, version, credential/config, and sharing isolation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct McpInstanceKey {
    pub space_id: String,
    pub plugin_id: String,
    pub plugin_version: String,
    pub config_fingerprint: String,
    pub isolation_scope: String,
}

impl McpInstanceKey {
    pub fn build(
        space_id: &str,
        plugin_id: &str,
        plugin_version: &str,
        config_json: &str,
        spec: &LocalMcpRuntimeSpec,
        caller_scope: Option<&str>,
    ) -> Self {
        let isolation_scope = match spec.concurrency_mode {
            McpConcurrencyMode::Shared => "shared".to_string(),
            McpConcurrencyMode::Exclusive => caller_scope
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("exclusive")
                .to_string(),
        };
        let config_fingerprint = compute_runtime_fingerprint(config_json, spec);
        Self {
            space_id: space_id.to_string(),
            plugin_id: plugin_id.to_string(),
            plugin_version: plugin_version.to_string(),
            config_fingerprint,
            isolation_scope,
        }
    }
}

/// Server-pushed JSON-RPC notification captured from a live (especially `Persistent`) MCP stream (`A22`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMcpNotification {
    pub space_id: String,
    pub plugin_id: String,
    pub method: String,
    pub params: Value,
    pub received_at: f64,
}

/// Observable runtime snapshot for a plugin MCP instance (`A20` / `A21` / `A22`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRuntimeStatus {
    pub space_id: String,
    pub plugin_id: String,
    pub plugin_version: String,
    pub isolation_scope: String,
    pub lifecycle: McpLifecyclePolicy,
    pub concurrency_mode: McpConcurrencyMode,
    pub ownership: McpProcessOwnership,
    /// `"running"` | `"reconnecting"` | `"stopped"`
    pub state: String,
    pub pid: Option<u32>,
    pub active_requests: usize,
    pub spawn_count: u64,
    pub reconnect_count: u64,
    pub idle_elapsed_ms: Option<u64>,
    pub idle_timeout_ms: u64,
    pub received_notifications: u64,
    pub last_error: Option<String>,
}

struct ManagedChildHandle {
    child: AsyncMutex<Child>,
}

impl ManagedChildHandle {
    async fn terminate_gracefully(&self) {
        let mut guard = self.child.lock().await;
        // Wait briefly for stdin-EOF graceful exit before escalating to SIGKILL.
        let exited = tokio::time::timeout(Duration::from_millis(250), guard.wait()).await;
        if exited.is_err() {
            let _ = guard.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), guard.wait()).await;
        }
    }
}

/// One live multiplexed JSON-RPC 2.0 transport connection (either `ManagedByOne` stdio child
/// or `ExternalAttached` TCP stream).
struct LiveMcpConnection {
    ownership: McpProcessOwnership,
    pid: Option<u32>,
    tx: mpsc::UnboundedSender<Value>,
    pending: Arc<StdMutex<HashMap<i64, oneshot::Sender<AppResult<Value>>>>>,
    next_id: AtomicI64,
    dead: Arc<AtomicBool>,
    closed_notify: Arc<tokio::sync::Notify>,
    child: Option<Arc<ManagedChildHandle>>,
    writer_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    reader_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl LiveMcpConnection {
    async fn send_request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> AppResult<Value> {
        if self.is_dead() {
            return Err(AppError::with_detail(
                "plugin.mcp_disconnected",
                "MCP connection is no longer alive",
            ));
        }

        let req_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(req_id, resp_tx);
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        if self.tx.send(payload).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(AppError::with_detail(
                "plugin.mcp_io_error",
                "Failed to enqueue JSON-RPC request onto MCP transport",
            ));
        }

        let wait_fut = async {
            match cancel {
                Some(tok) => {
                    tokio::select! {
                        biased;
                        _ = tok.cancelled() => Err(AppError::with_detail(
                            "plugin.mcp_cancelled",
                            format!("MCP request {req_id} cancelled by caller"),
                        )),
                        res = resp_rx => match res {
                            Ok(inner) => inner,
                            Err(_) => Err(AppError::with_detail(
                                "plugin.mcp_eof",
                                "MCP transport closed before sending a reply",
                            )),
                        },
                    }
                }
                None => match resp_rx.await {
                    Ok(inner) => inner,
                    Err(_) => Err(AppError::with_detail(
                        "plugin.mcp_eof",
                        "MCP transport closed before sending a reply",
                    )),
                },
            }
        };

        let result = match tokio::time::timeout(timeout, wait_fut).await {
            Ok(inner) => inner,
            Err(_) => Err(AppError::with_detail(
                "plugin.mcp_timeout",
                format!("Timed out waiting for MCP `{method}` reply"),
            )),
        };

        if let Err(ref err) = result {
            // Remove dangling waiter and emit standard MCP cancellation notification so ONLY this
            // request stops — sibling concurrent tasks on the same process continue unaffected (`A21`)!
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            if matches!(
                err.code.as_str(),
                "plugin.mcp_cancelled" | "plugin.mcp_timeout"
            ) && !self.is_dead()
            {
                let _ = self.tx.send(json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": {
                        "requestId": req_id,
                        "reason": err.code,
                    }
                }));
            }
        }

        result
    }

    fn send_notification(&self, method: &str, params: Option<Value>) -> AppResult<()> {
        if self.is_dead() {
            return Err(AppError::with_detail(
                "plugin.mcp_disconnected",
                "MCP connection is disconnected",
            ));
        }
        let mut msg = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            if let Some(obj) = msg.as_object_mut() {
                obj.insert("params".to_string(), p);
            }
        }
        self.tx.send(msg).map_err(|_| {
            AppError::with_detail(
                "plugin.mcp_io_error",
                "Failed to send MCP JSON-RPC notification",
            )
        })
    }

    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    async fn close(&self) {
        self.dead.store(true, Ordering::SeqCst);
        self.closed_notify.notify_waiters();

        // Fail any remaining pending callers immediately.
        let drained: Vec<oneshot::Sender<AppResult<Value>>> = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.send(Err(AppError::with_detail(
                "plugin.mcp_closed",
                "MCP instance was closed",
            )));
        }

        // Abort reader/writer I/O tasks so stdin / TCP stream closes cleanly.
        if let Some(h) = self
            .writer_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
        if let Some(h) = self
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            h.abort();
        }
        // Yield once so aborted reader/writer tasks drop stdin/TCP stream handles immediately.
        tokio::task::yield_now().await;

        // D09 / A22 strict ownership boundary: ONLY terminate `ManagedByOne` child processes!
        // `ExternalAttached` user-launched apps/bridges keep running completely untouched.
        if self.ownership == McpProcessOwnership::ManagedByOne {
            if let Some(ref child) = self.child {
                child.terminate_gracefully().await;
            }
        }
    }
}

struct PooledInstance {
    lifecycle: McpLifecyclePolicy,
    concurrency_mode: McpConcurrencyMode,
    idle_timeout: Duration,
    conn: Arc<LiveMcpConnection>,
    active_requests: AtomicUsize,
    idle_since: StdMutex<Option<Instant>>,
    /// Serializes requests when `concurrency_mode == Exclusive`.
    exclusive_gate: Arc<AsyncMutex<()>>,
}

impl PooledInstance {
    fn mark_request_start(&self) {
        self.active_requests.fetch_add(1, Ordering::SeqCst);
        *self.idle_since.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Returns `true` when the last in-flight request finished (`active_requests == 0`).
    fn mark_request_end(&self) -> bool {
        let prev = self.active_requests.fetch_sub(1, Ordering::SeqCst);
        if prev <= 1 {
            if self.lifecycle == McpLifecyclePolicy::IdleTimeout {
                *self.idle_since.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            }
            true
        } else {
            false
        }
    }

    fn is_idle_expired(&self, now: Instant) -> bool {
        if self.lifecycle != McpLifecyclePolicy::IdleTimeout {
            return false;
        }
        if self.active_requests.load(Ordering::SeqCst) > 0 {
            return false;
        }
        let guard = self.idle_since.lock().unwrap_or_else(|e| e.into_inner());
        guard.is_some_and(|since| now.saturating_duration_since(since) >= self.idle_timeout)
    }

    fn idle_elapsed_ms(&self) -> Option<u64> {
        let guard = self.idle_since.lock().unwrap_or_else(|e| e.into_inner());
        guard.map(|since| since.elapsed().as_millis() as u64)
    }
}

#[derive(Default)]
struct InstanceMetrics {
    spawn_count: u64,
    reconnect_count: u64,
    received_notifications: u64,
    last_error: Option<String>,
    state: String,
    lifecycle: McpLifecyclePolicy,
    concurrency_mode: McpConcurrencyMode,
    ownership: McpProcessOwnership,
    idle_timeout_ms: u64,
}

struct PersistentSupervisorEntry {
    cancel: CancellationToken,
    handle: Option<tokio::task::JoinHandle<()>>,
}

struct PoolState {
    instances: HashMap<McpInstanceKey, Arc<PooledInstance>>,
    /// Per-key single-flight mutex preventing concurrent cold starts from spawning duplicate processes (`A21`).
    startup_locks: HashMap<McpInstanceKey, Arc<AsyncMutex<()>>>,
    metrics: HashMap<McpInstanceKey, InstanceMetrics>,
    persistent_supervisors: HashMap<McpInstanceKey, PersistentSupervisorEntry>,
    recent_notifications: VecDeque<PluginMcpNotification>,
}

/// Process pool & lifecycle manager for external MCP plugin instances (`D09` / `A20`–`A22`).
/// Strictly acyclic (holds zero references to `Database`, `PluginService`, or `AppServices`).
pub struct PluginRuntimePool {
    config: PluginRuntimePoolConfig,
    state: Arc<StdMutex<PoolState>>,
    notifications_tx: broadcast::Sender<PluginMcpNotification>,
    fallback_rt: OnceLock<tokio::runtime::Runtime>,
    closed_all: AtomicBool,
    total_spawns: AtomicU64,
}

impl PluginRuntimePool {
    pub fn new() -> Self {
        Self::with_config(PluginRuntimePoolConfig::default())
    }

    pub fn with_config(config: PluginRuntimePoolConfig) -> Self {
        let (notifications_tx, _) = broadcast::channel(256);
        Self {
            config,
            state: Arc::new(StdMutex::new(PoolState {
                instances: HashMap::new(),
                startup_locks: HashMap::new(),
                metrics: HashMap::new(),
                persistent_supervisors: HashMap::new(),
                recent_notifications: VecDeque::new(),
            })),
            notifications_tx,
            fallback_rt: OnceLock::new(),
            closed_all: AtomicBool::new(false),
            total_spawns: AtomicU64::new(0),
        }
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<PluginMcpNotification> {
        self.notifications_tx.subscribe()
    }

    pub fn recent_notifications(
        &self,
        space_id: Option<&str>,
        plugin_id: Option<&str>,
    ) -> Vec<PluginMcpNotification> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.recent_notifications
            .iter()
            .filter(|n| {
                space_id.is_none_or(|s| n.space_id == s)
                    && plugin_id.is_none_or(|p| n.plugin_id == p)
            })
            .cloned()
            .collect()
    }

    pub fn total_spawn_count(&self) -> u64 {
        self.total_spawns.load(Ordering::SeqCst)
    }

    pub fn live_instance_count(&self) -> usize {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.instances.len()
    }

    pub fn status_snapshot(&self, space_id: Option<&str>) -> Vec<PluginRuntimeStatus> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut keys: Vec<&McpInstanceKey> = st
            .metrics
            .keys()
            .filter(|k| space_id.is_none_or(|s| k.space_id == s))
            .collect();
        keys.sort_by(|a, b| {
            a.space_id
                .cmp(&b.space_id)
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
                .then_with(|| a.isolation_scope.cmp(&b.isolation_scope))
        });

        keys.into_iter()
            .map(|key| {
                let m = &st.metrics[key];
                let live = st.instances.get(key);
                let (state_str, pid, active, idle_elapsed) = match live {
                    Some(inst) if !inst.conn.is_dead() => (
                        "running".to_string(),
                        inst.conn.pid,
                        inst.active_requests.load(Ordering::SeqCst),
                        inst.idle_elapsed_ms(),
                    ),
                    _ => (
                        if m.state.is_empty() {
                            "stopped".to_string()
                        } else {
                            m.state.clone()
                        },
                        None,
                        0,
                        None,
                    ),
                };
                PluginRuntimeStatus {
                    space_id: key.space_id.clone(),
                    plugin_id: key.plugin_id.clone(),
                    plugin_version: key.plugin_version.clone(),
                    isolation_scope: key.isolation_scope.clone(),
                    lifecycle: m.lifecycle,
                    concurrency_mode: m.concurrency_mode,
                    ownership: m.ownership,
                    state: state_str,
                    pid,
                    active_requests: active,
                    spawn_count: m.spawn_count,
                    reconnect_count: m.reconnect_count,
                    idle_elapsed_ms: idle_elapsed,
                    idle_timeout_ms: m.idle_timeout_ms,
                    received_notifications: m.received_notifications,
                    last_error: m.last_error.clone(),
                }
            })
            .collect()
    }

    fn effective_idle_timeout(&self, spec: &LocalMcpRuntimeSpec) -> Duration {
        spec.idle_timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(self.config.default_idle_timeout)
    }

    pub(crate) fn runtime_handle(&self) -> tokio::runtime::Handle {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return handle;
        }
        let rt = self.fallback_rt.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("one-mcp-pool")
                .build()
                .expect("failed to build fallback MCP runtime")
        });
        rt.handle().clone()
    }

    /// Probe connectivity & complete a live MCP `initialize` handshake for `(key, spec)` (`A04`).
    /// Reuses an existing healthy pooled instance if present; otherwise opens a clean connection
    /// (and closes temporary non-persistent connections immediately after confirming health).
    pub async fn probe_connection(
        self: &Arc<Self>,
        key: &McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
    ) -> AppResult<()> {
        if self.closed_all.load(Ordering::SeqCst) {
            return Err(AppError::with_detail(
                "plugin.runtime_shutting_down",
                "Plugin runtime pool is shutting down",
            ));
        }
        if let Some(existing) = self.try_claim_existing(key) {
            let _guard = ActiveRequestGuard::new(self.clone(), key.clone(), existing);
            return Ok(());
        }
        let conn = self.connect_and_handshake(key, spec).await?;
        conn.close().await;
        Ok(())
    }

    /// Blocking bridge for synchronous callers (e.g. `PluginPlatformToolGroup::call_tool` or sync
    /// tests) without risking nested-runtime panics.
    pub fn invoke_tool_blocking(
        self: &Arc<Self>,
        key: McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
        tool_name: &str,
        arguments: Value,
        cancel: Option<CancellationToken>,
    ) -> AppResult<String> {
        let pool = self.clone();
        let spec_owned = spec.clone();
        let tool_owned = tool_name.to_string();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) {
                return tokio::task::block_in_place(|| {
                    handle.block_on(pool.invoke_tool(key, &spec_owned, &tool_owned, arguments, cancel))
                });
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let fb = self.runtime_handle();
            fb.spawn(async move {
                let res = pool
                    .invoke_tool(key, &spec_owned, &tool_owned, arguments, cancel)
                    .await;
                let _ = tx.send(res);
            });
            return rx
                .recv()
                .map_err(|_| AppError::internal("MCP blocking bridge channel closed"))?;
        }
        let handle = self.runtime_handle();
        handle.block_on(pool.invoke_tool(key, &spec_owned, &tool_owned, arguments, cancel))
    }

    /// Execute one MCP `tools/call` on a pooled instance with single-flight lazy startup (`A20`),
    /// shared multiplexing & request-scoped cancellation (`A21`), and strict ownership safety (`A22`).
    pub async fn invoke_tool(
        self: &Arc<Self>,
        key: McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
        tool_name: &str,
        arguments: Value,
        cancel: Option<CancellationToken>,
    ) -> AppResult<String> {
        let (inst, _req_guard) = self.acquire_for_request(&key, spec).await?;

        let _exclusive_permit = if inst.concurrency_mode == McpConcurrencyMode::Exclusive {
            Some(inst.exclusive_gate.clone().lock_owned().await)
        } else {
            None
        };

        let timeout = Duration::from_secs(
            spec.timeout_secs
                .unwrap_or(DEFAULT_MCP_CALL_TIMEOUT_SECS)
                .clamp(1, 300),
        );
        let resp = inst
            .conn
            .send_request(
                "tools/call",
                json!({
                    "name": tool_name,
                    "arguments": arguments,
                }),
                timeout,
                cancel.as_ref(),
            )
            .await;

        let result_val = match resp {
            Ok(v) => v,
            Err(err) => {
                // If transport died mid-call, evict dead connection so the next call re-awakens cleanly.
                if inst.conn.is_dead() {
                    self.evict_if_same(&key, &inst).await;
                }
                return Err(err);
            }
        };

        if let Some(err_obj) = result_val.get("error") {
            let msg = err_obj
                .get("message")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| err_obj.to_string());
            return Err(AppError::with_detail("plugin.mcp_rpc_error", msg));
        }

        let payload = result_val.get("result").cloned().unwrap_or(Value::Null);
        extract_tool_call_text(&payload)
    }

    /// Acquire a live pooled instance and atomically increment `active_requests` inside the pool
    /// lock so the idle reaper can NEVER reap an instance out from under an arriving caller (`A20`/`A21`).
    async fn acquire_for_request(
        self: &Arc<Self>,
        key: &McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
    ) -> AppResult<(Arc<PooledInstance>, ActiveRequestGuard)> {
        if self.closed_all.load(Ordering::SeqCst) {
            return Err(AppError::with_detail(
                "plugin.runtime_shutting_down",
                "Plugin runtime pool is shutting down",
            ));
        }

        // Fast path: warm, alive instance already present in pool!
        if let Some(existing) = self.try_claim_existing(key) {
            return Ok((
                existing.clone(),
                ActiveRequestGuard::new(self.clone(), key.clone(), existing),
            ));
        }

        // Single-flight startup lock per `McpInstanceKey`: concurrent cold callers share ONE spawn (`A21`).
        let startup_lock = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.startup_locks
                .entry(key.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        let _startup_guard = startup_lock.lock().await;

        // Double-check after acquiring single-flight startup lock.
        if let Some(existing) = self.try_claim_existing(key) {
            return Ok((
                existing.clone(),
                ActiveRequestGuard::new(self.clone(), key.clone(), existing),
            ));
        }

        // Spawn & perform MCP JSON-RPC `initialize` + `notifications/initialized` handshake.
        let conn = self.connect_and_handshake(key, spec).await?;
        let idle_timeout = self.effective_idle_timeout(spec);
        let inst = Arc::new(PooledInstance {
            lifecycle: spec.lifecycle,
            concurrency_mode: spec.concurrency_mode,
            idle_timeout,
            conn,
            active_requests: AtomicUsize::new(1), // claimed for this caller immediately!
            idle_since: StdMutex::new(None),
            exclusive_gate: Arc::new(AsyncMutex::new(())),
        });

        let stale = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let old = st.instances.insert(key.clone(), inst.clone());
            let m = st.metrics.entry(key.clone()).or_default();
            m.spawn_count += 1;
            m.state = "running".to_string();
            m.last_error = None;
            m.lifecycle = spec.lifecycle;
            m.concurrency_mode = spec.concurrency_mode;
            m.ownership = spec.ownership;
            m.idle_timeout_ms = idle_timeout.as_millis() as u64;
            old
        };
        self.total_spawns.fetch_add(1, Ordering::SeqCst);

        if let Some(old_inst) = stale {
            old_inst.conn.close().await;
        }

        Ok((
            inst.clone(),
            ActiveRequestGuard::new(self.clone(), key.clone(), inst),
        ))
    }

    fn try_claim_existing(&self, key: &McpInstanceKey) -> Option<Arc<PooledInstance>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let inst = st.instances.get(key)?;
        if inst.conn.is_dead() {
            return None;
        }
        inst.mark_request_start();
        Some(inst.clone())
    }

    /// Connect to stdio child or external TCP bridge and complete the MCP handshake.
    async fn connect_and_handshake(
        self: &Arc<Self>,
        key: &McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
    ) -> AppResult<Arc<LiveMcpConnection>> {
        let transport = spec.transport.trim().to_ascii_lowercase();
        let conn = match transport.as_str() {
            "tcp" => self.connect_tcp(key, spec).await?,
            _ => self.spawn_stdio(key, spec).await?,
        };

        let hs_timeout = Duration::from_secs(
            spec.timeout_secs
                .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT_SECS)
                .clamp(2, 30),
        );
        let init_res = conn
            .send_request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "one-platform", "version": "0.1.0" }
                }),
                hs_timeout,
                None,
            )
            .await;

        if let Err(err) = init_res {
            conn.close().await;
            return Err(err);
        }
        if let Err(err) = conn.send_notification("notifications/initialized", None) {
            conn.close().await;
            return Err(err);
        }

        Ok(conn)
    }

    async fn spawn_stdio(
        self: &Arc<Self>,
        key: &McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
    ) -> AppResult<Arc<LiveMcpConnection>> {
        let mut cmd = Command::new(spec.command.trim());
        cmd.args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(spec.ownership == McpProcessOwnership::ManagedByOne);
        if let Some(ref cwd) = spec.cwd {
            let trimmed = cwd.trim();
            if !trimmed.is_empty() {
                cmd.current_dir(trimmed);
            }
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(|err| {
            AppError::with_detail(
                "plugin.mcp_spawn_failed",
                format!("Failed to start local MCP command `{}`: {err}", spec.command),
            )
        })?;

        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AppError::internal("Local MCP stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::internal("Local MCP stdout unavailable"))?;

        let child_handle = Arc::new(ManagedChildHandle {
            child: AsyncMutex::new(child),
        });

        Ok(self.wire_connection_io(
            key.clone(),
            spec.ownership,
            pid,
            Some(child_handle),
            stdin,
            stdout,
        ))
    }

    async fn connect_tcp(
        self: &Arc<Self>,
        key: &McpInstanceKey,
        spec: &LocalMcpRuntimeSpec,
    ) -> AppResult<Arc<LiveMcpConnection>> {
        let raw_ep = spec
            .external_endpoint
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        let addr = raw_ep.strip_prefix("tcp://").unwrap_or(raw_ep);
        let timeout = Duration::from_secs(spec.timeout_secs.unwrap_or(10).clamp(1, 30));
        let stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
            .await
            .map_err(|_| {
                AppError::with_detail(
                    "plugin.mcp_connect_timeout",
                    format!("Timed out connecting to external MCP endpoint `{addr}`"),
                )
            })?
            .map_err(|err| {
                AppError::with_detail(
                    "plugin.mcp_connect_failed",
                    format!("Failed to connect to external MCP endpoint `{addr}`: {err}"),
                )
            })?;
        let (read_half, write_half) = stream.into_split();
        Ok(self.wire_connection_io(
            key.clone(),
            spec.ownership,
            None,
            None,
            write_half,
            read_half,
        ))
    }

    fn wire_connection_io<W, R>(
        self: &Arc<Self>,
        key: McpInstanceKey,
        ownership: McpProcessOwnership,
        pid: Option<u32>,
        child: Option<Arc<ManagedChildHandle>>,
        mut writer: W,
        reader: R,
    ) -> Arc<LiveMcpConnection>
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let pending: Arc<StdMutex<HashMap<i64, oneshot::Sender<AppResult<Value>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let dead = Arc::new(AtomicBool::new(false));
        let closed_notify = Arc::new(tokio::sync::Notify::new());

        let handle = self.runtime_handle();

        // Dedicated writer task
        let dead_w = dead.clone();
        let notify_w = closed_notify.clone();
        let writer_task = handle.spawn(async move {
            while let Some(msg) = rx.recv().await {
                let Ok(line) = serde_json::to_string(&msg) else {
                    continue;
                };
                if writer.write_all(line.as_bytes()).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                    || writer.flush().await.is_err()
                {
                    break;
                }
            }
            dead_w.store(true, Ordering::SeqCst);
            notify_w.notify_waiters();
        });

        // Dedicated reader task (multiplexes responses by JSON-RPC `id` + dispatches notifications)
        let pending_r = pending.clone();
        let dead_r = dead.clone();
        let notify_r = closed_notify.clone();
        let pool_state = self.state.clone();
        let notif_tx = self.notifications_tx.clone();
        let reader_task = handle.spawn(async move {
            let mut buf_reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match buf_reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if let Some(id) = val.get("id").and_then(|v| v.as_i64()) {
                            let waiter = {
                                let mut map = pending_r.lock().unwrap_or_else(|e| e.into_inner());
                                map.remove(&id)
                            };
                            if let Some(w) = waiter {
                                let _ = w.send(Ok(val));
                            }
                        } else if let Some(method) = val.get("method").and_then(|v| v.as_str()) {
                            let note = PluginMcpNotification {
                                space_id: key.space_id.clone(),
                                plugin_id: key.plugin_id.clone(),
                                method: method.to_string(),
                                params: val.get("params").cloned().unwrap_or(Value::Null),
                                received_at: now_epoch(),
                            };
                            {
                                let mut st = pool_state.lock().unwrap_or_else(|e| e.into_inner());
                                if st.recent_notifications.len() >= MAX_RETAINED_NOTIFICATIONS {
                                    st.recent_notifications.pop_front();
                                }
                                st.recent_notifications.push_back(note.clone());
                                if let Some(m) = st.metrics.get_mut(&key) {
                                    m.received_notifications += 1;
                                }
                            }
                            let _ = notif_tx.send(note);
                        }
                    }
                }
            }

            dead_r.store(true, Ordering::SeqCst);
            notify_r.notify_waiters();
            let drained: Vec<oneshot::Sender<AppResult<Value>>> = {
                let mut map = pending_r.lock().unwrap_or_else(|e| e.into_inner());
                map.drain().map(|(_, tx)| tx).collect()
            };
            for w in drained {
                let _ = w.send(Err(AppError::with_detail(
                    "plugin.mcp_eof",
                    "MCP server closed connection unexpectedly",
                )));
            }
        });

        Arc::new(LiveMcpConnection {
            ownership,
            pid,
            tx,
            pending,
            next_id: AtomicI64::new(1),
            dead,
            closed_notify,
            child,
            writer_task: StdMutex::new(Some(writer_task)),
            reader_task: StdMutex::new(Some(reader_task)),
        })
    }

    async fn evict_if_same(&self, key: &McpInstanceKey, target: &Arc<PooledInstance>) {
        let removed = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let should_remove = st
                .instances
                .get(key)
                .is_some_and(|cur| Arc::ptr_eq(cur, target));
            if should_remove {
                if let Some(m) = st.metrics.get_mut(key) {
                    m.state = "stopped".to_string();
                }
                st.instances.remove(key)
            } else {
                None
            }
        };
        if let Some(inst) = removed {
            inst.conn.close().await;
        }
    }

    /// Reap all `IdleTimeout` instances whose idle timer has expired AND whose `active_requests == 0`
    /// (`A20` / `A21`). Re-checks liveness & active count atomically under the pool lock so a newly
    /// arriving caller can never collide with a closing instance.
    pub async fn reap_idle_once(&self) -> usize {
        let now = Instant::now();
        let expired: Vec<Arc<PooledInstance>> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let expired_keys: Vec<McpInstanceKey> = st
                .instances
                .iter()
                .filter(|(_, inst)| inst.is_idle_expired(now) || inst.conn.is_dead())
                .map(|(k, _)| k.clone())
                .collect();
            let mut out = Vec::with_capacity(expired_keys.len());
            for k in expired_keys {
                if let Some(inst) = st.instances.remove(&k) {
                    if let Some(m) = st.metrics.get_mut(&k) {
                        if m.state == "running" {
                            m.state = "stopped".to_string();
                        }
                    }
                    out.push(inst);
                }
            }
            out
        };

        let count = expired.len();
        for inst in expired {
            inst.conn.close().await;
        }
        count
    }

    /// Start the periodic idle reaper inside Core's `TaskTracker` (`D09` / `T-P0-05`).
    pub fn start_reaper_tracked(
        self: &Arc<Self>,
        shutdown: CancellationToken,
        tracker: &TaskTracker,
    ) {
        let pool = self.clone();
        let poll = self.config.reaper_poll_interval.max(Duration::from_millis(50));
        tracker.spawn(async move {
            let mut interval = tokio::time::interval(poll);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = interval.tick() => {
                        let _ = pool.reap_idle_once().await;
                    }
                }
            }
        });
    }

    /// Start (or ensure running) a `Persistent` listener supervisor for `key` (`A22`).
    /// Keeps the connection alive across idle periods & desktop exits, automatically reconnects
    /// with exponential backoff on unexpected disconnects, and stops immediately on cancellation.
    pub fn ensure_persistent_listener(
        self: &Arc<Self>,
        key: McpInstanceKey,
        spec: LocalMcpRuntimeSpec,
        tracker: Option<&TaskTracker>,
    ) {
        if self.closed_all.load(Ordering::SeqCst) {
            return;
        }
        let listener_cancel = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.persistent_supervisors.contains_key(&key) {
                return;
            }
            let m = st.metrics.entry(key.clone()).or_default();
            m.lifecycle = McpLifecyclePolicy::Persistent;
            m.concurrency_mode = spec.concurrency_mode;
            m.ownership = spec.ownership;
            m.idle_timeout_ms = 0;
            m.state = "reconnecting".to_string();

            let tok = CancellationToken::new();
            st.persistent_supervisors.insert(
                key.clone(),
                PersistentSupervisorEntry {
                    cancel: tok.clone(),
                    handle: None,
                },
            );
            tok
        };

        let pool = self.clone();
        let key_for_task = key.clone();
        let fut = async move {
            pool.run_persistent_supervisor_loop(key_for_task, spec, listener_cancel)
                .await;
        };

        if let Some(t) = tracker {
            t.spawn(fut);
        } else {
            let handle = self.runtime_handle().spawn(fut);
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = st.persistent_supervisors.get_mut(&key) {
                entry.handle = Some(handle);
            }
        }
    }

    async fn run_persistent_supervisor_loop(
        self: Arc<Self>,
        key: McpInstanceKey,
        spec: LocalMcpRuntimeSpec,
        cancel: CancellationToken,
    ) {
        let mut backoff = self
            .config
            .persistent_base_backoff
            .max(Duration::from_millis(20));
        let max_backoff = self
            .config
            .persistent_max_backoff
            .max(backoff);
        let mut connected_once = false;

        loop {
            if cancel.is_cancelled() || self.closed_all.load(Ordering::SeqCst) {
                break;
            }

            match self.connect_and_handshake(&key, &spec).await {
                Ok(conn) => {
                    let inst = Arc::new(PooledInstance {
                        lifecycle: McpLifecyclePolicy::Persistent,
                        concurrency_mode: spec.concurrency_mode,
                        idle_timeout: Duration::ZERO,
                        conn: conn.clone(),
                        active_requests: AtomicUsize::new(0),
                        idle_since: StdMutex::new(None),
                        exclusive_gate: Arc::new(AsyncMutex::new(())),
                    });
                    let old = {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        let m = st.metrics.entry(key.clone()).or_default();
                        m.spawn_count += 1;
                        if connected_once {
                            m.reconnect_count += 1;
                        }
                        m.state = "running".to_string();
                        m.last_error = None;
                        st.instances.insert(key.clone(), inst.clone())
                    };
                    self.total_spawns.fetch_add(1, Ordering::SeqCst);
                    connected_once = true;
                    backoff = self
                        .config
                        .persistent_base_backoff
                        .max(Duration::from_millis(20));

                    if let Some(prev) = old {
                        prev.conn.close().await;
                    }

                    // Wait until EITHER the connection dies OR the listener is cancelled/disabled.
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            self.evict_if_same(&key, &inst).await;
                            break;
                        }
                        _ = conn.closed_notify.notified() => {
                            self.evict_if_same(&key, &inst).await;
                            if cancel.is_cancelled() || self.closed_all.load(Ordering::SeqCst) {
                                break;
                            }
                            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(m) = st.metrics.get_mut(&key) {
                                m.state = "reconnecting".to_string();
                                m.last_error = Some("connection_dropped".to_string());
                            }
                        }
                    }
                }
                Err(err) => {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(m) = st.metrics.get_mut(&key) {
                        m.state = "reconnecting".to_string();
                        m.last_error = Some(err.to_string());
                    }
                }
            }

            // Exponential backoff before retry, aborted immediately on disable/shutdown (`A22`)!
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(max_backoff);
        }

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = st.metrics.get_mut(&key) {
            m.state = "stopped".to_string();
        }
    }

    /// Stop all instances and persistent supervisors matching `(space_id_opt, plugin_id)`.
    /// Used immediately when disabling a plugin in a space or uninstalling globally (`A22`).
    pub async fn stop_plugin_instances(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
    ) -> usize {
        let (to_close, supervisors) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let sup_keys: Vec<McpInstanceKey> = st
                .persistent_supervisors
                .keys()
                .filter(|k| {
                    k.plugin_id == plugin_id && space_id.is_none_or(|s| k.space_id == s)
                })
                .cloned()
                .collect();
            let mut sups = Vec::new();
            for k in sup_keys {
                if let Some(entry) = st.persistent_supervisors.remove(&k) {
                    entry.cancel.cancel();
                    sups.push(entry);
                }
            }

            let inst_keys: Vec<McpInstanceKey> = st
                .instances
                .keys()
                .filter(|k| {
                    k.plugin_id == plugin_id && space_id.is_none_or(|s| k.space_id == s)
                })
                .cloned()
                .collect();
            let mut insts = Vec::new();
            for k in inst_keys {
                if let Some(inst) = st.instances.remove(&k) {
                    if let Some(m) = st.metrics.get_mut(&k) {
                        m.state = "stopped".to_string();
                    }
                    insts.push(inst);
                }
            }
            (insts, sups)
        };

        let count = to_close.len() + supervisors.len();
        for inst in to_close {
            inst.conn.close().await;
        }
        for mut sup in supervisors {
            if let Some(h) = sup.handle.take() {
                let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
            }
        }
        count
    }

    /// Blocking convenience wrapper for synchronous disable/uninstall paths.
    pub fn stop_plugin_instances_blocking(
        self: &Arc<Self>,
        space_id: Option<&str>,
        plugin_id: &str,
    ) {
        let pool = self.clone();
        let sp = space_id.map(str::to_string);
        let pid = plugin_id.to_string();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) {
                tokio::task::block_in_place(|| {
                    let _ = handle.block_on(pool.stop_plugin_instances(sp.as_deref(), &pid));
                });
                return;
            }
            handle.spawn(async move {
                let _ = pool.stop_plugin_instances(sp.as_deref(), &pid).await;
            });
            return;
        }
        let handle = self.runtime_handle();
        let _ = handle.block_on(pool.stop_plugin_instances(sp.as_deref(), &pid));
    }

    /// Shut down every managed instance and persistent listener cleanly during Core exit (`A22`).
    /// Strictly terminates `ManagedByOne` children only — `ExternalAttached` user apps stay alive!
    pub async fn shutdown_all(&self) {
        self.closed_all.store(true, Ordering::SeqCst);
        let (to_close, supervisors) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let sups: Vec<PersistentSupervisorEntry> = st
                .persistent_supervisors
                .drain()
                .map(|(_, e)| {
                    e.cancel.cancel();
                    e
                })
                .collect();
            let insts: Vec<Arc<PooledInstance>> =
                st.instances.drain().map(|(_, i)| i).collect();
            for m in st.metrics.values_mut() {
                m.state = "stopped".to_string();
            }
            (insts, sups)
        };

        for inst in to_close {
            inst.conn.close().await;
        }
        for mut sup in supervisors {
            if let Some(h) = sup.handle.take() {
                let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
            }
        }
    }

    pub fn shutdown_all_blocking(self: &Arc<Self>) {
        let pool = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) {
                tokio::task::block_in_place(|| {
                    handle.block_on(pool.shutdown_all());
                });
                return;
            }
        }
        let handle = self.runtime_handle();
        handle.block_on(pool.shutdown_all());
    }
}

impl Default for PluginRuntimePool {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII request occupancy guard guaranteeing `active_requests` is always decremented even on
/// cancellation or early error, starting the idle countdown strictly when the last request ends (`A21`).
struct ActiveRequestGuard {
    pool: Arc<PluginRuntimePool>,
    key: McpInstanceKey,
    inst: Arc<PooledInstance>,
}

impl ActiveRequestGuard {
    fn new(pool: Arc<PluginRuntimePool>, key: McpInstanceKey, inst: Arc<PooledInstance>) -> Self {
        Self { pool, key, inst }
    }
}

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        let became_idle = self.inst.mark_request_end();
        if became_idle && self.inst.lifecycle == McpLifecyclePolicy::OnDemand {
            let pool = self.pool.clone();
            let key = self.key.clone();
            let inst = self.inst.clone();
            let handle = pool.runtime_handle();
            handle.spawn(async move {
                // Re-verify still 0 active requests before closing OnDemand instance.
                if inst.active_requests.load(Ordering::SeqCst) == 0 {
                    pool.evict_if_same(&key, &inst).await;
                }
            });
        }
    }
}

fn compute_runtime_fingerprint(config_json: &str, spec: &LocalMcpRuntimeSpec) -> String {
    let mut env_pairs: Vec<(&String, &String)> = spec.env.iter().collect();
    env_pairs.sort_by(|a, b| a.0.cmp(b.0));
    let canonical = format!(
        "{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}",
        spec.transport,
        spec.command,
        spec.args.join("\x1f"),
        env_pairs,
        spec.cwd,
        spec.lifecycle,
        spec.concurrency_mode,
        spec.ownership,
        spec.external_endpoint,
        config_json.trim()
    );
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in canonical.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("rt_{hash:016x}")
}

/// Apply strictly space-scoped credentials & runtime overrides from `one_space_plugins.config_json`
/// onto a cloned `LocalMcpRuntimeSpec` (`D84` / `A273`).
///
/// Supported optional keys in `config_json`:
/// - `"env"`: JSON object of string key/value overrides (e.g. per-space API tokens or isolated cache paths)
/// - `"cwd"`: non-empty string working directory override for this space
/// - `"external_endpoint"`: non-empty string endpoint override for this space
/// Always injects `ONE_SPACE_ID=<space_id>` so child processes never confuse space identities.
pub fn apply_space_config_to_runtime(
    space_id: &str,
    spec: &LocalMcpRuntimeSpec,
    config_json: &str,
) -> LocalMcpRuntimeSpec {
    let mut out = spec.clone();
    out.env
        .entry("ONE_SPACE_ID".to_string())
        .or_insert_with(|| space_id.to_string());

    let trimmed = config_json.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return out;
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) else {
        return out;
    };
    if let Some(Value::Object(env_obj)) = map.get("env") {
        for (k, v) in env_obj {
            let key = k.trim();
            if key.is_empty() || key.contains('\0') {
                continue;
            }
            if let Some(val_str) = v.as_str() {
                if !val_str.contains('\0') {
                    out.env.insert(key.to_string(), val_str.to_string());
                }
            }
        }
    }
    if let Some(cwd_str) = map.get("cwd").and_then(|v| v.as_str()).map(str::trim) {
        if !cwd_str.is_empty() && !cwd_str.contains('\0') {
            out.cwd = Some(cwd_str.to_string());
        }
    }
    if let Some(ep_str) = map
        .get("external_endpoint")
        .and_then(|v| v.as_str())
        .map(str::trim)
    {
        if !ep_str.is_empty() && !ep_str.contains('\0') {
            out.external_endpoint = Some(ep_str.to_string());
        }
    }
    out
}

fn extract_tool_call_text(result: &Value) -> AppResult<String> {
    let is_error = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let text = if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
        let parts: Vec<String> = content
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(|t| t.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| serde_json::to_string(item).ok())
            })
            .collect();
        if parts.is_empty() {
            serde_json::to_string_pretty(result).unwrap_or_default()
        } else {
            parts.join("\n")
        }
    } else {
        serde_json::to_string_pretty(result).unwrap_or_default()
    };

    if is_error {
        Err(AppError::with_detail("plugin.mcp_tool_error", text))
    } else {
        Ok(text)
    }
}
