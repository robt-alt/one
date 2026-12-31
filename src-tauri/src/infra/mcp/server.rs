use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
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
    groups: Arc<StdRwLock<Vec<Arc<dyn PlatformToolGroup>>>>,
    turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>>,
    accept_thread: StdMutex<Option<std::thread::JoinHandle<()>>>,
    next_lease_id: AtomicU64,
    tools_list_revision: Arc<AtomicU64>,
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

    /// Consume and end this turn lease, returning all structured side effects recorded via MCP.
    pub fn finish(mut self) -> McpTurnEffects {
        self.consumed = true;
        // N-P1-06: Decouple table lock from entry lock so slow turns never stall other turns!
        let entry_opt = self
            .turns
            .lock()
            .ok()
            .and_then(|map| map.get(&self.turn_key).cloned());
        let Some(entry) = entry_opt else {
            return McpTurnEffects::default();
        };
        let (matched, effects) = entry
            .lock()
            .ok()
            .map(|mut guard| {
                if guard.lease_id == self.lease_id {
                    guard.active = false;
                    (true, std::mem::take(&mut guard.effects))
                } else {
                    (false, McpTurnEffects::default())
                }
            })
            .unwrap_or((false, McpTurnEffects::default()));
        if matched && !self.persistent_slot {
            if let Ok(mut map) = self.turns.lock() {
                if let Some(cur) = map.get(&self.turn_key) {
                    if Arc::ptr_eq(cur, &entry) {
                        map.remove(&self.turn_key);
                    }
                }
            }
        }
        effects
    }
}

impl Drop for McpTurnLease {
    fn drop(&mut self) {
        if !self.consumed {
            let entry_opt = self
                .turns
                .lock()
                .ok()
                .and_then(|map| map.get(&self.turn_key).cloned());
            if let Some(entry) = entry_opt {
                let matched = entry
                    .lock()
                    .ok()
                    .map(|mut guard| {
                        if guard.lease_id == self.lease_id {
                            guard.active = false;
                            guard.effects = McpTurnEffects::default();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if matched && !self.persistent_slot {
                    if let Ok(mut map) = self.turns.lock() {
                        if let Some(cur) = map.get(&self.turn_key) {
                            if Arc::ptr_eq(cur, &entry) {
                                map.remove(&self.turn_key);
                            }
                        }
                    }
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
        let groups = Arc::new(StdRwLock::new(groups));
        let turns: Arc<StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let tools_list_revision = Arc::new(AtomicU64::new(1));

        let flag_clone = shutdown_flag.clone();
        let token_clone = token.clone();
        let groups_clone = groups.clone();
        let turns_clone = turns.clone();
        let rev_clone = tools_list_revision.clone();
        let _ = listener.set_nonblocking(true);
        let accept_handle = std::thread::Builder::new()
            .name("one-platform-mcp".to_string())
            .spawn(move || {
                loop {
                    if flag_clone.load(Ordering::Acquire) {
                        break;
                    }
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            if flag_clone.load(Ordering::Acquire) {
                                break;
                            }
                            let _ = stream.set_nonblocking(false);
                            let tok = token_clone.clone();
                            let grps = groups_clone
                                .read()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            let trns = turns_clone.clone();
                            let rev = rev_clone.load(Ordering::Acquire);
                            std::thread::spawn(move || {
                                handle_http_connection(stream, &tok, &grps, &trns, rev);
                            });
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(15));
                        }
                        Err(_) => {
                            if flag_clone.load(Ordering::Acquire) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(15));
                        }
                    }
                }
            })
            .ok();

        tracing::info!("[mcp:platform] listening on http://{}/mcp", addr);
        Some(Self {
            addr,
            token,
            shutdown_flag,
            groups,
            turns,
            accept_thread: StdMutex::new(accept_handle),
            next_lease_id: AtomicU64::new(1),
            tools_list_revision,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Current monotonic tool-list revision bumped whenever dynamic tools (e.g. published
    /// chat-callable workflows) are added, updated, or removed (`D11` / `listChanged`).
    pub fn tools_list_revision(&self) -> u64 {
        self.tools_list_revision.load(Ordering::Acquire)
    }

    /// Notify connected / polling MCP clients that the dynamic tools list has changed (`D11`).
    pub fn notify_tools_list_changed(&self) -> u64 {
        let next = self.tools_list_revision.fetch_add(1, Ordering::AcqRel) + 1;
        tracing::debug!("[mcp:platform] tools/list_changed revision={}", next);
        next
    }

    /// Standard MCP JSON-RPC 2.0 `notifications/tools/list_changed` payload.
    pub fn tools_list_changed_notification() -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/tools/list_changed"
        })
    }

    #[cfg(test)]
    pub fn new_in_memory(groups: Vec<Arc<dyn PlatformToolGroup>>) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            token: "test_token".to_string(),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            groups: Arc::new(StdRwLock::new(groups)),
            turns: Arc::new(StdMutex::new(HashMap::new())),
            accept_thread: StdMutex::new(None),
            next_lease_id: AtomicU64::new(1),
            tools_list_revision: Arc::new(AtomicU64::new(1)),
        }
    }

    #[cfg(test)]
    pub fn dispatch_rpc_for_test(
        &self,
        payload: &Value,
        scope: &McpTurnScope,
    ) -> (u64, Option<Value>, McpTurnEffects) {
        let groups = self
            .groups
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let rev = self.tools_list_revision();
        let mut effects = McpTurnEffects::default();
        let resp = handle_mcp_rpc_request(payload, scope, &groups, &mut effects);
        (rev, resp, effects)
    }

    /// Dynamically mount an additional `PlatformToolGroup` (e.g. `WorkflowPlatformToolGroup`)
    /// after server startup without introducing initialization cycles.
    pub fn register_group(&self, group: Arc<dyn PlatformToolGroup>) {
        if let Ok(mut guard) = self.groups.write() {
            guard.push(group);
        }
        self.notify_tools_list_changed();
    }

    /// Register a single turn's server-side capability scope and return an RAII lease
    /// containing its scoped loopback URL and exact exposed tool allowlist.
    ///
    /// When `scope.turn_key` starts with `slot:`, the slot URL stays fixed across consecutive
    /// turns so persistent CLI/ACP runtimes keep their MCP connection & KV cache warm.
    pub fn register_turn(&self, scope: McpTurnScope) -> McpTurnLease {
        let groups_snap = self.groups.read().map(|g| g.clone()).unwrap_or_default();
        let scoped_specs = collect_scoped_tools(&groups_snap, &scope);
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
        // T-P0-06: When turn_id is supplied (P0 turn-scoped authorization), bind turn_id & fence
        // into the mount URL so delayed requests from a previous turn are rejected even on a reused slot!
        let url = if !scope.turn_id.trim().is_empty() && !persistent_slot {
            format!(
                "http://{}/mcp?token={}&turn={}&turn_id={}&fence={}",
                self.addr,
                percent_encode(&self.token),
                percent_encode(&turn_key),
                percent_encode(&scope.turn_id),
                scope.fence,
            )
        } else {
            format!(
                "http://{}/mcp?token={}&turn={}",
                self.addr,
                percent_encode(&self.token),
                percent_encode(&turn_key),
            )
        };
        // N-P1-06: Never hold table lock while locking an entry mutex!
        let existing_slot = if persistent_slot {
            self.turns
                .lock()
                .ok()
                .and_then(|map| map.get(&turn_key).cloned())
        } else {
            None
        };
        if let Some(existing) = existing_slot {
            if let Ok(mut guard) = existing.lock() {
                guard.scope = scope;
                guard.effects = McpTurnEffects::default();
                guard.lease_id = lease_id;
                guard.active = true;
            }
        } else if let Ok(mut map) = self.turns.lock() {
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
    /// Never removes a slot whose turn is currently `active == true` (N-P1-06 decoupled locking).
    pub fn evict_slot(&self, turn_key: &str) {
        let entry_opt = self
            .turns
            .lock()
            .ok()
            .and_then(|map| map.get(turn_key).cloned());
        if let Some(entry) = entry_opt {
            let is_dormant = entry.lock().ok().map(|g| !g.active).unwrap_or(false);
            if is_dormant {
                if let Ok(mut map) = self.turns.lock() {
                    if let Some(cur) = map.get(turn_key) {
                        if Arc::ptr_eq(cur, &entry) {
                            map.remove(turn_key);
                        }
                    }
                }
            }
        }
    }

    pub fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        if let Ok(mut grps) = self.groups.write() {
            grps.clear();
        }
        if let Ok(mut trns) = self.turns.lock() {
            trns.clear();
        }
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(120));
        if let Some(handle) = self
            .accept_thread
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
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
    tools_revision: u64,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    handle_http_exchange(
        &mut reader,
        &mut stream,
        expected_token,
        groups,
        turns,
        tools_revision,
    );
}

fn handle_http_exchange<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    expected_token: &str,
    groups: &[Arc<dyn PlatformToolGroup>],
    turns: &StdMutex<HashMap<String, Arc<StdMutex<RegisteredTurn>>>>,
    tools_revision: u64,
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
    let provided_turn_id = params.get("turn_id").map(String::as_str);
    let provided_fence = params
        .get("fence")
        .and_then(|v| v.parse::<i64>().ok());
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
        // T-P0-06: Reject stale delayed turn_id / fence proofs even on a reused slot!
        if let Some(req_tid) = provided_turn_id {
            if !scope.turn_id.is_empty() && scope.turn_id != req_tid {
                write_http_response(writer, "401 Unauthorized", &[], b"stale turn_id");
                return;
            }
        }
        if let Some(req_fence) = provided_fence {
            if scope.fence > 0 && scope.fence != req_fence {
                write_http_response(writer, "401 Unauthorized", &[], b"stale fence");
                return;
            }
        }
        handle_mcp_rpc_request_with_active(&payload, scope, groups, effects, *active)
    };

    let rev_header = tools_revision.to_string();
    match resp_opt {
        None => {
            write_http_response(
                writer,
                "202 Accepted",
                &[
                    ("Mcp-Session-Id", turn_key),
                    ("X-One-Tools-Revision", rev_header.as_str()),
                ],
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
                    ("X-One-Tools-Revision", rev_header.as_str()),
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
                "capabilities": { "tools": { "listChanged": true } },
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
    // N-P1-06: Roomless Work / Workflow / Project-doc turns are valid without a fake room_id,
    // while room-specific tools still enforce non-empty room_id inside their own tool group.
    let has_valid_context = !scope.room_id.trim().is_empty()
        || !scope.work_order_id.trim().is_empty()
        || !scope.run_id.trim().is_empty()
        || scope.allow_review_verdict
        || scope.allow_project_docs;
    if scope.agent_id.trim().is_empty() || !has_valid_context {
        return json!({
            "isError": true,
            "content": [{ "type": "text", "text": "Missing agent_id or valid turn context on MCP turn." }]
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
#[path = "server_tests.rs"]
mod tests;
