use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::infra::sqlite::Database;
use crate::plugins::{
    LocalMcpRuntimeSpec, McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership,
    PluginCapability, PluginCapabilityKind, PluginContributes, PluginManifest, PluginRuntimePool,
    PluginRuntimePoolConfig, PluginService,
};

fn stdio_manifest(
    plugin_id: &str,
    script: &str,
    lifecycle: McpLifecyclePolicy,
    concurrency_mode: McpConcurrencyMode,
    idle_timeout_secs: Option<u64>,
) -> PluginManifest {
    PluginManifest {
        manifest_version: 1,
        id: plugin_id.to_string(),
        version: "1.0.0".to_string(),
        name: format!("Test MCP {plugin_id}"),
        description: "Test managed stdio MCP server".to_string(),
        categories: vec!["testing".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec!["-u".to_string(), "-c".to_string(), script.to_string()],
                env: HashMap::new(),
                cwd: None,
                timeout_secs: Some(10),
                lifecycle,
                idle_timeout_secs,
                concurrency_mode,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: vec![],
        },
        capabilities: vec![
            PluginCapability {
                id: format!("{plugin_id}:ping"),
                name: "ping".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Return PID and sequential call counter".to_string(),
                categories: vec!["testing".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            },
            PluginCapability {
                id: format!("{plugin_id}:slow_task"),
                name: "slow_task".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Async delayed work supporting notifications/cancelled".to_string(),
                categories: vec!["testing".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            },
            PluginCapability {
                id: format!("{plugin_id}:get_cancelled"),
                name: "get_cancelled".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Return cancelled request IDs received by this process".to_string(),
                categories: vec!["testing".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            },
        ],
    }
}

/// Multithreaded Python stdio MCP server supporting concurrent `tools/call` multiplexing,
/// `notifications/cancelled` tracking, and per-process PID/counter reporting.
const MULTIPLEXED_STDIO_MCP_PY: &str = r#"
import sys, os, json, time, threading

lock = threading.Lock()
call_count = 0
cancelled_ids = []

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def handle_call(rid, tool_name, arguments):
    global call_count
    if tool_name == "ping":
        with lock:
            call_count += 1
            n = call_count
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"pid={os.getpid()},call={n}"}]}})
    elif tool_name == "slow_task":
        delay_ms = int(arguments.get("delay_ms", 200))
        label = arguments.get("label", "task")
        time.sleep(delay_ms / 1000.0)
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"pid={os.getpid()},label={label}"}]}})
    elif tool_name == "get_cancelled":
        with lock:
            cids = list(cancelled_ids)
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"pid={os.getpid()},cancelled={len(cids)}"}]}})
    else:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown tool"}})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method")
    rid = req.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}}})
    elif method == "notifications/initialized":
        continue
    elif method == "notifications/cancelled":
        with lock:
            cancelled_ids.append(req.get("params", {}).get("requestId"))
    elif method == "tools/call":
        p = req.get("params", {})
        t = threading.Thread(target=handle_call, args=(rid, p.get("name"), p.get("arguments", {})), daemon=True)
        t.start()
"#;

/// Python stdio MCP server that pushes continuous `notifications/event` messages once initialized.
const PERSISTENT_EVENT_MCP_PY: &str = r#"
import sys, os, json, time, threading

lock = threading.Lock()
stop_ev = threading.Event()

def send(obj):
    with lock:
        try:
            sys.stdout.write(json.dumps(obj) + "\n")
            sys.stdout.flush()
        except Exception:
            stop_ev.set()

def push_events():
    seq = 0
    while not stop_ev.is_set():
        seq += 1
        send({"jsonrpc": "2.0", "method": "notifications/event", "params": {"pid": os.getpid(), "seq": seq}})
        time.sleep(0.04)

started_pusher = False
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method")
    rid = req.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}}})
    elif method == "notifications/initialized":
        if not started_pusher:
            started_pusher = True
            threading.Thread(target=push_events, daemon=True).start()
    elif method == "tools/call":
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"pid={os.getpid()}"}]}})
stop_ev.set()
"#;

/// A20: Dormant on Core boot & catalog browse; first call handshakes; warm reuse within idle
/// window; auto-reap after idle timeout; seamless re-awakening on subsequent call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a20_dormant_on_boot_and_browse_lazy_handshake_hot_reuse_idle_reap_and_reawaken() {
    let db = Database::open_in_memory().expect("in-memory db");
    let pool = Arc::new(PluginRuntimePool::with_config(PluginRuntimePoolConfig {
        default_idle_timeout: Duration::from_millis(220),
        reaper_poll_interval: Duration::from_millis(50),
        persistent_base_backoff: Duration::from_millis(40),
        persistent_max_backoff: Duration::from_millis(200),
    }));
    let svc = PluginService::with_runtime_pool(db, pool.clone());

    svc.install_manifest_plugin(
        Some("space_a"),
        stdio_manifest(
            "demo.lazy",
            MULTIPLEXED_STDIO_MCP_PY,
            McpLifecyclePolicy::IdleTimeout,
            McpConcurrencyMode::Shared,
            None,
        ),
        "local_mcp",
        "local://demo.lazy",
        true,
    )
    .expect("install lazy plugin");

    // 1. Core startup restore + catalog browsing MUST keep ordinary IdleTimeout plugin dormant (0 spawns!)
    svc.restore_persistent_listeners(None);
    let _catalog = svc.list_plugins_for_space(Some("space_a")).expect("list");
    let _disc = svc
        .discover_authorized_capabilities("space_a", "ag_1", None)
        .expect("discover");
    assert_eq!(pool.total_spawn_count(), 0);
    assert_eq!(pool.live_instance_count(), 0);

    // 2. First call completes handshake and spawns exactly 1 process
    let r1 = svc
        .invoke_capability_async("space_a", "ag_1", "demo.lazy:ping", json!({}), None)
        .await
        .expect("first invoke");
    assert!(r1.ends_with(",call=1"), "unexpected r1: {r1}");
    let pid1 = r1.split(',').next().unwrap().to_string();
    assert_eq!(pool.total_spawn_count(), 1);
    assert_eq!(pool.live_instance_count(), 1);

    // 3. Second call inside idle window reuses the exact same warm OS process!
    let r2 = svc
        .invoke_capability_async("space_a", "ag_2", "demo.lazy:ping", json!({}), None)
        .await
        .expect("warm reuse invoke");
    assert_eq!(r2, format!("{pid1},call=2"));
    assert_eq!(pool.total_spawn_count(), 1);

    // 4. After idle timeout expires, reaper releases the idle process cleanly
    tokio::time::sleep(Duration::from_millis(280)).await;
    let reaped = pool.reap_idle_once().await;
    assert_eq!(reaped, 1);
    assert_eq!(pool.live_instance_count(), 0);

    // 5. Next call seamlessly re-awakens a fresh managed process!
    let r3 = svc
        .invoke_capability_async("space_a", "ag_1", "demo.lazy:ping", json!({}), None)
        .await
        .expect("reawaken invoke");
    assert!(r3.ends_with(",call=1"), "fresh process must reset call counter: {r3}");
    let pid2 = r3.split(',').next().unwrap().to_string();
    assert_ne!(pid1, pid2, "re-awakened process should have a fresh OS PID");
    assert_eq!(pool.total_spawn_count(), 2);

    pool.shutdown_all().await;
    assert_eq!(pool.live_instance_count(), 0);
}

/// A21: Two concurrent Agents invoke the same `Shared` MCP plugin -> strictly 1 process spawned;
/// cancelling Agent B sends ONLY `notifications/cancelled` without killing the shared process or
/// interrupting Agent A's long-running task; idle timer starts ONLY after the last task finishes!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a21_shared_instance_multiplexes_concurrent_agents_scoped_cancel_preserves_long_task_and_delays_idle_reap() {
    let db = Database::open_in_memory().expect("in-memory db");
    let pool = Arc::new(PluginRuntimePool::with_config(PluginRuntimePoolConfig {
        default_idle_timeout: Duration::from_millis(220),
        reaper_poll_interval: Duration::from_millis(50),
        persistent_base_backoff: Duration::from_millis(40),
        persistent_max_backoff: Duration::from_millis(200),
    }));
    let svc = PluginService::with_runtime_pool(db, pool.clone());

    svc.install_manifest_plugin(
        Some("space_a"),
        stdio_manifest(
            "demo.shared",
            MULTIPLEXED_STDIO_MCP_PY,
            McpLifecyclePolicy::IdleTimeout,
            McpConcurrencyMode::Shared,
            None,
        ),
        "local_mcp",
        "local://demo.shared",
        true,
    )
    .expect("install shared plugin");

    let cancel_b = CancellationToken::new();
    let svc_a = svc.clone();
    let svc_b = svc.clone();
    let cancel_b_clone = cancel_b.clone();

    // Launch two simultaneous calls from Agent A (long 450ms task) and Agent B (3000ms task to cancel)
    let task_a = tokio::spawn(async move {
        svc_a
            .invoke_capability_async(
                "space_a",
                "ag_alpha",
                "demo.shared:slow_task",
                json!({"delay_ms": 450, "label": "long_a"}),
                None,
            )
            .await
    });
    let task_b = tokio::spawn(async move {
        svc_b
            .invoke_capability_async(
                "space_a",
                "ag_beta",
                "demo.shared:slow_task",
                json!({"delay_ms": 3000, "label": "cancel_b"}),
                Some(cancel_b_clone),
            )
            .await
    });

    // Wait briefly for both requests to be in flight on the single shared process
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(pool.total_spawn_count(), 1, "single-flight must spawn strictly 1 shared process");
    assert_eq!(pool.live_instance_count(), 1);

    // Cancel ONLY Agent B!
    cancel_b.cancel();
    let res_b = task_b.await.expect("join b");
    assert!(res_b.is_err());
    assert_eq!(res_b.unwrap_err().code, "plugin.mcp_cancelled");

    // While Agent A is STILL running (and even past the 220ms idle window!), reaper MUST NOT reap!
    tokio::time::sleep(Duration::from_millis(160)).await;
    let reaped_while_active = pool.reap_idle_once().await;
    assert_eq!(
        reaped_while_active, 0,
        "Idle reaper must NEVER reap while Agent A's long task is still active!"
    );

    // Agent A finishes cleanly on the exact same live process!
    let res_a = task_a
        .await
        .expect("join a")
        .expect("Agent A long task must succeed despite Agent B cancel");
    assert!(res_a.ends_with(",label=long_a"), "unexpected res_a: {res_a}");
    let pid_a = res_a.split(',').next().unwrap().to_string();
    assert_eq!(pool.total_spawn_count(), 1);

    // Confirm the SAME process received MCP `notifications/cancelled` for Agent B
    let cancel_check = svc
        .invoke_capability_async("space_a", "ag_alpha", "demo.shared:get_cancelled", json!({}), None)
        .await
        .expect("check cancelled");
    assert_eq!(cancel_check, format!("{pid_a},cancelled=1"));

    // Immediately after the last request ends (< 220ms), reaper still keeps it warm;
    // ONLY after the idle countdown elapses post-last-request does it reap!
    assert_eq!(pool.reap_idle_once().await, 0);
    tokio::time::sleep(Duration::from_millis(270)).await;
    assert_eq!(pool.reap_idle_once().await, 1);
    assert_eq!(pool.live_instance_count(), 0);

    pool.shutdown_all().await;
}

/// A22 (Part 1): Enabled `Persistent` listener receives events continuously across idle windows,
/// auto-reconnects with backoff when disconnected, and stops reconnecting immediately once disabled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a22_persistent_listener_receives_events_across_idle_auto_reconnects_and_stops_on_disable() {
    let db = Database::open_in_memory().expect("in-memory db");
    let pool = Arc::new(PluginRuntimePool::with_config(PluginRuntimePoolConfig {
        default_idle_timeout: Duration::from_millis(120),
        reaper_poll_interval: Duration::from_millis(40),
        persistent_base_backoff: Duration::from_millis(40),
        persistent_max_backoff: Duration::from_millis(160),
    }));
    let svc = PluginService::with_runtime_pool(db, pool.clone());

    // Install one ordinary IdleTimeout tool + one Persistent listener
    svc.install_manifest_plugin(
        Some("space_a"),
        stdio_manifest(
            "demo.ordinary",
            MULTIPLEXED_STDIO_MCP_PY,
            McpLifecyclePolicy::IdleTimeout,
            McpConcurrencyMode::Shared,
            None,
        ),
        "local_mcp",
        "local://demo.ordinary",
        true,
    )
    .expect("install ordinary");

    svc.install_manifest_plugin(
        Some("space_a"),
        stdio_manifest(
            "demo.listener",
            PERSISTENT_EVENT_MCP_PY,
            McpLifecyclePolicy::Persistent,
            McpConcurrencyMode::Shared,
            None,
        ),
        "local_mcp",
        "local://demo.listener",
        true,
    )
    .expect("install persistent listener");

    let shutdown = CancellationToken::new();
    let tracker = TaskTracker::new();
    svc.start_runtime_loops_tracked(shutdown.clone(), &tracker);

    // Wait for persistent listener to connect and push events past ordinary idle timeout (120ms)
    let mut initial_pid = None;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let statuses = svc.list_runtime_status(Some("space_a")).expect("status");
        if let Some(st) = statuses.iter().find(|s| s.plugin_id == "demo.listener") {
            if st.state == "running" && st.received_notifications >= 2 {
                initial_pid = st.pid;
                break;
            }
        }
    }
    let pid1 = initial_pid.expect("persistent listener should be running and receiving events");
    // Ordinary IdleTimeout tool stayed completely dormant!
    let statuses = svc.list_runtime_status(Some("space_a")).expect("status");
    assert!(
        statuses.iter().all(|s| s.plugin_id != "demo.ordinary"),
        "ordinary plugin must remain dormant while persistent listener runs"
    );

    // Idle reaper must NOT reap the persistent listener!
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(pool.reap_idle_once().await, 0);

    // Simulate sudden disconnect by killing the persistent listener child PID via OS signal
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid1.to_string()])
            .status();
    }

    // Wait for exponential-backoff auto-reconnect to establish a fresh PID and resume events!
    let mut reconnected_pid = None;
    let mut reconnect_count = 0u64;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let statuses = svc.list_runtime_status(Some("space_a")).expect("status");
        if let Some(st) = statuses.iter().find(|s| s.plugin_id == "demo.listener") {
            if st.state == "running" && st.pid.is_some_and(|p| p != pid1) && st.reconnect_count >= 1
            {
                reconnected_pid = st.pid;
                reconnect_count = st.reconnect_count;
                break;
            }
        }
    }
    let pid2 = reconnected_pid.expect("persistent listener must auto-reconnect after disconnect");
    assert_ne!(pid1, pid2);
    assert!(reconnect_count >= 1);

    // Confirm notifications arrived from BOTH the original PID and the reconnected PID!
    tokio::time::sleep(Duration::from_millis(100)).await;
    let notes = pool.recent_notifications(Some("space_a"), Some("demo.listener"));
    assert!(notes
        .iter()
        .any(|n| n.params.get("pid").and_then(|v| v.as_u64()) == Some(u64::from(pid1))));
    assert!(notes
        .iter()
        .any(|n| n.params.get("pid").and_then(|v| v.as_u64()) == Some(u64::from(pid2))));

    // Disabling the plugin in `space_a` MUST stop the listener and halt all reconnection!
    svc.set_space_plugin_enabled(Some("space_a"), "demo.listener", false, None)
        .expect("disable persistent listener");
    tokio::time::sleep(Duration::from_millis(80)).await;
    let spawns_after_disable = pool.total_spawn_count();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        pool.total_spawn_count(),
        spawns_after_disable,
        "Disabled persistent listener must NOT attempt further reconnects"
    );
    assert_eq!(pool.live_instance_count(), 0);

    shutdown.cancel();
    pool.shutdown_all().await;
    tracker.close();
    let _ = tokio::time::timeout(Duration::from_secs(2), tracker.wait()).await;
}

/// A22 (Part 2): Ownership boundary proof — releasing connections or shutting down Core terminates
/// ONLY `ManagedByOne` child processes; an independently launched user app (`ExternalAttached` over
/// local TCP) stays 100% alive and continues serving requests after One Core stops!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a22_external_attached_user_app_survives_connection_release_and_core_shutdown() {
    // Spawn an independent user-launched external TCP MCP bridge (simulating user's own Blender/Figma)
    let external_app_py = r#"
import sys, os, json, socket, threading

srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", 0))
port = srv.getsockname()[1]
srv.listen(8)
sys.stdout.write(f"READY:{port}:{os.getpid()}\n")
sys.stdout.flush()

def serve_client(conn):
    f_in = conn.makefile("r", encoding="utf-8")
    f_out = conn.makefile("w", encoding="utf-8")
    try:
        for line in f_in:
            line = line.strip()
            if not line:
                continue
            req = json.loads(line)
            rid = req.get("id")
            method = req.get("method")
            if method == "initialize":
                resp = {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}}}
            elif method == "tools/call":
                resp = {"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"external_alive_pid={os.getpid()}"}]}}
            else:
                continue
            f_out.write(json.dumps(resp) + "\n")
            f_out.flush()
    except Exception:
        pass
    finally:
        try: conn.close()
        except Exception: pass

while True:
    c, _ = srv.accept()
    threading.Thread(target=serve_client, args=(c,), daemon=True).start()
"#;

    struct ExternalProcessGuard(std::process::Child);
    impl Drop for ExternalProcessGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let mut ext_child = Command::new("python3")
        .args(["-u", "-c", external_app_py])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn external user app");
    let ext_stdout = ext_child.stdout.take().expect("ext stdout");
    let mut ext_guard = ExternalProcessGuard(ext_child);
    let mut ext_reader = BufReader::new(ext_stdout);
    let mut ready_line = String::new();
    ext_reader
        .read_line(&mut ready_line)
        .expect("read READY line");
    let parts: Vec<&str> = ready_line.trim().split(':').collect();
    assert_eq!(parts[0], "READY", "external server failed to start: {ready_line}");
    let ext_port: u16 = parts[1].parse().expect("port");
    let ext_pid: u32 = parts[2].parse().expect("pid");

    let db = Database::open_in_memory().expect("in-memory db");
    let pool = Arc::new(PluginRuntimePool::new());
    let svc = PluginService::with_runtime_pool(db, pool.clone());

    // 1. Install a One-managed stdio plugin
    svc.install_manifest_plugin(
        Some("space_a"),
        stdio_manifest(
            "one.managed",
            MULTIPLEXED_STDIO_MCP_PY,
            McpLifecyclePolicy::IdleTimeout,
            McpConcurrencyMode::Shared,
            None,
        ),
        "local_mcp",
        "local://one.managed",
        true,
    )
    .expect("install managed");

    // 2. Install an ExternalAttached plugin pointing to the user's independent app
    let external_manifest = PluginManifest {
        manifest_version: 1,
        id: "user.external_blender".to_string(),
        version: "1.0.0".to_string(),
        name: "User Blender Bridge".to_string(),
        description: "Attached to user-launched external app".to_string(),
        categories: vec!["3d".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "tcp".to_string(),
                command: String::new(),
                args: vec![],
                env: HashMap::new(),
                cwd: None,
                timeout_secs: Some(5),
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: None,
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ExternalAttached,
                external_endpoint: Some(format!("127.0.0.1:{ext_port}")),
            }),
            workflows: vec![],
        },
        capabilities: vec![PluginCapability {
            id: "user.external_blender:status".to_string(),
            name: "status".to_string(),
            kind: PluginCapabilityKind::McpTool,
            description: "Check external app status".to_string(),
            categories: vec!["3d".to_string()],
            risk_level: "read_only".to_string(),
            input_schema: json!({"type": "object"}),
            verify_tool: None,
        }],
    };
    svc.install_manifest_plugin(
        Some("space_a"),
        external_manifest,
        "local_mcp",
        "tcp://user.external_blender",
        true,
    )
    .expect("install external");

    // Invoke BOTH plugins through One
    let m_out = svc
        .invoke_capability_async("space_a", "ag_1", "one.managed:ping", json!({}), None)
        .await
        .expect("managed invoke");
    let managed_pid: u32 = m_out
        .split(',')
        .next()
        .unwrap()
        .strip_prefix("pid=")
        .unwrap()
        .parse()
        .expect("managed pid");

    let e_out = svc
        .invoke_capability_async(
            "space_a",
            "ag_1",
            "user.external_blender:status",
            json!({}),
            None,
        )
        .await
        .expect("external invoke");
    assert_eq!(e_out, format!("external_alive_pid={ext_pid}"));
    assert_eq!(pool.live_instance_count(), 2);

    // Shut down One Core's entire plugin runtime pool!
    pool.shutdown_all().await;
    assert_eq!(pool.live_instance_count(), 0);

    // 1. One's own managed child process MUST be gone!
    #[cfg(unix)]
    {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let alive = Command::new("kill")
            .args(["-0", &managed_pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        assert!(!alive, "ManagedByOne child PID {managed_pid} should be terminated on shutdown");
    }

    // 2. User's independently launched external app MUST STILL BE 100% ALIVE AND USABLE!
    assert!(
        ext_guard.0.try_wait().expect("try_wait external").is_none(),
        "ExternalAttached user app PID {ext_pid} MUST NOT be killed when One Core stops!"
    );

    // Prove the user's external app still actively serves brand-new direct requests!
    let mut direct = TcpStream::connect(format!("127.0.0.1:{ext_port}")).expect("reconnect direct");
    direct
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/call\",\"params\":{\"name\":\"status\"}}\n")
        .expect("write direct");
    direct.flush().expect("flush direct");
    let mut resp_line = String::new();
    BufReader::new(direct)
        .read_line(&mut resp_line)
        .expect("read direct");
    assert!(
        resp_line.contains(&format!("external_alive_pid={ext_pid}")),
        "External user app should still serve requests independently: {resp_line}"
    );
}
