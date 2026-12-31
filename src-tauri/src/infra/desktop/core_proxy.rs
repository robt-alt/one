use base64::Engine;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{watch, Mutex as TokioMutex};
use tokio_util::sync::CancellationToken;

use crate::infra::core_runtime::{
    clear_user_stopped_marker, is_stopped_by_user, read_maintenance_marker,
};
use crate::infra::desktop::badge::sync_unread_badge;
use crate::infra::remote::core_discovery::read_core_discovery;
use crate::infra::remote::local_channel::{self, LocalHandshakeInfo};
use crate::infra::remote::ws_protocol::{
    compute_accept_key, encode_masked_frame, try_decode_frame, MAX_WS_FRAME_BYTES,
};
use crate::infra::sqlite::DirectoryLock;
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::AppPaths;
use crate::shared::time::now_epoch;

/// Exponential backoff sequence (ms) specified in D86 / Slice 2A-5 when discovering or waking
/// local `one-daemon` Core (`0.25s -> 0.5s -> 1s -> 2s -> 4s`).
pub const CORE_RECONNECT_BACKOFF_MS: &[u64] = &[250, 500, 1000, 2000, 4000];

/// Commands that MUST execute over the OS-authenticated Protected Local Channel rather than
/// ordinary HTTP RPC (host-management administration + desktop local helpers).
const LOCAL_CHANNEL_ADMIN_COMMANDS: &[&str] = &[
    "cmd_get_remote_gateway_status",
    "cmd_list_remote_nodes",
    "cmd_remove_remote_node",
    "cmd_create_pairing_offer",
    "cmd_revoke_remote_device",
    "cmd_get_remote_tunnel_status",
    "cmd_start_remote_tunnel",
    "cmd_stop_remote_tunnel",
    "cmd_save_named_tunnel_config",
    "cmd_get_edge_worker_status",
    "cmd_join_hub_cluster",
    "cmd_leave_hub_cluster",
    "cmd_upload_file_path",
    "cmd_resolve_work_external_target",
    "cmd_resolve_provider_login_spec",
    "cmd_resolve_provider_docs_url",
    "cmd_import_legacy_data",
    "cmd_list_unread_counts",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreConnectionState {
    pub status: String,
    pub boot_instance: String,
    pub pid: u32,
    pub base_url: String,
    pub local_endpoint: String,
    pub detail: String,
}

impl Default for CoreConnectionState {
    fn default() -> Self {
        Self {
            status: "connecting".to_string(),
            boot_instance: String::new(),
            pid: 0,
            base_url: String::new(),
            local_endpoint: String::new(),
            detail: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveCoreSession {
    pub boot_instance: String,
    pub pid: u32,
    pub base_url: String,
    pub local_endpoint: String,
    pub session_token: String,
    pub version: String,
}

impl ActiveCoreSession {
    fn from_handshake(info: LocalHandshakeInfo, endpoint: String) -> Self {
        Self {
            boot_instance: info.boot_instance,
            pid: info.pid,
            base_url: info.base_url,
            local_endpoint: endpoint,
            session_token: info.session_token,
            version: info.version,
        }
    }
}

/// Thin desktop shell proxy managing discovery, detached launch, Protected Local Channel
/// handshake, authenticated HTTP/WS forwarding, and OS Dock badge sync with local `one-daemon`
/// Core. Holds ZERO direct SQLite connections (`D86` / `T-P0-05` / `A01`).
#[derive(Clone)]
pub struct CoreProxy {
    paths: AppPaths,
    custom_data_dir: bool,
    daemon_bin_override: Option<PathBuf>,
    session: Arc<RwLock<Option<ActiveCoreSession>>>,
    connect_lock: Arc<TokioMutex<()>>,
    http: reqwest::Client,
    active_space_id: Arc<RwLock<Option<String>>>,
    space_tx: Arc<watch::Sender<Option<String>>>,
    state: Arc<RwLock<CoreConnectionState>>,
    cancel: CancellationToken,
    badge_sync_pending: Arc<AtomicBool>,
}

impl CoreProxy {
    pub fn new(paths: AppPaths, custom_data_dir: bool) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(600))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let (space_tx, _) = watch::channel(None);
        Self {
            paths,
            custom_data_dir,
            daemon_bin_override: None,
            session: Arc::new(RwLock::new(None)),
            connect_lock: Arc::new(TokioMutex::new(())),
            http,
            active_space_id: Arc::new(RwLock::new(None)),
            space_tx: Arc::new(space_tx),
            state: Arc::new(RwLock::new(CoreConnectionState::default())),
            cancel: CancellationToken::new(),
            badge_sync_pending: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_daemon_bin(mut self, path: PathBuf) -> Self {
        self.daemon_bin_override = Some(path);
        self
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn connection_state(&self) -> CoreConnectionState {
        self.state
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn set_state(&self, status: &str, session: Option<&ActiveCoreSession>, detail: impl Into<String>) {
        if let Ok(mut g) = self.state.write() {
            g.status = status.to_string();
            if let Some(s) = session {
                g.boot_instance = s.boot_instance.clone();
                g.pid = s.pid;
                g.base_url = s.base_url.clone();
                g.local_endpoint = s.local_endpoint.clone();
            }
            g.detail = detail.into();
        }
    }

    pub fn set_active_space(&self, space_id: &str) {
        let clean = space_id.trim();
        let next = if clean.is_empty() {
            None
        } else {
            Some(clean.to_string())
        };
        if let Ok(mut g) = self.active_space_id.write() {
            *g = next.clone();
        }
        let _ = self.space_tx.send(next);
    }

    pub fn active_space_id(&self) -> Option<String> {
        self.active_space_id.read().ok().and_then(|g| g.clone())
    }

    fn clear_session(&self) {
        if let Ok(mut g) = self.session.write() {
            *g = None;
        }
    }

    /// Disconnect desktop proxy tasks cleanly on window/app exit WITHOUT stopping `one-daemon`
    /// so background WorkOrders, workflows, and cron schedules keep running (`D86` / `A01`).
    pub fn disconnect_only(&self) {
        self.cancel.cancel();
        self.clear_session();
    }

    fn candidate_endpoints(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(rec) = read_core_discovery(&self.paths.runtime_dir) {
            if !rec.local_endpoint.trim().is_empty() {
                out.push(rec.local_endpoint);
            }
        }
        let default_ep = local_channel::resolve_local_endpoint(&self.paths.runtime_dir);
        if !out.iter().any(|e| e == &default_ep) {
            out.push(default_ep);
        }
        out
    }

    async fn try_handshake_existing(&self) -> Option<ActiveCoreSession> {
        for ep in self.candidate_endpoints() {
            if let Ok(info) =
                local_channel::handshake(&ep, Some(&self.paths.data_dir), "One Desktop").await
            {
                return Some(ActiveCoreSession::from_handshake(info, ep));
            }
        }
        None
    }

    /// Discover a live `one-daemon` for `self.paths.data_dir`, or spawn it detached and retry
    /// Protected Local Channel handshake with exponential backoff (`250/500/1000/2000/4000ms`).
    pub async fn ensure_connected(
        &self,
        force_reconnect: bool,
        allow_autostart_if_stopped: bool,
    ) -> AppResult<ActiveCoreSession> {
        if !force_reconnect {
            if let Ok(g) = self.session.read() {
                if let Some(active) = g.as_ref() {
                    return Ok(active.clone());
                }
            }
        }

        let _guard = self.connect_lock.lock().await;
        if !force_reconnect {
            if let Ok(g) = self.session.read() {
                if let Some(active) = g.as_ref() {
                    return Ok(active.clone());
                }
            }
        }

        if let Some(marker) = read_maintenance_marker(&self.paths.runtime_dir) {
            let age = (now_epoch() - marker.created_at).max(0.0);
            if age < 120.0 {
                self.set_state("maintenance", None, marker.reason.clone());
                return Err(AppError::with_detail(
                    "core.maintenance_in_progress",
                    format!("One Core is in maintenance mode ({})", marker.reason),
                ));
            }
        }

        self.set_state("connecting", None, "");

        // 1. Try attaching to an already-running `one-daemon` for this data directory.
        if let Some(sess) = self.try_handshake_existing().await {
            if let Ok(mut g) = self.session.write() {
                *g = Some(sess.clone());
            }
            self.set_state("connected", Some(&sess), "");
            return Ok(sess);
        }

        // 2. Respect explicit user stop unless user explicitly clicked Reconnect.
        if is_stopped_by_user(&self.paths.runtime_dir) && !allow_autostart_if_stopped {
            self.set_state("stopped", None, "Stopped by user");
            return Err(AppError::with_detail(
                "core.stopped_by_user",
                "Local One Core is stopped; reconnect to start it again",
            ));
        }
        if allow_autostart_if_stopped {
            clear_user_stopped_marker(&self.paths.runtime_dir);
        }

        // 3. Spawn `one-daemon` detached so closing One Desktop never kills background Core.
        self.spawn_detached_daemon()?;

        // 4. Retry handshake with exponential backoff [250, 500, 1000, 2000, 4000] ms.
        for &delay_ms in CORE_RECONNECT_BACKOFF_MS {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            if let Some(sess) = self.try_handshake_existing().await {
                if let Ok(mut g) = self.session.write() {
                    *g = Some(sess.clone());
                }
                self.set_state("connected", Some(&sess), "");
                return Ok(sess);
            }
        }

        let detail = format!(
            "Timed out waiting for local one-daemon on {}",
            self.paths.data_dir.display()
        );
        self.set_state("error", None, detail.clone());
        Err(AppError::with_detail("core.startup_timeout", detail))
    }

    fn resolve_daemon_binary(&self) -> AppResult<PathBuf> {
        if let Some(ref explicit) = self.daemon_bin_override {
            if explicit.is_file() {
                return Ok(explicit.clone());
            }
        }
        if let Ok(env_bin) = std::env::var("ONE_DAEMON_BIN") {
            let trimmed = env_bin.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_file() {
                    return Ok(p);
                }
            }
        }

        let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
        let plain_name = format!("one-daemon{exe_suffix}");

        if let Ok(cur_exe) = std::env::current_exe() {
            if let Some(exe_dir) = cur_exe.parent() {
                let mut candidates = vec![
                    exe_dir.join(&plain_name),
                    exe_dir.join("binaries").join(&plain_name),
                ];
                if let Some(parent) = exe_dir.parent() {
                    candidates.push(parent.join("MacOS").join(&plain_name));
                    candidates.push(parent.join("binaries").join(&plain_name));
                }
                if let Ok(entries) = std::fs::read_dir(exe_dir) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if name.starts_with("one-daemon-") && entry.path().is_file() {
                            candidates.push(entry.path());
                        }
                    }
                }
                for cand in candidates {
                    if cand.is_file() {
                        return Ok(cand);
                    }
                }
            }
        }

        Err(AppError::with_detail(
            "core.daemon_binary_not_found",
            "Could not locate bundled one-daemon binary next to One Desktop executable",
        ))
    }

    fn spawn_detached_daemon(&self) -> AppResult<()> {
        let bin = self.resolve_daemon_binary()?;
        let mut cmd = std::process::Command::new(&bin);
        cmd.arg("--host")
            .arg("127.0.0.1")
            .arg("--data-dir")
            .arg(&self.paths.data_dir);
        if !self.custom_data_dir {
            cmd.arg("--allow-legacy-migration");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }

        tracing::info!(
            "[desktop:core_proxy] spawning detached one-daemon `{}` for {}",
            bin.display(),
            self.paths.data_dir.display()
        );
        cmd.spawn().map_err(|e| {
            AppError::with_detail(
                "core.spawn_failed",
                format!("Failed to spawn {}: {e}", bin.display()),
            )
        })?;
        Ok(())
    }

    /// Forward a command from the desktop WebView to local `one-daemon`:
    /// - Host-management & local-only helpers run over the OS-authenticated Protected Local Channel.
    /// - Regular business commands run over loopback HTTP RPC using the short-lived `one_loc_*` token.
    pub async fn call_command(
        &self,
        cmd: &str,
        args: Value,
        space_id: Option<&str>,
    ) -> AppResult<Value> {
        let effective_space = space_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.active_space_id());

        if LOCAL_CHANNEL_ADMIN_COMMANDS.contains(&cmd) {
            let sess = self.ensure_connected(false, false).await?;
            match local_channel::admin_call(
                &sess.local_endpoint,
                cmd,
                args.clone(),
                effective_space.clone(),
            )
            .await
            {
                Ok(v) => return Ok(v),
                Err(err) if is_local_transport_error(&err.code) => {
                    self.clear_session();
                    let fresh = self.ensure_connected(true, false).await?;
                    return local_channel::admin_call(
                        &fresh.local_endpoint,
                        cmd,
                        args,
                        effective_space,
                    )
                    .await;
                }
                Err(err) => return Err(err),
            }
        }

        let sess = self.ensure_connected(false, false).await?;
        match self
            .post_rpc(&sess, cmd, &args, effective_space.as_deref())
            .await
        {
            Ok(v) => Ok(v),
            Err(RpcCallErr::UnauthorizedOrTransport) => {
                self.clear_session();
                let fresh = self.ensure_connected(true, false).await?;
                match self
                    .post_rpc(&fresh, cmd, &args, effective_space.as_deref())
                    .await
                {
                    Ok(v) => Ok(v),
                    Err(RpcCallErr::App(err)) => Err(err),
                    Err(RpcCallErr::UnauthorizedOrTransport) => Err(AppError::with_detail(
                        "core.rpc_unreachable",
                        format!("Failed to reach local One Core for `{cmd}` after reconnect"),
                    )),
                }
            }
            Err(RpcCallErr::App(err)) => Err(err),
        }
    }

    async fn post_rpc(
        &self,
        sess: &ActiveCoreSession,
        cmd: &str,
        args: &Value,
        space_id: Option<&str>,
    ) -> Result<Value, RpcCallErr> {
        let url = format!("{}/api/rpc/{}", sess.base_url.trim_end_matches('/'), cmd);
        let mut req = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {}", sess.session_token))
            .header("Content-Type", "application/json");
        if let Some(sp) = space_id {
            if !sp.is_empty() {
                req = req.header("X-One-Space-Id", sp);
            }
        }
        let resp = req
            .json(args)
            .send()
            .await
            .map_err(|_| RpcCallErr::UnauthorizedOrTransport)?;

        let status = resp.status();
        if status.as_u16() == 401 {
            return Err(RpcCallErr::UnauthorizedOrTransport);
        }
        if status.as_u16() == 204 {
            return Ok(Value::Null);
        }
        let body_bytes = resp
            .bytes()
            .await
            .map_err(|_| RpcCallErr::UnauthorizedOrTransport)?;

        if status.is_success() {
            if body_bytes.is_empty() {
                return Ok(Value::Null);
            }
            let val = serde_json::from_slice::<Value>(&body_bytes).map_err(|e| {
                RpcCallErr::App(AppError::with_detail("core.invalid_json", e.to_string()))
            })?;
            return Ok(val);
        }

        if let Ok(parsed) = serde_json::from_slice::<Value>(&body_bytes) {
            if let Some(err_val) = parsed.get("error") {
                if let Ok(app_err) = serde_json::from_value::<AppError>(err_val.clone()) {
                    return Err(RpcCallErr::App(app_err));
                }
            }
        }
        let text = String::from_utf8_lossy(&body_bytes).into_owned();
        Err(RpcCallErr::App(AppError::with_detail(
            "core.rpc_error",
            format!("HTTP {} for `{cmd}`: {text}", status.as_u16()),
        )))
    }

    /// Explicitly stop the local `one-daemon` over Protected Local Channel (writes `stopped_by_user`
    /// marker so Desktop won't auto-respawn it until the user invokes `reconnect`).
    pub async fn stop_local_core(&self) -> AppResult<CoreConnectionState> {
        let ep = self
            .session
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.local_endpoint.clone()))
            .or_else(|| self.candidate_endpoints().into_iter().next());
        if let Some(endpoint) = ep {
            let _ = local_channel::request_shutdown(&endpoint, "user_stop").await;
        }
        self.clear_session();
        self.set_state("stopped", None, "Stopped by user");
        Ok(self.connection_state())
    }

    /// Ask local `one-daemon` to enter maintenance mode and shut down cleanly, waiting until
    /// `one.lock` is released so desktop updates can overwrite binaries safely without DB locks.
    pub async fn prepare_core_for_update(&self) -> AppResult<()> {
        if let Some(sess) = self.try_handshake_existing().await {
            let _ = local_channel::prepare_maintenance(&sess.local_endpoint, "app_update").await;
        }
        self.clear_session();
        self.set_state("maintenance", None, "Preparing for update");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if let Ok(probe_lock) = DirectoryLock::acquire(&self.paths.data_dir) {
                drop(probe_lock);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(())
    }

    /// Start the single background WebSocket bridge subscribing to `one-daemon` domain events,
    /// forwarding them to the Tauri WebView (`"domain-event"`), emitting `resync_required` on
    /// reconnect, and syncing the native OS Dock/Taskbar unread badge (0 direct SQLite!).
    pub fn start_event_bridge(&self, app: AppHandle) {
        let proxy = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut backoff_idx = 0usize;
            let mut had_connected_once = false;

            loop {
                if proxy.cancel.is_cancelled() {
                    break;
                }

                let sess = match proxy.ensure_connected(false, false).await {
                    Ok(s) => s,
                    Err(err) => {
                        if err.code == "core.stopped_by_user" || err.code == "core.maintenance_in_progress" {
                            tokio::select! {
                                _ = proxy.cancel.cancelled() => break,
                                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                            }
                        }
                        let delay = CORE_RECONNECT_BACKOFF_MS[backoff_idx.min(CORE_RECONNECT_BACKOFF_MS.len() - 1)];
                        backoff_idx = (backoff_idx + 1).min(CORE_RECONNECT_BACKOFF_MS.len() - 1);
                        tokio::select! {
                            _ = proxy.cancel.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_millis(delay)) => continue,
                        }
                    }
                };

                match proxy.run_single_ws_session(&app, &sess, had_connected_once).await {
                    Ok(()) => {
                        had_connected_once = true;
                        backoff_idx = 0;
                    }
                    Err(err) => {
                        tracing::debug!("[desktop:core_proxy] WS bridge disconnected: {}", err);
                        proxy.clear_session();
                        let delay = CORE_RECONNECT_BACKOFF_MS[backoff_idx.min(CORE_RECONNECT_BACKOFF_MS.len() - 1)];
                        backoff_idx = (backoff_idx + 1).min(CORE_RECONNECT_BACKOFF_MS.len() - 1);
                        tokio::select! {
                            _ = proxy.cancel.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                        }
                    }
                }
            }
        });
    }

    async fn fetch_ws_ticket(&self, sess: &ActiveCoreSession) -> AppResult<String> {
        let url = format!("{}/api/auth/ws-ticket", sess.base_url.trim_end_matches('/'));
        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {}", sess.session_token))
            .send()
            .await
            .map_err(|e| AppError::with_detail("core.ws_ticket_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Err(AppError::with_detail(
                "core.ws_ticket_failed",
                format!("HTTP {}", resp.status().as_u16()),
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| AppError::with_detail("core.ws_ticket_failed", e.to_string()))?;
        body.get("ticket")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| AppError::with_detail("core.ws_ticket_failed", "Missing ticket field"))
    }

    fn schedule_dock_badge_sync(&self, app: AppHandle) {
        if self.badge_sync_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let proxy = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            proxy.badge_sync_pending.store(false, Ordering::SeqCst);
            if let Ok(val) = proxy
                .call_command("cmd_list_unread_counts", json!({}), None)
                .await
            {
                if let Some(total) = val.get("total_unread").and_then(Value::as_i64) {
                    sync_unread_badge(&app, total);
                }
            }
        });
    }

    async fn run_single_ws_session(
        &self,
        app: &AppHandle,
        sess: &ActiveCoreSession,
        was_reconnect: bool,
    ) -> AppResult<()> {
        let ticket = self.fetch_ws_ticket(sess).await?;
        let host_port = sess
            .base_url
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or("127.0.0.1:18765")
            .to_string();

        let mut stream = TcpStream::connect(&host_port).await.map_err(|e| {
            AppError::with_detail("core.ws_connect_failed", format!("{host_port}: {e}"))
        })?;
        let _ = stream.set_nodelay(true);

        let mut nonce = [0u8; 16];
        rand::rng().fill(&mut nonce[..]);
        let ws_key = base64::engine::general_purpose::STANDARD.encode(nonce);
        let expected_accept = compute_accept_key(&ws_key);

        let active_space = self.active_space_id();
        let target = match active_space.as_deref() {
            Some(sp) if !sp.is_empty() => format!("/api/ws/events?ticket={ticket}&space_id={sp}"),
            _ => format!("/api/ws/events?ticket={ticket}"),
        };
        let req = format!(
            "GET {target} HTTP/1.1\r\n\
             Host: {host_port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await?;

        let mut read_buf = Vec::<u8>::with_capacity(4096);
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = read_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if read_buf.len() > 16 * 1024 {
                return Err(AppError::with_detail("core.ws_handshake_failed", "Header too large"));
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(AppError::with_detail("core.ws_handshake_failed", "Unexpected EOF"));
            }
            read_buf.extend_from_slice(&tmp[..n]);
        };
        let head_str = String::from_utf8_lossy(&read_buf[..header_end]).to_string();
        read_buf.drain(..header_end);
        if !head_str.contains(" 101 ") || !head_str.contains(&expected_accept) {
            return Err(AppError::with_detail(
                "core.ws_handshake_failed",
                "Core did not accept WebSocket upgrade",
            ));
        }

        // Sync initial Dock badge and notify WebView to resync after reconnect (A205/A267).
        self.schedule_dock_badge_sync(app.clone());
        if was_reconnect {
            let space_id = self.active_space_id().unwrap_or_default();
            let _ = app.emit(
                "domain-event",
                &json!({
                    "event": "resync_required",
                    "data": {
                        "space_id": space_id,
                        "reason": "core_reconnected"
                    }
                }),
            );
        }

        let mut space_rx = self.space_tx.subscribe();
        let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
        heartbeat.tick().await;

        loop {
            while let Some(frame) = try_decode_frame(&mut read_buf) {
                match frame.opcode {
                    0x1 => {
                        if let Ok(val) = serde_json::from_slice::<Value>(&frame.payload) {
                            let ev_name = val.get("event").and_then(Value::as_str).unwrap_or("");
                            if ev_name != "pong" && !ev_name.is_empty() {
                                let _ = app.emit("domain-event", &val);
                                if matches!(
                                    ev_name,
                                    "message_created" | "room_read" | "rooms_changed" | "room_updated"
                                ) {
                                    self.schedule_dock_badge_sync(app.clone());
                                }
                            }
                        }
                    }
                    0x8 => return Err(AppError::with_detail("core.ws_closed", "Core closed WS")),
                    0x9 => {
                        let pong = encode_masked_frame(0xA, &frame.payload);
                        stream.write_all(&pong).await?;
                    }
                    _ => {}
                }
            }
            if read_buf.len() > MAX_WS_FRAME_BYTES {
                return Err(AppError::with_detail("core.ws_frame_overflow", "WS buffer overflow"));
            }

            tokio::select! {
                _ = self.cancel.cancelled() => {
                    let _ = stream.write_all(&encode_masked_frame(0x8, &[])).await;
                    return Ok(());
                }
                changed = space_rx.changed() => {
                    if changed.is_ok() {
                        let next_sp = { space_rx.borrow().clone() };
                        if let Some(sp) = next_sp {
                            let payload = json!({ "action": "subscribe_space", "space_id": sp }).to_string();
                            let frame = encode_masked_frame(0x1, payload.as_bytes());
                            stream.write_all(&frame).await?;
                        }
                    }
                }
                _ = heartbeat.tick() => {
                    let ping = encode_masked_frame(0x1, br#"{"action":"ping"}"#);
                    stream.write_all(&ping).await?;
                }
                read_res = stream.read(&mut tmp) => {
                    match read_res {
                        Ok(0) => return Err(AppError::with_detail("core.ws_eof", "Core WS EOF")),
                        Ok(n) => read_buf.extend_from_slice(&tmp[..n]),
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
    }
}

enum RpcCallErr {
    UnauthorizedOrTransport,
    App(AppError),
}

fn is_local_transport_error(code: &str) -> bool {
    matches!(
        code,
        "local_channel.unreachable" | "local_channel.connect_failed" | "local_channel.eof"
    )
}

#[cfg(test)]
#[path = "core_proxy_tests.rs"]
mod tests;
