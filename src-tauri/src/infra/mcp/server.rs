use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use crate::infra::mcp::types::{
    McpToolSpec, McpTurnEffects, McpTurnScope, PlatformMcpMount, PlatformToolGroup,
    ONE_MCP_SERVER_NAME,
};

const MAX_BODY_BYTES: usize = 1024 * 1024;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

pub(crate) struct RegisteredTurn {
    pub scope: McpTurnScope,
    pub effects: McpTurnEffects,
}

/// Loopback Streamable HTTP MCP server exposing One's upper-layer platform capabilities
/// (profile/identity, knowledge/docs/topics, workbench orchestration, and future tool groups)
/// to lower-layer CLI & ACP harnesses with strict server-side per-turn scoping.
pub struct OnePlatformMcpServer {
    addr: SocketAddr,
    token: String,
    shutdown_flag: Arc<AtomicBool>,
    groups: Arc<Vec<Arc<dyn PlatformToolGroup>>>,
    turns: Arc<StdMutex<HashMap<String, RegisteredTurn>>>,
}

/// RAII lease for one active agent turn. Automatically unregisters the turn scope when dropped
/// so aborted turns never leak state and expired turn URLs immediately return `401 Unauthorized`.
pub struct McpTurnLease {
    turns: Arc<StdMutex<HashMap<String, RegisteredTurn>>>,
    turn_key: String,
    mount: PlatformMcpMount,
    consumed: bool,
}

impl McpTurnLease {
    pub fn mount(&self) -> &PlatformMcpMount {
        &self.mount
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.mount.allowed_tools.iter().any(|t| t == name)
    }

    /// Peek at whether a Workbench WorkOrder or write-permission request has already been recorded
    /// during this turn without releasing the lease (used before read-only recovery retries).
    pub fn launched_work_order_id(&self) -> Option<String> {
        let map = self.turns.lock().ok()?;
        map.get(&self.turn_key)
            .and_then(|entry| entry.effects.launched_work_order_id.clone())
    }

    pub fn has_workbench_action(&self) -> bool {
        let Ok(map) = self.turns.lock() else {
            return false;
        };
        map.get(&self.turn_key)
            .map(|entry| {
                entry.effects.launched_work_order_id.is_some()
                    || entry.effects.write_permission_request.is_some()
            })
            .unwrap_or(false)
    }

    /// Consume and unregister this turn, returning all structured side effects recorded via MCP.
    pub fn finish(mut self) -> McpTurnEffects {
        self.consumed = true;
        self.turns
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&self.turn_key))
            .map(|entry| entry.effects)
            .unwrap_or_default()
    }
}

impl Drop for McpTurnLease {
    fn drop(&mut self) {
        if !self.consumed {
            if let Ok(mut map) = self.turns.lock() {
                map.remove(&self.turn_key);
            }
        }
    }
}

impl OnePlatformMcpServer {
    /// Bind an ephemeral loopback port (`127.0.0.1:0`) and spawn the MCP accept loop.
    /// Returns `None` gracefully if the environment disallows local socket binding.
    pub fn start(groups: Vec<Arc<dyn PlatformToolGroup>>) -> Option<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        let addr = listener.local_addr().ok()?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let groups = Arc::new(groups);
        let turns: Arc<StdMutex<HashMap<String, RegisteredTurn>>> =
            Arc::new(StdMutex::new(HashMap::new()));

        let flag_clone = shutdown_flag.clone();
        let token_clone = token.clone();
        let groups_clone = groups.clone();
        let turns_clone = turns.clone();
        let _ = std::thread::Builder::new()
            .name("one-platform-mcp".to_string())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if flag_clone.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        continue;
                    };
                    let tok = token_clone.clone();
                    let grps = groups_clone.clone();
                    let trns = turns_clone.clone();
                    std::thread::spawn(move || {
                        handle_http_connection(stream, &tok, &grps, &trns);
                    });
                }
            });

        tracing::info!("[mcp:platform] listening on http://{}/mcp", addr);
        Some(Self {
            addr,
            token,
            shutdown_flag,
            groups,
            turns,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Register a single turn's server-side capability scope and return an RAII lease
    /// containing its scoped loopback URL and exact exposed tool allowlist.
    pub fn register_turn(&self, scope: McpTurnScope) -> McpTurnLease {
        let allowed_tool_names: Vec<String> = collect_scoped_tools(&self.groups, &scope)
            .into_iter()
            .map(|spec| spec.name.to_string())
            .collect();
        let turn_key = scope.turn_key.clone();
        let url = format!(
            "http://{}/mcp?token={}&turn={}",
            self.addr,
            percent_encode(&self.token),
            percent_encode(&turn_key),
        );
        if let Ok(mut map) = self.turns.lock() {
            map.insert(
                turn_key.clone(),
                RegisteredTurn {
                    scope,
                    effects: McpTurnEffects::default(),
                },
            );
        }
        McpTurnLease {
            turns: self.turns.clone(),
            turn_key,
            mount: PlatformMcpMount {
                server_name: ONE_MCP_SERVER_NAME.to_string(),
                url,
                allowed_tools: allowed_tool_names,
            },
            consumed: false,
        }
    }

    pub fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(120));
    }
}

impl Drop for OnePlatformMcpServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn collect_scoped_tools(
    groups: &[Arc<dyn PlatformToolGroup>],
    scope: &McpTurnScope,
) -> Vec<McpToolSpec> {
    let mut specs = Vec::new();
    for group in groups {
        specs.extend(group.list_tools(scope));
    }
    specs
}

fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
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

fn parse_query_params(target: &str) -> (&str, HashMap<String, String>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut params = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(percent_decode(k), percent_decode(v));
    }
    (path, params)
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        if reader.read_line(&mut size_line).ok()? == 0 {
            break;
        }
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex, 16).ok()?;
        if chunk_len == 0 {
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        if out.len().saturating_add(chunk_len) > MAX_BODY_BYTES {
            return None;
        }
        let mut buf = vec![0u8; chunk_len];
        reader.read_exact(&mut buf).ok()?;
        out.extend_from_slice(&buf);
        let mut crlf = [0u8; 2];
        let _ = reader.read_exact(&mut crlf);
    }
    Some(out)
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut head = format!("HTTP/1.1 {status}\r\n");
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn handle_http_connection(
    mut stream: TcpStream,
    expected_token: &str,
    groups: &[Arc<dyn PlatformToolGroup>],
    turns: &StdMutex<HashMap<String, RegisteredTurn>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    let mut content_length: usize = 0;
    let mut is_chunked = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0);
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
        }
    }

    let (path, params) = parse_query_params(target);
    if path != "/mcp" {
        write_http_response(&mut stream, "404 Not Found", &[], b"not found");
        return;
    }
    let provided_token = params.get("token").map(String::as_str).unwrap_or("");
    let turn_key = params.get("turn").map(String::as_str).unwrap_or("");
    if provided_token.is_empty() || provided_token != expected_token || turn_key.is_empty() {
        write_http_response(&mut stream, "401 Unauthorized", &[], b"unauthorized");
        return;
    }

    let scope_opt = turns
        .lock()
        .ok()
        .and_then(|map| map.get(turn_key).map(|entry| entry.scope.clone()));
    let Some(scope) = scope_opt else {
        write_http_response(&mut stream, "401 Unauthorized", &[], b"turn expired");
        return;
    };

    match method {
        "GET" => {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                &[("Allow", "POST, DELETE")],
                b"",
            );
            return;
        }
        "DELETE" => {
            write_http_response(&mut stream, "200 OK", &[], b"");
            return;
        }
        "POST" => {}
        _ => {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                &[("Allow", "POST, DELETE")],
                b"",
            );
            return;
        }
    }

    let body_bytes = if is_chunked {
        match read_chunked_body(&mut reader) {
            Some(b) => b,
            None => {
                write_http_response(&mut stream, "400 Bad Request", &[], b"bad chunked body");
                return;
            }
        }
    } else if content_length > MAX_BODY_BYTES {
        write_http_response(&mut stream, "413 Payload Too Large", &[], b"too large");
        return;
    } else {
        let mut buf = vec![0u8; content_length];
        if content_length > 0 && reader.read_exact(&mut buf).is_err() {
            write_http_response(&mut stream, "400 Bad Request", &[], b"incomplete body");
            return;
        }
        buf
    };

    let Ok(payload) = serde_json::from_slice::<Value>(&body_bytes) else {
        let err = json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32700, "message": "Parse error" }
        });
        write_http_response(
            &mut stream,
            "400 Bad Request",
            &[("Content-Type", "application/json")],
            err.to_string().as_bytes(),
        );
        return;
    };

    let mut delta_effects = McpTurnEffects::default();
    let resp_opt = handle_mcp_rpc_request(&payload, &scope, groups, &mut delta_effects);
    merge_turn_effects(turns, turn_key, delta_effects);

    match resp_opt {
        None => {
            write_http_response(
                &mut stream,
                "202 Accepted",
                &[("Mcp-Session-Id", turn_key)],
                b"",
            );
        }
        Some(resp) => {
            let body = resp.to_string();
            write_http_response(
                &mut stream,
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Mcp-Session-Id", turn_key),
                ],
                body.as_bytes(),
            );
        }
    }
}

fn merge_turn_effects(
    turns: &StdMutex<HashMap<String, RegisteredTurn>>,
    turn_key: &str,
    delta: McpTurnEffects,
) {
    let Ok(mut map) = turns.lock() else {
        return;
    };
    let Some(entry) = map.get_mut(turn_key) else {
        return;
    };
    if let Some(oid) = delta.launched_work_order_id {
        entry.effects.launched_work_order_id = Some(oid);
    }
    if let Some(req) = delta.write_permission_request {
        entry.effects.write_permission_request = Some(req);
    }
    if delta.profile_changed {
        entry.effects.profile_changed = true;
    }
    if delta.room_nick_changed {
        entry.effects.room_nick_changed = true;
    }
    for label in delta.self_updates {
        entry.effects.push_self_update(label);
    }
    for sug in delta.suggested_learnings {
        entry.effects.push_learning(sug.title, sug.content);
    }
    for (id, title, ver) in delta.fetched_docs {
        entry.effects.push_fetched_doc(id, title, ver);
    }
    for tid in delta.fetched_topics {
        entry.effects.push_fetched_topic(tid);
    }
}

/// Pure JSON-RPC 2.0 MCP handler supporting `initialize`, `ping`, `tools/list`, and `tools/call`.
/// Enforces per-turn scope allowlist on both `tools/list` and `tools/call`.
/// Returns `None` for notifications (no `"id"` field), which map to HTTP `202 Accepted`.
pub fn handle_mcp_rpc_request(
    payload: &Value,
    scope: &McpTurnScope,
    groups: &[Arc<dyn PlatformToolGroup>],
    effects: &mut McpTurnEffects,
) -> Option<Value> {
    let id = payload.get("id").cloned();
    let method = payload
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let req_id = id?;

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "one-platform", "version": "0.2.0" }
            }
        })),
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {}
        })),
        "tools/list" => {
            let tools: Vec<Value> = collect_scoped_tools(groups, scope)
                .into_iter()
                .map(|s| s.to_json())
                .collect();
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": tools }
            }))
        }
        "tools/call" => {
            let params = payload.get("params").and_then(|v| v.as_object());
            let tool_name = params
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let empty_map = Map::new();
            let args = params
                .and_then(|p| p.get("arguments"))
                .and_then(|v| v.as_object())
                .unwrap_or(&empty_map);
            let result = dispatch_tool_call(tool_name, args, scope, groups, effects);
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": result
            }))
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": -32601, "message": format!("Method not found: {other}") }
        })),
    }
}

fn dispatch_tool_call(
    tool_name: &str,
    args: &Map<String, Value>,
    scope: &McpTurnScope,
    groups: &[Arc<dyn PlatformToolGroup>],
    effects: &mut McpTurnEffects,
) -> Value {
    if scope.agent_id.trim().is_empty()
        || (scope.room_id.trim().is_empty()
            && !scope.allow_review_verdict
            && !scope.allow_project_docs)
    {
        return json!({
            "isError": true,
            "content": [{ "type": "text", "text": "Missing room_id or agent_id scope on MCP turn." }]
        });
    }

    // Defense in depth: reject calls to tools not exposed in this turn's scope.
    let permitted = collect_scoped_tools(groups, scope)
        .iter()
        .any(|spec| spec.name == tool_name);
    if !permitted {
        return json!({
            "isError": true,
            "content": [{ "type": "text", "text": format!("Tool `{tool_name}` is not available in this turn scope.") }]
        });
    }

    for group in groups {
        if let Some(outcome) = group.call_tool(tool_name, args, scope, effects) {
            return match outcome {
                Ok(text) => json!({
                    "content": [{ "type": "text", "text": text }]
                }),
                Err(err) => json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": err }]
                }),
            };
        }
    }

    json!({
        "isError": true,
        "content": [{ "type": "text", "text": format!("Unknown tool: {tool_name}") }]
    })
}
