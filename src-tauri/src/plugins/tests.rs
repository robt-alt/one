use std::collections::HashMap;

use serde_json::{json, Map};

use crate::infra::mcp::{McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::Database;
use crate::plugins::{
    validate_manifest, ImportLocalMcpInput, LocalMcpRuntimeSpec, PluginCapability,
    PluginCapabilityKind, PluginContributes, PluginManifest, PluginPlatformToolGroup,
    PluginService, PluginSkillEntry,
};

#[test]
fn manifest_validation_rejects_path_traversal_and_duplicate_capabilities() {
    let bad_id = PluginManifest {
        manifest_version: 1,
        id: "../evil".to_string(),
        version: "1.0.0".to_string(),
        name: "Evil".to_string(),
        description: String::new(),
        categories: vec![],
        contributes: PluginContributes::default(),
        capabilities: vec![],
        dependencies: vec![],
    };
    assert!(validate_manifest(&bad_id).is_err());

    let dup_caps = PluginManifest {
        manifest_version: 1,
        id: "demo.mcp".to_string(),
        version: "1.0.0".to_string(),
        name: "Demo".to_string(),
        description: String::new(),
        categories: vec![],
        contributes: PluginContributes::default(),
        capabilities: vec![
            PluginCapability {
                id: "demo:echo".to_string(),
                name: "echo".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "echo 1".to_string(),
                categories: vec![],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            },
            PluginCapability {
                id: "demo:echo".to_string(),
                name: "echo".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "echo 2".to_string(),
                categories: vec![],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            },
        ],
        dependencies: vec![],
    };
    assert!(validate_manifest(&dup_caps).is_err());
}

#[test]
fn d84_global_install_space_scoped_enablement_and_agent_grant_isolation() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);

    let manifest = PluginManifest {
        manifest_version: 1,
        id: "acme.docs".to_string(),
        version: "1.0.0".to_string(),
        name: "Acme Docs Plugin".to_string(),
        description: "Company style guide and docs tools".to_string(),
        categories: vec!["docs".to_string()],
        contributes: PluginContributes {
            skills: vec![PluginSkillEntry {
                id: "style_guide".to_string(),
                name: "Acme Style Guide".to_string(),
                description: "Formatting standards".to_string(),
                categories: vec![],
                instructions: "Always use clear headings and concise bullet points.".to_string(),
            }],
            mcp_runtime: None,
            workflows: vec![],
        },
        capabilities: vec![],
        dependencies: vec![],
    };

    // Global install + enable in space_a only
    let view_a = svc
        .install_manifest_plugin(
            Some("space_a"),
            manifest.clone(),
            "local_skill",
            "local://acme-docs",
            true,
        )
        .expect("install manifest");
    assert!(view_a.enabled);
    assert_eq!(view_a.space_id, "space_a");

    // Idempotent re-import from same source succeeds without duplicate error
    let view_a_again = svc
        .install_manifest_plugin(
            Some("space_a"),
            manifest.clone(),
            "local_skill",
            "local://acme-docs",
            true,
        )
        .expect("idempotent re-import");
    assert_eq!(view_a_again.plugin_id, "acme.docs");

    // Same plugin_id from different source must be rejected with conflict
    let conflict = svc.install_manifest_plugin(
        Some("space_a"),
        manifest,
        "local_skill",
        "local://other-source",
        true,
    );
    assert!(conflict.is_err());

    // D84: Space B sees the globally installed plugin, but disabled by default!
    let list_b = svc.list_plugins_for_space(Some("space_b")).expect("list space b");
    assert_eq!(list_b.len(), 1);
    assert!(!list_b[0].enabled);

    // Agent discovery in space_a sees the skill, space_b does NOT!
    let caps_a = svc
        .discover_authorized_capabilities("space_a", "agent_1", Some("Style"))
        .expect("discover space a");
    assert_eq!(caps_a.len(), 1);
    let caps_b = svc
        .discover_authorized_capabilities("space_b", "agent_1", Some("Style"))
        .expect("discover space b");
    assert!(caps_b.is_empty());

    // Restrict agent_1 in space_a to `disabled` while keeping agent_2 authorized
    svc.set_agent_plugin_grant(Some("space_a"), "agent_1", "acme.docs", "disabled")
        .expect("disable agent_1");
    assert!(svc
        .discover_authorized_capabilities("space_a", "agent_1", Some("Style"))
        .expect("discover disabled")
        .is_empty());
    assert_eq!(
        svc.discover_authorized_capabilities("space_a", "agent_2", Some("Style"))
            .expect("discover agent_2")
            .len(),
        1
    );

    // Harness-agnostic PlatformToolGroup exposes and loads the Skill for agent_2 in space_a
    let group = PluginPlatformToolGroup::new(svc.clone());
    let scope = McpTurnScope {
        space_id: "space_a".to_string(),
        agent_id: "agent_2".to_string(),
        ..Default::default()
    };
    let mut effects = McpTurnEffects::default();
    let discover_raw = group
        .call_tool("one_plugin_discover", &Map::new(), &scope, &mut effects)
        .expect("handled")
        .expect("ok");
    assert!(discover_raw.contains("Acme Style Guide"));

    let mut load_args = Map::new();
    load_args.insert("skill_ref".to_string(), json!("acme.docs:skill:style_guide"));
    let loaded = group
        .call_tool("one_plugin_load_skill", &load_args, &scope, &mut effects)
        .expect("handled")
        .expect("ok");
    assert!(loaded.contains("Always use clear headings"));
}

#[test]
fn local_stdio_mcp_plugin_imports_probes_and_invokes_real_stdio_server() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);

    // Inline Python stdio JSON-RPC MCP test server (zero network, pure stdio inside sandbox)
    let py_script = r#"
import sys, json
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}}}
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"tools": [{"name": "echo_upper", "description": "Uppercase input text", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}}
    elif method == "tools/call":
        text = req.get("params", {}).get("arguments", {}).get("text", "")
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": text.upper()}]}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

    let installed = svc
        .import_local_mcp_plugin(ImportLocalMcpInput {
            space_id: Some("space_default".to_string()),
            plugin_id: "local.echo_mcp".to_string(),
            name: "Local Echo MCP".to_string(),
            version: Some("1.0.0".to_string()),
            description: "Stdio MCP echo server".to_string(),
            command: "python3".to_string(),
            args: vec!["-u".to_string(), "-c".to_string(), py_script.to_string()],
            env: HashMap::new(),
            cwd: None,
            timeout_secs: Some(10),
            lifecycle: Default::default(),
            idle_timeout_secs: None,
            concurrency_mode: Default::default(),
            ownership: Default::default(),
            external_endpoint: None,
            source_ref: Some("local://test/echo_mcp".to_string()),
            categories: vec!["utilities".to_string()],
            capabilities: vec![],
            probe_tools: true,
        })
        .expect("import & probe local mcp");

    assert!(installed.enabled);
    assert!(installed.has_mcp_runtime);
    assert_eq!(installed.capabilities.len(), 1);
    assert_eq!(installed.capabilities[0].id, "local.echo_mcp:echo_upper");

    // Invoke via PlatformToolGroup (identical path used by Claude / Codex / Agy / Qoder)
    let group = PluginPlatformToolGroup::new(svc.clone());
    let scope = McpTurnScope {
        space_id: "space_default".to_string(),
        agent_id: "agent_any".to_string(),
        ..Default::default()
    };
    let mut effects = McpTurnEffects::default();
    let mut call_args = Map::new();
    call_args.insert(
        "capability_id".to_string(),
        json!("local.echo_mcp:echo_upper"),
    );
    call_args.insert("arguments".to_string(), json!({"text": "hello one"}));
    let out = group
        .call_tool("one_plugin_invoke", &call_args, &scope, &mut effects)
        .expect("handled")
        .expect("mcp invoke ok");
    assert_eq!(out, "HELLO ONE");

    // Disabling in space_default blocks invocation immediately
    svc.set_space_plugin_enabled(Some("space_default"), "local.echo_mcp", false, None)
        .expect("disable");
    let blocked = group
        .call_tool("one_plugin_invoke", &call_args, &scope, &mut effects)
        .expect("handled");
    assert!(blocked.is_err());

    // Keep LocalMcpRuntimeSpec reachable for compile check
    let _rt = LocalMcpRuntimeSpec {
        transport: "stdio".to_string(),
        command: "python3".to_string(),
        args: vec![],
        env: HashMap::new(),
        cwd: None,
        timeout_secs: None,
        lifecycle: Default::default(),
        idle_timeout_secs: None,
        concurrency_mode: Default::default(),
        ownership: Default::default(),
        external_endpoint: None,
    };
}
