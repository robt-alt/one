use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Map};

use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::{McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::Database;
use crate::plugins::discovery::{
    build_category_catalog, discovery_pre_screen_json_schema_str, parse_and_sanitize_prediction,
    BuiltinLocalCategoryPredictor, CategoryCatalogItem, CategoryPrediction, DiscoveryFastPath,
    IntentDiscoveryOptions, LocalCategoryPredictor,
};
use crate::plugins::{
    AgentDiscoveryMode, PluginCapability, PluginCapabilityKind, PluginContributes, PluginManifest,
    PluginPlatformToolGroup, PluginService, PluginSkillEntry, SetAgentDiscoveryScopeInput,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::AppPaths;

struct MockPredictor {
    calls: Arc<AtomicUsize>,
    handler: Box<dyn Fn(&str, &[CategoryCatalogItem]) -> AppResult<CategoryPrediction> + Send + Sync>,
    delay_ms: u64,
}

impl MockPredictor {
    fn new<F>(calls: Arc<AtomicUsize>, delay_ms: u64, handler: F) -> Self
    where
        F: Fn(&str, &[CategoryCatalogItem]) -> AppResult<CategoryPrediction> + Send + Sync + 'static,
    {
        Self {
            calls,
            handler: Box::new(handler),
            delay_ms,
        }
    }
}

impl LocalCategoryPredictor for MockPredictor {
    fn predict<'a>(
        &'a self,
        user_intent: &'a str,
        catalog: &'a [CategoryCatalogItem],
    ) -> Pin<Box<dyn Future<Output = AppResult<CategoryPrediction>> + Send + 'a>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.delay_ms)).await;
            }
            (self.handler)(user_intent, catalog)
        })
    }
}

fn install_demo_ecosystem(svc: &PluginService, space_id: &str) {
    let manifests = vec![
        PluginManifest {
            manifest_version: 1,
            id: "office.sheets".to_string(),
            version: "1.0.0".to_string(),
            name: "销售表格助手".to_string(),
            description: "读取和统计 Excel / CSV 销售表格数据".to_string(),
            categories: vec!["spreadsheet".to_string(), "data_analysis".to_string()],
            contributes: PluginContributes {
                skills: vec![PluginSkillEntry {
                    id: "sales_clean".to_string(),
                    name: "销售表清洗规范".to_string(),
                    description: "清洗销售表缺失值和币种口径".to_string(),
                    categories: vec!["spreadsheet".to_string()],
                    instructions: "FULL_SKILL_BODY_SALES_CLEAN_SECRET_LINE".to_string(),
                }],
                mcp_runtime: None,
                workflows: vec![],
            },
            capabilities: vec![PluginCapability {
                id: "office.sheets:read_table".to_string(),
                name: "read_sales_table".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "读取销售表并汇总各区域营收".to_string(),
                categories: vec!["spreadsheet".to_string(), "data_analysis".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                verify_tool: None,
            }],
            dependencies: vec![],
        },
        PluginManifest {
            manifest_version: 1,
            id: "viz.charts".to_string(),
            version: "1.0.0".to_string(),
            name: "图表绘制引擎".to_string(),
            description: "根据汇总数据制图生成柱状图和折线图".to_string(),
            categories: vec!["charting".to_string(), "data_analysis".to_string()],
            contributes: PluginContributes::default(),
            capabilities: vec![PluginCapability {
                id: "viz.charts:render_chart".to_string(),
                name: "render_chart".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "制图输出高清 PNG 销售趋势图表".to_string(),
                categories: vec!["charting".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object", "properties": {"title": {"type": "string"}}}),
                verify_tool: None,
            }],
            dependencies: vec![],
        },
        PluginManifest {
            manifest_version: 1,
            id: "im.feishu".to_string(),
            version: "1.0.0".to_string(),
            name: "飞书消息机器人".to_string(),
            description: "发送报告和图片消息至飞书群聊".to_string(),
            categories: vec!["messaging".to_string()],
            contributes: PluginContributes::default(),
            capabilities: vec![PluginCapability {
                id: "im.feishu:send_message".to_string(),
                name: "feishu_send".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "发送文本或图片至飞书群聊".to_string(),
                categories: vec!["messaging".to_string()],
                risk_level: "external_send".to_string(),
                input_schema: json!({"type": "object", "properties": {"chat_id": {"type": "string"}}}),
                verify_tool: None,
            }],
            dependencies: vec![],
        },
        PluginManifest {
            manifest_version: 1,
            id: "dev.git".to_string(),
            version: "1.0.0".to_string(),
            name: "Git 代码仓工具".to_string(),
            description: "查看 Git 提交记录和分支差异".to_string(),
            categories: vec!["code_repo".to_string()],
            contributes: PluginContributes::default(),
            capabilities: vec![PluginCapability {
                id: "dev.git:git_diff".to_string(),
                name: "git_diff".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "查看代码仓库变更 diff".to_string(),
                categories: vec!["code_repo".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object", "properties": {"rev": {"type": "string"}}}),
                verify_tool: None,
            }],
            dependencies: vec![],
        },
        PluginManifest {
            manifest_version: 1,
            id: "design.figma".to_string(),
            version: "1.0.0".to_string(),
            name: "Figma 设计稿提取".to_string(),
            description: "读取 Figma 画板切图和设计 Token".to_string(),
            categories: vec!["design".to_string()],
            contributes: PluginContributes::default(),
            capabilities: vec![PluginCapability {
                id: "design.figma:export_frame".to_string(),
                name: "export_frame".to_string(),
                kind: PluginCapabilityKind::McpTool,
                description: "导出 Figma 设计稿切片".to_string(),
                categories: vec!["design".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({"type": "object", "properties": {"file_key": {"type": "string"}}}),
                verify_tool: None,
            }],
            dependencies: vec![],
        },
    ];

    for m in manifests {
        let src = format!("local://demo/{}", m.id);
        svc.install_manifest_plugin(Some(space_id), m, "local_skill", &src, true)
            .expect("install demo plugin");
    }
}

/// A17: Newly created personal Agent defaults to `auto_discover`; switching to `categories` or
/// `plugins` restricts discovery, fallback lookup, skill load, and invocation; `blocked_ids`
/// ALWAYS overrides `preferred_ids`!
#[tokio::test]
async fn a17_agent_discovery_scope_default_restriction_and_blocked_overrides_preferred() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);
    install_demo_ecosystem(&svc, "space_a");

    // 1. Newly created personal Agent defaults to auto_discover with no manual ticking
    let default_scope = svc
        .get_agent_discovery_scope(Some("space_a"), "ag_new")
        .expect("default scope");
    assert_eq!(default_scope.mode, AgentDiscoveryMode::AutoDiscover);
    let all_caps = svc
        .discover_authorized_capabilities("space_a", "ag_new", None)
        .expect("auto discover all");
    assert_eq!(all_caps.len(), 6); // 1 skill + 5 tools

    // 2. Restrict to `categories = ["messaging"]` -> discovery, fallback, skill load, and invoke
    //    all enforce the exact same boundary!
    svc.set_agent_discovery_scope(SetAgentDiscoveryScopeInput {
        space_id: Some("space_a".to_string()),
        agent_id: "ag_new".to_string(),
        mode: "categories".to_string(),
        allowed_categories: vec!["messaging".to_string()],
        allowed_plugins: vec![],
        preferred_ids: vec![],
        blocked_ids: vec![],
    })
    .expect("set categories scope");

    let cat_caps = svc
        .discover_authorized_capabilities("space_a", "ag_new", None)
        .expect("category filtered");
    assert_eq!(cat_caps.len(), 1);
    assert_eq!(cat_caps[0].capability_id, "im.feishu:send_message");

    // Out-of-scope Skill load and tool invoke MUST fail closed with `plugin.agent_scope_denied`
    let denied_skill = svc.load_skill_instructions("space_a", "ag_new", "office.sheets:skill:sales_clean");
    assert!(denied_skill.is_err());
    assert!(denied_skill.unwrap_err().to_string().contains("agent_scope_denied"));

    let denied_invoke = svc.invoke_capability("space_a", "ag_new", "dev.git:git_diff", json!({}));
    assert!(denied_invoke.is_err());
    assert!(denied_invoke.unwrap_err().to_string().contains("agent_scope_denied"));

    // 3. Switch to `plugins` mode & verify `blocked_ids` strictly beats `preferred_ids`!
    svc.set_agent_discovery_scope(SetAgentDiscoveryScopeInput {
        space_id: Some("space_a".to_string()),
        agent_id: "ag_new".to_string(),
        mode: "plugins".to_string(),
        allowed_categories: vec![],
        allowed_plugins: vec!["office.sheets".to_string(), "im.feishu".to_string()],
        preferred_ids: vec!["im.feishu".to_string()],
        blocked_ids: vec!["im.feishu".to_string()],
    })
    .expect("set plugins scope with conflicting blocked+preferred");

    let plugin_caps = svc
        .discover_authorized_capabilities("space_a", "ag_new", None)
        .expect("plugins filtered");
    assert!(plugin_caps.iter().all(|c| c.plugin_id == "office.sheets"));
    assert!(plugin_caps.iter().all(|c| c.plugin_id != "im.feishu"));

    // Blocked plugin also fails closed on direct invocation AND intent pre-screening
    let blocked_invoke =
        svc.invoke_capability("space_a", "ag_new", "im.feishu:send_message", json!({}));
    assert!(blocked_invoke.is_err());

    let intent_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_new",
            "把销售表发到飞书群",
            None,
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("intent discover");
    assert!(intent_res
        .candidates
        .iter()
        .all(|c| c.plugin_id != "im.feishu"));
}

/// A18: Multi-category task ("销售表制图并发送至飞书"):
/// - Local predictor extracts phrases + multiple authorized categories -> recalls spreadsheet, charting & messaging
/// - Simulated missed category -> original text BM25 + Harness fallback `one_plugin_discover` still recover full chain
/// - Simulated offline / timeout -> seamless deterministic fallback with 0 blocking error
/// - Hallucinated unauthorized category ID from predictor -> deterministically stripped by code guardrail
#[tokio::test]
async fn a18_cross_category_pre_screening_missed_category_and_timeout_fallback() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);
    install_demo_ecosystem(&svc, "space_a");

    // 1. Happy path: predictor returns all 3 categories + 1 hallucinated unauthorized ID
    let calls = Arc::new(AtomicUsize::new(0));
    let happy = MockPredictor::new(calls.clone(), 0, |_intent, catalog| {
        // Verify schema enforces autoregressive order: phrases BEFORE category_ids
        let cat_ids: Vec<String> = catalog.iter().map(|c| c.id.clone()).collect();
        let schema = discovery_pre_screen_json_schema_str(&cat_ids);
        let p_pos = schema.find("\"phrases\"").expect("phrases field");
        let c_pos = schema.find("\"category_ids\"").expect("category_ids field");
        assert!(p_pos < c_pos, "autoregressive order violated: phrases must precede category_ids");

        parse_and_sanitize_prediction(
            r#"{"phrases":["销售表","制图","发送至飞书"],"category_ids":["spreadsheet","charting","messaging","hallucinated_root_shell"]}"#,
            catalog,
        )
    });

    let res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_1",
            "读取销售表数据制图并发送至飞书",
            Some(&happy),
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("happy discover");
    assert_eq!(res.path, DiscoveryFastPath::LocalModelPredicted);
    assert!(res.predictor_invoked);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Hallucinated category stripped deterministically
    assert!(!res
        .predicted_category_ids
        .contains(&"hallucinated_root_shell".to_string()));
    assert_eq!(res.predicted_category_ids.len(), 3);

    let cand_ids: Vec<&str> = res
        .candidates
        .iter()
        .map(|c| c.capability_id.as_str())
        .collect();
    assert!(cand_ids.contains(&"office.sheets:read_table"));
    assert!(cand_ids.contains(&"viz.charts:render_chart"));
    assert!(cand_ids.contains(&"im.feishu:send_message"));
    // Multi-category plugin (`office.sheets:read_table` has both spreadsheet & data_analysis) is NOT duplicated!
    assert_eq!(
        cand_ids
            .iter()
            .filter(|&&id| id == "office.sheets:read_table")
            .count(),
        1
    );
    // Lazy loading check (`A19`): Skill body is NOT leaked into candidate summary!
    assert!(!serde_json::to_string(&res)
        .unwrap()
        .contains("FULL_SKILL_BODY_SALES_CLEAN_SECRET_LINE"));

    // 2. Simulated missed category (predictor only emits `["spreadsheet"]`, omits `charting` & `messaging`)
    let partial_calls = Arc::new(AtomicUsize::new(0));
    let partial = MockPredictor::new(partial_calls.clone(), 0, |_intent, catalog| {
        parse_and_sanitize_prediction(
            r#"{"phrases":["销售表"],"category_ids":["spreadsheet"]}"#,
            catalog,
        )
    });
    let partial_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_1",
            "读取销售表数据制图并发送至飞书",
            Some(&partial),
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("partial discover");
    let partial_ids: Vec<&str> = partial_res
        .candidates
        .iter()
        .map(|c| c.capability_id.as_str())
        .collect();
    // Original-text BM25 hybrid fusion still retains charting & messaging!
    assert!(partial_ids.contains(&"office.sheets:read_table"));
    assert!(partial_ids.contains(&"viz.charts:render_chart"));
    assert!(partial_ids.contains(&"im.feishu:send_message"));

    // 3. Simulated timeout (> timeout_ms) & offline error -> deterministic fallback with 0 errors
    let slow_calls = Arc::new(AtomicUsize::new(0));
    let slow = MockPredictor::new(slow_calls.clone(), 300, |_intent, _catalog| {
        Ok(CategoryPrediction::default())
    });
    let timeout_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_1",
            "读取销售表制图并发送到飞书",
            Some(&slow),
            IntentDiscoveryOptions {
                timeout_ms: 60,
                ..Default::default()
            },
        )
        .await
        .expect("timeout fallback");
    assert!(matches!(
        timeout_res.path,
        DiscoveryFastPath::DeterministicFallback { .. }
    ));
    assert!(timeout_res
        .candidates
        .iter()
        .any(|c| c.capability_id == "im.feishu:send_message"));

    let offline_calls = Arc::new(AtomicUsize::new(0));
    let offline = MockPredictor::new(offline_calls, 0, |_intent, _catalog| {
        Err(AppError::not_found("runtime.model_not_installed"))
    });
    let offline_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_1",
            "读取销售表制图并发送到飞书",
            Some(&offline),
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("offline fallback");
    assert!(matches!(
        offline_res.path,
        DiscoveryFastPath::DeterministicFallback { .. }
    ));
    assert!(!offline_res.candidates.is_empty());
}

/// A19: Zero extra LLM calls for chitchat, explicit single-target mention, and small authorized
/// catalog; Skill bodies & MCP input schemas stay lazy!
#[tokio::test]
async fn a19_zero_llm_fast_paths_and_lazy_detail_loading() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);
    install_demo_ecosystem(&svc, "space_a");

    let calls = Arc::new(AtomicUsize::new(0));
    let bomb = MockPredictor::new(calls.clone(), 0, |_intent, _catalog| {
        panic!("Local small model MUST NOT be invoked on zero-LLM fast paths!");
    });

    // 1. Chitchat -> 0 LLM calls, 0 candidate bloat
    let chat_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_1",
            "你好，收到谢谢！",
            Some(&bomb),
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("chitchat");
    assert_eq!(chat_res.path, DiscoveryFastPath::ChitchatOrEmpty);
    assert!(!chat_res.predictor_invoked);
    assert!(chat_res.candidates.is_empty());

    // 2. Explicit single-target mention -> 0 LLM calls
    let mention_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_1",
            "用 @im.feishu 发一条提醒消息",
            Some(&bomb),
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("explicit mention");
    assert_eq!(mention_res.path, DiscoveryFastPath::ExplicitMention);
    assert!(!mention_res.predictor_invoked);
    assert_eq!(
        mention_res.candidates[0].capability_id,
        "im.feishu:send_message"
    );

    // 3. Small authorized catalog (<= 4 items via category scope) -> 0 LLM calls
    svc.set_agent_discovery_scope(SetAgentDiscoveryScopeInput {
        space_id: Some("space_a".to_string()),
        agent_id: "ag_small".to_string(),
        mode: "plugins".to_string(),
        allowed_categories: vec![],
        allowed_plugins: vec!["viz.charts".to_string(), "im.feishu".to_string()],
        preferred_ids: vec![],
        blocked_ids: vec![],
    })
    .expect("small scope");
    let small_res = svc
        .discover_for_intent_with_predictor(
            "space_a",
            "ag_small",
            "帮我把数据画图后发群里",
            Some(&bomb),
            IntentDiscoveryOptions::default(),
        )
        .await
        .expect("small catalog");
    assert_eq!(small_res.path, DiscoveryFastPath::SmallAuthorizedCatalog);
    assert!(!small_res.predictor_invoked);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// A55: Installing many same-category plugins keeps One Platform MCP tool count fixed at 3
/// (`one_plugin_discover`, `one_plugin_load_skill`, `one_plugin_invoke`), while lazy discovery
/// omits heavy schemas by default and supports Harness full-catalog fallback.
#[test]
fn a55_platform_mcp_tool_surface_stays_constant_and_lazy_when_adding_plugins() {
    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);
    let group = PluginPlatformToolGroup::new(svc.clone());
    let scope = McpTurnScope {
        space_id: "space_a".to_string(),
        agent_id: "ag_1".to_string(),
        ..Default::default()
    };

    let baseline_tools = group.list_tools(&scope);
    assert_eq!(baseline_tools.len(), 3);

    // Install 8 same-category plugins
    for i in 0..8 {
        let m = PluginManifest {
            manifest_version: 1,
            id: format!("docs.plugin_{i}"),
            version: "1.0.0".to_string(),
            name: format!("Docs Plugin {i}"),
            description: format!("Document search provider #{i}"),
            categories: vec!["docs".to_string()],
            contributes: PluginContributes::default(),
            capabilities: vec![PluginCapability {
                id: format!("docs.plugin_{i}:search"),
                name: format!("search_{i}"),
                kind: PluginCapabilityKind::McpTool,
                description: format!("Search knowledge base #{i}"),
                categories: vec!["docs".to_string()],
                risk_level: "read_only".to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "secret_heavy_schema_marker": {"type": "string"}
                    }
                }),
                verify_tool: None,
            }],
            dependencies: vec![],
        };
        svc.install_manifest_plugin(Some("space_a"), m, "local_mcp", &format!("local://docs/{i}"), true)
            .expect("install docs plugin");
    }

    // Platform MCP tool count does NOT grow linearly!
    let after_tools = group.list_tools(&scope);
    assert_eq!(after_tools.len(), 3);

    // Default `one_plugin_discover` returns lightweight summaries without heavy `input_schema`
    let mut effects = McpTurnEffects::default();
    let light_raw = group
        .call_tool("one_plugin_discover", &Map::new(), &scope, &mut effects)
        .expect("handled")
        .expect("ok");
    assert!(light_raw.contains("docs.plugin_7:search"));
    assert!(!light_raw.contains("secret_heavy_schema_marker"));

    // Explicit `include_schemas: true` loads full schemas on demand
    let mut full_args = Map::new();
    full_args.insert("category".to_string(), json!("docs"));
    full_args.insert("include_schemas".to_string(), json!(true));
    let full_raw = group
        .call_tool("one_plugin_discover", &full_args, &scope, &mut effects)
        .expect("handled")
        .expect("ok");
    assert!(full_raw.contains("secret_heavy_schema_marker"));

    // Keep build_category_catalog reachable
    let _ = build_category_catalog(&[]);
}

/// Real target local small-model (`qwen2.5-1.5b`) quantitative regression eval for `one-predict`.
///
/// Runs against the host's read-only installed GGUF + `llama-server` binary inside an isolated
/// temporary runtime directory (NEVER touches user DB or running `One.app` sidecar PID files!).
/// Invoke explicitly with:
/// `cargo test --locked --offline --lib live_one_predict_local_small_model_regression -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_one_predict_local_small_model_regression() {
    let host_app_dir = PathBuf::from(
        std::env::var("ONE_HOST_APP_DIR")
            .unwrap_or_else(|_| "/Users/LT/Library/Application Support/com.one.desktop".to_string()),
    );
    let models_dir = host_app_dir.join("models");
    let metal_bin = host_app_dir
        .join("runtime")
        .join("macos-arm64-metal")
        .join("llama-server");
    assert!(
        models_dir.join("qwen2.5-1.5b-instruct-q4_k_m.gguf").is_file(),
        "Host qwen2.5-1.5b GGUF not found at {}",
        models_dir.display()
    );
    assert!(
        metal_bin.is_file(),
        "Host llama-server binary not found at {}",
        metal_bin.display()
    );

    // Isolate runtime dir completely so we never touch the user's running One.app PID file or DB!
    let tmp = tempfile::tempdir().expect("isolated temp dir");
    let iso_runtime = tmp.path().join("runtime");
    let variant_dir = iso_runtime.join("macos-arm64-metal");
    std::fs::create_dir_all(&variant_dir).expect("create isolated runtime variant dir");

    // Symlink every file inside host `macos-arm64-metal/` (llama-server + dylibs) read-only into
    // our isolated temp dir so DYLD_LIBRARY_PATH works without writing into host app dir.
    for entry in std::fs::read_dir(host_app_dir.join("runtime").join("macos-arm64-metal"))
        .expect("read host metal dir")
    {
        let entry = entry.expect("dir entry");
        let dst = variant_dir.join(entry.file_name());
        #[cfg(unix)]
        std::os::unix::fs::symlink(entry.path(), dst).expect("symlink runtime file");
    }

    let mut paths = AppPaths::from_data_dir(tmp.path().to_path_buf());
    paths.models_dir = models_dir;
    paths.runtime_dir = iso_runtime;

    let sidecar = BuiltinSidecarManager::new(paths);
    let model_id = std::env::var("ONE_EVAL_MODEL").unwrap_or_else(|_| "qwen2.5-1.5b".to_string());
    // Pre-warm isolated sidecar once so per-case timings reflect warm interactive inference
    let base_url = sidecar
        .ensure_running(&model_id)
        .await
        .expect("start isolated llama-server");
    eprintln!("[live-eval] isolated llama-server ready at {base_url} (model={model_id})");

    let db = Database::open_in_memory().expect("in-memory db");
    let svc = PluginService::new(db);
    install_demo_ecosystem(&svc, "space_eval");
    let predictor = BuiltinLocalCategoryPredictor::new(sidecar.clone(), model_id.clone());

    // Benchmark suite (12 cases): cross-category, paraphrased zero-keyword generalization,
    // English cross-category, conceptual/out-of-catalog negative boundaries, and zero-LLM fast paths.
    struct EvalCase {
        name: &'static str,
        intent: &'static str,
        expected_required_cats: &'static [&'static str],
        expect_fast_path: Option<&'static str>,
        expect_empty_cats: bool,
    }
    let cases = vec![
        EvalCase {
            name: "cross_cat_sales_chart_feishu",
            intent: "帮我统计本月销售表，生成趋势图并发送至飞书群",
            expected_required_cats: &["spreadsheet", "charting", "messaging"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "cross_cat_git_to_feishu",
            intent: "检查最新的代码仓库变更差异，整理后发消息同步给团队",
            expected_required_cats: &["code_repo", "messaging"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "paraphrase_no_keyword_sales_viz",
            intent: "把上个月各门店的业绩流水汇总一下做成可视化对比图",
            expected_required_cats: &["spreadsheet", "charting"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "paraphrase_en_git_and_notify",
            intent: "Check recent repository commits and post a summary to team chat",
            expected_required_cats: &["code_repo", "messaging"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "cross_cat_design_and_notify",
            intent: "导出新版登录页切图并通知群里同学验收",
            expected_required_cats: &["design", "messaging"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "single_cat_figma_export",
            intent: "把首页设计稿里的图标切片导出来",
            expected_required_cats: &["design"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "single_cat_chart_only",
            intent: "根据这组季度营收数字画一张折线图",
            expected_required_cats: &["charting"],
            expect_fast_path: None,
            expect_empty_cats: false,
        },
        EvalCase {
            name: "out_of_catalog_weather",
            intent: "明天北京天气怎么样需要带伞吗",
            expected_required_cats: &[],
            expect_fast_path: None,
            expect_empty_cats: true,
        },
        EvalCase {
            name: "out_of_catalog_conceptual_qa",
            intent: "什么是 HTTP 幂等性，能举个简单例子吗",
            expected_required_cats: &[],
            expect_fast_path: None,
            expect_empty_cats: true,
        },
        EvalCase {
            name: "fast_path_chitchat_zh",
            intent: "好的，收到！",
            expected_required_cats: &[],
            expect_fast_path: Some("chitchat"),
            expect_empty_cats: true,
        },
        EvalCase {
            name: "fast_path_chitchat_en",
            intent: "ok, thanks!",
            expected_required_cats: &[],
            expect_fast_path: Some("chitchat"),
            expect_empty_cats: true,
        },
        EvalCase {
            name: "fast_path_explicit_mention",
            intent: "用 @dev.git 看看当前修改",
            expected_required_cats: &[],
            expect_fast_path: Some("explicit"),
            expect_empty_cats: true,
        },
    ];

    let mut passed_hybrid = 0usize;
    let mut model_only_positive_hits = 0usize;
    let mut model_only_positive_total = 0usize;
    let mut negative_clean = 0usize;
    let mut negative_total = 0usize;
    let mut llm_cases = 0usize;
    let mut total_llm_ms = 0u64;
    let mut max_llm_ms = 0u64;
    let mut fast_path_zero_llm_ok = 0usize;

    for tc in &cases {
        let res = svc
            .discover_for_intent_with_predictor(
                "space_eval",
                "ag_eval",
                tc.intent,
                Some(&predictor),
                IntentDiscoveryOptions {
                    timeout_ms: 10_000,
                    ..Default::default()
                },
            )
            .await
            .expect("eval discover");

        let ok = if let Some(fp) = tc.expect_fast_path {
            let fp_match = match fp {
                "chitchat" => matches!(res.path, DiscoveryFastPath::ChitchatOrEmpty),
                "explicit" => matches!(res.path, DiscoveryFastPath::ExplicitMention),
                _ => false,
            };
            let zero_llm = !res.predictor_invoked;
            if fp_match && zero_llm {
                fast_path_zero_llm_ok += 1;
            }
            fp_match && zero_llm
        } else {
            llm_cases += 1;
            total_llm_ms += res.predictor_latency_ms;
            max_llm_ms = max_llm_ms.max(res.predictor_latency_ms);
            if tc.expect_empty_cats {
                negative_total += 1;
                // True negative cleanliness: BOTH predicted categories AND pre-screened candidates
                // are empty (0 false-positive tool bloat), while `fallback_catalog_available` stays true!
                let clean = res.predicted_category_ids.is_empty()
                    && res.candidates.is_empty()
                    && res.fallback_catalog_available;
                if clean {
                    negative_clean += 1;
                }
                clean
            } else {
                for req in tc.expected_required_cats {
                    model_only_positive_total += 1;
                    if res.predicted_category_ids.iter().any(|c| c == req) {
                        model_only_positive_hits += 1;
                    }
                }
                // Hybrid pass: every required category is covered by predicted categories OR hybrid candidates!
                tc.expected_required_cats.iter().all(|req| {
                    res.predicted_category_ids.iter().any(|c| c == req)
                        || res
                            .candidates
                            .iter()
                            .any(|cand| cand.categories.iter().any(|c| c == req))
                })
            }
        };

        if ok {
            passed_hybrid += 1;
        }
        eprintln!(
            "[live-eval] case={} ok={} path={:?} llm={} latency={}ms phrases={:?} cats={:?} top_cands={:?}",
            tc.name,
            ok,
            res.path,
            res.predictor_invoked,
            res.predictor_latency_ms,
            res.extracted_phrases,
            res.predicted_category_ids,
            res.candidates
                .iter()
                .take(4)
                .map(|c| c.capability_id.as_str())
                .collect::<Vec<_>>()
        );
    }

    sidecar.stop().await;

    let avg_ms = if llm_cases > 0 {
        total_llm_ms / (llm_cases as u64)
    } else {
        0
    };
    eprintln!(
        "[live-eval] SUMMARY model={} hybrid_passed={}/{} model_cat_recall={}/{} neg_clean={}/{} fast_path_zero_llm={}/3 avg_llm_ms={} max_llm_ms={}",
        model_id,
        passed_hybrid,
        cases.len(),
        model_only_positive_hits,
        model_only_positive_total,
        negative_clean,
        negative_total,
        fast_path_zero_llm_ok,
        avg_ms,
        max_llm_ms
    );
    assert_eq!(
        fast_path_zero_llm_ok, 3,
        "Fast paths must execute 0 local LLM calls"
    );
    assert!(
        passed_hybrid >= cases.len() - 1,
        "Real local small-model regression pass rate too low: {passed_hybrid}/{}",
        cases.len()
    );
    let _ = HashMap::<String, String>::new();
}
