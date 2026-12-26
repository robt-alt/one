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

use crate::application::AppServices;
use crate::domain::remote::{JoinHubClusterInput, SaveNamedTunnelConfigInput};
use crate::infra::remote::auth::RemoteAuthManager;
use crate::infra::remote::edge_manager::ManagedEdgeWorker;
use crate::infra::remote::node_hub::NodeHub;
use crate::infra::remote::rpc_dispatch;
use crate::infra::remote::static_files::{serve_spa_asset, serve_upload_file};
use crate::infra::remote::tunnel::ManagedTunnelManager;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use crate::infra::remote::ws_protocol::{compute_accept_key, serve_ws_stream};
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
    });

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    tracing::info!("[remote:gateway] shutting down on {}", local_addr);
                    break;
                }
                accept_res = listener.accept() => {
                    let Ok((stream, _peer)) = accept_res else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    let st = state.clone();
                    tokio::spawn(async move {
                        handle_connection(stream, st).await;
                    });
                }
            }
        }
    });

    Ok((local_addr, shutdown_tx))
}

async fn handle_connection(mut stream: TcpStream, state: Arc<GatewayState>) {
    let mut read_buf = Vec::<u8>::with_capacity(4096);

    loop {
        let req = match read_http_request(&mut stream, &mut read_buf).await {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(status) => {
                let resp = json_resp(
                    status,
                    &json!({ "error": { "code": "remote.bad_request", "detail": status.canonical_reason().unwrap_or("Bad Request") } }),
                );
                let _ = write_http_response(&mut stream, &resp, false).await;
                return;
            }
        };

        let (path, query) = split_target(&req.target);

        // WebSocket upgrade paths hand ownership of `TcpStream` directly to RFC 6455 loops.
        if req.method == "GET" && (path == "/api/ws/events" || path == "/api/ws/node") {
            let ticket = extract_query_param(query, "ticket").unwrap_or_default();
            let device = match state.auth.consume_ws_ticket(&ticket) {
                Ok(dev) => dev,
                Err(err) => {
                    let resp = app_error_resp(StatusCode::UNAUTHORIZED, &err);
                    let _ = write_http_response(&mut stream, &resp, false).await;
                    return;
                }
            };
            let Some(ws_key) = req.headers.get("sec-websocket-key") else {
                let resp = json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": { "code": "remote.invalid_ws", "detail": "Missing Sec-WebSocket-Key" } }),
                );
                let _ = write_http_response(&mut stream, &resp, false).await;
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
                state.node_hub.clone().serve_node_ws(stream, read_buf, device).await;
            } else {
                let rx = state.ws_bus.subscribe();
                serve_ws_stream(stream, read_buf, rx).await;
            }
            return;
        }

        let keep_alive = req.keep_alive;
        let resp = route_http_request(&req, path, &state).await;
        if write_http_response(&mut stream, &resp, keep_alive).await.is_err() {
            return;
        }
        if !keep_alive {
            return;
        }
    }
}

async fn route_http_request(
    req: &ParsedHttpRequest,
    path: &str,
    state: &Arc<GatewayState>,
) -> HttpResp {
    if req.method == "OPTIONS" {
        return HttpResp {
            status: StatusCode::NO_CONTENT,
            content_type: "text/plain; charset=utf-8".to_string(),
            extra_headers: Vec::new(),
            body: Bytes::new(),
        };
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

    // 3. Authenticated short-lived WebSocket ticket
    if req.method == "POST" && path == "/api/auth/ws-ticket" {
        let device = match state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            Ok(d) => d,
            Err(err) => return app_error_resp(StatusCode::UNAUTHORIZED, &err),
        };
        let ticket = state.auth.issue_ws_ticket(device);
        return json_resp(StatusCode::OK, &json!({ "ticket": ticket, "expires_in": 30 }));
    }

    // 4. Authenticated pairing offer generation
    if req.method == "POST" && path == "/api/auth/pairing-offer" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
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

    // 4b. Authenticated managed tunnel status & controls
    if req.method == "GET" && path == "/api/tunnel/status" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        return json_resp(StatusCode::OK, &state.tunnel.status());
    }

    if req.method == "POST" && path == "/api/tunnel/start" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        let body = parse_json_slice::<StartTunnelRequest>(&req.body)
            .unwrap_or(StartTunnelRequest { mode: None });
        return match state.tunnel.start(state.port, body.mode.as_deref()) {
            Ok(st) => json_resp(StatusCode::OK, &st),
            Err(err) => app_error_resp(StatusCode::BAD_REQUEST, &err),
        };
    }

    if req.method == "POST" && path == "/api/tunnel/stop" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        return json_resp(StatusCode::OK, &state.tunnel.stop());
    }

    if req.method == "POST" && path == "/api/tunnel/config" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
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

    // 5. Authenticated device listing & revocation
    if req.method == "GET" && path == "/api/auth/devices" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        return match state.auth.list_devices() {
            Ok(devices) => json_resp(StatusCode::OK, &json!({ "devices": devices })),
            Err(err) => app_error_resp(StatusCode::INTERNAL_SERVER_ERROR, &err),
        };
    }

    if req.method == "POST" && path == "/api/auth/devices/revoke" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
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

    // 5b. Authenticated multi-node cluster listing & removal
    if req.method == "GET" && path == "/api/nodes" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        let nodes = state.node_hub.list_nodes(Vec::new());
        return json_resp(StatusCode::OK, &json!({ "nodes": nodes }));
    }

    if req.method == "POST" && path == "/api/nodes/remove" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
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

    // 5c. Authenticated embedded Edge Worker status, join, and leave
    if req.method == "GET" && path == "/api/edge/status" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        return json_resp(StatusCode::OK, &state.edge_worker.status());
    }

    if req.method == "POST" && path == "/api/edge/join" {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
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
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        return match state.edge_worker.leave() {
            Ok(st) => json_resp(StatusCode::OK, &st),
            Err(err) => app_error_resp(StatusCode::INTERNAL_SERVER_ERROR, &err),
        };
    }

    // 6. Authenticated RPC dispatch: `POST /api/rpc/:cmd`
    if req.method == "POST" && path.starts_with("/api/rpc/") {
        if let Err(err) = state
            .auth
            .verify_bearer_header(req.headers.get("authorization").map(String::as_str))
        {
            return app_error_resp(StatusCode::UNAUTHORIZED, &err);
        }
        let cmd = percent_decode(path.trim_start_matches("/api/rpc/"));
        let args = match parse_json_slice::<Value>(&req.body) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
        return match rpc_dispatch::dispatch(&state.services, &state.auth, &cmd, args).await {
            Ok(val) => json_resp(StatusCode::OK, &val),
            Err(err) => {
                let status = if err.code.contains("not_found") {
                    StatusCode::NOT_FOUND
                } else if err.code.contains("invalid") || err.code.contains("unknown_command") {
                    StatusCode::BAD_REQUEST
                } else if err.code.contains("forbidden") || err.code.contains("unauthorized") {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                app_error_resp(status, &err)
            }
        };
    }

    // 7. Uploaded attachments
    if req.method == "GET" && path.starts_with("/api/uploads/") {
        let name = percent_decode(path.trim_start_matches("/api/uploads/"));
        let res = serve_upload_file(&state.services.paths.uploads_dir, &name).await;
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

async fn write_http_response(
    stream: &mut TcpStream,
    resp: &HttpResp,
    keep_alive: bool,
) -> std::io::Result<()> {
    let reason = resp.status.canonical_reason().unwrap_or("OK");
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {}\r\n\
         Connection: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, Authorization\r\n",
        resp.status.as_u16(),
        reason,
        resp.content_type,
        resp.body.len(),
        conn
    );
    for (k, v) in &resp.extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");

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
