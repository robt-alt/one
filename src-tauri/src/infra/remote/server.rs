use bytes::Bytes;
use http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::application::AppServices;
use crate::domain::remote::{JoinHubClusterInput, SaveNamedTunnelConfigInput};
use crate::infra::remote::auth::RemoteAuthManager;
use crate::infra::remote::cors::{evaluate_origin, load_configured_allowed_origins, OriginDecision};
use crate::infra::remote::edge_manager::ManagedEdgeWorker;
use crate::infra::remote::node_hub::NodeHub;
use crate::infra::remote::rpc_dispatch;
use crate::infra::remote::static_files::serve_spa_asset;
use crate::infra::remote::tunnel::ManagedTunnelManager;
use crate::infra::remote::upload_guard::serve_authorized_upload;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use crate::infra::remote::ws_protocol::{compute_accept_key, serve_ws_stream_with_cancel};
use crate::shared::error::AppError;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_RPC_BODY_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
struct GatewayState {
    services: AppServices,
    auth: Arc<RemoteAuthManager>,
    ws_bus: BroadcastEventBus,
    tunnel: ManagedTunnelManager,
    node_hub: NodeHub,
    edge_worker: ManagedEdgeWorker,
    dist_dir: Option<PathBuf>,
    port: u16,
    allowed_origins: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct StartTunnelRequest {
    #[serde(default)]
    mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RemoveNodeRequest {
    node_id: String,
}

struct ParsedHttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    keep_alive: bool,
}

struct HttpResp {
    status: StatusCode,
    content_type: String,
    extra_headers: Vec<(String, String)>,
    body: Bytes,
}

#[derive(Debug, Deserialize)]
struct PairRequest {
    pairing_code: String,
    #[serde(default)]
    device_name: String,
}

#[derive(Debug, Deserialize)]
struct PairingOfferRequest {
    #[serde(default)]
    public_base_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RevokeDeviceRequest {
    device_id: String,
}

/// Start the embedded HTTP/1.1 + WebSocket Remote Gateway server (`t3code`-style single port
/// serving both `/api/*` and the built mobile PWA `dist/`).
pub async fn start_gateway_server(
    bind_host: &str,
    preferred_port: u16,
    fallback_ephemeral: bool,
    services: AppServices,
    auth: Arc<RemoteAuthManager>,
    ws_bus: BroadcastEventBus,
    tunnel: ManagedTunnelManager,
    node_hub: NodeHub,
    edge_worker: ManagedEdgeWorker,
    dist_dir: Option<PathBuf>,
) -> std::io::Result<(SocketAddr, oneshot::Sender<()>)> {
    let cancel = CancellationToken::new();
    let tracker = TaskTracker::new();
    let (addr, tx) = start_gateway_server_tracked(
        bind_host,
        preferred_port,
        fallback_ephemeral,
        services,
        auth,
        ws_bus,
        tunnel,
        node_hub,
        edge_worker,
        dist_dir,
        cancel,
        &tracker,
    )
    .await?;
    Ok((addr, tx))
}

/// Start the embedded HTTP/1.1 + WebSocket Remote Gateway server with explicit `CancellationToken`
/// and `TaskTracker` ownership so `CoreRuntime::shutdown()` drains all listeners & active sockets
/// cleanly before closing SQLite (`T-P0-05` / `N-P1-01`).
#[allow(clippy::too_many_arguments)]
pub async fn start_gateway_server_tracked(
    bind_host: &str,
    preferred_port: u16,
    fallback_ephemeral: bool,
    services: AppServices,
    auth: Arc<RemoteAuthManager>,
    ws_bus: BroadcastEventBus,
    tunnel: ManagedTunnelManager,
    node_hub: NodeHub,
    edge_worker: ManagedEdgeWorker,
    dist_dir: Option<PathBuf>,
    cancel: CancellationToken,
    tracker: &TaskTracker,
) -> std::io::Result<(SocketAddr, oneshot::Sender<()>)> {
    let listener = match TcpListener::bind((bind_host, preferred_port)).await {
        Ok(l) => l,
        Err(err) if fallback_ephemeral && preferred_port != 0 => {
            tracing::warn!(
                "[remote:gateway] port {} busy ({}), binding ephemeral port instead",
                preferred_port,
                err
            );
            TcpListener::bind((bind_host, 0)).await?
        }
        Err(err) => return Err(err),
    };
    let local_addr = listener.local_addr()?;
    let state = Arc::new(GatewayState {
        services,
        auth,
        ws_bus,
        tunnel,
        node_hub,
        edge_worker,
        dist_dir,
        port: local_addr.port(),
        allowed_origins: load_configured_allowed_origins(),
    });

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let conn_tracker = tracker.clone();
    let server_cancel = cancel.clone();

    tracker.spawn(async move {
        loop {
            tokio::select! {
                _ = server_cancel.cancelled() => {
                    tracing::info!("[remote:gateway] shutting down on {} (cancelled)", local_addr);
                    break;
                }
                _ = &mut shutdown_rx => {
                    tracing::info!("[remote:gateway] shutting down on {}", local_addr);
                    server_cancel.cancel();
                    break;
                }
                accept_res = listener.accept() => {
                    let Ok((stream, peer)) = accept_res else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let st = state.clone();
                    let conn_cancel = server_cancel.clone();
                    conn_tracker.spawn(async move {
                        handle_connection(stream, peer, st, conn_cancel).await;
                    });
                }
            }
        }
    });

    Ok((local_addr, shutdown_tx))
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    state: Arc<GatewayState>,
    cancel: CancellationToken,
) {
    let mut read_buf = Vec::<u8>::with_capacity(4096);

    loop {
        let req = tokio::select! {
            _ = cancel.cancelled() => return,
            res = read_http_request(&mut stream, &mut read_buf) => match res {
                Ok(Some(r)) => r,
                Ok(None) => return,
                Err(status) => {
                    let resp = json_resp(
                        status,
                        &json!({ "error": { "code": "remote.bad_request", "detail": status.canonical_reason().unwrap_or("Bad Request") } }),
                    );
                    let _ = write_http_response(&mut stream, &resp, false, &OriginDecision::NoOrigin).await;
                    return;
                }
            }
        };

        let (path, query) = split_target(&req.target);
        let origin_decision = evaluate_origin(
            req.headers.get("origin").map(String::as_str),
            req.headers.get("host").map(String::as_str),
            req.headers.get("x-forwarded-proto").map(String::as_str),
            state.tunnel.active_public_url().as_deref(),
            &state.allowed_origins,
            state.port,
        );

        // WebSocket upgrade paths hand ownership of `TcpStream` directly to RFC 6455 loops.
        if req.method == "GET" && (path == "/api/ws/events" || path == "/api/ws/node") {
            if origin_decision == OriginDecision::Denied {
                let resp = app_error_resp(
                    StatusCode::FORBIDDEN,
                    &AppError::with_detail("remote.origin_forbidden", "Browser origin is not allowed"),
                );
                let _ = write_http_response(&mut stream, &resp, false, &origin_decision).await;
                return;
            }
            let ticket = extract_query_param(query, "ticket").unwrap_or_default();
            let device = match state.auth.consume_ws_ticket(&ticket) {
                Ok(dev) => dev,
                Err(err) => {
                    let resp = app_error_resp(StatusCode::UNAUTHORIZED, &err);
                    let _ = write_http_response(&mut stream, &resp, false, &origin_decision).await;
                    return;
                }
            };
            let Some(ws_key) = req.headers.get("sec-websocket-key") else {
                let resp = json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": { "code": "remote.invalid_ws", "detail": "Missing Sec-WebSocket-Key" } }),
                );
                let _ = write_http_response(&mut stream, &resp, false, &origin_decision).await;
                return;
            };
            let accept_key = compute_accept_key(ws_key);
            let handshake = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept_key}\r\n\r\n"
            );
            if stream.write_all(handshake.as_bytes()).await.is_err() {
                return;
            }
            if path == "/api/ws/node" {
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = state.node_hub.clone().serve_node_ws(stream, read_buf, device) => {}
                }
            } else {
                let subscribed_space = extract_query_param(query, "space_id")
                    .or_else(|| extract_query_param(query, "spaceId"))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let rx = state.ws_bus.subscribe();
                serve_ws_stream_with_cancel(stream, read_buf, rx, subscribed_space, cancel).await;
            }
            return;
        }

        let keep_alive = req.keep_alive;
        let resp = route_http_request(&req, peer, path, query, &origin_decision, &state).await;
        if write_http_response(&mut stream, &resp, keep_alive, &origin_decision)
            .await
            .is_err()
        {
            return;
        }
        if !keep_alive {
            return;
        }
    }
}

/// Enforce that local host management endpoints (tunnel, pairing administration, device
/// management, cluster nodes, edge worker control) reject ordinary paired remote devices and
/// accept only loopback local-admin callers.
fn require_local_admin(
    peer: SocketAddr,
    req: &ParsedHttpRequest,
    auth: &RemoteAuthManager,
) -> Result<(), HttpResp> {
    let auth_header = req.headers.get("authorization").map(String::as_str);
    if peer.ip().is_loopback() && auth.is_local_admin_header(auth_header) {
        return Ok(());
    }
    if auth.verify_bearer_header(auth_header).is_ok() {
        return Err(app_error_resp(
            StatusCode::FORBIDDEN,
            &AppError::with_detail(
                "remote.admin_only",
                "Host management endpoints require local desktop/admin privileges",
            ),
        ));
    }
    Err(app_error_resp(
        StatusCode::UNAUTHORIZED,
        &AppError::forbidden("remote.unauthorized"),
    ))
}

async fn route_http_request(
    req: &ParsedHttpRequest,
    peer: SocketAddr,
    path: &str,
    query: &str,
    origin_decision: &OriginDecision,
    state: &Arc<GatewayState>,
) -> HttpResp {
    if req.method == "OPTIONS" {
        if *origin_decision == OriginDecision::Denied {
            return app_error_resp(
                StatusCode::FORBIDDEN,
                &AppError::with_detail("remote.origin_forbidden", "Origin not allowed"),
            );
        }
        return HttpResp {
            status: StatusCode::NO_CONTENT,
            content_type: "text/plain; charset=utf-8".to_string(),
            extra_headers: Vec::new(),
            body: Bytes::new(),
        };
    }

    if path.starts_with("/api/") && *origin_decision == OriginDecision::Denied {
        return app_error_resp(
            StatusCode::FORBIDDEN,
            &AppError::with_detail("remote.origin_forbidden", "Browser origin is not allowed"),
        );
    }

    // 1. Public health probe
    if req.method == "GET" && path == "/api/health" {
        return json_resp(
            StatusCode::OK,
            &json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "node_id": state.auth.node_id(),
                "node_name": state.auth.node_name(),
                "auth_required": true,
                "gateway_port": state.port,
            }),
        );
    }

    // 2. Public pairing exchange
    if req.method == "POST" && path == "/api/auth/pair" {
        let body = match parse_json_slice::<PairRequest>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        return match state
            .auth
            .exchange_pairing_code(&body.pairing_code, &body.device_name)
        {
            Ok(resp) => json_resp(StatusCode::OK, &resp),
            Err(err) => app_error_resp(StatusCode::UNAUTHORIZED, &err),
        };
    }

    // 2b. External event inbound webhook ingress (`P5` / `Slice 2D-1`):
    //     Authenticated strictly by per-source HMAC-SHA256 / platform signature BEFORE payload parse!
    if req.method == "POST" && path.starts_with("/api/events/inbound/") {
        const MAX_EVENT_BODY_BYTES: usize = 1024 * 1024;
        if req.body.len() > MAX_EVENT_BODY_BYTES {
            return app_error_resp(
                StatusCode::PAYLOAD_TOO_LARGE,
                &AppError::with_detail(
                    "event.payload_too_large",
                    "Inbound event payload exceeded 1 MiB safety limit",
                ),
            );
        }
        let source_id = percent_decode(path.trim_start_matches("/api/events/inbound/"));
        if source_id.trim().is_empty() || source_id.contains('/') {
            return app_error_resp(
                StatusCode::BAD_REQUEST,
                &AppError::validation("event.invalid_source_id"),
            );
        }
        let gw = state.services.events.clone();
        let headers = req.headers.clone();
        let body = req.body.clone();
        return match gw
            .ingest_raw_http_event_async(&source_id, &headers, &body, None)
            .await
        {
            Ok(outcome) => {
                if let Some(challenge) = outcome.challenge {
                    json_resp(StatusCode::OK, &json!({ "challenge": challenge }))
                } else if outcome.rate_limited {
                    json_resp(StatusCode::TOO_MANY_REQUESTS, &outcome)
                } else {
                    json_resp(StatusCode::OK, &outcome)
                }
            }
            Err(err) => {
                let status = match err.code.as_str() {
                    "event.invalid_signature" | "event.signature_expired" => {
                        StatusCode::UNAUTHORIZED
                    }
                    "event.source_disabled"
                    | "event.space_deleted"
                    | "event.source_secret_unconfigured" => StatusCode::FORBIDDEN,
                    "event.source_not_found" | "not_found" => StatusCode::NOT_FOUND,
                    _ => StatusCode::BAD_REQUEST,
                };
                app_error_resp(status, &err)
            }
        };
    }

    // 3. Authenticated short-lived WebSocket ticket (paired remote device OR local desktop session)
    if req.method == "POST" && path == "/api/auth/ws-ticket" {
        let (device, _is_local_admin) = match state
            .auth
            .verify_bearer_or_local_header(peer, req.headers.get("authorization").map(String::as_str))
        {
            Ok(pair) => pair,
            Err(err) => return app_error_resp(StatusCode::UNAUTHORIZED, &err),
        };
        let ticket = state.auth.issue_ws_ticket(device);
        return json_resp(StatusCode::OK, &json!({ "ticket": ticket, "expires_in": 30 }));
    }

    // 4. Local-admin pairing offer generation
    if req.method == "POST" && path == "/api/auth/pairing-offer" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let body = parse_json_slice::<PairingOfferRequest>(&req.body).unwrap_or(PairingOfferRequest {
            public_base_url: None,
        });
        let base = body
            .public_base_url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| state.tunnel.active_public_url())
            .unwrap_or_else(|| infer_request_origin(&req.headers, state.port));
        let offer = state.auth.create_pairing_offer(&base);
        return json_resp(StatusCode::OK, &offer);
    }

    // 4b. Local-admin managed tunnel status & controls
    if req.method == "GET" && path == "/api/tunnel/status" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        return json_resp(StatusCode::OK, &state.tunnel.status());
    }

    if req.method == "POST" && path == "/api/tunnel/start" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let body = parse_json_slice::<StartTunnelRequest>(&req.body)
            .unwrap_or(StartTunnelRequest { mode: None });
        return match state.tunnel.start(state.port, body.mode.as_deref()) {
            Ok(st) => json_resp(StatusCode::OK, &st),
            Err(err) => app_error_resp(StatusCode::BAD_REQUEST, &err),
        };
    }

    if req.method == "POST" && path == "/api/tunnel/stop" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        return json_resp(StatusCode::OK, &state.tunnel.stop());
    }

    if req.method == "POST" && path == "/api/tunnel/config" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let body = match parse_json_slice::<SaveNamedTunnelConfigInput>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        return match state.tunnel.save_named_config(&body) {
            Ok(st) => json_resp(StatusCode::OK, &st),
            Err(err) => app_error_resp(StatusCode::BAD_REQUEST, &err),
        };
    }

    // 5. Local-admin device listing & revocation
    if req.method == "GET" && path == "/api/auth/devices" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        return match state.auth.list_devices() {
            Ok(devices) => json_resp(StatusCode::OK, &json!({ "devices": devices })),
            Err(err) => app_error_resp(StatusCode::INTERNAL_SERVER_ERROR, &err),
        };
    }

    if req.method == "POST" && path == "/api/auth/devices/revoke" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let body = match parse_json_slice::<RevokeDeviceRequest>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        return match state.auth.revoke_device(&body.device_id) {
            Ok(revoked) => json_resp(StatusCode::OK, &json!({ "revoked": revoked })),
            Err(err) => app_error_resp(StatusCode::INTERNAL_SERVER_ERROR, &err),
        };
    }

    // 5b. Local-admin multi-node cluster listing & removal
    if req.method == "GET" && path == "/api/nodes" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let nodes = state.node_hub.list_nodes(Vec::new());
        return json_resp(StatusCode::OK, &json!({ "nodes": nodes }));
    }

    if req.method == "POST" && path == "/api/nodes/remove" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let body = match parse_json_slice::<RemoveNodeRequest>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        return match state.node_hub.remove_node(&body.node_id) {
            Ok(removed) => json_resp(StatusCode::OK, &json!({ "removed": removed })),
            Err(err) => app_error_resp(StatusCode::INTERNAL_SERVER_ERROR, &err),
        };
    }

    // 5c. Local-admin embedded Edge Worker status, join, and leave
    if req.method == "GET" && path == "/api/edge/status" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        return json_resp(StatusCode::OK, &state.edge_worker.status());
    }

    if req.method == "POST" && path == "/api/edge/join" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        let body = match parse_json_slice::<JoinHubClusterInput>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        return match state.edge_worker.join(body).await {
            Ok(st) => json_resp(StatusCode::OK, &st),
            Err(err) => app_error_resp(StatusCode::BAD_REQUEST, &err),
        };
    }

    if req.method == "POST" && path == "/api/edge/leave" {
        if let Err(resp) = require_local_admin(peer, req, &state.auth) {
            return resp;
        }
        return match state.edge_worker.leave() {
            Ok(st) => json_resp(StatusCode::OK, &st),
            Err(err) => app_error_resp(StatusCode::INTERNAL_SERVER_ERROR, &err),
        };
    }

    // 6. Authenticated RPC dispatch: `POST /api/rpc/:cmd`
    if req.method == "POST" && path.starts_with("/api/rpc/") {
        let (_device, is_local_admin) = match state
            .auth
            .verify_bearer_or_local_header(peer, req.headers.get("authorization").map(String::as_str))
        {
            Ok(pair) => pair,
            Err(err) => return app_error_resp(StatusCode::UNAUTHORIZED, &err),
        };
        let cmd = percent_decode(path.trim_start_matches("/api/rpc/"));
        let args = match parse_json_slice::<Value>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        let requested_space = req
            .headers
            .get("x-one-space-id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        return match rpc_dispatch::dispatch(
            &state.services,
            &state.auth,
            &cmd,
            args,
            requested_space.as_deref(),
            is_local_admin,
        )
        .await
        {
            Ok(val) => json_resp(StatusCode::OK, &val),
            Err(err) => {
                let status = if err.code.contains("not_found") {
                    StatusCode::NOT_FOUND
                } else if err.code.contains("invalid") || err.code.contains("unknown_command") {
                    StatusCode::BAD_REQUEST
                } else if err.code.contains("forbidden")
                    || err.code.contains("unauthorized")
                    || err.code.contains("local_only")
                    || err.code.contains("scope_denied")
                    || err.code.contains("admin_only")
                {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                app_error_resp(status, &err)
            }
        };
    }

    // 7. Authenticated & space-scoped uploaded attachments
    if req.method == "GET" && path.starts_with("/api/uploads/") {
        let auth_hdr = req.headers.get("authorization").map(String::as_str);
        let is_local_admin = peer.ip().is_loopback() && state.auth.is_local_admin_header(auth_hdr);
        if !is_local_admin {
            let authed = match state.auth.verify_bearer_header(auth_hdr) {
                Ok(_) => Ok(()),
                Err(header_err) => match extract_query_param(query, "token") {
                    Some(tok) if !tok.trim().is_empty() => {
                        state.auth.verify_raw_token(&tok).map(|_| ())
                    }
                    _ => Err(header_err),
                },
            };
            if let Err(err) = authed {
                return app_error_resp(StatusCode::UNAUTHORIZED, &err);
            }
        }
        let requested_space = req
            .headers
            .get("x-one-space-id")
            .cloned()
            .or_else(|| extract_query_param(query, "space_id"));
        let name = percent_decode(path.trim_start_matches("/api/uploads/"));
        let res = serve_authorized_upload(
            &state.services.db,
            &state.services.paths.uploads_dir,
            &name,
            requested_space.as_deref(),
        )
        .await;
        return HttpResp {
            status: res.status,
            content_type: res.content_type,
            extra_headers: vec![("Cache-Control".to_string(), res.cache_control)],
            body: res.body,
        };
    }

    // 8. Built SPA static files & client-side route fallback
    if req.method == "GET" || req.method == "HEAD" {
        let res = serve_spa_asset(state.dist_dir.as_deref(), path).await;
        return HttpResp {
            status: res.status,
            content_type: res.content_type,
            extra_headers: vec![("Cache-Control".to_string(), res.cache_control)],
            body: if req.method == "HEAD" {
                Bytes::new()
            } else {
                res.body
            },
        };
    }

    json_resp(
        StatusCode::NOT_FOUND,
        &json!({ "error": { "code": "not_found", "detail": format!("Route not found: {path}") } }),
    )
}

async fn read_http_request(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<Option<ParsedHttpRequest>, StatusCode> {
    let mut tmp = [0u8; 4096];

    // Read until full HTTP header block (`\r\n\r\n`) arrives.
    let header_end = loop {
        if let Some(pos) = find_crlfcrlf(buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
        }
        match stream.read(&mut tmp).await {
            Ok(0) => {
                if buf.is_empty() {
                    return Ok(None);
                }
                return Err(StatusCode::BAD_REQUEST);
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return Ok(None),
        }
    };

    let mut headers_storage = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers_storage);
    let status = parsed
        .parse(&buf[..header_end])
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if !status.is_complete() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let method = parsed.method.ok_or(StatusCode::BAD_REQUEST)?.to_string();
    let target = parsed.path.ok_or(StatusCode::BAD_REQUEST)?.to_string();
    let http_minor = parsed.version.unwrap_or(1);

    let mut headers = HashMap::new();
    for h in parsed.headers.iter() {
        let k = h.name.to_ascii_lowercase();
        let v = String::from_utf8_lossy(h.value).trim().to_string();
        headers.insert(k, v);
    }

    let conn_hdr = headers
        .get("connection")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let keep_alive = if http_minor == 0 {
        conn_hdr.contains("keep-alive")
    } else {
        !conn_hdr.contains("close")
    };

    let is_chunked = headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);

    // Consume header bytes from buffer, leaving any pipelined body bytes.
    buf.drain(..header_end);

    let body = if is_chunked {
        read_chunked_body(stream, buf).await?
    } else if content_length > 0 {
        if content_length > MAX_RPC_BODY_BYTES {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        while buf.len() < content_length {
            match stream.read(&mut tmp).await {
                Ok(0) | Err(_) => return Err(StatusCode::BAD_REQUEST),
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        buf.drain(..content_length).collect()
    } else {
        Vec::new()
    };

    Ok(Some(ParsedHttpRequest {
        method,
        target,
        headers,
        body,
        keep_alive,
    }))
}

async fn read_chunked_body(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<Vec<u8>, StatusCode> {
    let mut out = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(pos) = find_crlf(buf) {
                break pos;
            }
            match stream.read(&mut tmp).await {
                Ok(0) | Err(_) => return Err(StatusCode::BAD_REQUEST),
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let line = String::from_utf8_lossy(&buf[..line_end - 2]).to_string();
        buf.drain(..line_end);

        let size_hex = line.split(';').next().unwrap_or("").trim();
        let chunk_size =
            usize::from_str_radix(size_hex, 16).map_err(|_| StatusCode::BAD_REQUEST)?;
        if chunk_size == 0 {
            // Drain trailing CRLF after terminal 0-size chunk
            while buf.len() < 2 {
                match stream.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            if buf.starts_with(b"\r\n") {
                buf.drain(..2);
            }
            return Ok(out);
        }
        if out.len() + chunk_size > MAX_RPC_BODY_BYTES {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        while buf.len() < chunk_size + 2 {
            match stream.read(&mut tmp).await {
                Ok(0) | Err(_) => return Err(StatusCode::BAD_REQUEST),
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        out.extend_from_slice(&buf[..chunk_size]);
        buf.drain(..chunk_size + 2);
    }
}

fn format_http_response_head(
    resp: &HttpResp,
    keep_alive: bool,
    origin_decision: &OriginDecision,
) -> String {
    let reason = resp.status.canonical_reason().unwrap_or("OK");
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Connection: {}\r\n\
         Vary: Origin\r\n",
        resp.status.as_u16(),
        reason,
        resp.content_type,
        resp.body.len(),
        conn
    );
    if let OriginDecision::Allowed(ref origin) = origin_decision {
        head.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
             Access-Control-Allow-Headers: Content-Type, Authorization, X-One-Space-Id\r\n"
        ));
    }
    for (k, v) in &resp.extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    head
}

async fn write_http_response(
    stream: &mut TcpStream,
    resp: &HttpResp,
    keep_alive: bool,
    origin_decision: &OriginDecision,
) -> std::io::Result<()> {
    let head = format_http_response_head(resp, keep_alive, origin_decision);
    stream.write_all(head.as_bytes()).await?;
    if !resp.body.is_empty() {
        stream.write_all(&resp.body).await?;
    }
    Ok(())
}

fn find_crlfcrlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|idx| idx + 4)
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2)
        .position(|w| w == b"\r\n")
        .map(|idx| idx + 2)
}

fn split_target(target: &str) -> (&str, &str) {
    match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    }
}

fn parse_json_slice<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, HttpResp> {
    if bytes.is_empty() {
        return serde_json::from_str("{}").map_err(|e| {
            app_error_resp(
                StatusCode::BAD_REQUEST,
                &AppError::with_detail("remote.invalid_json", e.to_string()),
            )
        });
    }
    serde_json::from_slice(bytes).map_err(|e| {
        app_error_resp(
            StatusCode::BAD_REQUEST,
            &AppError::with_detail("remote.invalid_json", e.to_string()),
        )
    })
}

fn infer_request_origin(headers: &HashMap<String, String>, port: u16) -> String {
    let proto = headers
        .get("x-forwarded-proto")
        .map(|s| s.split(',').next().unwrap_or("http").trim().to_string())
        .unwrap_or_else(|| "http".to_string());
    if let Some(host) = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
    {
        let clean = host.split(',').next().unwrap_or("").trim();
        if !clean.is_empty() {
            return format!("{proto}://{clean}");
        }
    }
    format!("http://127.0.0.1:{port}")
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        if parts.next() == Some(key) {
            return Some(percent_decode(parts.next().unwrap_or("")));
        }
    }
    None
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_resp<T: serde::Serialize>(status: StatusCode, payload: &T) -> HttpResp {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    HttpResp {
        status,
        content_type: "application/json; charset=utf-8".to_string(),
        extra_headers: Vec::new(),
        body: Bytes::from(body),
    }
}

fn app_error_resp(status: StatusCode, err: &AppError) -> HttpResp {
    json_resp(status, &json!({ "error": err }))
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
