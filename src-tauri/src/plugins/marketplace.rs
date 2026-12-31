//! Official GitHub Static Marketplace Index, Offline Cache, Update Checker & Auto-Rollback Upgrade
//! (`Wave 2D — Slice 2D-4` · M6 Official Seal).
//!
//! Responsibilities:
//! 1. **Fetch & Cache Official GitHub Static `index.json`**:
//!    - Syncs from `ONE_MARKETPLACE_INDEX_URL` (defaulting to the official static GitHub index URL)
//!      with HTTP timeout & `ETag` caching.
//!    - Strictly filters out unreviewed entries (`reviewed != true`) and drops any entry failing
//!      SHA-256 / manifest validation (`A58`).
//!    - Persists last verified index in SQLite `one_marketplace_index_cache` so offline browsing,
//!      dependency preview, and update checking continue working with zero network dependency.
//!    - Falls back cleanly to a verified built-in seed catalog when offline with an empty cache.
//! 2. **Version Update Check, One-Click Dependency Install & Auto-Rollback Upgrade**:
//!    - Cross-references installed plugins in `one_plugins` / `one_space_plugins` against the cached
//!      official index to surface available upgrades (`has_update`, `latest_version`, `changelog`).
//!    - Reuses `plugins::dependencies` (`D26` / `D27`) for recursive dependency previews, atomic
//!      one-click installs, breaking-output inspection, and automatic rollback to the previous
//!      working manifest if upgrade verification fails.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::infra::sqlite::Database;
use crate::plugins::dependencies::{
    apply_coordinated_plugin_upgrade, compare_version_strs, compute_package_sha256,
    inspect_plugin_upgrade_in_tx, install_package_with_dependencies, resolve_install_plan_in_tx,
    rollback_plugin_upgrade, verify_package_entry, DependencyResolutionPlan, InstallWithDepsResult,
    PackageCatalogEntry, PluginUpgradeImpactReport, UpgradeExecutionResult,
};
use crate::plugins::manifest::{
    PluginCapability, PluginCapabilityKind, PluginContributes, PluginDependencySpec,
    PluginManifest, PluginSkillEntry,
};
use crate::plugins::store;
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;
use crate::workflows::model::WorkflowDefinition;

const STEP_P5_MARKETPLACE_CACHE: &str = "p5_marketplace_cache_v1";

pub const DEFAULT_OFFICIAL_INDEX_URL: &str =
    "https://raw.githubusercontent.com/one-platform/one-plugins-index/main/index.json";

pub fn resolve_marketplace_index_url(explicit: Option<&str>) -> String {
    if let Some(u) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return u.to_string();
    }
    if let Ok(env_u) = std::env::var("ONE_MARKETPLACE_INDEX_URL") {
        let trimmed = env_u.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    DEFAULT_OFFICIAL_INDEX_URL.to_string()
}

// ============================================================================
// SQLite Schema (`p5_marketplace_cache_v1`)
// ============================================================================

/// Apply idempotent P5 marketplace offline index cache table (`one_marketplace_index_cache`).
pub fn apply_p5_marketplace_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P5_MARKETPLACE_CACHE],
        |r| r.get(0),
    )?;
    if done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_marketplace_index_cache (
                source_url TEXT PRIMARY KEY NOT NULL,
                index_json TEXT NOT NULL,
                etag TEXT NOT NULL DEFAULT '',
                fetched_at REAL NOT NULL
            );
            "#,
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P5_MARKETPLACE_CACHE,
                now_epoch(),
                r#"{"v":1,"tables":["one_marketplace_index_cache"]}"#
            ],
        )?;
    }
    Ok(())
}

// ============================================================================
// Static Index Schema & Frontend-Facing Catalog Views
// ============================================================================

/// Static GitHub `index.json` document format (`D24` / Section 5.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceIndexDocument {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub entries: Vec<MarketplaceIndexEntry>,
}

fn default_schema_version() -> u32 {
    1
}

/// Single reviewed release record inside the official static `index.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceIndexEntry {
    pub plugin_id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `"plugin"` | `"skill"` | `"workflow"` | `"composite"`
    #[serde(default = "default_entry_kind")]
    pub kind: String,
    /// `"designVideo"` | `"engineering"` | `"knowledge"` | `"data"` | `"marketing"`
    #[serde(default = "default_scene")]
    pub scene: String,
    /// Brand glyph identifier for `AppBrandIcon` (e.g. `"figma"`, `"notion"`, `"skillSpark"`).
    #[serde(default = "default_glyph")]
    pub glyph: String,
    /// UI badge key: `"official"` | `"crossCli"` | `"readOnlySafe"` | `"mcpProtocol"` | `"detected"`
    #[serde(default = "default_tag_key")]
    pub tag_key: String,
    #[serde(default)]
    pub tag_green: bool,
    #[serde(default)]
    pub meta_summary: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub reviewed: bool,
    #[serde(default)]
    pub expected_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
    pub manifest: PluginManifest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bundled_workflows: Vec<WorkflowDefinition>,
}

fn default_entry_kind() -> String {
    "plugin".to_string()
}

fn default_scene() -> String {
    "engineering".to_string()
}

fn default_glyph() -> String {
    "penpot".to_string()
}

fn default_tag_key() -> String {
    "official".to_string()
}

impl MarketplaceIndexEntry {
    pub fn to_catalog_entry(&self, index_url: &str) -> PackageCatalogEntry {
        PackageCatalogEntry {
            plugin_id: self.plugin_id.clone(),
            version: self.version.clone(),
            source_kind: "official_market".to_string(),
            source_ref: format!("{index_url}#{}@{}", self.plugin_id, self.version),
            reviewed: self.reviewed,
            expected_sha256: self.expected_sha256.clone(),
            manifest: self.manifest.clone(),
            changelog: self.changelog.clone(),
            bundled_workflows: self.bundled_workflows.clone(),
        }
    }
}

/// UI-ready marketplace card model combining index metadata + local install/update status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceCatalogItemView {
    pub plugin_id: String,
    pub latest_version: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub scene: String,
    pub glyph: String,
    pub tag_key: String,
    pub tag_green: bool,
    pub meta_summary: String,
    pub publisher: String,
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
    pub dependency_ids: Vec<String>,
    pub capability_count: usize,
    pub skill_count: usize,
    pub workflow_count: usize,
    pub installed: bool,
    pub enabled_in_space: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    pub has_update: bool,
    pub has_rollback_snapshot: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketplaceCatalogView {
    pub source_url: String,
    /// `"synced"` | `"offline_cache"` | `"builtin_seed"`
    pub sync_status: String,
    pub fetched_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_notice: Option<String>,
    pub items: Vec<MarketplaceCatalogItemView>,
    pub available_update_count: usize,
}

// ============================================================================
// Built-in Verified Seed Index (Clean Offline Baseline)
// ============================================================================

fn build_seed_entry(
    plugin_id: &str,
    version: &str,
    name: &str,
    description: &str,
    kind: &str,
    scene: &str,
    glyph: &str,
    tag_key: &str,
    tag_green: bool,
    meta_summary: &str,
    categories: &[&str],
    caps: Vec<PluginCapability>,
    skills: Vec<PluginSkillEntry>,
    workflows: Vec<String>,
    deps: Vec<PluginDependencySpec>,
    changelog: Option<&str>,
) -> MarketplaceIndexEntry {
    let manifest = PluginManifest {
        manifest_version: 1,
        id: plugin_id.to_string(),
        version: version.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        categories: categories.iter().map(|s| (*s).to_string()).collect(),
        contributes: PluginContributes {
            skills,
            mcp_runtime: None,
            workflows,
        },
        capabilities: caps,
        dependencies: deps,
    };
    let sha = compute_package_sha256(&manifest, &[]);
    MarketplaceIndexEntry {
        plugin_id: plugin_id.to_string(),
        version: version.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        kind: kind.to_string(),
        scene: scene.to_string(),
        glyph: glyph.to_string(),
        tag_key: tag_key.to_string(),
        tag_green,
        meta_summary: meta_summary.to_string(),
        publisher: "One Official".to_string(),
        reviewed: true,
        expected_sha256: sha,
        changelog: changelog.map(str::to_string),
        manifest,
        bundled_workflows: Vec::new(),
    }
}

fn seed_cap(id: &str, name: &str, desc: &str, risk: &str, cats: &[&str]) -> PluginCapability {
    PluginCapability {
        id: id.to_string(),
        name: name.to_string(),
        kind: PluginCapabilityKind::McpTool,
        description: desc.to_string(),
        categories: cats.iter().map(|s| (*s).to_string()).collect(),
        risk_level: risk.to_string(),
        input_schema: json!({"type": "object", "properties": {}, "x-output-fields": ["result"]}),
        verify_tool: None,
    }
}

/// Curated verified official seed index so offline environments without prior sync still get
/// real dependency-resolved packages (`plugins`, `skills`, `composite` workflows).
pub fn builtin_seed_marketplace_index() -> MarketplaceIndexDocument {
    MarketplaceIndexDocument {
        schema_version: 1,
        published_at: "2026-12-31T00:00:00Z".to_string(),
        entries: vec![
            build_seed_entry(
                "one.figma",
                "1.2.0",
                "Figma 设计桥接",
                "读取选中画板、组件规范与切图资源，支持设计走查与多 CLI 共享。",
                "plugin",
                "designVideo",
                "figma",
                "detected",
                true,
                "官方审核 · MCP 只读优先 · 支持设计稿导出",
                &["design"],
                vec![
                    seed_cap("one.figma:inspect_frame", "inspect_frame", "读取画板节点与样式", "read_only", &["design"]),
                    seed_cap("one.figma:export_assets", "export_assets", "导出切图资产", "read_only", &["design"]),
                ],
                vec![],
                vec![],
                vec![],
                Some("v1.2.0 新增画板变量规范提取"),
            ),
            build_seed_entry(
                "one.notion",
                "1.4.0",
                "Notion 知识库",
                "检索项目页面、会议纪要与归档文档，供周报整理和任务上下文引用。",
                "plugin",
                "knowledge",
                "notion",
                "mcpProtocol",
                false,
                "官方审核 · 按空间隔离授权 · 需绑定账号",
                &["knowledge", "docs"],
                vec![
                    seed_cap("one.notion:search_pages", "search_pages", "检索知识库页面", "read_only", &["knowledge"]),
                    seed_cap("one.notion:append_summary", "append_summary", "追加确认后的周报摘要", "external_send", &["knowledge"]),
                ],
                vec![],
                vec![],
                vec![],
                Some("v1.4.0 优化分页查询与摘要块写入幂等性"),
            ),
            build_seed_entry(
                "one.postgres",
                "1.1.0",
                "PostgreSQL 只读分析",
                "面向指标核对与 SQL 报表分析的只读数据库连接器，默认阻断写表操作。",
                "plugin",
                "data",
                "postgres",
                "readOnlySafe",
                true,
                "官方审核 · 强制只读事务 · 适合数据分析",
                &["data", "sql"],
                vec![seed_cap("one.postgres:query_readonly", "query_readonly", "执行只读 SQL 统计", "read_only", &["data"])],
                vec![],
                vec![],
                vec![],
                Some("v1.1.0 增强只读白名单校验"),
            ),
            build_seed_entry(
                "one.feishu",
                "1.3.0",
                "飞书群消息与回推",
                "接收飞书事件并在人工确认后向原群或指定群回推处理摘要。",
                "plugin",
                "engineering",
                "premiere",
                "official",
                false,
                "官方审核 · 确认后回推 · 支持多连接隔离",
                &["messaging"],
                vec![
                    seed_cap("one.feishu:reply_message", "reply_message", "回复原触发消息", "external_send", &["messaging"]),
                    seed_cap("one.feishu:post_summary", "post_summary", "向指定群发送摘要", "external_send", &["messaging"]),
                ],
                vec![],
                vec![],
                vec![],
                Some("v1.3.0 支持多连接消息 ID 独立定位"),
            ),
            build_seed_entry(
                "one.skill.prd",
                "1.0.0",
                "PRD 需求文档写作规范",
                "把模糊需求拆解为背景、目标、核心流程、边界异常与验收标准的结构化 Skill。",
                "skill",
                "knowledge",
                "skillSpark",
                "crossCli",
                false,
                "官方 Skill · 跨 Claude / Codex 通用 · 零外部依赖",
                &["writing", "product"],
                vec![],
                vec![PluginSkillEntry {
                    id: "one.skill.prd:guide".to_string(),
                    name: "PRD 需求文档写作规范".to_string(),
                    description: "结构化输出产品需求与验收标准".to_string(),
                    categories: vec!["writing".to_string(), "product".to_string()],
                    instructions: "输出 PRD 时必须包含：1. 背景与目标 2. 核心用户路径 3. 边界条件与失败降级 4. 可量化验收清单。".to_string(),
                }],
                vec![],
                vec![],
                Some("v1.0.0 首发版本"),
            ),
            build_seed_entry(
                "one.skill.frontend_qa",
                "1.0.0",
                "前端交付与视觉走查清单",
                "在前端改动交付前自动核查响应式布局、空态/错态、无障碍与构建回归。",
                "skill",
                "engineering",
                "skillChecklist",
                "crossCli",
                false,
                "官方 Skill · 跨底座通用 · 适合前端开发",
                &["engineering", "qa"],
                vec![],
                vec![PluginSkillEntry {
                    id: "one.skill.frontend_qa:checklist".to_string(),
                    name: "前端交付与视觉走查清单".to_string(),
                    description: "交付前检查构建、类型与交互边界".to_string(),
                    categories: vec!["engineering".to_string(), "qa".to_string()],
                    instructions: "交付前逐项核对：TypeScript 零报错、空态与错误态提示、加载态防连点、窄屏不溢出。".to_string(),
                }],
                vec![],
                vec![],
                Some("v1.0.0 首发版本"),
            ),
            build_seed_entry(
                "one.suite.weekly_brief",
                "1.0.0",
                "每周项目周报套装",
                "组合工作流 + 写作 Skill：自动从 Notion 汇总进展，经你确认后回推至飞书群。",
                "composite",
                "knowledge",
                "notion",
                "official",
                true,
                "组合包 · 含 Skill + 工作流 · 自动解析 Notion & 飞书依赖",
                &["reporting", "workflow"],
                vec![],
                vec![PluginSkillEntry {
                    id: "one.suite.weekly_brief:format".to_string(),
                    name: "周报精炼格式".to_string(),
                    description: "三段式周报结构（进展/风险/下周计划）".to_string(),
                    categories: vec!["reporting".to_string()],
                    instructions: "周报按「本周核心进展」「阻塞与风险」「下周重点」三段提炼，每条不超过 40 字。".to_string(),
                }],
                vec!["wf_official_weekly_brief".to_string()],
                vec![
                    PluginDependencySpec {
                        plugin_id: "one.notion".to_string(),
                        version_req: Some("^1.0.0".to_string()),
                        optional: false,
                        uses: vec!["one.notion:search_pages".to_string()],
                    },
                    PluginDependencySpec {
                        plugin_id: "one.feishu".to_string(),
                        version_req: Some("^1.0.0".to_string()),
                        optional: false,
                        uses: vec!["one.feishu:post_summary".to_string()],
                    },
                ],
                Some("v1.0.0 首个官方组合工作流套装"),
            ),
        ],
    }
}

// ============================================================================
// Index Sync, Offline Cache & Catalog View Construction
// ============================================================================

/// Parse, review-filter, and integrity-verify a raw `index.json` payload (`A58`).
pub fn parse_and_verify_index_json(
    raw_json: &str,
    source_url: &str,
) -> AppResult<MarketplaceIndexDocument> {
    let mut doc: MarketplaceIndexDocument = serde_json::from_str(raw_json).map_err(|e| {
        AppError::with_detail(
            "marketplace.invalid_index_json",
            format!("Invalid marketplace index JSON: {e}"),
        )
    })?;
    if doc.schema_version != 1 {
        return Err(AppError::with_detail(
            "marketplace.unsupported_schema_version",
            format!("Unsupported marketplace index schema_version {}", doc.schema_version),
        ));
    }
    // Strictly keep ONLY officially reviewed entries whose manifest & SHA-256 verify cleanly (`A58`)
    doc.entries.retain(|entry| {
        if !entry.reviewed {
            return false;
        }
        verify_package_entry(&entry.to_catalog_entry(source_url)).is_ok()
    });
    Ok(doc)
}

/// Write a verified `MarketplaceIndexDocument` into SQLite offline cache.
pub fn save_cached_index_in_tx(
    tx: &Connection,
    source_url: &str,
    doc: &MarketplaceIndexDocument,
    etag: &str,
    now: f64,
) -> AppResult<()> {
    let raw = serde_json::to_string(doc)
        .map_err(|e| AppError::internal(format!("Serialize marketplace cache: {e}")))?;
    tx.execute(
        "INSERT INTO one_marketplace_index_cache (source_url, index_json, etag, fetched_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(source_url) DO UPDATE SET
            index_json = excluded.index_json,
            etag = excluded.etag,
            fetched_at = excluded.fetched_at",
        params![source_url, raw, etag, now],
    )?;
    Ok(())
}

/// Read the last verified cached index for `source_url` (returns `None` if never synced).
pub fn load_cached_index_in_tx(
    conn: &Connection,
    source_url: &str,
) -> AppResult<Option<(MarketplaceIndexDocument, String, f64)>> {
    let row: Option<(String, String, f64)> = conn
        .query_row(
            "SELECT index_json, etag, fetched_at
             FROM one_marketplace_index_cache
             WHERE source_url = ?1",
            params![source_url],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((raw, etag, fetched_at)) = row else {
        return Ok(None);
    };
    let doc = parse_and_verify_index_json(&raw, source_url)?;
    Ok(Some((doc, etag, fetched_at)))
}

/// Fetch official GitHub static `index.json`, verify reviewed + SHA-256 entries, persist offline cache,
/// and fall back gracefully to local cache / built-in seed when offline!
pub async fn sync_marketplace_index(
    db: &Database,
    space_id: &str,
    index_url_override: Option<&str>,
) -> AppResult<MarketplaceCatalogView> {
    let url = resolve_marketplace_index_url(index_url_override);
    let cached = db.read_snapshot(|conn| load_cached_index_in_tx(conn, &url))?;
    let prev_etag = cached
        .as_ref()
        .map(|(_, etag, _)| etag.clone())
        .unwrap_or_default();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("One-Desktop-Marketplace/1.0")
        .build()
        .map_err(|e| AppError::internal(format!("HTTP client init failed: {e}")))?;

    let mut req = client.get(&url);
    if !prev_etag.is_empty() {
        req = req.header("If-None-Match", prev_etag);
    }

    match req.send().await {
        Ok(resp) if resp.status() == reqwest::StatusCode::NOT_MODIFIED => {
            if let Some((doc, etag, _)) = cached {
                let now = now_epoch();
                let _ = db.write_tx(|tx| save_cached_index_in_tx(tx, &url, &doc, &etag, now));
                return build_catalog_view(db, space_id, &url, &doc, "synced", now, None);
            }
        }
        Ok(resp) if resp.status().is_success() => {
            let new_etag = resp
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            match resp.text().await {
                Ok(body) => match parse_and_verify_index_json(&body, &url) {
                    Ok(doc) => {
                        let now = now_epoch();
                        db.write_tx(|tx| save_cached_index_in_tx(tx, &url, &doc, &new_etag, now))?;
                        return build_catalog_view(db, space_id, &url, &doc, "synced", now, None);
                    }
                    Err(parse_err) => {
                        return fallback_catalog_view(
                            db,
                            space_id,
                            &url,
                            cached,
                            format!("索引校验失败，已回退本地缓存：{}", parse_err.detail),
                        );
                    }
                },
                Err(read_err) => {
                    return fallback_catalog_view(
                        db,
                        space_id,
                        &url,
                        cached,
                        format!("读取远程索引失败，已切换离线缓存：{read_err}"),
                    );
                }
            }
        }
        Ok(resp) => {
            let code = resp.status();
            return fallback_catalog_view(
                db,
                space_id,
                &url,
                cached,
                format!("官方索引暂时不可达 (HTTP {code})，已展示本地可用目录"),
            );
        }
        Err(net_err) => {
            return fallback_catalog_view(
                db,
                space_id,
                &url,
                cached,
                format!("当前离线或无法连接 GitHub 索引，已展示本地缓存目录 ({net_err})"),
            );
        }
    }

    fallback_catalog_view(
        db,
        space_id,
        &url,
        cached,
        "已加载本地缓存市场目录".to_string(),
    )
}

/// Offline-first catalog read (never blocks on network): uses verified SQLite cache if present,
/// otherwise serves the verified built-in official seed catalog.
pub fn list_marketplace_catalog(
    db: &Database,
    space_id: &str,
    index_url_override: Option<&str>,
) -> AppResult<MarketplaceCatalogView> {
    let url = resolve_marketplace_index_url(index_url_override);
    let cached = db.read_snapshot(|conn| load_cached_index_in_tx(conn, &url))?;
    match cached {
        Some((doc, _, fetched_at)) => {
            build_catalog_view(db, space_id, &url, &doc, "offline_cache", fetched_at, None)
        }
        None => {
            let seed = builtin_seed_marketplace_index();
            build_catalog_view(db, space_id, &url, &seed, "builtin_seed", 0.0, None)
        }
    }
}

/// Seed or import a verified static index JSON directly into cache (useful for local/enterprise mirrors & tests).
pub fn import_marketplace_index_json(
    db: &Database,
    space_id: &str,
    index_url: &str,
    raw_json: &str,
) -> AppResult<MarketplaceCatalogView> {
    let url = resolve_marketplace_index_url(Some(index_url));
    let doc = parse_and_verify_index_json(raw_json, &url)?;
    let now = now_epoch();
    db.write_tx(|tx| save_cached_index_in_tx(tx, &url, &doc, "", now))?;
    build_catalog_view(db, space_id, &url, &doc, "synced", now, None)
}

/// Load active effective index document + full verified `PackageCatalogEntry` pool for install/upgrade.
fn load_effective_catalog_pool(
    db: &Database,
    index_url_override: Option<&str>,
) -> AppResult<(String, MarketplaceIndexDocument, Vec<PackageCatalogEntry>)> {
    let url = resolve_marketplace_index_url(index_url_override);
    let doc = db
        .read_snapshot(|conn| load_cached_index_in_tx(conn, &url))?
        .map(|(d, _, _)| d)
        .unwrap_or_else(builtin_seed_marketplace_index);
    let pool: Vec<PackageCatalogEntry> = doc
        .entries
        .iter()
        .filter(|e| e.reviewed)
        .map(|e| e.to_catalog_entry(&url))
        .collect();
    Ok((url, doc, pool))
}

fn pick_entry<'a>(
    pool: &'a [PackageCatalogEntry],
    plugin_id: &str,
    version_opt: Option<&str>,
) -> AppResult<&'a PackageCatalogEntry> {
    let pid = plugin_id.trim();
    let mut matching: Vec<&PackageCatalogEntry> =
        pool.iter().filter(|e| e.plugin_id == pid).collect();
    if matching.is_empty() {
        return Err(AppError::with_detail(
            "marketplace.plugin_not_found",
            format!("Plugin `{pid}` was not found in the verified marketplace index"),
        ));
    }
    if let Some(ver) = version_opt.map(str::trim).filter(|s| !s.is_empty()) {
        return matching
            .into_iter()
            .find(|e| e.version == ver)
            .ok_or_else(|| {
                AppError::with_detail(
                    "marketplace.version_not_found",
                    format!("Version `{ver}` of `{pid}` not found in marketplace index"),
                )
            });
    }
    matching.sort_by(|a, b| compare_version_strs(&b.version, &a.version));
    Ok(matching[0])
}

/// Preview recursive dependencies before installing a marketplace entry (`D26`).
pub fn preview_marketplace_install(
    db: &Database,
    plugin_id: &str,
    version_opt: Option<&str>,
    index_url_override: Option<&str>,
) -> AppResult<DependencyResolutionPlan> {
    let (_, _, pool) = load_effective_catalog_pool(db, index_url_override)?;
    let root = pick_entry(&pool, plugin_id, version_opt)?;
    db.read_snapshot(|conn| resolve_install_plan_in_tx(conn, root, &pool, &[]))
}

/// One-click install a marketplace entry plus all missing compatible dependencies (`D26`).
pub fn install_from_marketplace(
    db: &Database,
    space_id: &str,
    plugin_id: &str,
    version_opt: Option<&str>,
    index_url_override: Option<&str>,
) -> AppResult<InstallWithDepsResult> {
    let (_, _, pool) = load_effective_catalog_pool(db, index_url_override)?;
    let root = pick_entry(&pool, plugin_id, version_opt)?;
    install_package_with_dependencies(db, space_id, root, &pool, &[], true, None)
}

/// Inspect upgrade impact for an installed plugin against the latest version in the marketplace index (`D27`).
pub fn inspect_marketplace_upgrade(
    db: &Database,
    plugin_id: &str,
    version_opt: Option<&str>,
    index_url_override: Option<&str>,
) -> AppResult<PluginUpgradeImpactReport> {
    let (_, _, pool) = load_effective_catalog_pool(db, index_url_override)?;
    let candidate = pick_entry(&pool, plugin_id, version_opt)?;
    db.read_snapshot(|conn| inspect_plugin_upgrade_in_tx(conn, candidate))
}

/// Upgrade an installed plugin from the marketplace index with automatic rollback on failure (`D27` / Slice 2D-4).
///
/// If `post_switch_validator` (or an internal health check) fails after the version switch,
/// One automatically rolls back to the saved previous manifest snapshot so the old working plugin
/// continues functioning immediately!
pub fn upgrade_from_marketplace_with_validator<F>(
    db: &Database,
    space_id: &str,
    plugin_id: &str,
    version_opt: Option<&str>,
    index_url_override: Option<&str>,
    allow_breaking_override: bool,
    post_switch_validator: F,
) -> AppResult<UpgradeExecutionResult>
where
    F: FnOnce(&PackageCatalogEntry) -> AppResult<()>,
{
    let (_, _, pool) = load_effective_catalog_pool(db, index_url_override)?;
    let candidate = pick_entry(&pool, plugin_id, version_opt)?;
    let res = apply_coordinated_plugin_upgrade(
        db,
        space_id,
        std::slice::from_ref(candidate),
        allow_breaking_override,
        false,
    )?;

    if res.status == "switched" {
        if let Err(verify_err) = post_switch_validator(candidate) {
            let restored = rollback_plugin_upgrade(db, &candidate.plugin_id)?;
            let mut rolled_map = BTreeMap::new();
            rolled_map.insert(restored.plugin_id.clone(), restored.version.clone());
            return Ok(UpgradeExecutionResult {
                status: "rolled_back".to_string(),
                switched_versions: rolled_map,
                active_run_ids: Vec::new(),
                breaking_field_impacts: Vec::new(),
                detail: format!(
                    "Upgrade to {}@{} failed post-switch verification ({}); automatically rolled back to v{}",
                    candidate.plugin_id, candidate.version, verify_err, restored.version
                ),
            });
        }
    }
    Ok(res)
}

pub fn upgrade_from_marketplace(
    db: &Database,
    space_id: &str,
    plugin_id: &str,
    version_opt: Option<&str>,
    index_url_override: Option<&str>,
    allow_breaking_override: bool,
) -> AppResult<UpgradeExecutionResult> {
    upgrade_from_marketplace_with_validator(
        db,
        space_id,
        plugin_id,
        version_opt,
        index_url_override,
        allow_breaking_override,
        |entry| {
            let _ = verify_package_entry(entry)?;
            Ok(())
        },
    )
}

fn fallback_catalog_view(
    db: &Database,
    space_id: &str,
    url: &str,
    cached: Option<(MarketplaceIndexDocument, String, f64)>,
    notice: String,
) -> AppResult<MarketplaceCatalogView> {
    match cached {
        Some((doc, _, fetched_at)) => {
            build_catalog_view(db, space_id, url, &doc, "offline_cache", fetched_at, Some(notice))
        }
        None => {
            let seed = builtin_seed_marketplace_index();
            build_catalog_view(db, space_id, url, &seed, "builtin_seed", 0.0, Some(notice))
        }
    }
}

fn build_catalog_view(
    db: &Database,
    space_id: &str,
    source_url: &str,
    doc: &MarketplaceIndexDocument,
    sync_status: &str,
    fetched_at: f64,
    offline_notice: Option<String>,
) -> AppResult<MarketplaceCatalogView> {
    let (installed_map, space_enabled_map, rollback_set) = db.read_snapshot(|conn| {
        let installed: HashMap<String, String> = store::list_plugins_in_tx(conn)?
            .into_iter()
            .map(|p| (p.plugin_id, p.version))
            .collect();
        let space_rows: HashMap<String, bool> = store::list_space_plugins_in_tx(conn, space_id)?
            .into_iter()
            .map(|s| (s.plugin_id, s.enabled))
            .collect();
        let mut stmt = conn.prepare(
            "SELECT plugin_id FROM one_plugin_install_meta
             WHERE previous_manifest_json IS NOT NULL AND TRIM(previous_manifest_json) != ''",
        )?;
        let rollbacks: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((installed, space_rows, rollbacks))
    })?;

    // Group index entries by `plugin_id`, selecting highest reviewed version for card display
    let mut latest_by_id: BTreeMap<String, &MarketplaceIndexEntry> = BTreeMap::new();
    for entry in &doc.entries {
        if !entry.reviewed {
            continue;
        }
        match latest_by_id.get(&entry.plugin_id) {
            None => {
                latest_by_id.insert(entry.plugin_id.clone(), entry);
            }
            Some(cur) => {
                if compare_version_strs(&entry.version, &cur.version) == std::cmp::Ordering::Greater {
                    latest_by_id.insert(entry.plugin_id.clone(), entry);
                }
            }
        }
    }

    let mut items = Vec::with_capacity(latest_by_id.len());
    let mut update_count = 0usize;
    for (_, entry) in latest_by_id {
        let inst_ver = installed_map.get(&entry.plugin_id).cloned();
        let installed = inst_ver.is_some();
        let has_update = inst_ver
            .as_deref()
            .is_some_and(|v| compare_version_strs(&entry.version, v) == std::cmp::Ordering::Greater);
        if has_update {
            update_count += 1;
        }
        let enabled_in_space = space_enabled_map
            .get(&entry.plugin_id)
            .copied()
            .unwrap_or(false);
        let has_rollback = rollback_set.iter().any(|p| p == &entry.plugin_id);

        items.push(MarketplaceCatalogItemView {
            plugin_id: entry.plugin_id.clone(),
            latest_version: entry.version.clone(),
            name: entry.name.clone(),
            description: entry.description.clone(),
            kind: entry.kind.clone(),
            scene: entry.scene.clone(),
            glyph: entry.glyph.clone(),
            tag_key: entry.tag_key.clone(),
            tag_green: entry.tag_green,
            meta_summary: entry.meta_summary.clone(),
            publisher: entry.publisher.clone(),
            categories: entry.manifest.categories.clone(),
            changelog: entry.changelog.clone(),
            dependency_ids: entry
                .manifest
                .dependencies
                .iter()
                .map(|d| d.plugin_id.clone())
                .collect(),
            capability_count: entry.manifest.capabilities.len(),
            skill_count: entry.manifest.contributes.skills.len(),
            workflow_count: entry.manifest.contributes.workflows.len(),
            installed,
            enabled_in_space,
            installed_version: inst_ver,
            has_update,
            has_rollback_snapshot: has_rollback,
        });
    }

    Ok(MarketplaceCatalogView {
        source_url: source_url.to_string(),
        sync_status: sync_status.to_string(),
        fetched_at,
        offline_notice,
        items,
        available_update_count: update_count,
    })
}
