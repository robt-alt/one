//! Wave 2D — Slice 2D-3 Acceptance Tests:
//! Sanitized Workflow Template Bundle Export/Import, Recursive Dependency Resolution,
//! Shared-Reference Safe Uninstall, and Version Conflict / Safe Upgrade Lifecycle
//! (`A12`, `A16`, `A58`–`A66`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rusqlite::params;
use serde_json::json;

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{ExecutorRegistry, SystemClock};
use crate::execution::wire::ExecutionStatus;
use crate::infra::sqlite::Database;
use crate::plugins::dependencies::{
    apply_coordinated_plugin_upgrade, compute_package_sha256, filter_reviewed_market_catalog,
    install_package_with_dependencies, list_dependency_refs_for_parent_in_tx,
    PackageCatalogEntry,
};
use crate::plugins::{
    LocalMcpRuntimeSpec, McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership,
    PluginCapability, PluginCapabilityKind, PluginContributes, PluginDependencySpec,
    PluginManifest, PluginService, PluginSkillEntry,
};
use crate::shared::time::now_epoch;
use crate::work::executor::HumanNodeExecutor;
use crate::workflows::{
    model::{WorkflowConfirmAction, WorkflowDefinition, WorkflowStep},
    ConditionNodeExecutor, ExportWorkflowTemplateInput, ImportTemplateBundleInput,
    PreviewTemplateImportInput, ReceiverLocalBindings, StartWorkflowRunInput, ToolNodeExecutor,
    WorkflowNodeExecutor, WorkflowService, LOCAL_PATH_PLACEHOLDER, REDACTED_SECRET_PLACEHOLDER,
};

struct BundleTestStack {
    db: Database,
    plugins: PluginService,
    engine: Arc<ExecutionEngine>,
    workflows: WorkflowService,
}

fn setup_bundle_stack() -> BundleTestStack {
    let db = Database::open_in_memory().expect("in-memory db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());
    let subwf = Arc::new(WorkflowNodeExecutor::new(db.clone()));
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(ToolNodeExecutor::new(plugins.clone())));
    reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(subwf.clone());

    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_bundle_test",
    ));
    subwf.set_engine(Arc::downgrade(&engine));
    let workflows = WorkflowService::new(db.clone(), engine.clone()).with_plugins(plugins.clone());
    BundleTestStack {
        db,
        plugins,
        engine,
        workflows,
    }
}

fn seed_space(db: &Database, space_id: &str) {
    let now = now_epoch();
    db.write_tx(|tx| {
        tx.execute(
            "INSERT OR IGNORE INTO spaces (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            params![space_id, format!("Space {space_id}"), now],
        )?;
        Ok(())
    })
    .unwrap();
}

fn make_pkg_entry(
    plugin_id: &str,
    version: &str,
    source_kind: &str,
    reviewed: bool,
    caps: Vec<PluginCapability>,
    skills: Vec<PluginSkillEntry>,
    workflows: Vec<String>,
    deps: Vec<PluginDependencySpec>,
    changelog: Option<&str>,
) -> PackageCatalogEntry {
    let manifest = PluginManifest {
        manifest_version: 1,
        id: plugin_id.to_string(),
        version: version.to_string(),
        name: format!("Plugin {plugin_id}"),
        description: format!("Package {plugin_id}@{version}"),
        categories: vec!["general".to_string()],
        contributes: PluginContributes {
            skills,
            mcp_runtime: None,
            workflows,
        },
        capabilities: caps,
        dependencies: deps,
    };
    let sha = compute_package_sha256(&manifest, &[]);
    PackageCatalogEntry {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        source_kind: source_kind.to_string(),
        source_ref: format!("{source_kind}://{plugin_id}@{version}"),
        reviewed,
        expected_sha256: sha,
        manifest,
        changelog: changelog.map(str::to_string),
        bundled_workflows: Vec::new(),
    }
}

fn make_cap(id: &str, name: &str, risk: &str, output_fields: &[&str]) -> PluginCapability {
    PluginCapability {
        id: id.to_string(),
        name: name.to_string(),
        kind: PluginCapabilityKind::McpTool,
        description: format!("Tool {id}"),
        categories: vec!["general".to_string()],
        risk_level: risk.to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {},
            "x-output-fields": output_fields
        }),
        verify_tool: None,
    }
}

fn make_dep(plugin_id: &str, ver_req: &str, uses: &[&str]) -> PluginDependencySpec {
    PluginDependencySpec {
        plugin_id: plugin_id.to_string(),
        version_req: Some(ver_req.to_string()),
        optional: false,
        uses: uses.iter().map(|s| (*s).to_string()).collect(),
    }
}

// ============================================================================
// 1. A12, A59, A60: Sanitized Export & Dual-Device Official Market vs Local Import
// ============================================================================

#[tokio::test]
async fn a12_a59_a60_sanitized_export_and_dual_device_market_vs_local_import() {
    let author = setup_bundle_stack();
    seed_space(&author.db, "space_author");

    // Author installs plugins with private space credentials & grants
    let notion_pkg = make_pkg_entry(
        "docs.notion",
        "1.2.0",
        "official_market",
        true,
        vec![make_cap("docs.notion:read_notes", "read_notes", "read_only", &["notes"])],
        vec![],
        vec![],
        vec![],
        None,
    );
    let pdf_pkg = make_pkg_entry(
        "pdf.export",
        "1.4.0",
        "official_market",
        true,
        vec![make_cap("pdf.export:render_pdf", "render_pdf", "read_only", &["documentRef"])],
        vec![],
        vec![],
        vec![],
        None,
    );
    author
        .plugins
        .install_plugin_with_dependencies(Some("space_author"), &notion_pkg, &[], &[], true)
        .unwrap();
    author
        .plugins
        .install_plugin_with_dependencies(Some("space_author"), &pdf_pkg, &[], &[], true)
        .unwrap();
    author
        .plugins
        .set_space_plugin_enabled(
            Some("space_author"),
            "docs.notion",
            true,
            Some(r#"{"token":"author_secret_oauth_xyz"}"#),
        )
        .unwrap();
    author
        .plugins
        .set_agent_plugin_grant(Some("space_author"), "ag_author", "docs.notion", "always")
        .unwrap();

    // Author's "每周简报" workflow contains sensitive paths, tokens, accounts, schedules & run history
    let author_wf = WorkflowDefinition {
        id: "wf_weekly_brief".to_string(),
        space_id: "space_author".to_string(),
        name: "每周简报".to_string(),
        description: "汇总 /Users/author/private_notes/q4 并用 Bearer sk-live-secret999999 同步".to_string(),
        icon: "doc".to_string(),
        tag: "定时".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 4,
        schedule_enabled: true,
        schedule_summary: Some("每周五 17:00".to_string()),
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: Some("smart_auto".to_string()),
        invocation_restriction: None,
        account_bindings: BTreeMap::from([("docs.notion".to_string(), "acct_author_work".to_string())]),
        source_template_id: None,
        steps: vec![
            WorkflowStep {
                id: "s_read".to_string(),
                kind: "tool".to_string(),
                title: "读取资料库".to_string(),
                subtitle: "从 /Users/author/kb/notes 读取周报素材".to_string(),
                prompt: Some("读取 /Users/author/kb/notes 并忽略 api_key=my_secret_key".to_string()),
                tool_source: Some("docs.notion:read_notes".to_string()),
                agent_role: None,
                attached_skills: Some(vec!["brief.style_guide".to_string()]),
                input_hint: None,
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: Some("ag_author".to_string()),
                delegate_project_id: Some("ws_author".to_string()),
                delegate_creation_mode: None,
            },
            WorkflowStep {
                id: "s_pdf".to_string(),
                kind: "tool".to_string(),
                title: "导出 PDF".to_string(),
                subtitle: "生成简报 PDF".to_string(),
                prompt: Some("将上游整理内容渲染为 PDF".to_string()),
                tool_source: Some("pdf.export:render_pdf".to_string()),
                agent_role: None,
                attached_skills: None,
                input_hint: Some("读取 notes 字段".to_string()),
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
        ],
        last_run_summary: Some("运行 #24 已完成".to_string()),
        last_run_tone: Some("success".to_string()),
        updated_at: 1_700_000_999,
    };
    author.workflows.save_workflow(author_wf).unwrap();

    // --- A59: Export sanitized `.one-workflow.json` bundle ---
    let bundle = author
        .workflows
        .export_template_bundle(ExportWorkflowTemplateInput {
            space_id: Some("space_author".to_string()),
            workflow_id: "wf_weekly_brief".to_string(),
            bundle_id: Some("tpl.weekly_brief".to_string()),
            bundle_version: Some("1.0.0".to_string()),
            categories: vec!["reporting".to_string()],
            include_subworkflows: true,
            bundled_skills: vec![PluginSkillEntry {
                id: "brief.style_guide".to_string(),
                name: "简报写作规范".to_string(),
                description: "规范模板".to_string(),
                categories: vec!["reporting".to_string()],
                instructions: "遵循三段式结构；参考目录 /Users/author/templates/style.md".to_string(),
            }],
            dependency_version_overrides: BTreeMap::new(),
        })
        .expect("export sanitized bundle");

    let serialized = serde_json::to_string(&bundle).unwrap();
    for forbidden in [
        "/Users/author",
        "sk-live-secret999999",
        "my_secret_key",
        "author_secret_oauth_xyz",
        "acct_author_work",
        "ws_author",
        "ag_author",
        "每周五 17:00",
        "运行 #24",
        "space_author",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "Sanitized export MUST NOT leak `{forbidden}`"
        );
    }
    assert!(serialized.contains(LOCAL_PATH_PLACEHOLDER));
    assert!(serialized.contains(REDACTED_SECRET_PLACEHOLDER));
    assert_eq!(bundle.sanitization_report.stripped_account_bindings, 1);
    assert_eq!(bundle.sanitization_report.stripped_schedules, 1);
    assert_eq!(bundle.sanitization_report.stripped_history_fields, 1);
    assert_eq!(bundle.sanitization_report.stripped_project_bindings, 1);
    assert_eq!(bundle.sanitization_report.stripped_agent_bindings, 1);
    assert!(bundle.sanitization_report.stripped_absolute_paths >= 3);
    assert!(bundle.sanitization_report.stripped_secret_patterns >= 2);
    assert!(!bundle.workflows[0].schedule_enabled);
    assert_eq!(bundle.bundled_skills.len(), 1);
    assert_eq!(bundle.dependencies.len(), 2);
    assert!(!bundle.content_sha256.is_empty());

    // --- A12: Fresh device preview with empty catalog lists BOTH missing dependencies & 0 execs ---
    let dev_a = setup_bundle_stack();
    seed_space(&dev_a.db, "space_dev_a");
    let preview_missing = dev_a
        .workflows
        .preview_template_bundle_import(PreviewTemplateImportInput {
            bundle: bundle.clone(),
            source_kind: "official_market".to_string(),
            source_ref: "market://tpl.weekly_brief@1.0.0".to_string(),
            reviewed: true,
            catalog: vec![],
            extra_local_packages: vec![],
        })
        .unwrap();
    assert!(!preview_missing.can_import);
    assert_eq!(preview_missing.dependency_plan.missing.len(), 2);

    // --- A60: Device A installs from `official_market` (reusing preinstalled `docs.notion`) ---
    dev_a
        .plugins
        .install_plugin_with_dependencies(Some("space_dev_a"), &notion_pkg, &[], &[], true)
        .unwrap();
    let res_a = dev_a
        .workflows
        .import_template_bundle(ImportTemplateBundleInput {
            space_id: Some("space_dev_a".to_string()),
            bundle: bundle.clone(),
            source_kind: "official_market".to_string(),
            source_ref: "market://tpl.weekly_brief@1.0.0".to_string(),
            reviewed: true,
            catalog: vec![notion_pkg.clone(), pdf_pkg.clone()],
            extra_local_packages: vec![],
            bindings: ReceiverLocalBindings {
                account_bindings: BTreeMap::from([
                    ("docs.notion".to_string(), "acct_dev_a".to_string()),
                    ("pdf.export".to_string(), "acct_dev_a_pdf".to_string()),
                ]),
                project_bindings: BTreeMap::from([("s_read".to_string(), "ws_dev_a".to_string())]),
                agent_bindings: BTreeMap::from([("s_read".to_string(), "ag_dev_a".to_string())]),
                local_data_dir: Some("/data/device_a/kb".to_string()),
                workflow_name_override: None,
            },
            enable_plugins_in_space: true,
        })
        .expect("import on device A from market");
    assert_eq!(res_a.external_executions_triggered, 0);
    assert_eq!(res_a.source_kind, "official_market");
    assert_eq!(res_a.reused_plugins, vec!["docs.notion".to_string()]);
    assert!(res_a.installed_plugins.contains(&"pdf.export".to_string()));
    assert!(res_a.remaining_unbound_items.is_empty());

    let dev_a_plugins = dev_a
        .plugins
        .list_plugins_for_space(Some("space_dev_a"))
        .unwrap();
    let tpl_a = dev_a_plugins
        .iter()
        .find(|p| p.plugin_id == "tpl.weekly_brief")
        .unwrap();
    assert_eq!(tpl_a.source_kind, "official_market");
    let wf_a = dev_a
        .workflows
        .list_workflows(Some("space_dev_a"))
        .unwrap()
        .into_iter()
        .find(|w| w.id == res_a.primary_workflow_id)
        .unwrap();
    assert!(wf_a.steps[0].subtitle.contains("/data/device_a/kb"));
    assert!(!wf_a.schedule_enabled);

    // --- A60: Device B installs exact same bundle from `local_file` with its own data dir ---
    let dev_b = setup_bundle_stack();
    seed_space(&dev_b.db, "space_dev_b");
    let res_b = dev_b
        .workflows
        .import_template_bundle(ImportTemplateBundleInput {
            space_id: Some("space_dev_b".to_string()),
            bundle: bundle.clone(),
            source_kind: "local_file".to_string(),
            source_ref: "file:///Users/bob/Downloads/weekly.one-workflow.json".to_string(),
            reviewed: false,
            catalog: vec![notion_pkg, pdf_pkg],
            extra_local_packages: vec![],
            bindings: ReceiverLocalBindings {
                account_bindings: BTreeMap::from([
                    ("docs.notion".to_string(), "acct_dev_b".to_string()),
                    ("pdf.export".to_string(), "acct_dev_b_pdf".to_string()),
                ]),
                project_bindings: BTreeMap::from([("s_read".to_string(), "ws_dev_b".to_string())]),
                agent_bindings: BTreeMap::from([("s_read".to_string(), "ag_dev_b".to_string())]),
                local_data_dir: Some("/data/device_b/kb".to_string()),
                workflow_name_override: None,
            },
            enable_plugins_in_space: true,
        })
        .expect("import on device B from local file");
    assert_eq!(res_b.external_executions_triggered, 0);
    assert_eq!(res_b.source_kind, "local_file");

    let dev_b_plugins = dev_b
        .plugins
        .list_plugins_for_space(Some("space_dev_b"))
        .unwrap();
    let tpl_b = dev_b_plugins
        .iter()
        .find(|p| p.plugin_id == "tpl.weekly_brief")
        .unwrap();
    assert_eq!(tpl_b.source_kind, "local_file");
    let wf_b = dev_b
        .workflows
        .list_workflows(Some("space_dev_b"))
        .unwrap()
        .into_iter()
        .find(|w| w.id == res_b.primary_workflow_id)
        .unwrap();
    assert!(wf_b.steps[0].subtitle.contains("/data/device_b/kb"));

    // Both devices can actually start & run their imported workflow with ZERO cross-device contamination!
    let run_a = dev_a
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_dev_a".to_string()),
                workflow_id: wf_a.id.clone(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let run_b = dev_b
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_dev_b".to_string()),
                workflow_id: wf_b.id.clone(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    assert_ne!(run_a.id, run_b.id);
}

// ============================================================================
// 2. A58: Official Market Review Gate & SHA-256 Digest Tamper Protection
// ============================================================================

#[tokio::test]
async fn a58_community_review_gate_and_digest_mismatch_preserves_existing() {
    let stack = setup_bundle_stack();
    seed_space(&stack.db, "space_default");

    // 1. Unreviewed community submission -> official market index count == 0, install rejected!
    let unreviewed = make_pkg_entry(
        "comm.helper",
        "1.0.0",
        "official_market",
        false,
        vec![make_cap("comm.helper:ping", "ping", "read_only", &[])],
        vec![],
        vec![],
        vec![],
        None,
    );
    assert_eq!(filter_reviewed_market_catalog(&[unreviewed.clone()]).len(), 0);
    let err_unrev = stack
        .plugins
        .install_plugin_with_dependencies(Some("space_default"), &unreviewed, &[], &[], true)
        .expect_err("unreviewed official market package must be rejected");
    assert_eq!(err_unrev.code, "plugin.market_unreviewed");

    // 2. Approved & verifiable version -> installs cleanly!
    let mut approved_v1 = unreviewed;
    approved_v1.reviewed = true;
    assert_eq!(filter_reviewed_market_catalog(&[approved_v1.clone()]).len(), 1);
    stack
        .plugins
        .install_plugin_with_dependencies(Some("space_default"), &approved_v1, &[], &[], true)
        .unwrap();

    // 3. Tampered v1.1 (download content does not match index digest) -> stopped, v1.0.0 intact!
    let mut tampered_v1_1 = make_pkg_entry(
        "comm.helper",
        "1.1.0",
        "official_market",
        true,
        vec![make_cap("comm.helper:ping", "ping", "read_only", &[])],
        vec![],
        vec![],
        vec![],
        None,
    );
    tampered_v1_1.manifest.description = "TAMPERED BY MITM".to_string();
    let err_tamper = stack
        .plugins
        .apply_coordinated_plugin_upgrade(Some("space_default"), &[tampered_v1_1], false)
        .expect_err("tampered package digest must be rejected");
    assert_eq!(err_tamper.code, "plugin.digest_mismatch");

    let still_v1 = stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .unwrap()
        .into_iter()
        .find(|p| p.plugin_id == "comm.helper")
        .unwrap();
    assert_eq!(still_v1.version, "1.0.0");
    assert!(still_v1.enabled);
}

// ============================================================================
// 3. A16, A61, A62, A63: Recursive Deps, Cycles, Local Dep, Retry & Safe Uninstall
// ============================================================================

#[tokio::test]
async fn a16_a61_a62_a63_recursive_deps_cycles_local_missing_retry_and_shared_uninstall() {
    let stack = setup_bundle_stack();
    seed_space(&stack.db, "space_default");

    // --- A16: Two composite plugins sharing one compatible retrieval plugin ---
    let search_pkg = make_pkg_entry(
        "ext.search",
        "1.2.0",
        "official_market",
        true,
        vec![make_cap("ext.search:query", "query", "read_only", &["hits"])],
        vec![],
        vec![],
        vec![],
        None,
    );
    let comp_a = make_pkg_entry(
        "comp.alpha",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_alpha".to_string()],
        vec![make_dep("ext.search", "^1.0.0", &["ext.search:query"])],
        None,
    );
    let comp_b = make_pkg_entry(
        "comp.beta",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_beta".to_string()],
        vec![make_dep("ext.search", "1.x", &["ext.search:query"])],
        None,
    );
    let r_a = stack
        .plugins
        .install_plugin_with_dependencies(
            Some("space_default"),
            &comp_a,
            &[search_pkg.clone()],
            &[],
            true,
        )
        .unwrap();
    assert_eq!(r_a.installed_plugins, vec!["ext.search", "comp.alpha"]);

    let r_b = stack
        .plugins
        .install_plugin_with_dependencies(
            Some("space_default"),
            &comp_b,
            &[search_pkg.clone()],
            &[],
            true,
        )
        .unwrap();
    assert_eq!(r_b.reused_plugins, vec!["ext.search"]);
    assert_eq!(r_b.installed_plugins, vec!["comp.beta"]);

    // Uninstall comp.alpha -> ext.search is STILL referenced by comp.beta -> PRESERVED!
    let un_a = stack.plugins.uninstall_plugin_safe("comp.alpha", true).unwrap();
    assert!(un_a.uninstalled);
    assert!(un_a
        .preserved_shared_dependencies
        .contains(&"ext.search".to_string()));
    assert!(stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .unwrap()
        .iter()
        .any(|p| p.plugin_id == "ext.search" && p.enabled));

    // --- A61 & A63: Section 5.6 "自动修复 Bug" transitive dependency chain + retry + uninstall ---
    // User already explicitly installed GitHub plugin
    let github_pkg = make_pkg_entry(
        "dev.github",
        "1.3.0",
        "official_market",
        true,
        vec![make_cap("dev.github:read_issue", "read_issue", "read_only", &["issue"])],
        vec![],
        vec![],
        vec![],
        None,
    );
    stack
        .plugins
        .install_plugin_with_dependencies(Some("space_default"), &github_pkg, &[], &[], true)
        .unwrap();

    let docker_pkg = make_pkg_entry(
        "infra.docker",
        "1.1.0",
        "official_market",
        true,
        vec![make_cap("infra.docker:build", "build", "write", &[])],
        vec![],
        vec![],
        vec![],
        None,
    );
    let server_mgr_pkg = make_pkg_entry(
        "infra.server_mgr",
        "1.0.5",
        "official_market",
        true,
        vec![make_cap("infra.server_mgr:deploy", "deploy", "external_send", &[])],
        vec![],
        vec![],
        vec![],
        None,
    );
    let auto_release_pkg = make_pkg_entry(
        "auto.release",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_release".to_string()],
        vec![
            make_dep("infra.docker", "^1.0.0", &["infra.docker:build"]),
            make_dep("infra.server_mgr", "^1.0.0", &["infra.server_mgr:deploy"]),
        ],
        None,
    );
    let feishu_pkg = make_pkg_entry(
        "im.feishu",
        "1.4.0",
        "official_market",
        true,
        vec![make_cap("im.feishu:notify", "notify", "external_send", &[])],
        vec![],
        vec![],
        vec![],
        None,
    );
    let auto_fix_bug = make_pkg_entry(
        "suite.auto_fix_bug",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![PluginSkillEntry {
            id: "code_review_sop".to_string(),
            name: "代码审查 Skill".to_string(),
            description: "内置审查规范".to_string(),
            categories: vec!["dev".to_string()],
            instructions: "检查边界与回滚方案".to_string(),
        }],
        vec!["wf_auto_fix".to_string()],
        vec![
            make_dep("dev.github", "^1.0.0", &["dev.github:read_issue"]),
            make_dep("auto.release", "^1.0.0", &[]),
            make_dep("im.feishu", "^1.0.0", &["im.feishu:notify"]),
        ],
        None,
    );
    let market = vec![
        github_pkg.clone(),
        docker_pkg.clone(),
        server_mgr_pkg.clone(),
        auto_release_pkg.clone(),
        feishu_pkg.clone(),
    ];

    // Preview plan (`A61`): GitHub reused, 4 missing deps resolved with transitive trace paths!
    let plan = stack
        .plugins
        .resolve_plugin_install_plan(&auto_fix_bug, &market, &[])
        .unwrap();
    assert!(plan.can_install);
    assert_eq!(plan.bundled_skills, vec!["code_review_sop"]);
    assert_eq!(plan.reused_installed.len(), 1);
    assert_eq!(plan.reused_installed[0].plugin_id, "dev.github");
    assert_eq!(plan.to_install.len(), 5); // 4 missing deps + root
    let docker_node = plan
        .to_install
        .iter()
        .find(|n| n.plugin_id == "infra.docker")
        .unwrap();
    assert!(docker_node
        .trace_paths
        .contains(&vec![
            "suite.auto_fix_bug".to_string(),
            "auto.release".to_string(),
            "infra.docker".to_string()
        ]));

    // A63: Simulate download interruption -> retry installs ONCE with exact 1 install + 1 ref row!
    let intr = install_package_with_dependencies(
        &stack.db,
        "space_default",
        &auto_fix_bug,
        &market,
        &[],
        true,
        Some(2),
    )
    .expect_err("simulated interruption must abort before commit");
    assert_eq!(intr.code, "plugin.download_interrupted");

    let ok_install = install_package_with_dependencies(
        &stack.db,
        "space_default",
        &auto_fix_bug,
        &market,
        &[],
        true,
        None,
    )
    .expect("retry after interruption succeeds atomically");
    assert_eq!(ok_install.external_executions_triggered, 0);
    assert_eq!(ok_install.installed_plugins.len(), 5);
    assert_eq!(ok_install.reused_plugins, vec!["dev.github"]);

    let fix_refs = stack
        .db
        .read_snapshot(|c| list_dependency_refs_for_parent_in_tx(c, "suite.auto_fix_bug"))
        .unwrap();
    assert_eq!(fix_refs.len(), 3);

    // Install another workflow package depending on `infra.docker`, then uninstall `suite.auto_fix_bug`
    let container_ci = make_pkg_entry(
        "suite.container_ci",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_ci".to_string()],
        vec![make_dep("infra.docker", "^1.0.0", &["infra.docker:build"])],
        None,
    );
    stack
        .plugins
        .install_plugin_with_dependencies(Some("space_default"), &container_ci, &market, &[], true)
        .unwrap();

    let un_fix = stack
        .plugins
        .uninstall_plugin_safe("suite.auto_fix_bug", true)
        .unwrap();
    assert!(un_fix.uninstalled);
    assert!(un_fix
        .preserved_shared_dependencies
        .contains(&"dev.github".to_string()));
    assert!(un_fix
        .preserved_shared_dependencies
        .contains(&"infra.docker".to_string()));
    assert!(un_fix
        .removed_orphan_dependencies
        .contains(&"auto.release".to_string()));
    assert!(un_fix
        .removed_orphan_dependencies
        .contains(&"im.feishu".to_string()));

    // Verify user's `dev.github` and `suite.container_ci`'s `infra.docker` remain installed!
    let live_ids: Vec<String> = stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .unwrap()
        .into_iter()
        .map(|p| p.plugin_id)
        .collect();
    assert!(live_ids.contains(&"dev.github".to_string()));
    assert!(live_ids.contains(&"infra.docker".to_string()));
    assert!(!live_ids.contains(&"suite.auto_fix_bug".to_string()));

    // --- A62: Diamond shared dep, cyclic reference full path & local-only private dep ---
    let shared_util = make_pkg_entry("lib.util", "1.0.0", "official_market", true, vec![], vec![], vec![], vec![], None);
    let sub1 = make_pkg_entry("sub.one", "1.0.0", "official_market", true, vec![], vec![], vec![], vec![make_dep("lib.util", "^1.0.0", &[])], None);
    let sub2 = make_pkg_entry("sub.two", "1.0.0", "official_market", true, vec![], vec![], vec![], vec![make_dep("lib.util", "^1.0.0", &[])], None);
    let diamond = make_pkg_entry(
        "suite.diamond",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec![],
        vec![make_dep("sub.one", "^1.0.0", &[]), make_dep("sub.two", "^1.0.0", &[])],
        None,
    );
    let dia_plan = stack
        .plugins
        .resolve_plugin_install_plan(&diamond, &[shared_util, sub1, sub2], &[])
        .unwrap();
    assert!(dia_plan.can_install);
    let util_nodes: Vec<_> = dia_plan
        .to_install
        .iter()
        .filter(|n| n.plugin_id == "lib.util")
        .collect();
    assert_eq!(util_nodes.len(), 1, "shared diamond dep must be listed ONCE");
    assert_eq!(util_nodes[0].trace_paths.len(), 2);

    // Cycle detection (`cyc.a -> cyc.b -> cyc.c -> cyc.a`)
    let cyc_a = make_pkg_entry("cyc.a", "1.0.0", "local_file", false, vec![], vec![], vec![], vec![make_dep("cyc.b", "^1.0.0", &[])], None);
    let cyc_b = make_pkg_entry("cyc.b", "1.0.0", "local_file", false, vec![], vec![], vec![], vec![make_dep("cyc.c", "^1.0.0", &[])], None);
    let cyc_c = make_pkg_entry("cyc.c", "1.0.0", "local_file", false, vec![], vec![], vec![], vec![make_dep("cyc.a", "^1.0.0", &[])], None);
    let cyc_plan = stack
        .plugins
        .resolve_plugin_install_plan(&cyc_a, &[], &[cyc_b, cyc_c])
        .unwrap();
    assert!(!cyc_plan.can_install);
    assert_eq!(
        cyc_plan.cycles,
        vec![vec![
            "cyc.a".to_string(),
            "cyc.b".to_string(),
            "cyc.c".to_string(),
            "cyc.a".to_string()
        ]]
    );

    // Private local-only dependency missing from market -> supplemented via `extra_local_packages`
    let corp_erp = make_pkg_entry("corp.erp", "1.0.0", "local_file", false, vec![], vec![], vec![], vec![], None);
    let corp_flow = make_pkg_entry(
        "corp.flow",
        "1.0.0",
        "local_file",
        false,
        vec![],
        vec![],
        vec![],
        vec![make_dep("corp.erp", "^1.0.0", &[])],
        None,
    );
    let miss_plan = stack
        .plugins
        .resolve_plugin_install_plan(&corp_flow, &market, &[])
        .unwrap();
    assert!(!miss_plan.can_install);
    assert_eq!(miss_plan.missing[0].plugin_id, "corp.erp");

    let resolved_after_local = stack
        .plugins
        .install_plugin_with_dependencies(Some("space_default"), &corp_flow, &market, &[corp_erp], true)
        .unwrap();
    assert!(resolved_after_local
        .installed_plugins
        .contains(&"corp.erp".to_string()));
}

// ============================================================================
// 4. A64, A65, A66: Breaking Output Diff, Version Conflict Solver & Safe Upgrade
// ============================================================================

#[tokio::test]
async fn a64_a65_a66_breaking_output_diff_version_conflict_inflight_staging_and_rollback() {
    let stack = setup_bundle_stack();
    seed_space(&stack.db, "space_default");

    let mut pdf_v14 = make_pkg_entry(
        "pdf.export",
        "1.4.0",
        "official_market",
        true,
        vec![make_cap(
            "pdf.export:render",
            "render",
            "read_only",
            &["documentRef", "pageCount"],
        )],
        vec![],
        vec![],
        vec![],
        Some("v1.4 stable"),
    );
    let pdf_mcp_py = r#"
import json, sys
for raw in sys.stdin:
    line = raw.strip()
    if not line: continue
    req = json.loads(line)
    m = req.get("method", "")
    rid = req.get("id")
    if m == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"pdf","version":"1.4.0"}}})+"\n")
        sys.stdout.flush()
    elif m == "tools/list":
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"tools":[{"name":"render","description":"render pdf","inputSchema":{"type":"object"}}]}}) +"\n")
        sys.stdout.flush()
    elif m == "tools/call":
        sys.stdout.write(json.dumps({"jsonrpc":"2.0","id":rid,"result":{"content":[{"type":"text","text":"{\"documentRef\":\"doc_v14_001\",\"pageCount\":5}"}]}}) +"\n")
        sys.stdout.flush()
"#;
    pdf_v14.manifest.contributes.mcp_runtime = Some(LocalMcpRuntimeSpec {
        transport: "stdio".to_string(),
        command: "python3".to_string(),
        args: vec!["-u".to_string(), "-c".to_string(), pdf_mcp_py.to_string()],
        env: HashMap::new(),
        cwd: None,
        timeout_secs: Some(10),
        lifecycle: McpLifecyclePolicy::IdleTimeout,
        idle_timeout_secs: Some(30),
        concurrency_mode: McpConcurrencyMode::Shared,
        ownership: McpProcessOwnership::ManagedByOne,
        external_endpoint: None,
    });
    pdf_v14.expected_sha256 = compute_package_sha256(&pdf_v14.manifest, &[]);
    let pdf_v20 = make_pkg_entry(
        "pdf.export",
        "2.0.0",
        "official_market",
        true,
        vec![
            make_cap(
                "pdf.export:render",
                "render",
                "read_only",
                &["fileHandle", "pageCount"], // Removed `documentRef`!
            ),
            make_cap("pdf.export:email_pdf", "email_pdf", "external_send", &[]), // New high-risk permission!
        ],
        vec![],
        vec![],
        vec![],
        Some("v2.0 replaces documentRef with fileHandle and adds email_pdf"),
    );
    let weekly_v1 = make_pkg_entry(
        "pack.weekly_brief",
        "1.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_weekly".to_string()],
        vec![make_dep("pdf.export", "1.x", &["pdf.export:render"])],
        None,
    );
    let weekly_v2 = make_pkg_entry(
        "pack.weekly_brief",
        "2.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_weekly".to_string()],
        vec![make_dep("pdf.export", "2.x", &["pdf.export:render"])],
        Some("Supports pdf.export 2.x"),
    );
    let monthly_v15 = make_pkg_entry(
        "pack.monthly_review",
        "1.5.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_monthly".to_string()],
        vec![make_dep("pdf.export", "1.x", &["pdf.export:render"])],
        None,
    );
    let monthly_v20 = make_pkg_entry(
        "pack.monthly_review",
        "2.0.0",
        "official_market",
        true,
        vec![],
        vec![],
        vec!["wf_monthly".to_string()],
        vec![make_dep("pdf.export", "2.x", &["pdf.export:render"])],
        None,
    );

    // Install `pack.weekly_brief@1.0.0` + `pdf.export@1.4.0` and save workflow referencing `documentRef`
    stack
        .plugins
        .install_plugin_with_dependencies(Some("space_default"), &weekly_v1, &[pdf_v14], &[], true)
        .unwrap();

    let wf_weekly = WorkflowDefinition {
        id: "wf_weekly".to_string(),
        space_id: "space_default".to_string(),
        name: "每周简报".to_string(),
        description: "导出并归档".to_string(),
        icon: "doc".to_string(),
        tag: "工作流".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: Some("manual".to_string()),
        invocation_restriction: None,
        account_bindings: BTreeMap::new(),
        source_template_id: None,
        steps: vec![
            WorkflowStep {
                id: "s_render".to_string(),
                kind: "tool".to_string(),
                title: "导出 PDF".to_string(),
                subtitle: String::new(),
                prompt: Some("生成 PDF".to_string()),
                tool_source: Some("pdf.export:render".to_string()),
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            WorkflowStep {
                id: "s_confirm".to_string(),
                kind: "human_confirm".to_string(),
                title: "人工确认归档".to_string(),
                subtitle: String::new(),
                prompt: Some("确认归档 documentRef".to_string()),
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: Some("消费上游 documentRef".to_string()),
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: Some(vec![WorkflowConfirmAction {
                    id: "act_ok".to_string(),
                    label: "确认".to_string(),
                    hint: String::new(),
                    default_checked: true,
                    external: None,
                }]),
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    };
    stack.workflows.save_workflow(wf_weekly).unwrap();

    // --- A64: Inspect candidate `pdf.export@2.0.0` -> detects removed `documentRef` & new permissions ---
    let impact = stack.plugins.inspect_plugin_upgrade(&pdf_v20).unwrap();
    assert_eq!(impact.current_version, "1.4.0");
    assert_eq!(impact.candidate_version, "2.0.0");
    assert!(impact.removed_output_fields.contains(&"documentRef".to_string()));
    assert!(!impact.new_high_risk_permissions.is_empty());
    assert_eq!(impact.breaking_field_impacts.len(), 1);
    assert_eq!(impact.breaking_field_impacts[0].consumer_step_id, "s_confirm");
    assert_eq!(impact.breaking_field_impacts[0].removed_field, "documentRef");
    assert!(!impact.can_switch_immediately);

    // "暂不更新" (or un-overridden upgrade attempt) blocks breaking switch & keeps `1.4.0` working!
    let blocked = stack
        .plugins
        .apply_coordinated_plugin_upgrade(Some("space_default"), &[pdf_v20.clone()], false)
        .unwrap();
    assert_eq!(blocked.status, "blocked_breaking_impact");
    let cur_pdf = stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .unwrap()
        .into_iter()
        .find(|p| p.plugin_id == "pdf.export")
        .unwrap();
    assert_eq!(cur_pdf.version, "1.4.0");

    // --- A65: Shared dependency conflict (`weekly_brief@1.x` vs `monthly_review@2.x`) ---
    // Case 1: Compatible options exist -> surfaces BOTH compatible incoming version & coordinated upgrade!
    let conflict_resolvable = stack
        .plugins
        .resolve_plugin_install_plan(
            &monthly_v20,
            &[pdf_v20.clone(), weekly_v2.clone(), monthly_v15],
            &[],
        )
        .unwrap();
    assert!(!conflict_resolvable.can_install);
    assert_eq!(conflict_resolvable.conflicts.len(), 1);
    let strategies: Vec<&str> = conflict_resolvable.conflicts[0]
        .compatible_options
        .iter()
        .map(|o| o.strategy.as_str())
        .collect();
    assert!(strategies.contains(&"use_compatible_incoming_version"));
    assert!(strategies.contains(&"coordinated_upgrade"));

    // Case 2: No compatible versions available -> existing `weekly_brief` + `pdf.export@1.4.0` intact!
    let conflict_unresolvable = stack
        .plugins
        .resolve_plugin_install_plan(&monthly_v20, &[pdf_v20.clone()], &[])
        .unwrap();
    assert!(!conflict_unresolvable.can_install);
    assert!(conflict_unresolvable.conflicts[0].compatible_options.is_empty());
    assert!(stack
        .plugins
        .install_plugin_with_dependencies(
            Some("space_default"),
            &monthly_v20,
            &[pdf_v20.clone()],
            &[],
            true
        )
        .is_err());

    // --- A66: Active in-flight run defers switch; crash rolls back atomically; finalize commits! ---
    let run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_weekly".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let mut run_status = ExecutionStatus::Running;
    for _ in 0..20 {
        let snap = stack
            .engine
            .run_until_idle("space_default", &run.id)
            .await
            .unwrap();
        run_status = snap.run.status;
        if run_status != ExecutionStatus::Running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        run_status,
        ExecutionStatus::Waiting,
        "workflow run must pause at human confirmation holding pdf.export@1.4.0"
    );

    // Request coordinated upgrade while run is actively Waiting -> staged cleanly (`1.4.0` remains active!)
    let staged = stack
        .plugins
        .apply_coordinated_plugin_upgrade(
            Some("space_default"),
            &[pdf_v20.clone(), weekly_v2.clone()],
            true,
        )
        .unwrap();
    assert_eq!(staged.status, "staged_pending_active_runs");
    assert_eq!(staged.active_run_ids, vec![run.id.clone()]);
    assert_eq!(
        stack
            .plugins
            .list_plugins_for_space(Some("space_default"))
            .unwrap()
            .into_iter()
            .find(|p| p.plugin_id == "pdf.export")
            .unwrap()
            .version,
        "1.4.0"
    );

    // Finish/cancel the active in-flight run so no run holds v1.4.0 anymore
    stack
        .workflows
        .cancel_workflow_run(Some("space_default"), &run.id)
        .unwrap();

    // Simulate mid-switch crash during coordinated upgrade -> atomic rollback leaves consistent 1.4.0/1.0.0!
    let crash_err = apply_coordinated_plugin_upgrade(
        &stack.db,
        "space_default",
        &[pdf_v20.clone(), weekly_v2.clone()],
        true,
        true,
    )
    .expect_err("simulated crash must roll back transaction");
    assert_eq!(crash_err.code, "plugin.upgrade_interrupted");
    let post_crash: BTreeMap<String, String> = stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .unwrap()
        .into_iter()
        .map(|p| (p.plugin_id, p.version))
        .collect();
    assert_eq!(post_crash.get("pdf.export").map(String::as_str), Some("1.4.0"));
    assert_eq!(
        post_crash.get("pack.weekly_brief").map(String::as_str),
        Some("1.0.0")
    );

    // Finalize staged upgrade -> switches BOTH plugins atomically to 2.0.0!
    let finalized = stack.plugins.finalize_staged_plugin_upgrades().unwrap();
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].status, "switched");
    let post_switch: BTreeMap<String, String> = stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .unwrap()
        .into_iter()
        .map(|p| (p.plugin_id, p.version))
        .collect();
    assert_eq!(post_switch.get("pdf.export").map(String::as_str), Some("2.0.0"));
    assert_eq!(
        post_switch.get("pack.weekly_brief").map(String::as_str),
        Some("2.0.0")
    );

    // Explicit rollback restores previous `1.4.0` snapshot cleanly
    let rolled = stack.plugins.rollback_plugin_upgrade("pdf.export").unwrap();
    assert_eq!(rolled.version, "1.4.0");
}
