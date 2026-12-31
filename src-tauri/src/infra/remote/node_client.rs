use base64::Engine;
use rand::RngExt;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_rustls::TlsConnector;

use crate::application::AppServices;
use crate::domain::provider::ProviderTurnResult;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::registry::list_providers_with_context;
use crate::infra::providers::{LocalProviderContext, StreamCallback};
use crate::infra::remote::auth::resolve_node_identity;
use crate::infra::remote::node_protocol::{
    EdgeToHubMessage, HubToEdgeMessage, RemoteTurnPayload,
};
use crate::infra::remote::ws_protocol::{
    compute_accept_key, encode_masked_frame, try_decode_frame, MAX_WS_FRAME_BYTES,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::{default_workspace_dir, expand_tilde};

const EDGE_JOIN_FILE: &str = "edge_join.json";
const HEARTBEAT_INTERVAL_SECS: u64 = 15;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeJoinCredentials {
    pub hub_url: String,
    #[serde(default)]
    pub hub_name: String,
    pub device_id: String,
    pub device_token: String,
    pub node_name: String,
}

#[derive(Debug, Clone)]
pub enum EdgeLoopEvent {
    Connecting,
    Connected {
        hub_name: String,
        providers: Vec<String>,
    },
    Disconnected {
        error: String,
    },
}

pub type EdgeStatusCallback = Arc<dyn Fn(EdgeLoopEvent) + Send + Sync>;

#[derive(Debug, Deserialize)]
struct PairResponseWire {
    device_id: String,
    device_token: String,
    #[serde(default)]
    node_name: String,
}

#[derive(Debug, Deserialize)]
struct WsTicketResponseWire {
    ticket: String,
}

/// Optional test hook allowing offline E2E tests to run a deterministic turn handler without CLI binaries.
pub type CustomEdgeExecutor = Arc<
    dyn Fn(
            RemoteTurnPayload,
            StreamCallback,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProviderTurnResult> + Send>>
        + Send
        + Sync,
>;

/// Load previously persisted Hub join credentials from `<data_dir>/edge_join.json`.
pub fn load_edge_join_credentials(data_dir: &Path) -> Option<EdgeJoinCredentials> {
    let raw = std::fs::read_to_string(data_dir.join(EDGE_JOIN_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persist Hub join credentials so future restarts reconnect automatically.
pub fn save_edge_join_credentials(data_dir: &Path, creds: &EdgeJoinCredentials) -> AppResult<()> {
    let raw = serde_json::to_string_pretty(creds)?;
    std::fs::write(data_dir.join(EDGE_JOIN_FILE), raw)?;
    Ok(())
}

/// Remove persisted Hub join credentials when leaving a remote cluster.
pub fn delete_edge_join_credentials(data_dir: &Path) -> AppResult<()> {
    let path = data_dir.join(EDGE_JOIN_FILE);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Pair this Edge Machine with a remote Hub via `POST /api/auth/pair` using a 5-min pairing code.
pub async fn pair_edge_with_hub(
    hub_url: &str,
    pairing_code: &str,
    node_name: &str,
) -> AppResult<EdgeJoinCredentials> {
    let clean_hub = normalize_http_base(hub_url)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| AppError::internal(e.to_string()))?;

    let resp = client
        .post(format!("{clean_hub}/api/auth/pair"))
        .json(&serde_json::json!({
            "pairing_code": pairing_code.trim(),
            "device_name": node_name.trim(),
        }))
        .send()
        .await
        .map_err(|e| AppError::with_detail("remote.join_failed", format!("Pair request failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(AppError::with_detail(
            "remote.join_failed",
            format!("Hub rejected pairing code (HTTP {status}): {text}"),
        ));
    }
    let parsed: PairResponseWire = resp
        .json()
        .await
        .map_err(|e| AppError::with_detail("remote.join_failed", e.to_string()))?;

    Ok(EdgeJoinCredentials {
        hub_url: clean_hub,
        hub_name: parsed.node_name.trim().to_string(),
        device_id: parsed.device_id,
        device_token: parsed.device_token,
        node_name: node_name.trim().to_string(),
    })
}

/// Run the persistent Edge Node worker loop connecting to the Hub (`ws://` or `wss://`),
/// auto-reconnecting with exponential backoff, sending 15s heartbeats, and executing Hub-dispatched
/// Agent turns locally on this machine until `shutdown_rx` fires.
pub async fn run_edge_node_loop(
    creds: EdgeJoinCredentials,
    services: AppServices,
    custom_executor: Option<CustomEdgeExecutor>,
    shutdown_rx: oneshot::Receiver<()>,
) {
    run_edge_node_loop_with_status(creds, services, custom_executor, None, shutdown_rx).await;
}

pub async fn run_edge_node_loop_with_status(
    creds: EdgeJoinCredentials,
    services: AppServices,
    custom_executor: Option<CustomEdgeExecutor>,
    on_status: Option<EdgeStatusCallback>,
    mut shutdown_rx: oneshot::Receiver<()>,
) {
    let emit_status = |ev: EdgeLoopEvent| {
        if let Some(cb) = on_status.as_ref() {
            cb(ev);
        }
    };
    let (node_id, detected_name) = resolve_node_identity(&services.paths.data_dir);
    let node_name = if creds.node_name.trim().is_empty() {
        detected_name
    } else {
        creds.node_name.clone()
    };

    let mut retry_delay_secs = 1u64;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .expect("reqwest client");

    loop {
        if shutdown_rx.try_recv().is_ok() {
            break;
        }

        emit_status(EdgeLoopEvent::Connecting);

        let ticket = match fetch_ws_ticket(&client, &creds.hub_url, &creds.device_token).await {
            Ok(t) => t,
            Err(err) => {
                tracing::warn!(
                    "[remote:edge] failed to fetch WS ticket from {}: {} (retrying in {}s)",
                    creds.hub_url,
                    err,
                    retry_delay_secs
                );
                emit_status(EdgeLoopEvent::Disconnected {
                    error: err.to_string(),
                });
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    _ = tokio::time::sleep(Duration::from_secs(retry_delay_secs)) => {}
                }
                retry_delay_secs = (retry_delay_secs * 2).min(15);
                continue;
            }
        };

        let mut ws = match connect_ws_client(&creds.hub_url, &ticket).await {
            Ok(conn) => conn,
            Err(err) => {
                tracing::warn!(
                    "[remote:edge] WS connect to {} failed: {} (retrying in {}s)",
                    creds.hub_url,
                    err,
                    retry_delay_secs
                );
                emit_status(EdgeLoopEvent::Disconnected {
                    error: err.to_string(),
                });
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    _ = tokio::time::sleep(Duration::from_secs(retry_delay_secs)) => {}
                }
                retry_delay_secs = (retry_delay_secs * 2).min(15);
                continue;
            }
        };

        retry_delay_secs = 1;
        let providers = probe_local_provider_ids(&services).await;
        let default_cwd = services
            .settings
            .get()
            .map(|s| s.default_workspace)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(default_workspace_dir);

        let reg = EdgeToHubMessage::Register {
            node_id: node_id.clone(),
            node_name: node_name.clone(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            providers: providers.clone(),
            default_cwd,
        };
        if send_edge_msg(&mut ws, &reg).await.is_err() {
            emit_status(EdgeLoopEvent::Disconnected {
                error: "Failed to register with Hub".to_string(),
            });
            continue;
        }

        emit_status(EdgeLoopEvent::Connected {
            hub_name: creds.hub_name.clone(),
            providers: providers.clone(),
        });

        tracing::info!(
            "[remote:edge] connected to hub {} as `{}` ({})",
            creds.hub_url,
            node_name,
            node_id
        );

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<EdgeToHubMessage>();
        let active_jobs: Arc<Mutex<HashMap<String, AbortHandle>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut hb_ticker = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
        hb_ticker.tick().await;

        let mut tmp = [0u8; 8192];
        let mut should_exit = false;

        loop {
            while let Some(frame) = try_decode_frame(&mut ws.read_buf) {
                match frame.opcode {
                    0x8 => {
                        let _ = ws.write_all(&encode_masked_frame(0x8, &[])).await;
                        break;
                    }
                    0x9 => {
                        if ws.write_all(&encode_masked_frame(0xA, &frame.payload)).await.is_err() {
                            break;
                        }
                    }
                    0x1 => {
                        if let Ok(text) = std::str::from_utf8(&frame.payload) {
                            if let Ok(hub_msg) = serde_json::from_str::<HubToEdgeMessage>(text) {
                                if let HubToEdgeMessage::Registered {
                                    ref hub_node_name, ..
                                } = hub_msg
                                {
                                    emit_status(EdgeLoopEvent::Connected {
                                        hub_name: hub_node_name.clone(),
                                        providers: providers.clone(),
                                    });
                                }
                                handle_hub_message(
                                    hub_msg,
                                    &services,
                                    &custom_executor,
                                    &out_tx,
                                    &active_jobs,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }

            tokio::select! {
                _ = &mut shutdown_rx => {
                    let _ = ws.write_all(&encode_masked_frame(0x8, &[])).await;
                    should_exit = true;
                    break;
                }
                maybe_out = out_rx.recv() => {
                    match maybe_out {
                        Some(msg) => {
                            if send_edge_msg(&mut ws, &msg).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = hb_ticker.tick() => {
                    let count = active_jobs.lock().unwrap_or_else(|e| e.into_inner()).len();
                    let hb = EdgeToHubMessage::Heartbeat {
                        active_jobs: count,
                        providers: providers.clone(),
                    };
                    if send_edge_msg(&mut ws, &hb).await.is_err() {
                        break;
                    }
                }
                read_res = ws.read(&mut tmp) => {
                    match read_res {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            ws.read_buf.extend_from_slice(&tmp[..n]);
                            if ws.read_buf.len() > MAX_WS_FRAME_BYTES {
                                break;
                            }
                        }
                    }
                }
            }
        }

        // Cancel any lingering jobs if we're shutting down.
        if should_exit {
            let handles: Vec<AbortHandle> = active_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .map(|(_, h)| h)
                .collect();
            for h in handles {
                h.abort();
            }
            break;
        }

        emit_status(EdgeLoopEvent::Disconnected {
            error: format!("Disconnected from {}; reconnecting...", creds.hub_url),
        });
        tracing::warn!(
            "[remote:edge] disconnected from hub {}; reconnecting in {}s...",
            creds.hub_url,
            retry_delay_secs
        );
        tokio::select! {
            _ = &mut shutdown_rx => break,
            _ = tokio::time::sleep(Duration::from_secs(retry_delay_secs)) => {}
        }
        retry_delay_secs = (retry_delay_secs * 2).min(15);
    }
}

fn handle_hub_message(
    msg: HubToEdgeMessage,
    services: &AppServices,
    custom_executor: &Option<CustomEdgeExecutor>,
    out_tx: &mpsc::UnboundedSender<EdgeToHubMessage>,
    active_jobs: &Arc<Mutex<HashMap<String, AbortHandle>>>,
) {
    match msg {
        HubToEdgeMessage::Registered {
            hub_node_id,
            hub_node_name,
        } => {
            tracing::info!(
                "[remote:edge] registered with hub `{}` ({})",
                hub_node_name,
                hub_node_id
            );
        }
        HubToEdgeMessage::Pong => {}
        HubToEdgeMessage::CancelTurn { job_id } => {
            if let Some(handle) = active_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&job_id)
            {
                tracing::info!("[remote:edge] cancelling remote job `{}`", job_id);
                handle.abort();
            }
        }
        HubToEdgeMessage::RunTurn { payload } => {
            let job_id = payload.job_id.clone();
            let svc = services.clone();
            let custom = custom_executor.clone();
            let tx = out_tx.clone();
            let jobs_map = active_jobs.clone();
            let job_id_for_task = job_id.clone();

            let handle = tokio::spawn(async move {
                let tx_stream = tx.clone();
                let jid_stream = job_id_for_task.clone();
                let on_stream: StreamCallback = Arc::new(move |progress| {
                    let _ = tx_stream.send(EdgeToHubMessage::TurnStream {
                        job_id: jid_stream.clone(),
                        progress,
                    });
                });

                let result = if let Some(exec) = custom {
                    exec(*payload, on_stream).await
                } else {
                    execute_turn_locally_on_edge(&svc, *payload, on_stream).await
                };

                jobs_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&job_id_for_task);
                let _ = tx.send(EdgeToHubMessage::TurnResult {
                    job_id: job_id_for_task,
                    result,
                });
            })
            .abort_handle();

            active_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(job_id, handle);
        }
    }
}

async fn execute_turn_locally_on_edge(
    services: &AppServices,
    mut payload: RemoteTurnPayload,
    on_stream: StreamCallback,
) -> ProviderTurnResult {
    // Clear `node_id` so `run_provider_turn` executes strictly on THIS edge machine.
    payload.agent.node_id.clear();

    // Adapt `room.cwd` safely to this edge machine's filesystem.
    let edge_default_ws = services
        .settings
        .get()
        .map(|s| s.default_workspace)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_workspace_dir);
    payload.room.cwd = resolve_edge_cwd(
        &payload.agent.default_cwd,
        &payload.room.cwd,
        &edge_default_ws,
    );

    let settings = services.settings.get().unwrap_or_else(|_| {
        crate::domain::settings::AppSettings::with_defaults(&edge_default_ws)
    });
    let local_ctx = LocalProviderContext {
        sidecar: services.local_runtime.sidecar().clone(),
        runtime_dir: Some(services.paths.runtime_dir.clone()),
        ollama_base_url: settings.ollama_base_url,
        builtin_default_model: settings.builtin_model_id,
        acp_agents: settings.acp_agents,
        provider_configs: settings.provider_configs,
        json_schema: None,
        platform_mcp: None,
        interaction_handler: None,
        interaction_ctx: None,
        runtime_pool: Some(services.runtime_pool.clone()),
        persistent_slot_key: Some(format!(
            "slot:edge:{}:{}",
            payload.room.id, payload.agent.id
        )),
    };

    let edge_ctrl = TurnControl::standalone(
        format!("edge_turn_{}_{}", payload.room.id, payload.agent.id),
        payload.room.space_id.clone(),
    );
    run_provider_turn_controlled(
        &payload.provider,
        &payload.agent,
        &payload.room,
        &payload.prompt,
        &payload.session_id,
        &payload.fork_from_session_id,
        &payload.recent_messages,
        payload.timeout_secs,
        Some(&local_ctx),
        Some(on_stream),
        &edge_ctrl,
    )
    .await
}

fn resolve_edge_cwd(agent_cwd: &str, room_cwd: &str, fallback_ws: &str) -> String {
    for cand in [agent_cwd, room_cwd, fallback_ws] {
        let trimmed = cand.trim();
        if trimmed.is_empty() {
            continue;
        }
        let expanded = expand_tilde(trimmed);
        if expanded.is_dir() {
            return expanded.to_string_lossy().into_owned();
        }
    }
    default_workspace_dir()
}

async fn probe_local_provider_ids(services: &AppServices) -> Vec<String> {
    let svc = services.clone();
    tokio::task::spawn_blocking(move || {
        let Ok(st) = svc.settings.get() else {
            return Vec::new();
        };
        list_providers_with_context(
            Some(svc.local_runtime.sidecar()),
            Some(&svc.paths.runtime_dir),
            &st.ollama_base_url,
            &st.acp_agents,
            Some(&st.provider_configs),
        )
        .into_iter()
        .filter(|p| p.available || p.installed)
        .map(|p| p.id)
        .collect()
    })
    .await
    .unwrap_or_default()
}

async fn fetch_ws_ticket(
    client: &reqwest::Client,
    hub_url: &str,
    device_token: &str,
) -> AppResult<String> {
    let resp = client
        .post(format!("{hub_url}/api/auth/ws-ticket"))
        .header("Authorization", format!("Bearer {device_token}"))
        .send()
        .await
        .map_err(|e| AppError::with_detail("remote.ticket_failed", e.to_string()))?;
    if !resp.status().is_success() {
        return Err(AppError::with_detail(
            "remote.ticket_failed",
            format!("HTTP {} requesting WS ticket", resp.status()),
        ));
    }
    let body: WsTicketResponseWire = resp
        .json()
        .await
        .map_err(|e| AppError::with_detail("remote.ticket_failed", e.to_string()))?;
    Ok(body.ticket)
}

enum ClientTransport {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

struct WsClientConn {
    io: ClientTransport,
    read_buf: Vec<u8>,
}

impl WsClientConn {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match &mut self.io {
            ClientTransport::Plain(s) => s.read(buf).await,
            ClientTransport::Tls(s) => s.read(buf).await,
        }
    }

    async fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        match &mut self.io {
            ClientTransport::Plain(s) => s.write_all(data).await,
            ClientTransport::Tls(s) => s.write_all(data).await,
        }
    }
}

async fn send_edge_msg(ws: &mut WsClientConn, msg: &EdgeToHubMessage) -> std::io::Result<()> {
    let json = serde_json::to_string(msg).unwrap_or_else(|_| "{}".to_string());
    ws.write_all(&encode_masked_frame(0x1, json.as_bytes())).await
}

async fn connect_ws_client(hub_url: &str, ticket: &str) -> AppResult<WsClientConn> {
    let parsed = parse_hub_endpoint(hub_url)?;
    let tcp = TcpStream::connect((parsed.host.as_str(), parsed.port))
        .await
        .map_err(|e| AppError::with_detail("remote.ws_connect_failed", e.to_string()))?;
    let _ = tcp.set_nodelay(true);

    let io = if parsed.use_tls {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let config = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|e| AppError::internal(e.to_string()))?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(config));
        let server_name = ServerName::try_from(parsed.host.clone())
            .map_err(|e| AppError::with_detail("remote.invalid_host", e.to_string()))?;
        let tls = connector
            .connect(server_name, tcp)
            .await
            .map_err(|e| AppError::with_detail("remote.tls_failed", e.to_string()))?;
        ClientTransport::Tls(Box::new(tls))
    } else {
        ClientTransport::Plain(tcp)
    };

    let mut key_bytes = [0u8; 16];
    rand::rng().fill(&mut key_bytes[..]);
    let ws_key = base64::engine::general_purpose::STANDARD.encode(key_bytes);
    let expected_accept = compute_accept_key(&ws_key);

    let host_header = if (parsed.use_tls && parsed.port == 443)
        || (!parsed.use_tls && parsed.port == 80)
    {
        parsed.host.clone()
    } else {
        format!("{}:{}", parsed.host, parsed.port)
    };
    let req_path = format!("{}/api/ws/node?ticket={ticket}", parsed.base_path);
    let handshake = format!(
        "GET {req_path} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {ws_key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );

    let mut conn = WsClientConn {
        io,
        read_buf: Vec::with_capacity(4096),
    };
    conn.write_all(handshake.as_bytes())
        .await
        .map_err(|e| AppError::with_detail("remote.ws_handshake_failed", e.to_string()))?;

    let mut tmp = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = conn.read_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = conn
            .read(&mut tmp)
            .await
            .map_err(|e| AppError::with_detail("remote.ws_handshake_failed", e.to_string()))?;
        if n == 0 {
            return Err(AppError::with_detail(
                "remote.ws_handshake_failed",
                "Hub closed connection during WS upgrade",
            ));
        }
        conn.read_buf.extend_from_slice(&tmp[..n]);
        if conn.read_buf.len() > 16 * 1024 {
            return Err(AppError::with_detail(
                "remote.ws_handshake_failed",
                "Oversized HTTP upgrade response",
            ));
        }
    };

    let head_str = String::from_utf8_lossy(&conn.read_buf[..header_end]).to_string();
    conn.read_buf.drain(..header_end);

    let first_line = head_str.lines().next().unwrap_or("");
    if !first_line.contains(" 101 ") {
        return Err(AppError::with_detail(
            "remote.ws_handshake_failed",
            format!("Expected 101 Switching Protocols, got: {first_line}"),
        ));
    }
    if !head_str.contains(&expected_accept) {
        return Err(AppError::with_detail(
            "remote.ws_handshake_failed",
            "Sec-WebSocket-Accept verification failed",
        ));
    }

    Ok(conn)
}

struct ParsedEndpoint {
    use_tls: bool,
    host: String,
    port: u16,
    base_path: String,
}

fn normalize_http_base(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::invalid("remote.invalid_hub_url"));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Ok(trimmed.to_string())
    } else if trimmed.starts_with("ws://") {
        Ok(format!("http://{}", &trimmed[5..]))
    } else if trimmed.starts_with("wss://") {
        Ok(format!("https://{}", &trimmed[6..]))
    } else if trimmed.starts_with("127.0.0.1") || trimmed.starts_with("localhost") {
        Ok(format!("http://{trimmed}"))
    } else {
        Ok(format!("https://{trimmed}"))
    }
}

fn parse_hub_endpoint(raw: &str) -> AppResult<ParsedEndpoint> {
    let norm = normalize_http_base(raw)?;
    let (use_tls, rest) = if let Some(r) = norm.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = norm.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(AppError::invalid("remote.invalid_hub_url"));
    };

    let (authority, path_part) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{}", p.trim_end_matches('/'))),
        None => (rest, String::new()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| AppError::invalid("remote.invalid_hub_url"))?,
        ),
        _ => (authority.to_string(), if use_tls { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err(AppError::invalid("remote.invalid_hub_url"));
    }
    Ok(ParsedEndpoint {
        use_tls,
        host,
        port,
        base_path: path_part,
    })
}

pub fn edge_join_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(EDGE_JOIN_FILE)
}
