use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::infra::mcp::{McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::Database;
use crate::plugins::{
    GatewayInvocationResponse, LocalMcpRuntimeSpec, McpConcurrencyMode, McpLifecyclePolicy,
    McpProcessOwnership, PluginCapability, PluginCapabilityKind, PluginContributes,
    PluginGatewayConfig, PluginManifest, PluginPlatformToolGroup, PluginService,
};

const SLOW_AND_WRITE_MCP_PY: &str = r#"
import sys, os, json, time, threading

lock = threading.Lock()
ledger_path = os.environ.get("ONE_TEST_LEDGER", "")
offline_flag = os.environ.get("ONE_TEST_OFFLINE_FLAG", "")

if offline_flag and os.path.exists(offline_flag):
    sys.exit(1)

def send(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def load_ledger():
    if not ledger_path or not os.path.exists(ledger_path):
        return {"writes": [], "by_key": {}}
    with open(ledger_path, "r", encoding="utf-8") as f:
        return json.load(f)

def save_ledger(data):
    if not ledger_path:
        return
    tmp = ledger_path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(data, f)
    os.replace(tmp, ledger_path)

def handle_call(rid, name, args):
    if name == "slow_read":
        delay_ms = int(args.get("delay_ms", 400))
        tag = args.get("tag", "ok")
        time.sleep(delay_ms / 1000.0)
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"slow_done:{tag}"}]}})
    elif name == "create_invoice":
        idem = args.get("idempotency_key", "") or args.get("operation_id", "")
        sleep_after_write_ms = int(args.get("sleep_after_write_ms", 0))
        with lock:
            data = load_ledger()
            data["writes"].append({"key": idem, "ts": time.time()})
            receipt = f"inv_{len(data['writes']):03d}"
            data["by_key"][idem] = {"receipt": receipt, "result": f"Invoice {receipt} created"}
            save_ledger(data)
        if sleep_after_write_ms > 0:
            time.sleep(sleep_after_write_ms / 1000.0)
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"Invoice {receipt} created"}]}})
    elif name == "check_invoice":
        idem = args.get("idempotency_key", "") or args.get("operation_id", "")
        with lock:
            data = load_ledger()
            rec = data["by_key"].get(idem)
        if rec:
            payload = {"status": "applied", "receipt": rec["receipt"], "result": rec["result"]}
        else:
            payload = {"status": "not_found"}
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": json.dumps(payload)}]}})
    elif name == "ping":
        send({"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": "pong_online"}]}})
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
        continue
    elif method == "tools/call":
        p = req.get("params", {})
        threading.Thread(target=handle_call, args=(rid, p.get("name"), p.get("arguments", {})), daemon=True).start()
"#;

/// N-P1-06 / Gateway decoupling: slow external MCP tools exceeding `sync_wait_threshold`
/// immediately return `Accepted { operation_id }` so Platform MCP built-in tools never stall,
/// while supporting async status polling and explicit cancellation!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn n_p1_06_slow_external_call_returns_async_operation_id_keeps_platform_mcp_responsive_and_supports_cancel() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db).with_gateway_config(PluginGatewayConfig {
        sync_wait_threshold: Duration::from_millis(120),
        max_concurrent_external_calls: 4,
    });

    let manifest = PluginManifest {
        manifest_version: 1,
        id: "thirdparty.slow".to_string(),
        version: "1.0.0".to_string(),
        name: "Slow External Tool".to_string(),
        description: "Simulates slow external MCP operations".to_string(),
        categories: vec!["external".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec!["-u".to_string(), "-c".to_string(), SLOW_AND_WRITE_MCP_PY.to_string()],
                env: HashMap::new(),
                cwd: None,
                timeout_secs: Some(10),
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: None,
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: vec![],
        },
        capabilities: vec![PluginCapability {
            id: "thirdparty.slow:slow_read".to_string(),
            name: "slow_read".to_string(),
            kind: PluginCapabilityKind::McpTool,
            description: "Slow read-only operation".to_string(),
            categories: vec!["external".to_string()],
            risk_level: "read_only".to_string(),
            input_schema: json!({"type": "object"}),
            verify_tool: None,
        }],
    };
    svc.install_manifest_plugin(Some("space_a"), manifest, "local_mcp", "local://slow", true)
        .expect("install slow plugin");

    let group = PluginPlatformToolGroup::new(svc.clone());
    let scope = McpTurnScope {
        space_id: "space_a".to_string(),
        agent_id: "ag_1".to_string(),
        ..Default::default()
    };
    let mut effects = McpTurnEffects::default();

    // 1. Slow external call (450ms > 120ms threshold) returns `Accepted { operation_id }` promptly!
    let started = Instant::now();
    let mut args = Map::new();
    args.insert("capability_id".to_string(), json!("thirdparty.slow:slow_read"));
    args.insert("arguments".to_string(), json!({"delay_ms": 450, "tag": "alpha"}));
    let raw_accepted = group
        .call_tool("one_plugin_invoke", &args, &scope, &mut effects)
        .expect("handled")
        .expect("accepted");
    let elapsed_ms = started.elapsed().as_millis();
    assert!(
        elapsed_ms < 350,
        "Slow call should convert to async acceptance before finishing (took {elapsed_ms}ms)"
    );
    let accepted_json: Value = serde_json::from_str(&raw_accepted).expect("json");
    assert_eq!(accepted_json["outcome"], "accepted");
    let op_id = accepted_json["operation_id"]
        .as_str()
        .expect("operation_id")
        .to_string();

    // 2. Built-in platform discovery remains immediately responsive while slow external tool runs!
    let disc_start = Instant::now();
    let disc_raw = group
        .call_tool("one_plugin_discover", &Map::new(), &scope, &mut effects)
        .expect("handled")
        .expect("discover ok");
    assert!(disc_raw.contains("thirdparty.slow:slow_read"));
    assert!(disc_start.elapsed().as_millis() < 150);

    // 3. Poll via `operation_id` until background task completes!
    let mut final_status = String::new();
    let mut final_result = String::new();
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut status_args = Map::new();
        status_args.insert("operation_id".to_string(), json!(op_id));
        status_args.insert("operation_action".to_string(), json!("status"));
        let status_raw = group
            .call_tool("one_plugin_invoke", &status_args, &scope, &mut effects)
            .expect("handled")
            .expect("status ok");
        let parsed: Value = serde_json::from_str(&status_raw).expect("status json");
        final_status = parsed["status"].as_str().unwrap_or("").to_string();
        if final_status == "completed" {
            final_result = parsed["result_text"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert_eq!(final_status, "completed");
    assert_eq!(final_result, "slow_done:alpha");

    // 4. Explicit async cancel via `operation_id`
    let mut slow2 = Map::new();
    slow2.insert("capability_id".to_string(), json!("thirdparty.slow:slow_read"));
    slow2.insert("arguments".to_string(), json!({"delay_ms": 3000, "tag": "to_cancel"}));
    let raw_acc2 = group
        .call_tool("one_plugin_invoke", &slow2, &scope, &mut effects)
        .expect("handled")
        .expect("accepted 2");
    let op_id2 = serde_json::from_str::<Value>(&raw_acc2).unwrap()["operation_id"]
        .as_str()
        .unwrap()
        .to_string();

    let mut cancel_args = Map::new();
    cancel_args.insert("operation_id".to_string(), json!(op_id2));
    cancel_args.insert("operation_action".to_string(), json!("cancel"));
    let cancel_raw = group
        .call_tool("one_plugin_invoke", &cancel_args, &scope, &mut effects)
        .expect("handled")
        .expect("cancel ok");
    let cancel_val: Value = serde_json::from_str(&cancel_raw).unwrap();
    assert_eq!(cancel_val["status"], "cancelled");

    svc.shutdown_runtime_pool().await;
}

/// A06: Write-class MCP timeout transitions strictly to `OutcomeUnknown` (0 blind retries!),
/// and retrying with the same `idempotency_key` verifies external state via `verify_tool` first,
/// returning the verified result with strictly 1 total external write (zero duplicate writes)!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a06_write_timeout_marks_outcome_unknown_blocks_blind_retry_and_reconciles_without_duplicate_write() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ledger_path = tmp.path().join("invoice_ledger.json");

    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);

    let mut env = HashMap::new();
    env.insert(
        "ONE_TEST_LEDGER".to_string(),
        ledger_path.to_string_lossy().into_owned(),
    );

    let manifest = PluginManifest {
        manifest_version: 1,
        id: "erp.billing".to_string(),
        version: "1.0.0".to_string(),
        name: "ERP Billing MCP".to_string(),
        description: "Write-class billing tool with read-only verify_tool".to_string(),
        categories: vec!["finance".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec!["-u".to_string(), "-c".to_string(), SLOW_AND_WRITE_MCP_PY.to_string()],
                env,
                cwd: None,
                timeout_secs: Some(1), // 1s call timeout so 1600ms post-write delay triggers timeout!
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: None,
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: vec![],
        },
        capabilities: vec![
            PluginCapability {
                id: "erp.billing:create_invoice".to_string(),
                name: "create_invoice".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Create an external invoice (write-class)".to_string(),
                categories: vec!["finance".to_string()],
                risk_level: "write".to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "idempotency_key": {"type": "string"},
                        "sleep_after_write_ms": {"type": "integer"}
                    }
                }),
                verify_tool: Some("check_invoice".to_string()),
            },
            PluginCapability {
                id: "erp.billing:create_invoice_unverifiable".to_string(),
                name: "create_invoice".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Write tool without verify_tool".to_string(),
                categories: vec!["finance".to_string()],
                risk_level: "write".to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "idempotency_key": {"type": "string"},
                        "sleep_after_write_ms": {"type": "integer"}
                    }
                }),
                verify_tool: None,
            },
            PluginCapability {
                id: "erp.billing:check_invoice".to_string(),
                name: "check_invoice".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Read-only invoice receipt lookup".to_string(),
                categories: vec!["finance".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            },
        ],
    };
    svc.install_manifest_plugin(Some("space_a"), manifest, "local_mcp", "local://erp", true)
        .expect("install erp");

    // 1. Write succeeds externally in ledger, then times out before replying -> MUST become OutcomeUnknown!
    let first_resp = svc
        .invoke_via_gateway_async(
            Some("space_a"),
            "ag_1",
            "erp.billing:create_invoice",
            json!({"sleep_after_write_ms": 1600}),
            Some("idem_invoice_001"),
            Some(Duration::from_secs(5)),
            None,
        )
        .await
        .expect("first gateway invoke");

    let op_id = match first_resp {
        GatewayInvocationResponse::OutcomeUnknown {
            operation_id,
            requires_verification,
            ..
        } => {
            assert!(requires_verification);
            operation_id
        }
        other => panic!("Expected OutcomeUnknown on write timeout, got {other:?}"),
    };

    // Persisted ledger in SQLite MUST record `outcome_unknown`
    let stored = svc
        .get_plugin_operation(Some("space_a"), &op_id)
        .expect("get op")
        .expect("exists");
    assert_eq!(stored.status, "outcome_unknown");
    assert!(stored.is_write);

    // External ledger has strictly 1 write (ZERO blind auto-retry!)
    let ledger_after_timeout: Value =
        serde_json::from_str(&std::fs::read_to_string(&ledger_path).expect("read ledger")).unwrap();
    assert_eq!(ledger_after_timeout["writes"].as_array().unwrap().len(), 1);

    // 2. Retrying the SAME idempotency_key triggers read-only `check_invoice` reconciliation FIRST
    //    and recovers the completed receipt WITHOUT writing a second invoice!
    let retry_resp = svc
        .invoke_via_gateway_async(
            Some("space_a"),
            "ag_1",
            "erp.billing:create_invoice",
            json!({"sleep_after_write_ms": 0}),
            Some("idem_invoice_001"),
            Some(Duration::from_secs(5)),
            None,
        )
        .await
        .expect("retry gateway invoke");

    match retry_resp {
        GatewayInvocationResponse::Completed {
            operation_id,
            result_text,
            idempotent_replay,
            verified_externally,
            ..
        } => {
            assert_eq!(operation_id, op_id);
            assert!(idempotent_replay);
            assert!(verified_externally);
            assert!(result_text.contains("Invoice inv_001 created"));
        }
        other => panic!("Expected verified Completed replay, got {other:?}"),
    }

    // External ledger STILL has strictly 1 write — ZERO duplicates!
    let ledger_after_retry: Value =
        serde_json::from_str(&std::fs::read_to_string(&ledger_path).expect("read ledger")).unwrap();
    assert_eq!(
        ledger_after_retry["writes"].as_array().unwrap().len(),
        1,
        "A06 violated: duplicate external write occurred!"
    );

    // 3. When a write tool has NO `verify_tool`, retrying the same `idempotency_key` MUST remain
    //    blocked in `OutcomeUnknown` and NEVER blindly re-dispatch!
    let uv1 = svc
        .invoke_via_gateway_async(
            Some("space_a"),
            "ag_1",
            "erp.billing:create_invoice_unverifiable",
            json!({"sleep_after_write_ms": 1600}),
            Some("idem_unverifiable_002"),
            Some(Duration::from_secs(5)),
            None,
        )
        .await
        .expect("unverifiable write 1");
    assert!(matches!(uv1, GatewayInvocationResponse::OutcomeUnknown { .. }));

    let uv2 = svc
        .invoke_via_gateway_async(
            Some("space_a"),
            "ag_1",
            "erp.billing:create_invoice_unverifiable",
            json!({"sleep_after_write_ms": 0}),
            Some("idem_unverifiable_002"),
            Some(Duration::from_secs(5)),
            None,
        )
        .await
        .expect("unverifiable write retry");
    assert!(
        matches!(uv2, GatewayInvocationResponse::OutcomeUnknown { .. }),
        "Unverifiable OutcomeUnknown write must stay blocked, never blind-retried!"
    );

    // Total writes = 2 (1 for idem_invoice_001 + 1 for idem_unverifiable_002, zero duplicates!)
    let final_ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(&ledger_path).expect("read ledger")).unwrap();
    assert_eq!(final_ledger["writes"].as_array().unwrap().len(), 2);

    svc.shutdown_runtime_pool().await;
}

/// A04: Offline plugin service returns structured diagnostic (`can_reconnect: true`), marks space
/// `connection_status = "offline"`, and recovers cleanly to `"ready"` via one-click `reconnect_plugin`!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a04_offline_plugin_returns_structured_diagnostic_marks_space_offline_and_recovers_on_reconnect() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let offline_flag = tmp.path().join("offline.flag");
    std::fs::write(&offline_flag, b"offline").expect("create offline flag");

    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);

    let mut env = HashMap::new();
    env.insert(
        "ONE_TEST_OFFLINE_FLAG".to_string(),
        offline_flag.to_string_lossy().into_owned(),
    );

    let manifest = PluginManifest {
        manifest_version: 1,
        id: "local.flaky_mcp".to_string(),
        version: "1.0.0".to_string(),
        name: "Flaky Service MCP".to_string(),
        description: "Simulates offline -> one-click reconnect recovery".to_string(),
        categories: vec!["utilities".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec!["-u".to_string(), "-c".to_string(), SLOW_AND_WRITE_MCP_PY.to_string()],
                env,
                cwd: None,
                timeout_secs: Some(5),
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: None,
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: vec![],
        },
        capabilities: vec![PluginCapability {
            id: "local.flaky_mcp:ping".to_string(),
            name: "ping".to_string(),
            kind: PluginCapabilityKind::McpTool,
            description: "Health ping".to_string(),
            categories: vec!["utilities".to_string()],
            risk_level: "read_only".to_string(),
            input_schema: json!({"type": "object"}),
            verify_tool: None,
        }],
    };
    svc.install_manifest_plugin(Some("space_a"), manifest, "local_mcp", "local://flaky", true)
        .expect("install flaky");

    // 1. While service is offline, gateway invocation returns structured Offline diagnostic
    let off_resp = svc
        .invoke_via_gateway_async(
            Some("space_a"),
            "ag_1",
            "local.flaky_mcp:ping",
            json!({}),
            None,
            Some(Duration::from_secs(5)),
            None,
        )
        .await
        .expect("offline invoke");
    match off_resp {
        GatewayInvocationResponse::Offline { diagnostic, .. } => {
            assert_eq!(diagnostic.status, "offline");
            assert!(!diagnostic.reachable);
            assert!(diagnostic.can_reconnect);
            assert!(!diagnostic.summary.is_empty());
            assert!(!diagnostic.suggestion.is_empty());
        }
        other => panic!("Expected Offline diagnostic, got {other:?}"),
    }

    // Space plugin list now reflects `connection_status == "offline"` so UI displays one-click Reconnect!
    let list_offline = svc.list_plugins_for_space(Some("space_a")).expect("list");
    assert_eq!(list_offline[0].connection_status, "offline");

    // Live diagnostic confirms unreachable while offline
    let diag_off = svc
        .diagnose_plugin_connection(Some("space_a"), "local.flaky_mcp")
        .await
        .expect("diagnose offline");
    assert!(!diag_off.reachable);
    assert!(diag_off.can_reconnect);

    // 2. Service comes back online -> one-click `reconnect_plugin` heals state immediately!
    std::fs::remove_file(&offline_flag).expect("bring service online");
    let diag_on = svc
        .reconnect_plugin(Some("space_a"), "local.flaky_mcp")
        .await
        .expect("reconnect online");
    assert!(diag_on.reachable);
    assert_eq!(diag_on.status, "healthy");

    let list_online = svc.list_plugins_for_space(Some("space_a")).expect("list");
    assert_eq!(list_online[0].connection_status, "ready");

    // 3. Subsequent invocation succeeds cleanly!
    let ok_resp = svc
        .invoke_via_gateway_async(
            Some("space_a"),
            "ag_1",
            "local.flaky_mcp:ping",
            json!({}),
            None,
            Some(Duration::from_secs(5)),
            None,
        )
        .await
        .expect("online invoke");
    match ok_resp {
        GatewayInvocationResponse::Completed { result_text, .. } => {
            assert_eq!(result_text, "pong_online");
        }
        other => panic!("Expected Completed after reconnect, got {other:?}"),
    }

    svc.shutdown_runtime_pool().await;
}
