use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use crate::infra::mcp::types::{
    McpToolSpec, McpTurnEffects, McpTurnScope, PlatformMcpMount, PlatformToolGroup,
    ONE_MCP_SERVER_NAME,
};
use crate::infra::providers::runtime_pool::is_persistent_slot_key;

const MAX_BODY_BYTES: usize = 1024 * 1024;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

pub(crate) struct RegisteredTurn {
    pub scope: McpTurnScope,
    pub effects: McpTurnEffects,
    pub lease_id: u64,
    pub active: bool,
}

/// Loopback Streamable HTTP MCP server exposing One's upper-layer platform capabilities
/// (profile/identity, knowledge/docs/topics, workbench orchestration, and future tool groups)
/// to lower-layer CLI & ACP harnesses with strict server-side per-turn scoping.
pub struct OnePlatformMcpServer {
    addr: SocketAddr,
    token: String,
    shutdown_flag: Arc<AtomicBool>,
    groups: Arc<Vec<Arc<dyn PlatformToolGroup>>>,
    turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>>,
    next_lease_id: AtomicU64,
}

/// RAII lease for one active agent turn.
/// - For ephemeral turns (`turn_*`), dropping or finishing immediately removes the entry (`401`).
/// - For persistent runtime slots (`slot:*`), dropping or finishing transitions the slot to
///   dormant (`active = false`): control calls (`initialize`/`ping`/`tools/list`/`DELETE`) stay
///   healthy for long-lived CLI MCP clients while `tools/call` is strictly rejected until the
///   next turn re-activates the slot.
pub struct McpTurnLease {
    turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>>,
    turn_key: String,
    lease_id: u64,
    persistent_slot: bool,
    mount: PlatformMcpMount,
    tool_catalog: Vec<(String, String)>,
    consumed: bool,
}

impl McpTurnLease {
    pub fn mount(&self) -> &PlatformMcpMount {
        &self.mount
    }

    /// Compact `(tool_name, one_line_summary)` list auto-derived from the exact `McpToolSpec`s
    /// registered for this turn (Single Source of Truth for dynamic prompt manifests).
    pub fn tool_catalog(&self) -> &[(String, String)] {
        &self.tool_catalog
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.mount.allowed_tools.iter().any(|t| t == name)
    }

    /// Peek at whether a Workbench WorkOrder or write-permission request has already been recorded
    /// during this turn without releasing the lease (used before read-only recovery retries).
    pub fn launched_work_order_id(&self) -> Option<String> {
        let entry = self.turns.lock().ok()?.get(&self.turn_key).cloned()?;
        let guard = entry.lock().ok()?;
        guard.effects.launched_work_order_id.clone()
    }

    pub fn has_workbench_action(&self) -> bool {
        let Some(entry) = self
            .turns
            .lock()
            .ok()
            .and_then(|map| map.get(&self.turn_key).cloned())
        else {
            return false;
        };
        entry
            .lock()
            .ok()
            .map(|guard| {
                guard.effects.launched_work_order_id.is_some()
                    || guard.effects.write_permission_request.is_some()
            })
            .unwrap_or(false)
    }

    /// Pre-seed room documents auto-loaded into this turn (e.g. via an incoming Handoff Card)
    /// so `write_room_doc` can infer single-source document lineage even when the agent does not
    /// re-call `read_room_doc`.
    pub fn seed_fetched_room_docs(&self, docs: &[(i64, String, i64)]) {
        if docs.is_empty() {
            return;
        }
        let Some(entry) = self
            .turns
            .lock()
            .ok()
            .and_then(|map| map.get(&self.turn_key).cloned())
        else {
            return;
        };
        if let Ok(mut guard) = entry.lock() {
            for (id, title, ver) in docs {
                guard.effects.push_fetched_room_doc(*id, title.clone(), *ver);
            }
        };
    }

    /// Consume and end this turn lease, returning all structured side effects recorded via MCP.
    pub fn finish(mut self) -> McpTurnEffects {
        self.consumed = true;
        if self.persistent_slot {
            let Some(entry) = self
                .turns
                .lock()
                .ok()
                .and_then(|map| map.get(&self.turn_key).cloned())
            else {
                return McpTurnEffects::default();
            };
            return entry
                .lock()
                .ok()
                .map(|mut guard| {
                    if guard.lease_id == self.lease_id {
                        guard.active = false;
                        std::mem::take(&mut guard.effects)
                    } else {
                        McpTurnEffects::default()
                    }
                })
                .unwrap_or_default();
        }
        let Some(entry) = self.turns.lock().ok().and_then(|mut map| {
            let matches = map
                .get(&self.turn_key)
                .and_then(|e| e.lock().ok().map(|g| g.lease_id == self.lease_id))
                .unwrap_or(false);
            if matches {
                map.remove(&self.turn_key)
            } else {
                None
            }
        }) else {
            return McpTurnEffects::default();
        };
        entry
            .lock()
            .ok()
            .map(|mut guard| std::mem::take(&mut guard.effects))
            .unwrap_or_default()
    }
}

impl Drop for McpTurnLease {
    fn drop(&mut self) {
        if !self.consumed {
            if self.persistent_slot {
                let entry_opt = self
                    .turns
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&self.turn_key).cloned());
                if let Some(entry) = entry_opt {
                    if let Ok(mut guard) = entry.lock() {
                        if guard.lease_id == self.lease_id {
                            guard.active = false;
                            guard.effects = McpTurnEffects::default();
                        }
                    }
                }
            } else if let Ok(mut map) = self.turns.lock() {
                let matches = map
                    .get(&self.turn_key)
                    .and_then(|e| e.lock().ok().map(|g| g.lease_id == self.lease_id))
                    .unwrap_or(false);
                if matches {
                    map.remove(&self.turn_key);
                }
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
        let turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>> =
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
            next_lease_id: AtomicU64::new(1),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Register a single turn's server-side capability scope and return an RAII lease
    /// containing its scoped loopback URL and exact exposed tool allowlist.
    ///
    /// When `scope.turn_key` starts with `slot:`, the slot URL stays fixed across consecutive
    /// turns so persistent CLI/ACP runtimes keep their MCP connection & KV cache warm.
    pub fn register_turn(&self, scope: McpTurnScope) -> McpTurnLease {
        let scoped_specs = collect_scoped_tools(&self.groups, &scope);
        let allowed_tool_names: Vec<String> = scoped_specs
            .iter()
            .map(|spec| spec.name.to_string())
            .collect();
        let tool_catalog: Vec<(String, String)> = scoped_specs
            .iter()
            .map(|spec| (spec.name.to_string(), spec.one_line_summary()))
            .collect();
        let turn_key = scope.turn_key.clone();
        let lease_id = self.next_lease_id.fetch_add(1, Ordering::Relaxed);
        let persistent_slot = is_persistent_slot_key(&turn_key);
        let url = format!(
            "http://{}/mcp?token={}&turn={}",
            self.addr,
            percent_encode(&self.token),
            percent_encode(&turn_key),
        );
        if let Ok(mut map) = self.turns.lock() {
            if persistent_slot {
                if let Some(existing) = map.get(&turn_key).cloned() {
                    if let Ok(mut guard) = existing.lock() {
                        guard.scope = scope;
                        guard.effects = McpTurnEffects::default();
                        guard.lease_id = lease_id;
                        guard.active = true;
                    }
                } else {
                    map.insert(
                        turn_key.clone(),
                        Arc::new(StdMutex::new(RegisteredTurn {
                            scope,
                            effects: McpTurnEffects::default(),
                            lease_id,
                            active: true,
                        })),
                    );
                }
            } else {
                map.insert(
                    turn_key.clone(),
                    Arc::new(StdMutex::new(RegisteredTurn {
                        scope,
                        effects: McpTurnEffects::default(),
                        lease_id,
                        active: true,
                    })),
                );
            }
        }
        McpTurnLease {
            turns: self.turns.clone(),
            turn_key,
            lease_id,
            persistent_slot,
            mount: PlatformMcpMount {
                server_name: ONE_MCP_SERVER_NAME.to_string(),
                url,
                allowed_tools: allowed_tool_names,
            },
            tool_catalog,
            consumed: false,
        }
    }

    /// Remove a dormant persistent slot entry when its pooled runtime is evicted or shut down.
    /// Never removes a slot whose turn is currently `active == true`.
    pub fn evict_slot(&self, turn_key: &str) {
        if let Ok(mut map) = self.turns.lock() {
            let should_remove = map
                .get(turn_key)
                .and_then(|entry| entry.lock().ok().map(|g| !g.active))
                .unwrap_or(false);
            if should_remove {
                map.remove(turn_key);
            }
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

fn write_http_response<W: Write>(
    writer: &mut W,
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
    let _ = writer.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = writer.write_all(body);
    }
    let _ = writer.flush();
}

fn handle_http_connection(
    mut stream: TcpStream,
    expected_token: &str,
    groups: &[Arc<dyn PlatformToolGroup>],
    turns: &StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    handle_http_exchange(&mut reader, &mut stream, expected_token, groups, turns);
}

fn handle_http_exchange<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    expected_token: &str,
    groups: &[Arc<dyn PlatformToolGroup>],
    turns: &StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>,
) {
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
        write_http_response(writer, "404 Not Found", &[], b"not found");
        return;
    }
    let provided_token = params.get("token").map(String::as_str).unwrap_or("");
    let turn_key = params.get("turn").map(String::as_str).unwrap_or("");
    if provided_token.is_empty() || provided_token != expected_token || turn_key.is_empty() {
        write_http_response(writer, "401 Unauthorized", &[], b"unauthorized");
        return;
    }

    let turn_entry_opt = turns
        .lock()
        .ok()
        .and_then(|map| map.get(turn_key).cloned());
    let Some(turn_entry) = turn_entry_opt else {
        write_http_response(writer, "401 Unauthorized", &[], b"turn expired");
        return;
    };

    match method {
        "GET" => {
            write_http_response(
                writer,
                "405 Method Not Allowed",
                &[("Allow", "POST, DELETE")],
                b"",
            );
            return;
        }
        "DELETE" => {
            write_http_response(writer, "200 OK", &[], b"");
            return;
        }
        "POST" => {}
        _ => {
            write_http_response(
                writer,
                "405 Method Not Allowed",
                &[("Allow", "POST, DELETE")],
                b"",
            );
            return;
        }
    }

    let body_bytes = if is_chunked {
        match read_chunked_body(reader) {
            Some(b) => b,
            None => {
                write_http_response(writer, "400 Bad Request", &[], b"bad chunked body");
                return;
            }
        }
    } else if content_length > MAX_BODY_BYTES {
        write_http_response(writer, "413 Payload Too Large", &[], b"too large");
        return;
    } else {
        let mut buf = vec![0u8; content_length];
        if content_length > 0 && reader.read_exact(&mut buf).is_err() {
            write_http_response(writer, "400 Bad Request", &[], b"incomplete body");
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
            writer,
            "400 Bad Request",
            &[("Content-Type", "application/json")],
            err.to_string().as_bytes(),
        );
        return;
    };

    // Mutate the registered turn's live `McpTurnEffects` directly under its per-turn lock so:
    // 1. No manual field-by-field merge can ever silently drop newly added `McpTurnEffects` fields;
    // 2. Sequential tool calls in the same turn immediately observe prior effects (e.g.
    //    `handoff_to_member` auto-linking docs created by `write_room_doc`, or duplicate-huddle guards).
    let resp_opt = {
        let mut guard = match turn_entry.lock() {
            Ok(g) => g,
            Err(_) => {
                write_http_response(
                    writer,
                    "500 Internal Server Error",
                    &[],
                    b"turn lock poisoned",
                );
                return;
            }
        };
        let RegisteredTurn {
            scope,
            effects,
            active,
            ..
        } = &mut *guard;
        handle_mcp_rpc_request_with_active(&payload, scope, groups, effects, *active)
    };

    match resp_opt {
        None => {
            write_http_response(
                writer,
                "202 Accepted",
                &[("Mcp-Session-Id", turn_key)],
                b"",
            );
        }
        Some(resp) => {
            let body = resp.to_string();
            write_http_response(
                writer,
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

/// Pure JSON-RPC 2.0 MCP handler supporting `initialize`, `ping`, `tools/list`, and `tools/call`.
/// Enforces per-turn scope allowlist on both `tools/list` and `tools/call`.
/// Returns `None` for notifications (no `"id"` field), which map to HTTP `202 Accepted`.
pub fn handle_mcp_rpc_request(
    payload: &Value,
    scope: &McpTurnScope,
    groups: &[Arc<dyn PlatformToolGroup>],
    effects: &mut McpTurnEffects,
) -> Option<Value> {
    handle_mcp_rpc_request_with_active(payload, scope, groups, effects, true)
}

fn handle_mcp_rpc_request_with_active(
    payload: &Value,
    scope: &McpTurnScope,
    groups: &[Arc<dyn PlatformToolGroup>],
    effects: &mut McpTurnEffects,
    active: bool,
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
            if !active {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32000, "message": "Turn is not active" }
                }));
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::handoff::{HandoffCard, HandoffDocRef};
    use crate::infra::mcp::types::{
        McpHuddleOpenRequest, McpReviewVerdict, McpToolAnnotations, McpWrittenRoomDoc,
    };

    struct SideEffectTestGroup;

    impl PlatformToolGroup for SideEffectTestGroup {
        fn list_tools(&self, _scope: &McpTurnScope) -> Vec<McpToolSpec> {
            vec![
                McpToolSpec {
                    name: "test_write_doc",
                    description: "write room doc",
                    input_schema: json!({ "type": "object" }),
                    annotations: McpToolAnnotations::PLATFORM_ACTION,
                },
                McpToolSpec {
                    name: "test_read_doc",
                    description: "read room doc",
                    input_schema: json!({ "type": "object" }),
                    annotations: McpToolAnnotations::READ_ONLY,
                },
                McpToolSpec {
                    name: "test_handoff",
                    description: "handoff with auto-link",
                    input_schema: json!({ "type": "object" }),
                    annotations: McpToolAnnotations::PLATFORM_ACTION,
                },
                McpToolSpec {
                    name: "test_open_huddle",
                    description: "open huddle once per turn",
                    input_schema: json!({ "type": "object" }),
                    annotations: McpToolAnnotations::PLATFORM_ACTION,
                },
                McpToolSpec {
                    name: "test_conclude_and_verdict",
                    description: "conclude huddle and submit review verdict",
                    input_schema: json!({ "type": "object" }),
                    annotations: McpToolAnnotations::PLATFORM_ACTION,
                },
            ]
        }

        fn call_tool(
            &self,
            tool_name: &str,
            _args: &Map<String, Value>,
            _scope: &McpTurnScope,
            effects: &mut McpTurnEffects,
        ) -> Option<Result<String, String>> {
            match tool_name {
                "test_write_doc" => {
                    effects.push_written_room_doc(McpWrittenRoomDoc {
                        id: 3,
                        title: "PDF 转 Word 实施方案".to_string(),
                        category: "design".to_string(),
                        summary: "CLI 一期方案".to_string(),
                        version: 1,
                        action: "created".to_string(),
                    });
                    Some(Ok("wrote doc #3".to_string()))
                }
                "test_read_doc" => {
                    effects.push_fetched_room_doc(3, "PDF 转 Word 实施方案".to_string(), 1);
                    Some(Ok("read doc #3".to_string()))
                }
                "test_handoff" => {
                    let docs: Vec<HandoffDocRef> = effects
                        .written_room_docs
                        .iter()
                        .map(|d| HandoffDocRef {
                            id: d.id,
                            title: d.title.clone(),
                            version: d.version,
                        })
                        .collect();
                    let linked_count = docs.len();
                    effects.handoff_card = Some(HandoffCard {
                        to_agent_ids: vec!["ag_rev".to_string()],
                        to_names: vec!["审核专家".to_string()],
                        task: "评审群文档 #3".to_string(),
                        provided: vec!["实施方案 v1".to_string()],
                        room_docs: docs,
                    });
                    Some(Ok(format!("handoff linked={linked_count}")))
                }
                "test_open_huddle" => {
                    if effects.opened_huddle.is_some() {
                        return Some(Err("already opened".to_string()));
                    }
                    effects.opened_huddle = Some(McpHuddleOpenRequest {
                        title: "PDF 解析选型讨论".to_string(),
                        brief: "对比 pdf2docx 与 PyMuPDF".to_string(),
                        member_names: vec!["ag_6".to_string()],
                        ..Default::default()
                    });
                    Some(Ok("huddle requested".to_string()))
                }
                "test_conclude_and_verdict" => {
                    effects.concluded_huddle = Some("达成统一方案".to_string());
                    effects.review_verdict = Some(McpReviewVerdict {
                        verdict: "approved".to_string(),
                        summary: "单测全绿".to_string(),
                        target_unit_ids: vec![],
                        checks_run: vec!["cargo test".to_string()],
                        blocker_role: String::new(),
                    });
                    Some(Ok("recorded".to_string()))
                }
                _ => None,
            }
        }
    }

    fn post_mcp_in_memory(
        token: &str,
        groups: &[Arc<dyn PlatformToolGroup>],
        turns: &StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>,
        url: &str,
        body: &Value,
    ) -> (u16, String) {
        let rest = url.strip_prefix("http://").expect("http url");
        let (addr, path_and_query) = rest.split_once('/').expect("url path");
        let payload = body.to_string();
        let req = format!(
            "POST /{path_and_query} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let mut reader = std::io::Cursor::new(req.into_bytes());
        let mut out = Vec::new();
        handle_http_exchange(&mut reader, &mut out, token, groups, turns);
        let raw = String::from_utf8(out).expect("utf8 http response");
        let (head, resp_body) = raw.split_once("\r\n\r\n").expect("http separator");
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .expect("http status code");
        (status, resp_body.to_string())
    }

    fn rpc_call_tool(id: i64, name: &str) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": {}
            }
        })
    }

    #[test]
    fn http_mcp_turn_persists_all_effects_and_shares_state_across_calls() {
        let groups: Vec<Arc<dyn PlatformToolGroup>> = vec![Arc::new(SideEffectTestGroup)];
        let turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let token = "test_secret_token";
        let scope = McpTurnScope {
            turn_key: "turn_e2e_1".to_string(),
            room_id: "rm_test".to_string(),
            agent_id: "ag_arch".to_string(),
            agent_name: "方案专家".to_string(),
            is_group_chat: true,
            allow_room_docs: true,
            allow_handoff: true,
            allow_open_huddle: true,
            allow_conclude_huddle: true,
            allow_review_verdict: true,
            ..Default::default()
        };
        let url = format!(
            "http://127.0.0.1:0/mcp?token={}&turn={}",
            percent_encode(token),
            percent_encode(&scope.turn_key)
        );
        turns.lock().unwrap().insert(
            scope.turn_key.clone(),
            Arc::new(StdMutex::new(RegisteredTurn {
                scope: scope.clone(),
                effects: McpTurnEffects::default(),
                lease_id: 1,
                active: true,
            })),
        );
        let scoped = collect_scoped_tools(&groups, &scope);
        let lease = McpTurnLease {
            turns: turns.clone(),
            turn_key: scope.turn_key.clone(),
            lease_id: 1,
            persistent_slot: false,
            mount: PlatformMcpMount {
                server_name: ONE_MCP_SERVER_NAME.to_string(),
                url: url.clone(),
                allowed_tools: scoped.iter().map(|s| s.name.to_string()).collect(),
            },
            tool_catalog: scoped
                .iter()
                .map(|s| (s.name.to_string(), s.one_line_summary()))
                .collect(),
            consumed: false,
        };
        assert_eq!(lease.tool_catalog().len(), 5);

        let (s1, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(1, "test_write_doc"));
        assert_eq!(s1, 200);

        let (s2, b2) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(2, "test_handoff"));
        assert_eq!(s2, 200);
        // Proves call #2 saw `written_room_docs` populated by call #1 on the same turn lease.
        assert!(b2.contains("handoff linked=1"), "response was: {b2}");

        let (s3, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(3, "test_read_doc"));
        assert_eq!(s3, 200);

        let (s4, b4) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(4, "test_open_huddle"));
        assert_eq!(s4, 200);
        assert!(b4.contains("huddle requested"), "response was: {b4}");

        // Second `open_role_huddle` in the same turn must observe `opened_huddle.is_some()`.
        let (s5, b5) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(5, "test_open_huddle"));
        assert_eq!(s5, 200);
        assert!(b5.contains("already opened"), "response was: {b5}");

        let (s6, _) = post_mcp_in_memory(
            token,
            &groups,
            &turns,
            &url,
            &rpc_call_tool(6, "test_conclude_and_verdict"),
        );
        assert_eq!(s6, 200);

        let effects = lease.finish();
        assert_eq!(effects.written_room_docs.len(), 1);
        assert_eq!(effects.written_room_docs[0].id, 3);
        assert_eq!(effects.fetched_room_docs.len(), 1);
        assert_eq!(effects.fetched_room_docs[0].0, 3);

        let card = effects.handoff_card.expect("handoff_card must survive finish");
        assert_eq!(card.to_agent_ids, vec!["ag_rev"]);
        assert_eq!(card.room_docs.len(), 1);
        assert_eq!(card.room_docs[0].id, 3);

        let huddle = effects
            .opened_huddle
            .expect("opened_huddle must survive finish");
        assert_eq!(huddle.title, "PDF 解析选型讨论");
        assert_eq!(effects.concluded_huddle.as_deref(), Some("达成统一方案"));

        let verdict = effects
            .review_verdict
            .expect("review_verdict must survive finish");
        assert_eq!(verdict.verdict, "approved");

        // Expired turn must immediately reject subsequent calls.
        let (s7, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(7, "test_write_doc"));
        assert_eq!(s7, 401);
    }

    #[test]
    fn persistent_slot_stays_dormant_between_turns_and_blocks_tool_calls() {
        let groups: Vec<Arc<dyn PlatformToolGroup>> = vec![Arc::new(SideEffectTestGroup)];
        let turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let token = "slot_secret_token";
        let slot_key = "slot:chat:rm_1:ag_1".to_string();
        let scope = McpTurnScope {
            turn_key: slot_key.clone(),
            room_id: "rm_1".to_string(),
            agent_id: "ag_1".to_string(),
            agent_name: "方案专家".to_string(),
            is_group_chat: true,
            allow_room_docs: true,
            ..Default::default()
        };
        let url = format!(
            "http://127.0.0.1:0/mcp?token={}&turn={}",
            percent_encode(token),
            percent_encode(&slot_key)
        );
        turns.lock().unwrap().insert(
            slot_key.clone(),
            Arc::new(StdMutex::new(RegisteredTurn {
                scope: scope.clone(),
                effects: McpTurnEffects::default(),
                lease_id: 1,
                active: true,
            })),
        );
        let scoped = collect_scoped_tools(&groups, &scope);
        let lease1 = McpTurnLease {
            turns: turns.clone(),
            turn_key: slot_key.clone(),
            lease_id: 1,
            persistent_slot: true,
            mount: PlatformMcpMount {
                server_name: ONE_MCP_SERVER_NAME.to_string(),
                url: url.clone(),
                allowed_tools: scoped.iter().map(|s| s.name.to_string()).collect(),
            },
            tool_catalog: scoped
                .iter()
                .map(|s| (s.name.to_string(), s.one_line_summary()))
                .collect(),
            consumed: false,
        };

        // Turn 1 active: tool call works
        let (st1, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(1, "test_write_doc"));
        assert_eq!(st1, 200);
        let fx1 = lease1.finish();
        assert_eq!(fx1.written_room_docs.len(), 1);

        // Between turns (dormant): ping & tools/list succeed (HTTP 200), tools/call rejected (-32000)
        let (st_ping, body_ping) = post_mcp_in_memory(
            token,
            &groups,
            &turns,
            &url,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
        );
        assert_eq!(st_ping, 200);
        assert!(body_ping.contains("\"result\":{}"), "ping body: {body_ping}");

        let (st_list, body_list) = post_mcp_in_memory(
            token,
            &groups,
            &turns,
            &url,
            &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        );
        assert_eq!(st_list, 200);
        assert!(body_list.contains("test_write_doc"), "list body: {body_list}");

        let (st_call, body_call) =
            post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(4, "test_write_doc"));
        assert_eq!(st_call, 200);
        assert!(body_call.contains("-32000") && body_call.contains("Turn is not active"), "dormant call body: {body_call}");

        // Reactivate for Turn 2 on the exact same slot URL
        {
            let entry = turns.lock().unwrap().get(&slot_key).cloned().unwrap();
            let mut g = entry.lock().unwrap();
            g.lease_id = 2;
            g.active = true;
            g.effects = McpTurnEffects::default();
        }
        let lease2 = McpTurnLease {
            turns: turns.clone(),
            turn_key: slot_key.clone(),
            lease_id: 2,
            persistent_slot: true,
            mount: PlatformMcpMount {
                server_name: ONE_MCP_SERVER_NAME.to_string(),
                url: url.clone(),
                allowed_tools: scoped.iter().map(|s| s.name.to_string()).collect(),
            },
            tool_catalog: Vec::new(),
            consumed: false,
        };
        let (st2, _) = post_mcp_in_memory(token, &groups, &turns, &url, &rpc_call_tool(5, "test_read_doc"));
        assert_eq!(st2, 200);
        let fx2 = lease2.finish();
        assert_eq!(fx2.written_room_docs.len(), 0);
        assert_eq!(fx2.fetched_room_docs.len(), 1);
    }
}
