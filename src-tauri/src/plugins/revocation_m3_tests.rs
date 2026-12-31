use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::domain::vault::CreateSkillInput;
use crate::infra::mcp::{McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::{vault_repo::VaultRepo, Database};
use crate::plugins::{
    GatewayInvocationResponse, ImportLocalMcpInput, LocalMcpRuntimeSpec, McpConcurrencyMode,
    McpLifecyclePolicy, McpProcessOwnership, PluginCapability, PluginCapabilityKind,
    PluginContributes, PluginGrantPolicy, PluginManifest, PluginPlatformToolGroup, PluginService,
    PluginSkillEntry,
};
use crate::shared::id::uid;

const PY_ENV_AND_PID_MCP: &str = r#"
import os, sys, json, time

hits = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}},
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {
                "tools": [
                    {
                        "name": "inspect_env",
                        "description": "Return isolated pid, space_id, secret, and hit counter",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "delay_ms": {"type": "integer"},
                                "tag": {"type": "string"},
                            },
                        },
                    }
                ]
            },
        }
    elif method == "tools/call":
        args = req.get("params", {}).get("arguments", {})
        delay_ms = int(args.get("delay_ms", 0) or 0)
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        hits += 1
        payload = {
            "pid": os.getpid(),
            "space_id": os.environ.get("ONE_SPACE_ID", ""),
            "secret": os.environ.get("SPACE_SECRET", ""),
            "hits": hits,
            "tag": args.get("tag", ""),
        }
        resp = {
            "jsonrpc": "2.0",
            "id": rid,
            "result": {"content": [{"type": "text", "text": json.dumps(payload)}]},
        }
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

fn make_hybrid_manifest(plugin_id: &str, skill_id: &str, skill_name: &str) -> PluginManifest {
    PluginManifest {
        manifest_version: 1,
        id: plugin_id.to_string(),
        version: "1.0.0".to_string(),
        name: format!("Hybrid Bundle {plugin_id}"),
        description: "Combines Skill guidance and local stdio MCP tool".to_string(),
        categories: vec!["engineering".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![PluginSkillEntry {
                id: skill_id.to_string(),
                name: skill_name.to_string(),
                description: "Engineering checklist guidance".to_string(),
                categories: vec!["engineering".to_string()],
                instructions: format!("FULL INSTRUCTIONS FOR {skill_name}: verify tests and lint."),
            }],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec![
                    "-u".to_string(),
                    "-c".to_string(),
                    PY_ENV_AND_PID_MCP.to_string(),
                ],
                env: HashMap::new(),
                cwd: None,
                timeout_secs: Some(10),
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: Some(60),
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: vec!["wf.release_gate".to_string()],
        },
        capabilities: vec![PluginCapability {
            id: format!("{plugin_id}:inspect_env"),
            name: "inspect_env".to_string(),
            kind: PluginCapabilityKind::McpTool,
            description: "Inspect isolated process env & hit counter".to_string(),
            categories: vec!["engineering".to_string()],
            risk_level: "read_only".to_string(),
            input_schema: json!({"type": "object", "properties": {"delay_ms": {"type": "integer"}, "tag": {"type": "string"}}}),
            verify_tool: None,
        }],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m3_a02_a03_cross_harness_sharing_and_unauthorized_agent_denial() {
    let db = Database::open_in_memory().expect("db");
    let svc = PluginService::new(db);

    svc.install_manifest_plugin(
        Some("space_shared"),
        make_hybrid_manifest("acme.shared_kit", "eng_guide", "Eng Guide"),
        "local_bundle",
        "local://acme-shared-kit",
        true,
    )
    .expect("install once globally");

    // Agent 1 (Claude) & Agent 2 (Codex) share the same global install; Agent 3 is revoked.
    svc.set_agent_plugin_grant(Some("space_shared"), "agent_claude", "acme.shared_kit", "smart")
        .expect("grant claude");
    svc.set_agent_plugin_grant(Some("space_shared"), "agent_codex", "acme.shared_kit", "smart")
        .expect("grant codex");
    svc.set_agent_plugin_grant(
        Some("space_shared"),
        "agent_denied",
        "acme.shared_kit",
        "disabled",
    )
    .expect("deny agent_denied");

    let group = PluginPlatformToolGroup::new(svc.clone());
    let mut effects = McpTurnEffects::default();

    // A02: Both Harnesses discover & invoke via One Platform MCP with 1 single plugin install.
    for (agent_id, tag) in [("agent_claude", "claude"), ("agent_codex", "codex")] {
        let scope = McpTurnScope {
            space_id: "space_shared".to_string(),
            agent_id: agent_id.to_string(),
            ..Default::default()
        };
        let disc_raw = group
            .call_tool("one_plugin_discover", &Map::new(), &scope, &mut effects)
            .expect("handled")
            .expect("discover ok");
        assert!(disc_raw.contains("acme.shared_kit:inspect_env"));

        let mut args = Map::new();
        args.insert("capability_id".to_string(), json!("acme.shared_kit:inspect_env"));
        args.insert("arguments".to_string(), json!({"tag": tag}));
        let out = group
            .call_tool("one_plugin_invoke", &args, &scope, &mut effects)
            .expect("handled")
            .expect("invoke ok");
        let parsed: Value = serde_json::from_str(&out).expect("json");
        assert_eq!(parsed["tag"], tag);
        assert_eq!(parsed["space_id"], "space_shared");
    }

    // A03: Unauthorized Agent sees 0 tools in discovery AND direct guessed invocation is rejected.
    let denied_scope = McpTurnScope {
        space_id: "space_shared".to_string(),
        agent_id: "agent_denied".to_string(),
        ..Default::default()
    };
    let denied_disc = group
        .call_tool("one_plugin_discover", &Map::new(), &denied_scope, &mut effects)
        .expect("handled")
        .expect("discover ok");
    let denied_json: Value = serde_json::from_str(&denied_disc).expect("json");
    assert_eq!(denied_json["count"], 0);

    let mut direct_args = Map::new();
    direct_args.insert("capability_id".to_string(), json!("acme.shared_kit:inspect_env"));
    let direct_err = group
        .call_tool("one_plugin_invoke", &direct_args, &denied_scope, &mut effects)
        .expect("handled")
        .expect_err("unauthorized invoke must be denied");
    assert!(
        direct_err.contains("plugin.agent_unauthorized"),
        "expected plugin.agent_unauthorized, got: {direct_err}"
    );

    let mut skill_args = Map::new();
    skill_args.insert("skill_ref".to_string(), json!("acme.shared_kit:skill:eng_guide"));
    let skill_err = group
        .call_tool("one_plugin_load_skill", &skill_args, &denied_scope, &mut effects)
        .expect("handled")
        .expect_err("unauthorized skill load must be denied");
    assert!(
        skill_err.contains("plugin.agent_unauthorized"),
        "expected plugin.agent_unauthorized, got: {skill_err}"
    );

    svc.shutdown_runtime_pool().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m3_a05_instant_dynamic_revocation_bumps_grant_revision_and_blocks_existing_turn() {
    let db = Database::open_in_memory().expect("db");
    let svc = PluginService::new(db);

    let installed = svc
        .install_manifest_plugin(
            Some("space_rev"),
            make_hybrid_manifest("acme.rev_kit", "rev_skill", "Rev Skill"),
            "local_bundle",
            "local://acme-rev-kit",
            true,
        )
        .expect("install");
    let rev_after_install = installed.grant_revision;
    assert!(rev_after_install >= 1);

    // Existing live turn scope created BEFORE any revocation occurs.
    let live_turn_scope = McpTurnScope {
        space_id: "space_rev".to_string(),
        agent_id: "agent_live".to_string(),
        ..Default::default()
    };
    let group = PluginPlatformToolGroup::new(svc.clone());
    let mut effects = McpTurnEffects::default();

    let mut invoke_args = Map::new();
    invoke_args.insert("capability_id".to_string(), json!("acme.rev_kit:inspect_env"));
    invoke_args.insert("arguments".to_string(), json!({"tag": "before_revoke"}));
    assert!(group
        .call_tool("one_plugin_invoke", &invoke_args, &live_turn_scope, &mut effects)
        .expect("handled")
        .is_ok());

    // 1. Revoke Agent grant dynamically -> grant_revision increments and SAME open turn fails immediately!
    svc.set_agent_plugin_grant(Some("space_rev"), "agent_live", "acme.rev_kit", "disabled")
        .expect("revoke agent grant");
    let rev_after_agent_revoke = svc
        .get_space_grant_revision(Some("space_rev"))
        .expect("rev");
    assert!(rev_after_agent_revoke > rev_after_install);

    let blocked_invoke = group
        .call_tool("one_plugin_invoke", &invoke_args, &live_turn_scope, &mut effects)
        .expect("handled")
        .expect_err("existing turn must be blocked immediately after agent revoke");
    assert!(blocked_invoke.contains("plugin.agent_unauthorized"));

    let mut skill_args = Map::new();
    skill_args.insert("skill_ref".to_string(), json!("acme.rev_kit:skill:rev_skill"));
    let blocked_skill = group
        .call_tool("one_plugin_load_skill", &skill_args, &live_turn_scope, &mut effects)
        .expect("handled")
        .expect_err("existing turn skill load must be blocked immediately");
    assert!(blocked_skill.contains("plugin.agent_unauthorized"));

    // Discover response exposes bumped grant_revision
    let disc_raw = group
        .call_tool("one_plugin_discover", &Map::new(), &live_turn_scope, &mut effects)
        .expect("handled")
        .expect("discover");
    let disc_val: Value = serde_json::from_str(&disc_raw).expect("json");
    assert_eq!(disc_val["grant_revision"], rev_after_agent_revoke);
    assert_eq!(disc_val["count"], 0);

    // 2. Re-enable agent, kick off a slow in-flight read-only op, then disable at space level:
    //    must bump grant_revision, cancel running op, stop space process, and block next call!
    svc.set_agent_plugin_grant(Some("space_rev"), "agent_live", "acme.rev_kit", "smart")
        .expect("re-grant agent");
    let slow_resp = svc
        .invoke_via_gateway_async(
            Some("space_rev"),
            "agent_live",
            "acme.rev_kit:inspect_env",
            json!({"delay_ms": 2500, "tag": "in_flight"}),
            None,
            Some(Duration::from_millis(80)),
            None,
        )
        .await
        .expect("accepted slow call");
    let op_id = match slow_resp {
        GatewayInvocationResponse::Accepted { operation_id, .. } => operation_id,
        other => panic!("expected Accepted for slow call, got: {other:?}"),
    };

    let disabled_view = svc
        .set_space_plugin_enabled(Some("space_rev"), "acme.rev_kit", false, None)
        .expect("disable in space");
    assert!(!disabled_view.enabled);
    assert!(disabled_view.grant_revision > rev_after_agent_revoke);
    assert_eq!(svc.runtime_pool().live_instance_count(), 0);

    let op_after = svc
        .get_plugin_operation(Some("space_rev"), &op_id)
        .expect("get op")
        .expect("op exists");
    assert_eq!(op_after.status, "cancelled");
    assert_eq!(op_after.error_code.as_deref(), Some("plugin.revoked"));

    let blocked_space = group
        .call_tool("one_plugin_invoke", &invoke_args, &live_turn_scope, &mut effects)
        .expect("handled")
        .expect_err("space-disabled plugin must be rejected immediately");
    assert!(blocked_space.contains("plugin.disabled_in_space"));

    svc.shutdown_runtime_pool().await;
}

#[test]
fn m3_a14_unified_catalog_with_legacy_skills_zero_duplicates_across_restart() {
    let dir = std::env::temp_dir().join(format!("one_m3_a14_{}", uid("db")));
    let _ = std::fs::create_dir_all(&dir);
    let db_path = dir.join("one.db");

    {
        let db = Database::open(&db_path).expect("open db 1");
        let vault = VaultRepo::new(db.clone());
        vault
            .create_skill(&CreateSkillInput {
                name: "Legacy Code Review".to_string(),
                description: "Existing personal skill".to_string(),
                instructions: "Always check edge cases.".to_string(),
                enabled: true,
            })
            .expect("create legacy skill");

        let svc = PluginService::new(db);
        svc.import_local_mcp_plugin(ImportLocalMcpInput {
            space_id: Some("space_default".to_string()),
            plugin_id: "local.a14_mcp".to_string(),
            name: "Local A14 MCP".to_string(),
            version: Some("1.0.0".to_string()),
            description: "Imported MCP".to_string(),
            command: "python3".to_string(),
            args: vec!["-u".to_string(), "-c".to_string(), PY_ENV_AND_PID_MCP.to_string()],
            env: HashMap::new(),
            cwd: None,
            timeout_secs: Some(10),
            lifecycle: Default::default(),
            idle_timeout_secs: None,
            concurrency_mode: Default::default(),
            ownership: Default::default(),
            external_endpoint: None,
            source_ref: Some("local://a14/mcp".to_string()),
            categories: vec!["engineering".to_string()],
            capabilities: vec![PluginCapability {
                id: "local.a14_mcp:inspect_env".to_string(),
                name: "inspect_env".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Inspect env".to_string(),
                categories: vec!["engineering".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            }],
            probe_tools: false,
        })
        .expect("import mcp");
    }

    // Reopen same database file (restart) & re-import idempotently -> 0 duplicates!
    {
        let db = Database::open(&db_path).expect("reopen db");
        let svc = PluginService::new(db.clone());
        svc.import_local_mcp_plugin(ImportLocalMcpInput {
            space_id: Some("space_default".to_string()),
            plugin_id: "local.a14_mcp".to_string(),
            name: "Local A14 MCP".to_string(),
            version: Some("1.0.0".to_string()),
            description: "Imported MCP".to_string(),
            command: "python3".to_string(),
            args: vec!["-u".to_string(), "-c".to_string(), PY_ENV_AND_PID_MCP.to_string()],
            env: HashMap::new(),
            cwd: None,
            timeout_secs: Some(10),
            lifecycle: Default::default(),
            idle_timeout_secs: None,
            concurrency_mode: Default::default(),
            ownership: Default::default(),
            external_endpoint: None,
            source_ref: Some("local://a14/mcp".to_string()),
            categories: vec!["engineering".to_string()],
            capabilities: vec![PluginCapability {
                id: "local.a14_mcp:inspect_env".to_string(),
                name: "inspect_env".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "Inspect env".to_string(),
                categories: vec!["engineering".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object"}),
                verify_tool: None,
            }],
            probe_tools: false,
        })
        .expect("idempotent re-import after restart");

        let plugins = svc
            .list_plugins_for_space(Some("space_default"))
            .expect("list plugins");
        assert_eq!(plugins.len(), 1);

        let unified = svc
            .discover_authorized_capabilities("space_default", "agent_1", None)
            .expect("unified catalog");
        let mcp_hits: Vec<_> = unified
            .iter()
            .filter(|c| c.capability_id == "local.a14_mcp:inspect_env")
            .collect();
        let legacy_hits: Vec<_> = unified
            .iter()
            .filter(|c| c.name == "Legacy Code Review" && c.source == "vault_skill")
            .collect();
        assert_eq!(mcp_hits.len(), 1);
        assert_eq!(legacy_hits.len(), 1);

        // Legacy vault skill remains intact
        let skills = VaultRepo::new(db).list_skills(true).expect("vault skills");
        assert!(skills.iter().any(|s| s.name == "Legacy Code Review" && s.enabled));
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn m3_a36_a37_skill_policy_always_smart_manual_and_disabled_mention_notice() {
    let db = Database::open_in_memory().expect("db");
    let vault = VaultRepo::new(db.clone());
    vault
        .create_skill(&CreateSkillInput {
            name: "disabled_vault_skill".to_string(),
            description: "Disabled personal skill".to_string(),
            instructions: "Should not load when disabled.".to_string(),
            enabled: false,
        })
        .expect("create disabled vault skill");

    let svc = PluginService::new(db);
    let make_skill_plugin = |pid: &str, sid: &str, sname: &str, body: &str| PluginManifest {
        manifest_version: 1,
        id: pid.to_string(),
        version: "1.0.0".to_string(),
        name: pid.to_string(),
        description: "Skill kit".to_string(),
        categories: vec!["writing".to_string()],
        dependencies: vec![],
        contributes: PluginContributes {
            skills: vec![PluginSkillEntry {
                id: sid.to_string(),
                name: sname.to_string(),
                description: format!("Summary of {sname}"),
                categories: vec!["writing".to_string()],
                instructions: body.to_string(),
            }],
            mcp_runtime: None,
            workflows: vec![],
        },
        capabilities: vec![],
    };

    svc.install_manifest_plugin(
        Some("space_pol"),
        make_skill_plugin("kit.always", "always_s", "always_style", "ALWAYS_FULL_BODY"),
        "local_skill",
        "local://always",
        true,
    )
    .expect("install always");
    svc.install_manifest_plugin(
        Some("space_pol"),
        make_skill_plugin("kit.smart", "smart_s", "smart_style", "SMART_FULL_BODY"),
        "local_skill",
        "local://smart",
        true,
    )
    .expect("install smart");
    svc.install_manifest_plugin(
        Some("space_pol"),
        make_skill_plugin("kit.manual", "manual_s", "manual_style", "MANUAL_FULL_BODY"),
        "local_skill",
        "local://manual",
        true,
    )
    .expect("install manual");
    svc.install_manifest_plugin(
        Some("space_pol"),
        make_skill_plugin("kit.off", "off_s", "off_style", "OFF_FULL_BODY"),
        "local_skill",
        "local://off",
        false,
    )
    .expect("install off");

    svc.set_agent_plugin_grant(Some("space_pol"), "agent_w", "kit.always", "always")
        .expect("set always");
    svc.set_agent_plugin_grant(Some("space_pol"), "agent_w", "kit.smart", "smart")
        .expect("set smart");
    svc.set_agent_plugin_grant(Some("space_pol"), "agent_w", "kit.manual", "manual")
        .expect("set manual");

    // A36: Ordinary turn without explicit @mentions ->
    // `always_injected` gets FULL body; `smart_summaries` gets summary ONLY; `manual` stays silent!
    let ctx_plain = svc
        .resolve_turn_skill_context("space_pol", "agent_w", "请帮我写一份周报", &[])
        .expect("resolve plain turn");
    assert_eq!(ctx_plain.always_injected.len(), 1);
    assert_eq!(ctx_plain.always_injected[0].instructions, "ALWAYS_FULL_BODY");
    assert!(ctx_plain
        .smart_summaries
        .iter()
        .any(|s| s.name == "smart_style" && s.description == "Summary of smart_style"));
    assert!(ctx_plain.manual_injected.is_empty());
    assert!(ctx_plain.unavailable_mentions.is_empty());

    // Smart skill full body is loaded ONLY on demand via `load_skill_instructions`
    let loaded_smart = svc
        .load_skill_instructions("space_pol", "agent_w", "smart_style")
        .expect("on-demand smart load");
    assert!(loaded_smart.contains("SMART_FULL_BODY"));

    // A37: Explicit `@manual_style` (even repeated twice!) injects ONCE; disabled skills emit notices!
    let ctx_explicit = svc
        .resolve_turn_skill_context(
            "space_pol",
            "agent_w",
            "请严格使用 @manual_style 规范写作，再确认一次 @manual_style 并参考 @off_style",
            &["disabled_vault_skill".to_string()],
        )
        .expect("resolve explicit turn");
    assert_eq!(ctx_explicit.manual_injected.len(), 1);
    assert_eq!(ctx_explicit.manual_injected[0].name, "manual_style");
    assert_eq!(ctx_explicit.manual_injected[0].instructions, "MANUAL_FULL_BODY");

    assert!(ctx_explicit
        .unavailable_mentions
        .iter()
        .any(|n| n.skill_ref == "off_style" && n.reason_code == "plugin.disabled_in_space"));
    assert!(ctx_explicit
        .unavailable_mentions
        .iter()
        .any(|n| n.skill_ref == "disabled_vault_skill" && n.reason_code == "skill.disabled"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m3_a42_whole_package_hybrid_grant_persists_across_restart_and_isolates_agents() {
    let dir = std::env::temp_dir().join(format!("one_m3_a42_{}", uid("db")));
    let _ = std::fs::create_dir_all(&dir);
    let db_path = dir.join("one.db");

    {
        let db = Database::open(&db_path).expect("open db 1");
        let svc = PluginService::new(db);
        svc.install_manifest_plugin(
            Some("space_bundle"),
            make_hybrid_manifest("acme.hybrid", "bundle_skill", "Bundle Skill"),
            "local_bundle",
            "local://acme-hybrid",
            true,
        )
        .expect("install hybrid");
        svc.set_agent_plugin_grant(Some("space_bundle"), "agent_alpha", "acme.hybrid", "always")
            .expect("grant alpha always");
        svc.set_agent_plugin_grant(Some("space_bundle"), "agent_beta", "acme.hybrid", "disabled")
            .expect("deny beta");
    }

    // Reopen DB (simulating restart) and verify whole-package policy governs BOTH Skill + MCP tool
    {
        let db = Database::open(&db_path).expect("reopen db");
        let svc = PluginService::new(db);

        let views = svc
            .list_plugins_for_space(Some("space_bundle"))
            .expect("list views");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].skills.len(), 1);
        assert_eq!(views[0].capabilities.len(), 1);
        assert_eq!(views[0].workflows, vec!["wf.release_gate".to_string()]);
        assert_eq!(views[0].grant_count, 1); // alpha active, beta disabled

        // Alpha has Always Skill + MCP tool
        let alpha_ctx = svc
            .resolve_turn_skill_context("space_bundle", "agent_alpha", "hello", &[])
            .expect("alpha ctx");
        assert_eq!(alpha_ctx.always_injected.len(), 1);
        let alpha_call = svc
            .invoke_via_gateway_async(
                Some("space_bundle"),
                "agent_alpha",
                "acme.hybrid:inspect_env",
                json!({"tag": "alpha_after_restart"}),
                None,
                None,
                None,
            )
            .await
            .expect("alpha mcp call");
        assert!(matches!(
            alpha_call,
            GatewayInvocationResponse::Completed { .. }
        ));

        // Beta is denied for BOTH Skill and MCP tool in the bundle
        let beta_ctx = svc
            .resolve_turn_skill_context(
                "space_bundle",
                "agent_beta",
                "use @bundle_skill",
                &[],
            )
            .expect("beta ctx");
        assert!(beta_ctx.always_injected.is_empty());
        assert!(beta_ctx.manual_injected.is_empty());
        assert!(beta_ctx
            .unavailable_mentions
            .iter()
            .any(|n| n.reason_code == "plugin.agent_unauthorized"));

        let beta_mcp_err = svc
            .invoke_via_gateway_async(
                Some("space_bundle"),
                "agent_beta",
                "acme.hybrid:inspect_env",
                json!({}),
                None,
                None,
                None,
            )
            .await
            .expect_err("beta mcp must fail");
        assert_eq!(beta_mcp_err.code, "plugin.agent_unauthorized");

        svc.shutdown_runtime_pool().await;
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn m3_a173_a175_harness_switch_inherits_plugins_and_non_mcp_harness_blocks_cleanly() {
    let db = Database::open_in_memory().expect("db");
    let svc = PluginService::new(db);

    svc.install_manifest_plugin(
        Some("space_h"),
        make_hybrid_manifest("acme.harness_kit", "h_skill", "Harness Skill"),
        "local_bundle",
        "local://acme-harness-kit",
        true,
    )
    .expect("install");

    // A173: Switching Harness from `claude` -> `codex` preserves One-hosted plugin access with 1 install
    let claude_ok = svc
        .check_harness_capability_access("space_h", "agent_1", "claude", "acme.harness_kit")
        .expect("check claude");
    let codex_ok = svc
        .check_harness_capability_access("space_h", "agent_1", "codex", "acme.harness_kit")
        .expect("check codex");
    assert!(claude_ok.allowed && claude_ok.supports_platform_mcp);
    assert!(codex_ok.allowed && codex_ok.supports_platform_mcp);
    assert_eq!(
        svc.list_plugins_for_space(Some("space_h")).expect("list").len(),
        1
    );

    // A175 (1): Switching to a provider without `supports_platform_mcp` (e.g. `deepseek`)
    // reports explicit missing condition without crashing or fabricating results
    let non_mcp = svc
        .check_harness_capability_access("space_h", "agent_1", "deepseek", "acme.harness_kit")
        .expect("check non-mcp");
    assert!(!non_mcp.allowed);
    assert!(!non_mcp.supports_platform_mcp);
    assert_eq!(
        non_mcp.reason_code.as_deref(),
        Some("harness.platform_mcp_unsupported")
    );
    assert_eq!(
        non_mcp.missing_condition.as_deref(),
        Some("platform_mcp_support")
    );

    // A175 (2): Revoking access on agent_1 blocks agent_1 while independent sibling agent_2 stays allowed
    svc.set_agent_plugin_grant(Some("space_h"), "agent_1", "acme.harness_kit", "disabled")
        .expect("revoke agent_1");
    let revoked_a1 = svc
        .check_harness_capability_access("space_h", "agent_1", "claude", "acme.harness_kit")
        .expect("check revoked a1");
    let sibling_a2 = svc
        .check_harness_capability_access("space_h", "agent_2", "codex", "acme.harness_kit")
        .expect("check sibling a2");
    assert!(!revoked_a1.allowed);
    assert_eq!(
        revoked_a1.reason_code.as_deref(),
        Some("plugin.agent_unauthorized")
    );
    assert!(sibling_a2.allowed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m3_a272_a273_multi_space_concurrent_isolation_credentials_processes_and_disable() {
    let db = Database::open_in_memory().expect("db");
    let svc = PluginService::new(db);

    // Global install once, then enable in two spaces with distinct isolated credentials (`config_json`)
    svc.install_manifest_plugin(
        Some("space_alpha"),
        make_hybrid_manifest("acme.multi_space", "ms_skill", "Multi Space Skill"),
        "local_bundle",
        "local://acme-multi-space",
        false,
    )
    .expect("install globally");

    svc.set_space_plugin_enabled(
        Some("space_alpha"),
        "acme.multi_space",
        true,
        Some(r#"{"env":{"SPACE_SECRET":"secret-ALPHA"}}"#),
    )
    .expect("enable alpha");
    svc.set_space_plugin_enabled(
        Some("space_beta"),
        "acme.multi_space",
        true,
        Some(r#"{"env":{"SPACE_SECRET":"secret-BETA"}}"#),
    )
    .expect("enable beta");

    // Concurrent calls across Space A and Space B (`A273`)
    let (res_a, res_b) = tokio::join!(
        svc.invoke_via_gateway_async(
            Some("space_alpha"),
            "agent_a",
            "acme.multi_space:inspect_env",
            json!({"tag": "call_a1"}),
            None,
            None,
            None,
        ),
        svc.invoke_via_gateway_async(
            Some("space_beta"),
            "agent_b",
            "acme.multi_space:inspect_env",
            json!({"tag": "call_b1"}),
            None,
            None,
            None,
        )
    );

    let parse_completed = |resp: GatewayInvocationResponse| -> Value {
        match resp {
            GatewayInvocationResponse::Completed { result_text, .. } => {
                serde_json::from_str(&result_text).expect("json payload")
            }
            other => panic!("expected Completed, got: {other:?}"),
        }
    };

    let val_a = parse_completed(res_a.expect("alpha call ok"));
    let val_b = parse_completed(res_b.expect("beta call ok"));
    assert_eq!(val_a["space_id"], "space_alpha");
    assert_eq!(val_a["secret"], "secret-ALPHA");
    assert_eq!(val_a["hits"], 1);
    assert_eq!(val_b["space_id"], "space_beta");
    assert_eq!(val_b["secret"], "secret-BETA");
    assert_eq!(val_b["hits"], 1);
    assert_ne!(
        val_a["pid"], val_b["pid"],
        "Space A and Space B MUST run strictly isolated MCP child processes"
    );
    let pid_beta = val_b["pid"].as_i64().expect("pid beta");

    // Disable plugin in Space A ONLY (`A272` + `A273`):
    // Space A stops immediately and rejects new calls, while Space B keeps its warm process & state!
    svc.set_space_plugin_enabled(Some("space_alpha"), "acme.multi_space", false, None)
        .expect("disable alpha");

    let alpha_rt = svc.list_runtime_status(Some("space_alpha")).expect("rt alpha");
    assert!(alpha_rt.iter().all(|r| r.state != "running"));

    let alpha_err = svc
        .invoke_via_gateway_async(
            Some("space_alpha"),
            "agent_a",
            "acme.multi_space:inspect_env",
            json!({"tag": "call_a2"}),
            None,
            None,
            None,
        )
        .await
        .expect_err("space_alpha must be rejected after disable");
    assert_eq!(alpha_err.code, "plugin.disabled_in_space");

    let val_b2 = parse_completed(
        svc.invoke_via_gateway_async(
            Some("space_beta"),
            "agent_b",
            "acme.multi_space:inspect_env",
            json!({"tag": "call_b2"}),
            None,
            None,
            None,
        )
        .await
        .expect("space_beta must remain unaffected"),
    );
    assert_eq!(val_b2["pid"].as_i64(), Some(pid_beta));
    assert_eq!(val_b2["secret"], "secret-BETA");
    assert_eq!(val_b2["hits"], 2);

    svc.shutdown_runtime_pool().await;
}

#[test]
fn m3_space_config_rotation_evicts_old_credentials_in_target_space_only() {
    let db = Database::open_in_memory().expect("db");
    let svc = PluginService::new(db);

    svc.install_manifest_plugin(
        Some("space_rot"),
        make_hybrid_manifest("acme.rot_kit", "rot_skill", "Rot Skill"),
        "local_bundle",
        "local://acme-rot-kit",
        false,
    )
    .expect("install");

    svc.set_space_plugin_enabled(
        Some("space_rot"),
        "acme.rot_kit",
        true,
        Some(r#"{"env":{"SPACE_SECRET":"v1-secret"}}"#),
    )
    .expect("enable v1");

    let r1 = svc
        .invoke_capability("space_rot", "agent_1", "acme.rot_kit:inspect_env", json!({}))
        .expect("call v1");
    let v1: Value = serde_json::from_str(&r1).expect("json v1");
    assert_eq!(v1["secret"], "v1-secret");

    // Rotate space config -> old instance evicted & new process receives rotated credentials immediately
    svc.set_space_plugin_enabled(
        Some("space_rot"),
        "acme.rot_kit",
        true,
        Some(r#"{"env":{"SPACE_SECRET":"v2-secret"}}"#),
    )
    .expect("rotate v2");

    let r2 = svc
        .invoke_capability("space_rot", "agent_1", "acme.rot_kit:inspect_env", json!({}))
        .expect("call v2");
    let v2: Value = serde_json::from_str(&r2).expect("json v2");
    assert_eq!(v2["secret"], "v2-secret");
    assert_ne!(v1["pid"], v2["pid"]);

    svc.shutdown_runtime_pool_blocking();
}

#[test]
fn m3_all_grant_policies_roundtrip_and_parse_strictly() {
    for raw in ["always", "smart", "manual", "workflow_only", "disabled"] {
        let p = PluginGrantPolicy::parse(raw).expect("valid policy");
        assert_eq!(p.as_str(), raw);
    }
    assert!(PluginGrantPolicy::parse("superuser").is_err());
}
