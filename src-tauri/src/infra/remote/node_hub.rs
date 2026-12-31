use rusqlite::params;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::remote::RemoteNodeInfo;
use crate::domain::room::Room;
use crate::infra::providers::process_runner::RemoteTurnDispatcher;
use crate::infra::providers::StreamCallback;
use crate::infra::remote::auth::AuthenticatedDevice;
use crate::infra::remote::node_protocol::{
    EdgeToHubMessage, HubToEdgeMessage, RemoteTurnPayload,
};
use crate::infra::remote::ws_protocol::{encode_frame, try_decode_frame, MAX_WS_FRAME_BYTES};
use crate::infra::sqlite::Database;
use crate::shared::error::AppResult;
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::id::uid;
use crate::shared::paths::default_workspace_dir;
use crate::shared::runtime::spawn_bg;
use crate::shared::time::now_epoch;

const HEARTBEAT_STALE_SECS: u64 = 45;
const SWEEPER_INTERVAL_SECS: u64 = 15;
const HUB_WS_PING_SECS: u64 = 20;

struct LiveNodeConn {
    conn_seq: u64,
    tx: mpsc::UnboundedSender<String>,
    last_heartbeat: Instant,
    active_jobs: usize,
    providers: Vec<String>,
    node_name: String,
    os: String,
    arch: String,
    version: String,
    default_cwd: String,
    owner_user_id: String,
}

struct PendingRemoteJob {
    node_id: String,
    on_stream: Option<StreamCallback>,
    result_tx: oneshot::Sender<ProviderTurnResult>,
}

/// Central Hub registry & execution dispatcher for multi-machine edge nodes (`one-daemon --join`).
/// Persists joined machines in SQLite `remote_nodes`, monitors live WebSocket heartbeats,
/// broadcasts `DomainEvent::RemoteNodesChanged`, and routes `run_provider_turn` calls across machines.
#[derive(Clone)]
pub struct NodeHub {
    db: Database,
    local_node_id: String,
    local_node_name: String,
    events: Arc<dyn EventBus>,
    connections: Arc<Mutex<HashMap<String, LiveNodeConn>>>,
    in_flight: Arc<Mutex<HashMap<String, PendingRemoteJob>>>,
    next_conn_seq: Arc<AtomicU64>,
}

impl NodeHub {
    pub fn new(
        db: Database,
        local_node_id: String,
        local_node_name: String,
        events: Arc<dyn EventBus>,
    ) -> Self {
        Self {
            db,
            local_node_id,
            local_node_name,
            events,
            connections: Arc::new(Mutex::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            next_conn_seq: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Start periodic heartbeat sweeper evicting silently dead TCP edge connections (>45s silent).
    pub fn start_sweeper(&self) {
        let hub = self.clone();
        spawn_bg(async move {
            hub.run_sweeper_loop(tokio_util::sync::CancellationToken::new())
                .await;
        });
    }

    /// Start periodic heartbeat sweeper tracked inside `tracker` with cancellation support.
    pub fn start_sweeper_tracked(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        tracker: &tokio_util::task::TaskTracker,
    ) {
        let hub = self.clone();
        tracker.spawn(async move {
            hub.run_sweeper_loop(cancel).await;
        });
    }

    async fn run_sweeper_loop(self, cancel: tokio_util::sync::CancellationToken) {
        let mut ticker = tokio::time::interval(Duration::from_secs(SWEEPER_INTERVAL_SECS));
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    let stale_ids: Vec<(String, u64)> = {
                        let guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
                        guard
                            .iter()
                            .filter(|(_, conn)| {
                                conn.last_heartbeat.elapsed() > Duration::from_secs(HEARTBEAT_STALE_SECS)
                            })
                            .map(|(id, conn)| (id.clone(), conn.conn_seq))
                            .collect()
                    };
                    for (node_id, seq) in stale_ids {
                        tracing::warn!("[remote:hub] evicting stale edge node `{}`", node_id);
                        self.disconnect_node(&node_id, seq);
                    }
                }
            }
        }
    }

    /// List the local host plus every joined remote machine (online + offline) for UI & routing.
    pub fn list_nodes(&self, local_providers: Vec<String>) -> Vec<RemoteNodeInfo> {
        let mut out = Vec::new();
        out.push(RemoteNodeInfo {
            node_id: self.local_node_id.clone(),
            node_name: self.local_node_name.clone(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            online: true,
            is_local: true,
            providers: local_providers,
            default_cwd: default_workspace_dir(),
            owner_user_id: "owner".to_string(),
            last_seen_at: now_epoch(),
            active_jobs: 0,
        });

        let live_snapshot: HashMap<String, (usize, Vec<String>, String, String, String, String, String, String)> = {
            let guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .map(|(id, c)| {
                    (
                        id.clone(),
                        (
                            c.active_jobs,
                            c.providers.clone(),
                            c.node_name.clone(),
                            c.os.clone(),
                            c.arch.clone(),
                            c.version.clone(),
                            c.default_cwd.clone(),
                            c.owner_user_id.clone(),
                        ),
                    )
                })
                .collect()
        };

        let persisted = self.load_persisted_nodes().unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        for mut node in persisted {
            if node.node_id == self.local_node_id {
                continue;
            }
            seen.insert(node.node_id.clone());
            if let Some((jobs, provs, name, os, arch, ver, cwd, owner)) =
                live_snapshot.get(&node.node_id)
            {
                node.online = true;
                node.active_jobs = *jobs;
                if !provs.is_empty() {
                    node.providers = provs.clone();
                }
                if !name.is_empty() {
                    node.node_name = name.clone();
                }
                node.os = os.clone();
                node.arch = arch.clone();
                node.version = ver.clone();
                node.default_cwd = cwd.clone();
                node.owner_user_id = owner.clone();
            }
            out.push(node);
        }

        for (id, (jobs, provs, name, os, arch, ver, cwd, owner)) in live_snapshot {
            if id != self.local_node_id && !seen.contains(&id) {
                out.push(RemoteNodeInfo {
                    node_id: id,
                    node_name: name,
                    os,
                    arch,
                    version: ver,
                    online: true,
                    is_local: false,
                    providers: provs,
                    default_cwd: cwd,
                    owner_user_id: owner,
                    last_seen_at: now_epoch(),
                    active_jobs: jobs,
                });
            }
        }

        out
    }

    pub fn remove_node(&self, node_id: &str) -> AppResult<bool> {
        let trimmed = node_id.trim();
        if trimmed.is_empty() || trimmed == self.local_node_id {
            return Ok(false);
        }
        let seq_opt = {
            let guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(trimmed).map(|c| c.conn_seq)
        };
        if let Some(seq) = seq_opt {
            self.disconnect_node(trimmed, seq);
        }
        let now = now_epoch();
        let affected = {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE remote_nodes SET revoked_at = ?1 WHERE node_id = ?2 AND revoked_at IS NULL",
                params![now, trimmed],
            )?
        };
        self.emit_nodes_changed();
        Ok(affected > 0)
    }

    /// Handle one authenticated Edge Node WebSocket stream upgraded at `GET /api/ws/node`.
    pub async fn serve_node_ws(
        self,
        mut stream: TcpStream,
        initial_unread: Vec<u8>,
        device: AuthenticatedDevice,
    ) {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let conn_seq = self.next_conn_seq.fetch_add(1, Ordering::SeqCst);
        let mut registered_node_id: Option<String> = None;
        let mut ping_ticker = tokio::time::interval(Duration::from_secs(HUB_WS_PING_SECS));
        ping_ticker.tick().await;

        let mut read_buf = initial_unread;
        let mut tmp = [0u8; 8192];

        loop {
            // Process any frames already buffered (e.g. pipelined right after HTTP upgrade).
            if !self.process_buffered_frames(
                &mut read_buf,
                &mut stream,
                &tx,
                conn_seq,
                &device,
                &mut registered_node_id,
            )
            .await
            {
                break;
            }

            tokio::select! {
                outbound = rx.recv() => {
                    match outbound {
                        Some(json) => {
                            let frame = encode_frame(0x1, json.as_bytes());
                            if stream.write_all(&frame).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = ping_ticker.tick() => {
                    if stream.write_all(&encode_frame(0x9, b"hub")).await.is_err() {
                        break;
                    }
                }
                read_res = stream.read(&mut tmp) => {
                    match read_res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            read_buf.extend_from_slice(&tmp[..n]);
                            if read_buf.len() > MAX_WS_FRAME_BYTES {
                                tracing::warn!("[remote:hub] edge frame exceeded max size; closing");
                                break;
                            }
                        }
                    }
                }
            }
        }

        if let Some(nid) = registered_node_id {
            self.disconnect_node(&nid, conn_seq);
        }
    }

    async fn process_buffered_frames(
        &self,
        read_buf: &mut Vec<u8>,
        stream: &mut TcpStream,
        tx: &mpsc::UnboundedSender<String>,
        conn_seq: u64,
        device: &AuthenticatedDevice,
        registered_node_id: &mut Option<String>,
    ) -> bool {
        while let Some(frame) = try_decode_frame(read_buf) {
            match frame.opcode {
                0x8 => {
                    let _ = stream.write_all(&encode_frame(0x8, &[])).await;
                    return false;
                }
                0x9 => {
                    if stream.write_all(&encode_frame(0xA, &frame.payload)).await.is_err() {
                        return false;
                    }
                }
                0xA => {
                    if let Some(ref nid) = registered_node_id {
                        self.touch_heartbeat(nid, conn_seq, None, None);
                    }
                }
                0x1 => {
                    let Ok(text) = std::str::from_utf8(&frame.payload) else {
                        continue;
                    };
                    let Ok(msg) = serde_json::from_str::<EdgeToHubMessage>(text) else {
                        tracing::debug!("[remote:hub] ignored malformed edge frame");
                        continue;
                    };
                    self.handle_edge_message(msg, tx, conn_seq, device, registered_node_id);
                }
                _ => {}
            }
        }
        true
    }

    fn handle_edge_message(
        &self,
        msg: EdgeToHubMessage,
        tx: &mpsc::UnboundedSender<String>,
        conn_seq: u64,
        device: &AuthenticatedDevice,
        registered_node_id: &mut Option<String>,
    ) {
        match msg {
            EdgeToHubMessage::Register {
                node_id,
                node_name,
                os,
                arch,
                version,
                providers,
                default_cwd,
            } => {
                let clean_id = node_id.trim().to_string();
                if clean_id.is_empty() || clean_id == self.local_node_id {
                    return;
                }
                let clean_name = if node_name.trim().is_empty() {
                    device.device_name.clone()
                } else {
                    node_name.trim().to_string()
                };
                *registered_node_id = Some(clean_id.clone());

                let _ = self.upsert_persisted_node(
                    &clean_id,
                    &clean_name,
                    &os,
                    &arch,
                    &version,
                    &providers,
                    &default_cwd,
                    &device.user_id,
                );

                {
                    let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
                    guard.insert(
                        clean_id.clone(),
                        LiveNodeConn {
                            conn_seq,
                            tx: tx.clone(),
                            last_heartbeat: Instant::now(),
                            active_jobs: 0,
                            providers,
                            node_name: clean_name.clone(),
                            os,
                            arch,
                            version,
                            default_cwd,
                            owner_user_id: device.user_id.clone(),
                        },
                    );
                }

                tracing::info!(
                    "[remote:hub] edge node online: `{}` ({})",
                    clean_name,
                    clean_id
                );
                let ack = HubToEdgeMessage::Registered {
                    hub_node_id: self.local_node_id.clone(),
                    hub_node_name: self.local_node_name.clone(),
                };
                if let Ok(json) = serde_json::to_string(&ack) {
                    let _ = tx.send(json);
                }
                self.emit_nodes_changed();
            }
            EdgeToHubMessage::Heartbeat {
                active_jobs,
                providers,
            } => {
                if let Some(ref nid) = registered_node_id {
                    let prov_opt = if providers.is_empty() {
                        None
                    } else {
                        Some(providers)
                    };
                    self.touch_heartbeat(nid, conn_seq, Some(active_jobs), prov_opt);
                }
            }
            EdgeToHubMessage::TurnStream { job_id, progress } => {
                if let Some(ref nid) = registered_node_id {
                    self.touch_heartbeat(nid, conn_seq, None, None);
                }
                let cb_opt = {
                    let guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    guard.get(&job_id).and_then(|j| j.on_stream.clone())
                };
                if let Some(cb) = cb_opt {
                    cb(progress);
                }
            }
            EdgeToHubMessage::TurnResult { job_id, result } => {
                let job_opt = {
                    let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&job_id)
                };
                if let Some(job) = job_opt {
                    let _ = job.result_tx.send(result);
                }
            }
            EdgeToHubMessage::Ping => {
                if let Some(ref nid) = registered_node_id {
                    self.touch_heartbeat(nid, conn_seq, None, None);
                }
                if let Ok(json) = serde_json::to_string(&HubToEdgeMessage::Pong) {
                    let _ = tx.send(json);
                }
            }
        }
    }

    fn touch_heartbeat(
        &self,
        node_id: &str,
        conn_seq: u64,
        active_jobs: Option<usize>,
        providers: Option<Vec<String>>,
    ) {
        let mut changed = false;
        {
            let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(conn) = guard.get_mut(node_id) {
                if conn.conn_seq == conn_seq {
                    conn.last_heartbeat = Instant::now();
                    if let Some(jobs) = active_jobs {
                        if conn.active_jobs != jobs {
                            conn.active_jobs = jobs;
                            changed = true;
                        }
                    }
                    if let Some(provs) = providers {
                        if conn.providers != provs {
                            conn.providers = provs;
                            changed = true;
                        }
                    }
                }
            }
        }
        let now = now_epoch();
        {
            let conn = self.db.lock();
            let _ = conn.execute(
                "UPDATE remote_nodes SET last_seen_at = ?1 WHERE node_id = ?2",
                params![now, node_id],
            );
        }
        if changed {
            self.emit_nodes_changed();
        }
    }

    fn disconnect_node(&self, node_id: &str, conn_seq: u64) {
        let removed = {
            let mut guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(node_id) {
                Some(c) if c.conn_seq == conn_seq => {
                    guard.remove(node_id);
                    true
                }
                _ => false,
            }
        };
        if !removed {
            return;
        }
        tracing::info!("[remote:hub] edge node offline: `{}`", node_id);

        // Fail any in-flight turns targeting this disconnected machine immediately.
        let orphaned: Vec<PendingRemoteJob> = {
            let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, job)| job.node_id == node_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for job in orphaned {
            let _ = job.result_tx.send(ProviderTurnResult::coded_error(
                "",
                1,
                "remote.node_disconnected",
                serde_json::json!({ "node_id": node_id }),
                format!("Remote host node `{node_id}` disconnected while running this turn"),
            ));
        }

        self.emit_nodes_changed();
    }

    fn emit_nodes_changed(&self) {
        let nodes = self.list_nodes(Vec::new());
        self.events.emit(DomainEvent::RemoteNodesChanged { nodes });
    }

    #[allow(clippy::too_many_arguments)]
    fn upsert_persisted_node(
        &self,
        node_id: &str,
        node_name: &str,
        os: &str,
        arch: &str,
        version: &str,
        providers: &[String],
        default_cwd: &str,
        owner_user_id: &str,
    ) -> AppResult<()> {
        let now = now_epoch();
        let providers_json = serde_json::to_string(providers)?;
        let conn = self.db.lock();
        conn.execute(
            "INSERT INTO remote_nodes (
                node_id, node_name, os, arch, version, providers_json, default_cwd,
                owner_user_id, created_at, last_seen_at, revoked_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, NULL)
             ON CONFLICT(node_id) DO UPDATE SET
               node_name = excluded.node_name,
               os = excluded.os,
               arch = excluded.arch,
               version = excluded.version,
               providers_json = excluded.providers_json,
               default_cwd = excluded.default_cwd,
               owner_user_id = excluded.owner_user_id,
               last_seen_at = excluded.last_seen_at,
               revoked_at = NULL",
            params![
                node_id,
                node_name,
                os,
                arch,
                version,
                providers_json,
                default_cwd,
                owner_user_id,
                now
            ],
        )?;
        Ok(())
    }

    fn load_persisted_nodes(&self) -> AppResult<Vec<RemoteNodeInfo>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT node_id, node_name, os, arch, version, providers_json, default_cwd, owner_user_id, last_seen_at
             FROM remote_nodes
             WHERE revoked_at IS NULL
             ORDER BY last_seen_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let prov_raw: String = row.get(5)?;
            let providers: Vec<String> = serde_json::from_str(&prov_raw).unwrap_or_default();
            Ok(RemoteNodeInfo {
                node_id: row.get(0)?,
                node_name: row.get(1)?,
                os: row.get(2)?,
                arch: row.get(3)?,
                version: row.get(4)?,
                online: false,
                is_local: false,
                providers,
                default_cwd: row.get(6)?,
                owner_user_id: row.get(7)?,
                last_seen_at: row.get(8)?,
                active_jobs: 0,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    fn send_cancel(&self, node_id: &str, job_id: &str) {
        let tx_opt = {
            let guard = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(node_id).map(|c| c.tx.clone())
        };
        if let Some(tx) = tx_opt {
            let msg = HubToEdgeMessage::CancelTurn {
                job_id: job_id.to_string(),
            };
            if let Ok(json) = serde_json::to_string(&msg) {
                let _ = tx.send(json);
            }
        }
    }
}

struct RemoteJobCancelGuard {
    hub: NodeHub,
    node_id: String,
    job_id: String,
    completed: bool,
}

impl Drop for RemoteJobCancelGuard {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let removed = {
            let mut guard = self.hub.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.job_id).is_some()
        };
        if removed {
            self.hub.send_cancel(&self.node_id, &self.job_id);
        }
    }
}

impl RemoteTurnDispatcher for NodeHub {
    fn local_node_id(&self) -> &str {
        &self.local_node_id
    }

    fn dispatch_remote_turn(
        &self,
        node_id: String,
        provider: String,
        agent: Agent,
        room: Room,
        prompt: String,
        session_id: String,
        fork_from_session_id: String,
        recent_messages: Vec<Message>,
        timeout_secs: u64,
        on_stream: Option<StreamCallback>,
    ) -> Pin<Box<dyn Future<Output = ProviderTurnResult> + Send>> {
        let hub = self.clone();
        Box::pin(async move {
            let tx_opt = {
                let guard = hub.connections.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(&node_id).map(|c| c.tx.clone())
            };
            let Some(tx) = tx_opt else {
                return ProviderTurnResult::coded_error(
                    &session_id,
                    1,
                    "remote.node_offline",
                    serde_json::json!({ "node_id": node_id }),
                    format!("Remote host node `{node_id}` is currently offline"),
                );
            };

            let job_id = uid("rjob");
            let (result_tx, result_rx) = oneshot::channel::<ProviderTurnResult>();
            {
                let mut guard = hub.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(
                    job_id.clone(),
                    PendingRemoteJob {
                        node_id: node_id.clone(),
                        on_stream,
                        result_tx,
                    },
                );
            }

            let mut guard = RemoteJobCancelGuard {
                hub: hub.clone(),
                node_id: node_id.clone(),
                job_id: job_id.clone(),
                completed: false,
            };

            let envelope = HubToEdgeMessage::RunTurn {
                payload: Box::new(RemoteTurnPayload {
                    job_id: job_id.clone(),
                    provider,
                    agent,
                    room,
                    prompt,
                    session_id: session_id.clone(),
                    fork_from_session_id,
                    recent_messages,
                    timeout_secs,
                }),
            };

            let Ok(wire_json) = serde_json::to_string(&envelope) else {
                return ProviderTurnResult::coded_error(
                    &session_id,
                    1,
                    "internal",
                    serde_json::json!({}),
                    "Failed to serialize remote turn envelope",
                );
            };

            if tx.send(wire_json).is_err() {
                return ProviderTurnResult::coded_error(
                    &session_id,
                    1,
                    "remote.node_disconnected",
                    serde_json::json!({ "node_id": node_id }),
                    format!("Failed to dispatch turn to remote node `{node_id}`"),
                );
            }

            let waited = if timeout_secs > 0 {
                match tokio::time::timeout(Duration::from_secs(timeout_secs + 30), result_rx).await {
                    Ok(res) => res,
                    Err(_) => {
                        return ProviderTurnResult::coded_error(
                            &session_id,
                            124,
                            "provider.timeout",
                            serde_json::json!({ "secs": timeout_secs }),
                            format!("Remote node `{node_id}` timed out after {timeout_secs}s"),
                        );
                    }
                }
            } else {
                result_rx.await
            };

            guard.completed = true;
            match waited {
                Ok(res) => res,
                Err(_) => ProviderTurnResult::coded_error(
                    &session_id,
                    1,
                    "remote.node_disconnected",
                    serde_json::json!({ "node_id": node_id }),
                    format!("Remote node `{node_id}` closed before returning result"),
                ),
            }
        })
    }
}

#[cfg(test)]
#[path = "node_hub_tests.rs"]
mod tests;
