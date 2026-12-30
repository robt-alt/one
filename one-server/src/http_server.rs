use std::collections::HashMap;
use std::net::SocketAddr;

use bytes::Bytes;
use http::StatusCode;
use one_team_protocol::{
    CreateInviteInput, CreateTeamInput, JoinTeamInput, OtpRequestInput, OtpVerifyInput,
    RefreshTokenInput, UpdateProfileInput, UpdateTeamInput, UpdateTeamMemberRoleInput,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::error::ServerError;
use crate::AppState;

const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;

struct ParsedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: StatusCode,
    body: Bytes,
}

impl HttpResponse {
    fn json<T: Serialize>(status: StatusCode, payload: &T) -> Self {
        let bytes = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
        Self {
            status,
            body: Bytes::from(bytes),
        }
    }

    fn from_error(err: ServerError) -> Self {
        Self::json(err.status, &err.to_envelope())
    }

    fn empty(status: StatusCode) -> Self {
        Self {
            status,
            body: Bytes::new(),
        }
    }
}

pub async fn start_http_server(
    bind_addr: &str,
    state: AppState,
) -> std::io::Result<(SocketAddr, oneshot::Sender<()>)> {
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _peer)) => {
                            let st = state.clone();
                            tokio::spawn(async move {
                                handle_connection(stream, st).await;
                            });
                        }
                        Err(err) => {
                            tracing::warn!("[one-server] accept error: {err}");
                        }
                    }
                }
            }
        }
    });

    Ok((local_addr, shutdown_tx))
}

pub async fn handle_connection<S>(mut stream: S, state: AppState)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let req = match read_http_request(&mut stream).await {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(resp) => {
            let _ = write_http_response(&mut stream, resp).await;
            return;
        }
    };

    let resp = dispatch_request(&req, &state).await;
    let _ = write_http_response(&mut stream, resp).await;
}

async fn dispatch_request(req: &ParsedRequest, state: &AppState) -> HttpResponse {
    if req.method == "OPTIONS" {
        return HttpResponse::empty(StatusCode::NO_CONTENT);
    }

    let auth_header = req.headers.get("authorization").map(String::as_str);

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/v1/health") => HttpResponse::json(StatusCode::OK, &state.auth.health()),

        ("POST", "/api/v1/auth/otp/request") => {
            let input: OtpRequestInput = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.request_otp(&input).await {
                Ok(res) => HttpResponse::json(StatusCode::OK, &res),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("POST", "/api/v1/auth/otp/verify") => {
            let input: OtpVerifyInput = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.verify_otp(&input) {
                Ok(res) => HttpResponse::json(StatusCode::OK, &res),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("POST", "/api/v1/auth/refresh") => {
            let input: RefreshTokenInput = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.refresh_tokens(&input) {
                Ok(res) => HttpResponse::json(StatusCode::OK, &res),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("POST", "/api/v1/auth/logout") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.logout(&human) {
                Ok(()) => HttpResponse::json(StatusCode::OK, &json!({ "ok": true })),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("GET", "/api/v1/me") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.get_me(&human) {
                Ok(user) => HttpResponse::json(StatusCode::OK, &user),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("PATCH", "/api/v1/me") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            let input: UpdateProfileInput = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.update_me(&human, &input) {
                Ok(user) => HttpResponse::json(StatusCode::OK, &user),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("GET", "/api/v1/me/sessions") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.auth.list_sessions(&human) {
                Ok(sessions) => HttpResponse::json(StatusCode::OK, &sessions),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("DELETE", path) if path.starts_with("/api/v1/me/sessions/") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            let sid = path.trim_start_matches("/api/v1/me/sessions/");
            match state.auth.revoke_user_session(&human, sid) {
                Ok(()) => HttpResponse::json(StatusCode::OK, &json!({ "ok": true })),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        // ── Phase 2: Teams, Invites & Member Directory (Human JWT required) ──
        ("GET", "/api/v1/teams") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.team.list_teams(&human) {
                Ok(teams) => HttpResponse::json(StatusCode::OK, &teams),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("GET", "/api/v1/teams/snapshot") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.team.get_snapshot(&human) {
                Ok(snap) => HttpResponse::json(StatusCode::OK, &snap),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("POST", "/api/v1/teams") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            let input: CreateTeamInput = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.team.create_team(&human, &input) {
                Ok(team) => HttpResponse::json(StatusCode::CREATED, &team),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        ("POST", "/api/v1/teams/join") => {
            let human = match state.auth.authenticate_human(auth_header) {
                Ok(h) => h,
                Err(err) => return HttpResponse::from_error(err),
            };
            let input: JoinTeamInput = match parse_json_body(&req.body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.team.join_team(&human, &input) {
                Ok(team) => HttpResponse::json(StatusCode::OK, &team),
                Err(err) => HttpResponse::from_error(err),
            }
        }

        (method, path) if path.starts_with("/api/v1/teams/") => {
            dispatch_team_subroute(method, path, auth_header, &req.body, state)
        }

        _ => HttpResponse::from_error(ServerError::not_found(
            "server.route_not_found",
            format!("Route not found: {} {}", req.method, req.path),
        )),
    }
}

fn dispatch_team_subroute(
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: &[u8],
    state: &AppState,
) -> HttpResponse {
    let human = match state.auth.authenticate_human(auth_header) {
        Ok(h) => h,
        Err(err) => return HttpResponse::from_error(err),
    };
    let rest = path.trim_start_matches("/api/v1/teams/");
    let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();

    match (method, segs.as_slice()) {
        ("PATCH", [team_id]) => {
            let input: UpdateTeamInput = match parse_json_body(body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.team.update_team(&human, team_id, &input) {
                Ok(team) => HttpResponse::json(StatusCode::OK, &team),
                Err(err) => HttpResponse::from_error(err),
            }
        }
        ("DELETE", [team_id]) => match state.team.delete_team(&human, team_id) {
            Ok(()) => HttpResponse::json(StatusCode::OK, &json!({ "ok": true })),
            Err(err) => HttpResponse::from_error(err),
        },
        ("GET", [team_id, "invites"]) => match state.team.list_invites(&human, team_id) {
            Ok(list) => HttpResponse::json(StatusCode::OK, &list),
            Err(err) => HttpResponse::from_error(err),
        },
        ("POST", [team_id, "invites"]) => {
            let input: CreateInviteInput = if body.is_empty() {
                CreateInviteInput::default()
            } else {
                match parse_json_body(body) {
                    Ok(v) => v,
                    Err(err) => return HttpResponse::from_error(err),
                }
            };
            match state.team.create_invite(&human, team_id, &input) {
                Ok(invite) => HttpResponse::json(StatusCode::CREATED, &invite),
                Err(err) => HttpResponse::from_error(err),
            }
        }
        ("DELETE", [team_id, "invites", inv_id]) => {
            match state.team.revoke_invite(&human, team_id, inv_id) {
                Ok(()) => HttpResponse::json(StatusCode::OK, &json!({ "ok": true })),
                Err(err) => HttpResponse::from_error(err),
            }
        }
        ("GET", [team_id, "members"]) => match state.team.list_members(&human, team_id) {
            Ok(list) => HttpResponse::json(StatusCode::OK, &list),
            Err(err) => HttpResponse::from_error(err),
        },
        ("PATCH", [team_id, "members", uid]) => {
            let input: UpdateTeamMemberRoleInput = match parse_json_body(body) {
                Ok(v) => v,
                Err(err) => return HttpResponse::from_error(err),
            };
            match state.team.update_member_role(&human, team_id, uid, &input) {
                Ok(list) => HttpResponse::json(StatusCode::OK, &list),
                Err(err) => HttpResponse::from_error(err),
            }
        }
        ("DELETE", [team_id, "members", uid]) => {
            match state.team.remove_or_leave_member(&human, team_id, uid) {
                Ok(()) => HttpResponse::json(StatusCode::OK, &json!({ "ok": true })),
                Err(err) => HttpResponse::from_error(err),
            }
        }
        _ => HttpResponse::from_error(ServerError::not_found(
            "server.route_not_found",
            format!("Route not found: {method} {path}"),
        )),
    }
}

fn parse_json_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, ServerError> {
    serde_json::from_slice(body)
        .map_err(|e| ServerError::bad_request("server.invalid_json", format!("Invalid JSON: {e}")))
}

async fn read_http_request<S>(stream: &mut S) -> Result<Option<ParsedRequest>, HttpResponse>
where
    S: AsyncRead + Unpin,
{
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];

    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(HttpResponse::from_error(ServerError::new(
                StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
                "server.headers_too_large",
                "HTTP headers too large",
            )));
        }
        let n = stream.read(&mut tmp).await.map_err(|_| {
            HttpResponse::from_error(ServerError::bad_request(
                "server.read_failed",
                "Failed reading request",
            ))
        })?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let mut raw_headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut raw_headers);
    match parsed.parse(&buf[..header_end]) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => {
            return Err(HttpResponse::from_error(ServerError::bad_request(
                "server.bad_http",
                "Malformed HTTP request",
            )));
        }
    }

    let method = parsed.method.unwrap_or("GET").to_ascii_uppercase();
    let target = parsed.path.unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/").to_string();

    let mut headers = HashMap::new();
    for h in parsed.headers.iter() {
        let name = h.name.to_ascii_lowercase();
        if let Ok(val) = std::str::from_utf8(h.value) {
            headers.insert(name, val.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_BODY_BYTES {
        return Err(HttpResponse::from_error(ServerError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "server.body_too_large",
            "Request body exceeds 1MB limit",
        )));
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).await.map_err(|_| {
            HttpResponse::from_error(ServerError::bad_request(
                "server.read_failed",
                "Incomplete request body",
            ))
        })?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    Ok(Some(ParsedRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|idx| idx + 4)
}

async fn write_http_response<S>(stream: &mut S, resp: HttpResponse) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let reason = resp.status.canonical_reason().unwrap_or("OK");
    let header = format!(
        "HTTP/1.1 {} {}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
         Access-Control-Allow-Methods: GET, POST, PATCH, PUT, DELETE, OPTIONS\r\n\
         Connection: close\r\n\r\n",
        resp.status.as_u16(),
        reason,
        resp.body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !resp.body.is_empty() {
        stream.write_all(&resp.body).await?;
    }
    stream.flush().await
}
