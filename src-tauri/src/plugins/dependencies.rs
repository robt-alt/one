//! D26 Recursive Plugin Dependency Resolution & D27 Version Conflict / Safe Upgrade Engine
//! (`Wave 2D — Slice 2D-3`: `A12`, `A16`, `A58`, `A60`–`A66`).
//!
//! Responsibilities:
//! 1. **SemVer & Constraint Matching (zero external crates)**: parses `major.minor.patch` and
//!    ranges (`*`, `1.x`, `1.4`, `^1.2.0`, `~1.2.0`, `>=1.0.0,<2.0.0`, `=1.4.0`).
//! 2. **Package Verification & Market Review Gate (`A58`)**: rejects unreviewed official market
//!    entries and SHA-256 digest mismatches BEFORE touching SQLite.
//! 3. **D26 Recursive Dependency Resolver (`A12`, `A16`, `A60`–`A63`)**:
//!    - Expands transitive `dependencies`, aggregates version constraints & required capabilities (`uses`),
//!      records exact dependency trace paths, detects cycles with full path reporting, reuses
//!      compatible installed versions (shared deps installed ONCE), and supports atomic idempotent
//!      one-click install with retry deduplication and zero external execution side effects.
//!    - Safe uninstall preserves user-installed plugins (`explicitly_installed = true`) and shared
//!      dependencies still referenced by any remaining plugin, workflow, or active run.
//! 4. **D27 Conflict Solver, Impact Analysis, In-Flight Run Protection & Atomic Upgrade (`A64`–`A66`)**:
//!    - Surfaces compatible incoming versions or coordinated multi-plugin upgrade options on version
//!      conflicts while leaving existing working workflows untouched if no compatible set exists.
//!    - Inspects capability additions/removals, new high-risk permissions, and removed output fields
//!      (e.g. `documentRef`) against downstream workflow steps.
//!    - Defers version switch into `staged_upgrade_json` while active in-flight runs use the plugin;
//!      commits coordinated multi-plugin upgrades atomically in one transaction with full rollback on
//!      validation failure or crash interruption.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::infra::sqlite::Database;
use crate::plugins::manifest::{validate_manifest, PluginCapability, PluginManifest};
use crate::plugins::store::{self, PluginRecord};
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;
use crate::workflows::model::{WorkflowDefinition, WorkflowStep};

const STEP_P5_PLUGIN_DEPS: &str = "p5_plugin_dependencies_v1";

// ============================================================================
// SQLite Schema (`p5_plugin_dependencies_v1`)
// ============================================================================

/// Apply idempotent P5 plugin dependency reference & upgrade metadata tables.
pub fn apply_p5_plugin_dependencies_schema(conn: &Connection) -> AppResult<()> {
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
        params![STEP_P5_PLUGIN_DEPS],
        |r| r.get(0),
    )?;
    if done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_plugin_dependency_refs (
                parent_plugin_id TEXT NOT NULL REFERENCES one_plugins(plugin_id) ON DELETE CASCADE,
                dep_plugin_id TEXT NOT NULL,
                version_req TEXT NOT NULL DEFAULT '*',
                required_caps_json TEXT NOT NULL DEFAULT '[]',
                updated_at REAL NOT NULL,
                PRIMARY KEY(parent_plugin_id, dep_plugin_id)
            );
            CREATE INDEX IF NOT EXISTS idx_one_plugin_dep_refs_dep
                ON one_plugin_dependency_refs(dep_plugin_id);

            CREATE TABLE IF NOT EXISTS one_plugin_install_meta (
                plugin_id TEXT PRIMARY KEY NOT NULL REFERENCES one_plugins(plugin_id) ON DELETE CASCADE,
                explicitly_installed INTEGER NOT NULL DEFAULT 1 CHECK(explicitly_installed IN (0, 1)),
                package_sha256 TEXT NOT NULL DEFAULT '',
                previous_version TEXT,
                previous_source_kind TEXT,
                previous_source_ref TEXT,
                previous_manifest_json TEXT,
                staged_upgrade_json TEXT,
                updated_at REAL NOT NULL
            );
            "#,
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P5_PLUGIN_DEPS,
                now_epoch(),
                r#"{"v":1,"tables":["one_plugin_dependency_refs","one_plugin_install_meta"]}"#
            ],
        )?;
    }
    Ok(())
}

// ============================================================================
// Pure-Rust SemVer & Constraint Matcher
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub fn parse(raw: &str) -> AppResult<Self> {
        let cleaned = raw
            .trim()
            .trim_start_matches('v')
            .trim_start_matches('V')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .trim();
        let parts: Vec<&str> = cleaned.split('.').collect();
        if parts.is_empty() || parts.len() > 3 {
            return Err(AppError::validation(format!(
                "Invalid semantic version `{raw}`"
            )));
        }
        let major = parts[0]
            .parse::<u64>()
            .map_err(|_| AppError::validation(format!("Invalid major version in `{raw}`")))?;
        let minor = if parts.len() >= 2 {
            parts[1]
                .parse::<u64>()
                .map_err(|_| AppError::validation(format!("Invalid minor version in `{raw}`")))?
        } else {
            0
        };
        let patch = if parts.len() == 3 {
            parts[2]
                .parse::<u64>()
                .map_err(|_| AppError::validation(format!("Invalid patch version in `{raw}`")))?
        } else {
            0
        };
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum VersionClause {
    Any,
    Exact(SemVer),
    WildcardMajor(u64),
    WildcardMinor(u64, u64),
    Caret(SemVer),
    Tilde(SemVer),
    Ge(SemVer),
    Gt(SemVer),
    Le(SemVer),
    Lt(SemVer),
}

impl VersionClause {
    fn matches(&self, v: SemVer) -> bool {
        match *self {
            Self::Any => true,
            Self::Exact(t) => v == t,
            Self::WildcardMajor(maj) => v.major == maj,
            Self::WildcardMinor(maj, min) => v.major == maj && v.minor == min,
            Self::Caret(base) => {
                if v < base {
                    return false;
                }
                if base.major > 0 {
                    v.major == base.major
                } else if base.minor > 0 {
                    v.major == 0 && v.minor == base.minor
                } else {
                    v == base
                }
            }
            Self::Tilde(base) => v >= base && v.major == base.major && v.minor == base.minor,
            Self::Ge(t) => v >= t,
            Self::Gt(t) => v > t,
            Self::Le(t) => v <= t,
            Self::Lt(t) => v < t,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq {
    raw: String,
    clauses: Vec<VersionClause>,
}

impl VersionReq {
    pub fn parse(raw: &str) -> AppResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "*" || trimmed.eq_ignore_ascii_case("latest") {
            return Ok(Self {
                raw: "*".to_string(),
                clauses: vec![VersionClause::Any],
            });
        }
        let mut clauses = Vec::new();
        for part in trimmed.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            clauses.push(parse_single_clause(p)?);
        }
        if clauses.is_empty() {
            clauses.push(VersionClause::Any);
        }
        Ok(Self {
            raw: trimmed.to_string(),
            clauses,
        })
    }

    pub fn matches(&self, v: SemVer) -> bool {
        self.clauses.iter().all(|c| c.matches(v))
    }

    pub fn matches_str(&self, ver_str: &str) -> bool {
        SemVer::parse(ver_str)
            .map(|v| self.matches(v))
            .unwrap_or(false)
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

fn parse_single_clause(raw: &str) -> AppResult<VersionClause> {
    let s = raw.trim();
    if s == "*" || s.eq_ignore_ascii_case("x") {
        return Ok(VersionClause::Any);
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return Ok(VersionClause::Ge(SemVer::parse(rest)?));
    }
    if let Some(rest) = s.strip_prefix("<=") {
        return Ok(VersionClause::Le(SemVer::parse(rest)?));
    }
    if let Some(rest) = s.strip_prefix('>') {
        return Ok(VersionClause::Gt(SemVer::parse(rest)?));
    }
    if let Some(rest) = s.strip_prefix('<') {
        return Ok(VersionClause::Lt(SemVer::parse(rest)?));
    }
    if let Some(rest) = s.strip_prefix('^') {
        return Ok(VersionClause::Caret(SemVer::parse(rest)?));
    }
    if let Some(rest) = s.strip_prefix('~') {
        return Ok(VersionClause::Tilde(SemVer::parse(rest)?));
    }
    if let Some(rest) = s.strip_prefix('=') {
        return Ok(VersionClause::Exact(SemVer::parse(rest)?));
    }
    // Wildcard forms: `1.x`, `1.*`, `1.4.x`, `1.4.*`
    let parts: Vec<&str> = s.trim_start_matches('v').split('.').collect();
    if parts.len() == 2 && (parts[1].eq_ignore_ascii_case("x") || parts[1] == "*") {
        let maj = parts[0]
            .parse::<u64>()
            .map_err(|_| AppError::validation(format!("Invalid wildcard version `{raw}`")))?;
        return Ok(VersionClause::WildcardMajor(maj));
    }
    if parts.len() == 3 && (parts[2].eq_ignore_ascii_case("x") || parts[2] == "*") {
        let maj = parts[0]
            .parse::<u64>()
            .map_err(|_| AppError::validation(format!("Invalid wildcard version `{raw}`")))?;
        let min = parts[1]
            .parse::<u64>()
            .map_err(|_| AppError::validation(format!("Invalid wildcard version `{raw}`")))?;
        return Ok(VersionClause::WildcardMinor(maj, min));
    }
    if parts.len() == 2 {
        // Short shorthand like `"1.4"` matches `1.4.x` (common in D27 specs!)
        let maj = parts[0]
            .parse::<u64>()
            .map_err(|_| AppError::validation(format!("Invalid version `{raw}`")))?;
        let min = parts[1]
            .parse::<u64>()
            .map_err(|_| AppError::validation(format!("Invalid version `{raw}`")))?;
        return Ok(VersionClause::WildcardMinor(maj, min));
    }
    Ok(VersionClause::Exact(SemVer::parse(s)?))
}

// ============================================================================
// Package Catalog, Integrity Verification & Public DTOs
// ============================================================================

/// Verified installable package entry (from official market index or local file import; `A58`, `A60`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageCatalogEntry {
    pub plugin_id: String,
    pub version: String,
    /// `"official_market"` | `"local_file"` | `"builtin"`
    pub source_kind: String,
    pub source_ref: String,
    /// Official market packages MUST have `reviewed == true` before indexing/installing (`A58`).
    #[serde(default)]
    pub reviewed: bool,
    /// Expected SHA-256 hex digest over canonical package content (`A58`).
    #[serde(default)]
    pub expected_sha256: String,
    pub manifest: PluginManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
    /// Optional bundled workflow definitions distributed inside this package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bundled_workflows: Vec<WorkflowDefinition>,
}

/// Deterministic SHA-256 digest over a package's manifest + bundled workflows (`A58`).
pub fn compute_package_sha256(
    manifest: &PluginManifest,
    bundled_workflows: &[WorkflowDefinition],
) -> String {
    let payload = json!({
        "manifest": manifest,
        "bundledWorkflows": bundled_workflows,
    });
    let canonical = canonical_json_string(&payload);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hex::encode(hasher.finalize())
}

/// Verify package integrity & market review gate BEFORE touching SQLite (`A58`).
pub fn verify_package_entry(entry: &PackageCatalogEntry) -> AppResult<String> {
    if entry.source_kind == "official_market" && !entry.reviewed {
        return Err(AppError::with_detail(
            "plugin.market_unreviewed",
            format!(
                "Community package `{}@{}` has not passed official review and cannot be installed from official market",
                entry.plugin_id, entry.version
            ),
        ));
    }
    validate_manifest(&entry.manifest)?;
    if entry.manifest.id.trim() != entry.plugin_id.trim() {
        return Err(AppError::with_detail(
            "plugin.manifest_id_mismatch",
            format!(
                "Package index plugin_id `{}` does not match manifest id `{}`",
                entry.plugin_id, entry.manifest.id
            ),
        ));
    }
    if entry.manifest.version.trim() != entry.version.trim() {
        return Err(AppError::with_detail(
            "plugin.manifest_version_mismatch",
            format!(
                "Package index version `{}` does not match manifest version `{}`",
                entry.version, entry.manifest.version
            ),
        ));
    }
    let _ = SemVer::parse(&entry.version)?;

    let actual_sha = compute_package_sha256(&entry.manifest, &entry.bundled_workflows);
    let expected = entry.expected_sha256.trim();
    if !expected.is_empty() && !actual_sha.eq_ignore_ascii_case(expected) {
        return Err(AppError::with_detail(
            "plugin.digest_mismatch",
            format!(
                "Package `{}@{}` SHA-256 digest mismatch (expected {}, got {}); installation aborted",
                entry.plugin_id, entry.version, expected, actual_sha
            ),
        ));
    }
    Ok(actual_sha)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedDependencyNode {
    pub plugin_id: String,
    pub version: String,
    pub source_kind: String,
    pub source_ref: String,
    pub action: String, // "reuse_installed" | "install_new" | "install_root"
    pub required_by: Vec<String>,
    pub trace_paths: Vec<Vec<String>>,
    pub version_reqs: Vec<String>,
    pub required_capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingDependencyDetail {
    pub plugin_id: String,
    pub version_reqs: Vec<String>,
    pub required_capabilities: Vec<String>,
    pub required_by: Vec<String>,
    pub trace_paths: Vec<Vec<String>>,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingDependentConstraint {
    pub parent_plugin_id: String,
    pub parent_version: String,
    pub version_req: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictResolutionOption {
    /// `"use_compatible_incoming_version"` | `"coordinated_upgrade"`
    pub strategy: String,
    pub summary: String,
    /// Map of `plugin_id -> target_version` to install/upgrade together.
    pub target_versions: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionConflictDetail {
    pub dep_plugin_id: String,
    pub installed_version: String,
    pub existing_dependents: Vec<ExistingDependentConstraint>,
    pub incoming_version_reqs: Vec<String>,
    pub incoming_required_by: Vec<String>,
    pub missing_capabilities: Vec<String>,
    pub compatible_options: Vec<ConflictResolutionOption>,
    pub reason: String,
}

/// Full D26 installation preview plan (`A12`, `A16`, `A61`, `A62`, `A65`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyResolutionPlan {
    pub root_plugin_id: String,
    pub root_version: String,
    pub root_source_kind: String,
    pub bundled_skills: Vec<String>,
    pub bundled_workflows: Vec<String>,
    pub reused_installed: Vec<ResolvedDependencyNode>,
    pub to_install: Vec<ResolvedDependencyNode>,
    pub missing: Vec<MissingDependencyDetail>,
    pub cycles: Vec<Vec<String>>,
    pub conflicts: Vec<VersionConflictDetail>,
    pub can_install: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallWithDepsResult {
    pub root_plugin_id: String,
    pub root_version: String,
    pub root_source_kind: String,
    pub installed_plugins: Vec<String>,
    pub reused_plugins: Vec<String>,
    pub dependency_refs_written: usize,
    pub external_executions_triggered: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallPluginResult {
    pub plugin_id: String,
    pub uninstalled: bool,
    pub blocked_by_dependents: Vec<String>,
    pub blocked_by_workflows: Vec<String>,
    pub active_run_ids: Vec<String>,
    pub preserved_shared_dependencies: Vec<String>,
    pub cleanable_orphan_dependencies: Vec<String>,
    pub removed_orphan_dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakingFieldImpact {
    pub space_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub producer_step_id: String,
    pub consumer_step_id: String,
    pub removed_field: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AffectedWorkflowNode {
    pub space_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub step_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpgradeImpactReport {
    pub plugin_id: String,
    pub current_version: String,
    pub candidate_version: String,
    pub changelog: Option<String>,
    pub added_capabilities: Vec<String>,
    pub removed_capabilities: Vec<String>,
    pub new_high_risk_permissions: Vec<String>,
    pub removed_output_fields: Vec<String>,
    pub affected_workflows: Vec<AffectedWorkflowNode>,
    pub breaking_field_impacts: Vec<BreakingFieldImpact>,
    pub active_run_ids: Vec<String>,
    pub dependent_plugins_incompatible: Vec<ExistingDependentConstraint>,
    pub can_switch_immediately: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeExecutionResult {
    /// `"switched"` | `"staged_pending_active_runs"` | `"blocked_breaking_impact"` | `"rolled_back"`
    pub status: String,
    pub switched_versions: BTreeMap<String, String>,
    pub active_run_ids: Vec<String>,
    pub breaking_field_impacts: Vec<BreakingFieldImpact>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StagedUpgradeBundle {
    space_id: String,
    candidates: Vec<PackageCatalogEntry>,
    allow_breaking_override: bool,
    staged_at: f64,
}

// ============================================================================
// D26 Recursive Dependency Resolution Engine
// ============================================================================

#[derive(Default)]
struct DepConstraintAgg {
    required_by: Vec<String>,
    trace_paths: Vec<Vec<String>>,
    version_reqs: Vec<String>,
    required_caps: BTreeSet<String>,
}

/// Filter an official market index to reviewed-only entries (`A58`: unreviewed count == 0!).
pub fn filter_reviewed_market_catalog(entries: &[PackageCatalogEntry]) -> Vec<PackageCatalogEntry> {
    entries
        .iter()
        .filter(|e| e.source_kind != "official_market" || e.reviewed)
        .cloned()
        .collect()
}

/// Resolve the full recursive dependency graph for `root`, checking local reuse, missing deps,
/// cycles, and D27 shared-dependency version conflicts (`A12`, `A16`, `A61`, `A62`, `A65`).
pub fn resolve_install_plan_in_tx(
    conn: &Connection,
    root: &PackageCatalogEntry,
    catalog: &[PackageCatalogEntry],
    extra_local_packages: &[PackageCatalogEntry],
) -> AppResult<DependencyResolutionPlan> {
    // 1. Validate root package first (rejects unreviewed official market or tampered SHA-256!)
    let _ = verify_package_entry(root)?;

    let installed_list = store::list_plugins_in_tx(conn)?;
    let installed_map: HashMap<String, PluginRecord> = installed_list
        .into_iter()
        .map(|p| (p.plugin_id.clone(), p))
        .collect();

    // Build verified candidate pool by plugin_id (sorted descending by SemVer)
    let mut pool: HashMap<String, Vec<PackageCatalogEntry>> = HashMap::new();
    for entry in extra_local_packages
        .iter()
        .chain(catalog.iter())
    {
        if entry.source_kind == "official_market" && !entry.reviewed {
            continue;
        }
        if verify_package_entry(entry).is_ok() {
            pool.entry(entry.plugin_id.clone())
                .or_default()
                .push(entry.clone());
        }
    }
    for versions in pool.values_mut() {
        versions.sort_by(|a, b| {
            let va = SemVer::parse(&a.version).ok();
            let vb = SemVer::parse(&b.version).ok();
            vb.cmp(&va)
        });
    }

    let mut dep_aggs: BTreeMap<String, DepConstraintAgg> = BTreeMap::new();
    let mut cycles: Vec<Vec<String>> = Vec::new();
    let mut selected_new: BTreeMap<String, PackageCatalogEntry> = BTreeMap::new();
    let mut visited_expanded: HashSet<String> = HashSet::new();
    let mut topo_order: Vec<String> = Vec::new();
    let mut active_stack: Vec<String> = vec![root.plugin_id.clone()];

    #[allow(clippy::too_many_arguments)]
    fn dfs_expand(
        parent_manifest: &PluginManifest,
        active_stack: &mut Vec<String>,
        installed_map: &HashMap<String, PluginRecord>,
        pool: &HashMap<String, Vec<PackageCatalogEntry>>,
        dep_aggs: &mut BTreeMap<String, DepConstraintAgg>,
        cycles: &mut Vec<Vec<String>>,
        selected_new: &mut BTreeMap<String, PackageCatalogEntry>,
        visited_expanded: &mut HashSet<String>,
        topo_order: &mut Vec<String>,
    ) {
        let parent_id = parent_manifest.id.clone();
        for dep in &parent_manifest.dependencies {
            let dep_id = dep.plugin_id.trim().to_string();
            if dep_id.is_empty() {
                continue;
            }
            let req_str = dep
                .version_req
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("*")
                .to_string();

            // Cycle detection (`A62`): emit exact cycle path!
            if let Some(pos) = active_stack.iter().position(|id| id == &dep_id) {
                let mut cycle_path = active_stack[pos..].to_vec();
                cycle_path.push(dep_id.clone());
                if !cycles.contains(&cycle_path) {
                    cycles.push(cycle_path);
                }
                continue;
            }

            let mut path = active_stack.clone();
            path.push(dep_id.clone());

            let agg = dep_aggs.entry(dep_id.clone()).or_default();
            if !agg.required_by.contains(&parent_id) {
                agg.required_by.push(parent_id.clone());
            }
            if !agg.trace_paths.contains(&path) {
                agg.trace_paths.push(path);
            }
            if !agg.version_reqs.contains(&req_str) {
                agg.version_reqs.push(req_str.clone());
            }
            for cap in &dep.uses {
                let clean = cap.trim();
                if !clean.is_empty() {
                    agg.required_caps.insert(clean.to_string());
                }
            }

            // Pick a candidate for recursive expansion if not yet expanded
            if visited_expanded.contains(&dep_id) {
                continue;
            }
            // If installed and satisfies current constraints, expand its manifest (for cycle checking)
            if let Some(inst) = installed_map.get(&dep_id) {
                let ok_ver = VersionReq::parse(&req_str)
                    .map(|vr| vr.matches_str(&inst.version))
                    .unwrap_or(false);
                if ok_ver {
                    visited_expanded.insert(dep_id.clone());
                    active_stack.push(dep_id.clone());
                    dfs_expand(
                        &inst.manifest,
                        active_stack,
                        installed_map,
                        pool,
                        dep_aggs,
                        cycles,
                        selected_new,
                        visited_expanded,
                        topo_order,
                    );
                    active_stack.pop();
                    continue;
                }
            }

            // Otherwise select best verified candidate from pool matching all constraints seen so far
            if let Some(cands) = pool.get(&dep_id) {
                let parsed_reqs: Vec<VersionReq> = agg
                    .version_reqs
                    .iter()
                    .filter_map(|r| VersionReq::parse(r).ok())
                    .collect();
                if let Some(best) = cands.iter().find(|c| {
                    SemVer::parse(&c.version).is_ok_and(|sv| parsed_reqs.iter().all(|r| r.matches(sv)))
                }) {
                    let chosen = best.clone();
                    visited_expanded.insert(dep_id.clone());
                    selected_new.insert(dep_id.clone(), chosen.clone());
                    active_stack.push(dep_id.clone());
                    dfs_expand(
                        &chosen.manifest,
                        active_stack,
                        installed_map,
                        pool,
                        dep_aggs,
                        cycles,
                        selected_new,
                        visited_expanded,
                        topo_order,
                    );
                    active_stack.pop();
                    topo_order.push(dep_id);
                }
            }
        }
    }

    dfs_expand(
        &root.manifest,
        &mut active_stack,
        &installed_map,
        &pool,
        &mut dep_aggs,
        &mut cycles,
        &mut selected_new,
        &mut visited_expanded,
        &mut topo_order,
    );

    // Final reconciliation pass across EVERY aggregated dependency (catches diamond constraints
    // that tighten after initial DFS expansion, missing deps, and D27 shared-dep conflicts!)
    let mut reused_installed = Vec::new();
    let mut to_install_map: HashMap<String, ResolvedDependencyNode> = HashMap::new();
    let mut missing = Vec::new();
    let mut conflicts = Vec::new();

    for (dep_id, agg) in &dep_aggs {
        let parsed_reqs: Vec<VersionReq> = agg
            .version_reqs
            .iter()
            .filter_map(|r| VersionReq::parse(r).ok())
            .collect();

        if let Some(inst) = installed_map.get(dep_id) {
            let ver_ok = SemVer::parse(&inst.version)
                .is_ok_and(|sv| parsed_reqs.iter().all(|r| r.matches(sv)));
            let missing_caps = find_missing_capabilities(&inst.manifest, &agg.required_caps);

            if ver_ok && missing_caps.is_empty() {
                reused_installed.push(ResolvedDependencyNode {
                    plugin_id: dep_id.clone(),
                    version: inst.version.clone(),
                    source_kind: inst.source_kind.clone(),
                    source_ref: inst.source_ref.clone(),
                    action: "reuse_installed".to_string(),
                    required_by: agg.required_by.clone(),
                    trace_paths: agg.trace_paths.clone(),
                    version_reqs: agg.version_reqs.clone(),
                    required_capabilities: agg.required_caps.iter().cloned().collect(),
                });
            } else {
                // D27 / A65: Conflict with currently installed shared dependency!
                let existing_deps = list_dependents_of_in_tx(conn, dep_id, &installed_map)?;
                let options = solve_version_conflict_options(
                    root,
                    dep_id,
                    &inst.version,
                    &parsed_reqs,
                    &agg.required_caps,
                    &existing_deps,
                    &pool,
                );
                let reason = if !ver_ok {
                    format!(
                        "Dependency `{dep_id}` is installed at {} (required by {}), which conflicts with incoming requirement(s) {:?}",
                        inst.version,
                        if existing_deps.is_empty() {
                            "current installation".to_string()
                        } else {
                            existing_deps
                                .iter()
                                .map(|d| format!("{} ({})", d.parent_plugin_id, d.version_req))
                                .collect::<Vec<_>>()
                                .join(", ")
                        },
                        agg.version_reqs
                    )
                } else {
                    format!(
                        "Installed `{dep_id}@{}` is missing required capabilities: {:?}",
                        inst.version, missing_caps
                    )
                };
                conflicts.push(VersionConflictDetail {
                    dep_plugin_id: dep_id.clone(),
                    installed_version: inst.version.clone(),
                    existing_dependents: existing_deps,
                    incoming_version_reqs: agg.version_reqs.clone(),
                    incoming_required_by: agg.required_by.clone(),
                    missing_capabilities: missing_caps,
                    compatible_options: options,
                    reason,
                });
            }
            continue;
        }

        // Not installed locally -> pick highest verified candidate matching ALL aggregated constraints & caps
        let best_cand = pool.get(dep_id).and_then(|cands| {
            cands.iter().find(|c| {
                let ver_ok = SemVer::parse(&c.version)
                    .is_ok_and(|sv| parsed_reqs.iter().all(|r| r.matches(sv)));
                ver_ok && find_missing_capabilities(&c.manifest, &agg.required_caps).is_empty()
            })
        });
        if let Some(chosen) = best_cand {
            to_install_map.insert(
                dep_id.clone(),
                ResolvedDependencyNode {
                    plugin_id: dep_id.clone(),
                    version: chosen.version.clone(),
                    source_kind: chosen.source_kind.clone(),
                    source_ref: chosen.source_ref.clone(),
                    action: "install_new".to_string(),
                    required_by: agg.required_by.clone(),
                    trace_paths: agg.trace_paths.clone(),
                    version_reqs: agg.version_reqs.clone(),
                    required_capabilities: agg.required_caps.iter().cloned().collect(),
                },
            );
        } else {
            missing.push(MissingDependencyDetail {
                plugin_id: dep_id.clone(),
                version_reqs: agg.version_reqs.clone(),
                required_capabilities: agg.required_caps.iter().cloned().collect(),
                required_by: agg.required_by.clone(),
                trace_paths: agg.trace_paths.clone(),
                hint: format!(
                    "Dependency `{dep_id}` ({}) was not found in the reviewed catalog; import its local package and re-resolve",
                    agg.version_reqs.join(", ")
                ),
            });
        }
    }

    // Order `to_install` in topological leaf-first order + root last
    let mut to_install = Vec::new();
    let mut added_ids = HashSet::new();
    for dep_id in topo_order {
        if let Some(node) = to_install_map.remove(&dep_id) {
            added_ids.insert(dep_id);
            to_install.push(node);
        }
    }
    for (dep_id, node) in to_install_map {
        if added_ids.insert(dep_id) {
            to_install.push(node);
        }
    }
    // Include root node itself
    to_install.push(ResolvedDependencyNode {
        plugin_id: root.plugin_id.clone(),
        version: root.version.clone(),
        source_kind: root.source_kind.clone(),
        source_ref: root.source_ref.clone(),
        action: "install_root".to_string(),
        required_by: Vec::new(),
        trace_paths: vec![vec![root.plugin_id.clone()]],
        version_reqs: vec![root.version.clone()],
        required_capabilities: Vec::new(),
    });

    let can_install = missing.is_empty() && cycles.is_empty() && conflicts.is_empty();
    Ok(DependencyResolutionPlan {
        root_plugin_id: root.plugin_id.clone(),
        root_version: root.version.clone(),
        root_source_kind: root.source_kind.clone(),
        bundled_skills: root
            .manifest
            .contributes
            .skills
            .iter()
            .map(|s| s.id.clone())
            .collect(),
        bundled_workflows: root.manifest.contributes.workflows.clone(),
        reused_installed,
        to_install,
        missing,
        cycles,
        conflicts,
        can_install,
    })
}

fn find_missing_capabilities(manifest: &PluginManifest, required: &BTreeSet<String>) -> Vec<String> {
    if required.is_empty() {
        return Vec::new();
    }
    let available: HashSet<String> = manifest
        .capabilities
        .iter()
        .flat_map(|c| [c.id.clone(), c.name.clone()])
        .chain(
            manifest
                .contributes
                .skills
                .iter()
                .flat_map(|s| [s.id.clone(), s.name.clone()]),
        )
        .collect();
    required
        .iter()
        .filter(|req| !available.contains(req.as_str()))
        .cloned()
        .collect()
}

fn list_dependents_of_in_tx(
    conn: &Connection,
    dep_plugin_id: &str,
    installed_map: &HashMap<String, PluginRecord>,
) -> AppResult<Vec<ExistingDependentConstraint>> {
    let mut stmt = conn.prepare(
        "SELECT parent_plugin_id, version_req
         FROM one_plugin_dependency_refs
         WHERE dep_plugin_id = ?1
         ORDER BY parent_plugin_id ASC",
    )?;
    let rows = stmt
        .query_map(params![dep_plugin_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut out = Vec::new();
    for (parent_id, vreq) in rows {
        let pver = installed_map
            .get(&parent_id)
            .map(|p| p.version.clone())
            .unwrap_or_else(|| "0.0.0".to_string());
        out.push(ExistingDependentConstraint {
            parent_plugin_id: parent_id,
            parent_version: pver,
            version_req: vreq,
        });
    }
    Ok(out)
}

fn solve_version_conflict_options(
    root: &PackageCatalogEntry,
    dep_id: &str,
    installed_dep_ver: &str,
    incoming_reqs: &[VersionReq],
    incoming_caps: &BTreeSet<String>,
    existing_dependents: &[ExistingDependentConstraint],
    pool: &HashMap<String, Vec<PackageCatalogEntry>>,
) -> Vec<ConflictResolutionOption> {
    let mut options = Vec::new();

    // Option 1: Does the catalog offer a compatible older/alternative version of `root` that works with `installed_dep_ver`?
    if let Some(root_versions) = pool.get(&root.plugin_id) {
        for alt in root_versions {
            if alt.version == root.version {
                continue;
            }
            let alt_dep = alt
                .manifest
                .dependencies
                .iter()
                .find(|d| d.plugin_id == dep_id);
            let compatible = match alt_dep {
                None => true,
                Some(spec) => {
                    let req = spec.version_req.as_deref().unwrap_or("*");
                    VersionReq::parse(req)
                        .map(|vr| vr.matches_str(installed_dep_ver))
                        .unwrap_or(false)
                }
            };
            if compatible {
                let mut tv = BTreeMap::new();
                tv.insert(root.plugin_id.clone(), alt.version.clone());
                tv.insert(dep_id.to_string(), installed_dep_ver.to_string());
                options.push(ConflictResolutionOption {
                    strategy: "use_compatible_incoming_version".to_string(),
                    summary: format!(
                        "Install compatible `{}@{}` to reuse installed `{dep_id}@{installed_dep_ver}`",
                        root.plugin_id, alt.version
                    ),
                    target_versions: tv,
                });
                break;
            }
        }
    }

    // Option 2: Can we upgrade `dep_id` to a version matching `incoming_reqs` AND simultaneously
    // upgrade every conflicting existing dependent (`weekly_brief` -> `2.x`)?
    if let Some(dep_cands) = pool.get(dep_id) {
        for cand_dep in dep_cands {
            let ver_ok = SemVer::parse(&cand_dep.version)
                .is_ok_and(|sv| incoming_reqs.iter().all(|r| r.matches(sv)));
            if !ver_ok || !find_missing_capabilities(&cand_dep.manifest, incoming_caps).is_empty() {
                continue;
            }
            let mut upgrades = BTreeMap::new();
            upgrades.insert(dep_id.to_string(), cand_dep.version.clone());
            upgrades.insert(root.plugin_id.clone(), root.version.clone());
            let mut all_existing_ok = true;
            for ex in existing_dependents {
                let already_ok = VersionReq::parse(&ex.version_req)
                    .map(|vr| vr.matches_str(&cand_dep.version))
                    .unwrap_or(false);
                if already_ok {
                    continue;
                }
                // Look for a newer catalog version of `ex.parent_plugin_id` that supports `cand_dep.version`
                let upgraded_parent = pool.get(&ex.parent_plugin_id).and_then(|pvers| {
                    pvers.iter().find(|pv| {
                        pv.manifest
                            .dependencies
                            .iter()
                            .find(|d| d.plugin_id == dep_id)
                            .is_none_or(|spec| {
                                VersionReq::parse(spec.version_req.as_deref().unwrap_or("*"))
                                    .map(|vr| vr.matches_str(&cand_dep.version))
                                    .unwrap_or(false)
                            })
                    })
                });
                if let Some(up) = upgraded_parent {
                    upgrades.insert(ex.parent_plugin_id.clone(), up.version.clone());
                } else {
                    all_existing_ok = false;
                    break;
                }
            }
            if all_existing_ok {
                options.push(ConflictResolutionOption {
                    strategy: "coordinated_upgrade".to_string(),
                    summary: format!(
                        "Coordinated upgrade to `{dep_id}@{}` alongside compatible dependents",
                        cand_dep.version
                    ),
                    target_versions: upgrades,
                });
                break;
            }
        }
    }

    options
}

// ============================================================================
// Atomic Idempotent Installation & Shared-Reference Safe Uninstall (`A16`, `A60`–`A63`)
// ============================================================================

/// Install `root` and all missing transitive dependencies in ONE atomic SQLite transaction (`A61`–`A63`).
/// - Strictly verifies SHA-256 digests and market review status BEFORE mutating DB (`A58`).
/// - Triggers **0** external executions / MCP runs.
/// - Safe to retry after download interruption: produces exact 1 install row + 1 ref row per edge (`A63`).
#[allow(clippy::too_many_arguments)]
pub fn install_package_with_dependencies(
    db: &Database,
    space_id: &str,
    root: &PackageCatalogEntry,
    catalog: &[PackageCatalogEntry],
    extra_local_packages: &[PackageCatalogEntry],
    enable_in_space: bool,
    simulate_interrupt_after: Option<usize>,
) -> AppResult<InstallWithDepsResult> {
    let plan = db.read_snapshot(|conn| {
        resolve_install_plan_in_tx(conn, root, catalog, extra_local_packages)
    })?;

    if !plan.can_install {
        let mut reasons = Vec::new();
        if !plan.cycles.is_empty() {
            reasons.push(format!("cyclic dependencies: {:?}", plan.cycles));
        }
        if !plan.missing.is_empty() {
            reasons.push(format!(
                "missing dependencies: {:?}",
                plan.missing
                    .iter()
                    .map(|m| m.plugin_id.as_str())
                    .collect::<Vec<_>>()
            ));
        }
        if !plan.conflicts.is_empty() {
            reasons.push(format!(
                "version conflicts: {:?}",
                plan.conflicts
                    .iter()
                    .map(|c| c.reason.as_str())
                    .collect::<Vec<_>>()
            ));
        }
        return Err(AppError::with_detail(
            "plugin.dependency_resolution_blocked",
            reasons.join("; "),
        ));
    }

    // Lookup table of verified entries to install (all verified BEFORE opening write_tx!)
    let mut entry_lookup: HashMap<(String, String), PackageCatalogEntry> = HashMap::new();
    entry_lookup.insert((root.plugin_id.clone(), root.version.clone()), root.clone());
    for e in extra_local_packages.iter().chain(catalog.iter()) {
        if e.source_kind == "official_market" && !e.reviewed {
            continue;
        }
        entry_lookup.insert((e.plugin_id.clone(), e.version.clone()), e.clone());
    }

    let mut verified_queue: Vec<(PackageCatalogEntry, String, bool)> = Vec::new();
    for (idx, node) in plan.to_install.iter().enumerate() {
        if let Some(fail_at) = simulate_interrupt_after {
            if idx >= fail_at {
                return Err(AppError::with_detail(
                    "plugin.download_interrupted",
                    format!(
                        "Package download interrupted before `{}`@{} (retry will resume cleanly)",
                        node.plugin_id, node.version
                    ),
                ));
            }
        }
        let entry = entry_lookup
            .get(&(node.plugin_id.clone(), node.version.clone()))
            .ok_or_else(|| {
                AppError::internal(format!(
                    "Resolved entry `{}@{}` missing from lookup pool",
                    node.plugin_id, node.version
                ))
            })?;
        let sha = verify_package_entry(entry)?;
        let is_root = node.action == "install_root";
        verified_queue.push((entry.clone(), sha, is_root));
    }

    let now = now_epoch();
    let (installed_plugins, dep_refs_written) = db.write_tx(|tx| {
        let mut installed_ids = Vec::new();
        let mut refs_written = 0usize;

        for (entry, sha, is_root) in &verified_queue {
            let existing = store::get_plugin_in_tx(tx, &entry.plugin_id)?;
            if let Some(ref ex) = existing {
                if ex.version == entry.version && ex.source_kind == entry.source_kind {
                    // Already installed identically -> idempotent skip of plugin upsert
                } else {
                    upsert_plugin_allowing_version_update_in_tx(
                        tx,
                        &entry.manifest,
                        &entry.source_kind,
                        &entry.source_ref,
                        now,
                    )?;
                }
            } else {
                store::upsert_plugin_idempotent_in_tx(
                    tx,
                    &entry.manifest,
                    &entry.source_kind,
                    &entry.source_ref,
                    now,
                )?;
            }

            // Record/preserve `explicitly_installed` flag (`A63`: never downgrade user's own install!)
            let prev_explicit: Option<i64> = tx
                .query_row(
                    "SELECT explicitly_installed FROM one_plugin_install_meta WHERE plugin_id = ?1",
                    params![entry.plugin_id],
                    |r| r.get(0),
                )
                .optional()?;
            let effective_explicit = if *is_root || prev_explicit == Some(1) {
                1
            } else {
                0
            };
            tx.execute(
                "INSERT INTO one_plugin_install_meta (
                    plugin_id, explicitly_installed, package_sha256, updated_at
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(plugin_id) DO UPDATE SET
                    explicitly_installed = CASE
                        WHEN one_plugin_install_meta.explicitly_installed = 1 THEN 1
                        ELSE excluded.explicitly_installed
                    END,
                    package_sha256 = excluded.package_sha256,
                    updated_at = excluded.updated_at",
                params![entry.plugin_id, effective_explicit, sha, now],
            )?;

            // Write exact idempotent dependency reference rows for this package
            refs_written += replace_dependency_refs_in_tx(tx, &entry.manifest, now)?;

            if enable_in_space {
                store::set_space_plugin_in_tx(
                    tx,
                    space_id,
                    &entry.plugin_id,
                    true,
                    None,
                    Some("ready"),
                    now,
                )?;
            }
            installed_ids.push(entry.plugin_id.clone());
        }

        if enable_in_space {
            store::bump_space_grant_revision_in_tx(tx, space_id, now)?;
        }
        Ok((installed_ids, refs_written))
    })?;

    Ok(InstallWithDepsResult {
        root_plugin_id: root.plugin_id.clone(),
        root_version: root.version.clone(),
        root_source_kind: root.source_kind.clone(),
        installed_plugins,
        reused_plugins: plan
            .reused_installed
            .into_iter()
            .map(|r| r.plugin_id)
            .collect(),
        dependency_refs_written: dep_refs_written,
        external_executions_triggered: 0,
    })
}

/// Safe global uninstall obeying D26 shared-dependency & user-install preservation (`A16`, `A63`):
/// - Blocks if other installed plugins, workflows, or active runs still directly depend on `plugin_id`.
/// - When uninstalling `plugin_id`, preserves ALL dependencies that are either `explicitly_installed`
///   by the user OR still referenced by any other plugin or workflow!
pub fn uninstall_plugin_safe(
    db: &Database,
    plugin_id: &str,
    remove_unused_auto_deps: bool,
) -> AppResult<UninstallPluginResult> {
    let pid = plugin_id.trim();
    if pid.is_empty() {
        return Err(AppError::validation("plugin_id cannot be empty"));
    }

    let now = now_epoch();
    db.write_tx(|tx| {
        if store::get_plugin_in_tx(tx, pid)?.is_none() {
            return Ok(UninstallPluginResult {
                plugin_id: pid.to_string(),
                uninstalled: false,
                blocked_by_dependents: Vec::new(),
                blocked_by_workflows: Vec::new(),
                active_run_ids: Vec::new(),
                preserved_shared_dependencies: Vec::new(),
                cleanable_orphan_dependencies: Vec::new(),
                removed_orphan_dependencies: Vec::new(),
            });
        }

        let blocked_by_dependents: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT parent_plugin_id FROM one_plugin_dependency_refs
                 WHERE dep_plugin_id = ?1 ORDER BY parent_plugin_id ASC",
            )?;
            let rows = stmt
                .query_map(params![pid], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };

        let active_run_ids = find_active_runs_using_plugin_in_tx(tx, pid)?;
        let blocking_wfs = find_workflows_directly_referencing_plugin_in_tx(tx, pid)?;
        // Exclude workflows owned by `pid` itself when deciding whether external workflows block uninstall
        let own_wfs: HashSet<String> = store::get_plugin_in_tx(tx, pid)?
            .map(|p| p.manifest.contributes.workflows.into_iter().collect())
            .unwrap_or_default();
        let blocked_by_workflows: Vec<String> = blocking_wfs
            .into_iter()
            .filter(|wf| !own_wfs.contains(&wf.workflow_id))
            .map(|wf| format!("{}:{}", wf.space_id, wf.workflow_id))
            .collect();

        if !blocked_by_dependents.is_empty()
            || !blocked_by_workflows.is_empty()
            || !active_run_ids.is_empty()
        {
            return Ok(UninstallPluginResult {
                plugin_id: pid.to_string(),
                uninstalled: false,
                blocked_by_dependents,
                blocked_by_workflows,
                active_run_ids,
                preserved_shared_dependencies: Vec::new(),
                cleanable_orphan_dependencies: Vec::new(),
                removed_orphan_dependencies: Vec::new(),
            });
        }

        // Capture outgoing transitive dependency closure BEFORE deleting `pid`
        let outgoing_deps = collect_outgoing_deps_bfs_in_tx(tx, pid)?;

        // Remove `pid`'s own bundled workflow templates (`Section 5.6 #4`: remove bundled content,
        // while keeping user-created or cloned workflows untouched)
        for bundled_wf_id in &own_wfs {
            let _ = tx.execute(
                "DELETE FROM one_workflows WHERE workflow_id = ?1",
                params![bundled_wf_id],
            );
        }

        // Delete `pid` (ON DELETE CASCADE automatically cleans `pid`'s outgoing `one_plugin_dependency_refs`)
        store::delete_plugin_in_tx(tx, pid)?;
        store::bump_all_space_grant_revisions_in_tx(tx, now)?;

        // Inspect each former dependency to determine preserved vs cleanable orphan
        let mut preserved = Vec::new();
        let mut cleanable = Vec::new();
        let mut removed_orphans = Vec::new();

        for dep in outgoing_deps {
            let explicit: bool = tx
                .query_row(
                    "SELECT explicitly_installed FROM one_plugin_install_meta WHERE plugin_id = ?1",
                    params![dep],
                    |r| Ok(r.get::<_, i64>(0)? != 0),
                )
                .optional()?
                .unwrap_or(true);
            let remaining_parent_refs: i64 = tx.query_row(
                "SELECT COUNT(1) FROM one_plugin_dependency_refs WHERE dep_plugin_id = ?1",
                params![dep],
                |r| r.get(0),
            )?;
            let remaining_wfs = find_workflows_directly_referencing_plugin_in_tx(tx, &dep)?;
            let remaining_runs = find_active_runs_using_plugin_in_tx(tx, &dep)?;

            if explicit
                || remaining_parent_refs > 0
                || !remaining_wfs.is_empty()
                || !remaining_runs.is_empty()
            {
                preserved.push(dep);
            } else {
                cleanable.push(dep.clone());
                if remove_unused_auto_deps && store::delete_plugin_in_tx(tx, &dep)? {
                    removed_orphans.push(dep);
                }
            }
        }

        Ok(UninstallPluginResult {
            plugin_id: pid.to_string(),
            uninstalled: true,
            blocked_by_dependents: Vec::new(),
            blocked_by_workflows: Vec::new(),
            active_run_ids: Vec::new(),
            preserved_shared_dependencies: preserved,
            cleanable_orphan_dependencies: cleanable,
            removed_orphan_dependencies: removed_orphans,
        })
    })
}

fn collect_outgoing_deps_bfs_in_tx(tx: &Connection, root_id: &str) -> AppResult<Vec<String>> {
    let mut visited = HashSet::new();
    let mut queue = vec![root_id.to_string()];
    let mut order = Vec::new();
    while let Some(cur) = queue.pop() {
        let mut stmt = tx.prepare(
            "SELECT dep_plugin_id FROM one_plugin_dependency_refs WHERE parent_plugin_id = ?1",
        )?;
        let children = stmt
            .query_map(params![cur], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        for ch in children {
            if ch != root_id && visited.insert(ch.clone()) {
                order.push(ch.clone());
                queue.push(ch);
            }
        }
    }
    Ok(order)
}

// ============================================================================
// D27 Update Inspection, Breaking Output Analysis & Atomic Staged Upgrade (`A64`–`A66`)
// ============================================================================

/// Read-only inspection of upgrading an installed plugin to `candidate` (`A64`, `A66`).
/// Calling this NEVER mutates installed versions ("暂不更新" leaves current version active!).
pub fn inspect_plugin_upgrade_in_tx(
    conn: &Connection,
    candidate: &PackageCatalogEntry,
) -> AppResult<PluginUpgradeImpactReport> {
    let _ = verify_package_entry(candidate)?;
    let installed = store::get_plugin_in_tx(conn, &candidate.plugin_id)?.ok_or_else(|| {
        AppError::with_detail(
            "plugin.not_installed",
            format!("Plugin `{}` is not installed", candidate.plugin_id),
        )
    })?;

    let old_caps: HashMap<&str, &PluginCapability> = installed
        .manifest
        .capabilities
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    let new_caps: HashMap<&str, &PluginCapability> = candidate
        .manifest
        .capabilities
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();

    let mut added_capabilities = Vec::new();
    let mut removed_capabilities = Vec::new();
    let mut new_high_risk_permissions = Vec::new();
    let mut removed_output_fields_by_cap: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut all_removed_outputs = BTreeSet::new();

    for (cid, new_c) in &new_caps {
        match old_caps.get(cid) {
            None => {
                added_capabilities.push((*cid).to_string());
                if is_elevated_risk(&new_c.risk_level) {
                    new_high_risk_permissions.push(format!("{cid} ({})", new_c.risk_level));
                }
            }
            Some(old_c) => {
                if !is_elevated_risk(&old_c.risk_level) && is_elevated_risk(&new_c.risk_level) {
                    new_high_risk_permissions
                        .push(format!("{cid} ({} -> {})", old_c.risk_level, new_c.risk_level));
                }
                let old_out = extract_capability_output_fields(old_c);
                let new_out = extract_capability_output_fields(new_c);
                let removed: Vec<String> = old_out
                    .into_iter()
                    .filter(|f| !new_out.contains(f))
                    .collect();
                if !removed.is_empty() {
                    for f in &removed {
                        all_removed_outputs.insert(f.clone());
                    }
                    removed_output_fields_by_cap.insert((*cid).to_string(), removed);
                }
            }
        }
    }
    for (cid, old_c) in &old_caps {
        if !new_caps.contains_key(cid) {
            removed_capabilities.push((*cid).to_string());
            for f in extract_capability_output_fields(old_c) {
                all_removed_outputs.insert(f.clone());
                removed_output_fields_by_cap
                    .entry((*cid).to_string())
                    .or_default()
                    .push(f);
            }
        }
    }

    let affected_workflows = find_workflows_directly_referencing_plugin_in_tx(conn, &candidate.plugin_id)?;
    let breaking_field_impacts = find_breaking_field_impacts_in_tx(
        conn,
        &candidate.plugin_id,
        &removed_output_fields_by_cap,
    )?;
    let active_run_ids = find_active_runs_using_plugin_in_tx(conn, &candidate.plugin_id)?;

    let installed_map: HashMap<String, PluginRecord> = store::list_plugins_in_tx(conn)?
        .into_iter()
        .map(|p| (p.plugin_id.clone(), p))
        .collect();
    let dependent_plugins_incompatible: Vec<ExistingDependentConstraint> =
        list_dependents_of_in_tx(conn, &candidate.plugin_id, &installed_map)?
            .into_iter()
            .filter(|dep| {
                !VersionReq::parse(&dep.version_req)
                    .map(|vr| vr.matches_str(&candidate.version))
                    .unwrap_or(false)
            })
            .collect();

    let can_switch_immediately = breaking_field_impacts.is_empty()
        && active_run_ids.is_empty()
        && dependent_plugins_incompatible.is_empty();

    Ok(PluginUpgradeImpactReport {
        plugin_id: candidate.plugin_id.clone(),
        current_version: installed.version,
        candidate_version: candidate.version.clone(),
        changelog: candidate.changelog.clone(),
        added_capabilities,
        removed_capabilities,
        new_high_risk_permissions,
        removed_output_fields: all_removed_outputs.into_iter().collect(),
        affected_workflows,
        breaking_field_impacts,
        active_run_ids,
        dependent_plugins_incompatible,
        can_switch_immediately,
    })
}

/// Apply a single or coordinated multi-plugin upgrade (`A64`, `A65`, `A66`):
/// - Verifies every candidate's SHA-256 & review status FIRST (`A58`).
/// - Blocks if breaking output field removals affect downstream workflow steps (unless overridden).
/// - Stages cleanly into `staged_upgrade_json` if any active in-flight run uses a plugin in the group,
///   preserving old versions for in-flight runs (`A66`).
/// - Commits coordinated multi-plugin updates atomically in ONE transaction, saving `previous_*` for
///   rollback; any mid-switch error/crash rolls back the ENTIRE group so restart sees 100% consistent state!
pub fn apply_coordinated_plugin_upgrade(
    db: &Database,
    space_id: &str,
    candidates: &[PackageCatalogEntry],
    allow_breaking_override: bool,
    simulate_crash_before_commit: bool,
) -> AppResult<UpgradeExecutionResult> {
    if candidates.is_empty() {
        return Err(AppError::validation("upgrade candidate list cannot be empty"));
    }

    // 1. Verify all candidate packages BEFORE touching DB (`A58`)
    let mut verified_shas = HashMap::new();
    for cand in candidates {
        let sha = verify_package_entry(cand)?;
        verified_shas.insert(cand.plugin_id.clone(), sha);
    }

    // 2. Inspect impacts & active runs across the entire coordinated group
    let (all_breaking, all_active_runs) = db.read_snapshot(|conn| {
        let mut breaking = Vec::new();
        let mut active = BTreeSet::new();
        for cand in candidates {
            if store::get_plugin_in_tx(conn, &cand.plugin_id)?.is_some() {
                let rep = inspect_plugin_upgrade_in_tx(conn, cand)?;
                breaking.extend(rep.breaking_field_impacts);
                for rid in rep.active_run_ids {
                    active.insert(rid);
                }
            }
        }
        Ok((breaking, active.into_iter().collect::<Vec<_>>()))
    })?;

    if !all_breaking.is_empty() && !allow_breaking_override {
        return Ok(UpgradeExecutionResult {
            status: "blocked_breaking_impact".to_string(),
            switched_versions: BTreeMap::new(),
            active_run_ids: all_active_runs,
            breaking_field_impacts: all_breaking,
            detail: "Candidate upgrade removes output fields referenced by downstream workflow steps; repair mappings before switching".to_string(),
        });
    }

    let now = now_epoch();
    let target_versions: BTreeMap<String, String> = candidates
        .iter()
        .map(|c| (c.plugin_id.clone(), c.version.clone()))
        .collect();

    // 3. In-flight run deferral (`A66`): stage the validated group until active runs complete!
    if !all_active_runs.is_empty() {
        let bundle = StagedUpgradeBundle {
            space_id: space_id.to_string(),
            candidates: candidates.to_vec(),
            allow_breaking_override,
            staged_at: now,
        };
        let staged_json = serde_json::to_string(&bundle)
            .map_err(|e| AppError::internal(format!("Failed to serialize staged upgrade: {e}")))?;
        let anchor_pid = &candidates[0].plugin_id;
        db.write_tx(|tx| {
            tx.execute(
                "INSERT INTO one_plugin_install_meta (plugin_id, explicitly_installed, package_sha256, staged_upgrade_json, updated_at)
                 VALUES (?1, 1, '', ?2, ?3)
                 ON CONFLICT(plugin_id) DO UPDATE SET
                    staged_upgrade_json = excluded.staged_upgrade_json,
                    updated_at = excluded.updated_at",
                params![anchor_pid, staged_json, now],
            )?;
            Ok(())
        })?;
        return Ok(UpgradeExecutionResult {
            status: "staged_pending_active_runs".to_string(),
            switched_versions: target_versions,
            active_run_ids: all_active_runs,
            breaking_field_impacts: Vec::new(),
            detail: "Active in-flight workflow runs are using the current plugin version; upgrade staged and will switch once they finish".to_string(),
        });
    }

    // 4. Atomic coordinated commit in ONE SQLite transaction (`A66`)
    db.write_tx(|tx| {
        for cand in candidates {
            let sha = verified_shas
                .get(&cand.plugin_id)
                .cloned()
                .unwrap_or_default();
            if let Some(prev) = store::get_plugin_in_tx(tx, &cand.plugin_id)? {
                let prev_manifest_json = serde_json::to_string(&prev.manifest).unwrap_or_default();
                tx.execute(
                    "INSERT INTO one_plugin_install_meta (
                        plugin_id, explicitly_installed, package_sha256,
                        previous_version, previous_source_kind, previous_source_ref, previous_manifest_json,
                        staged_upgrade_json, updated_at
                     ) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)
                     ON CONFLICT(plugin_id) DO UPDATE SET
                        package_sha256 = excluded.package_sha256,
                        previous_version = excluded.previous_version,
                        previous_source_kind = excluded.previous_source_kind,
                        previous_source_ref = excluded.previous_source_ref,
                        previous_manifest_json = excluded.previous_manifest_json,
                        staged_upgrade_json = NULL,
                        updated_at = excluded.updated_at",
                    params![
                        cand.plugin_id,
                        sha,
                        prev.version,
                        prev.source_kind,
                        prev.source_ref,
                        prev_manifest_json,
                        now
                    ],
                )?;
                upsert_plugin_allowing_version_update_in_tx(
                    tx,
                    &cand.manifest,
                    &cand.source_kind,
                    &cand.source_ref,
                    now,
                )?;
            } else {
                store::upsert_plugin_idempotent_in_tx(
                    tx,
                    &cand.manifest,
                    &cand.source_kind,
                    &cand.source_ref,
                    now,
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO one_plugin_install_meta (
                        plugin_id, explicitly_installed, package_sha256, staged_upgrade_json, updated_at
                     ) VALUES (?1, 1, ?2, NULL, ?3)",
                    params![cand.plugin_id, sha, now],
                )?;
            }
            replace_dependency_refs_in_tx(tx, &cand.manifest, now)?;
            store::set_space_plugin_in_tx(
                tx,
                space_id,
                &cand.plugin_id,
                true,
                None,
                Some("ready"),
                now,
            )?;
        }

        // Verify post-switch global dependency graph consistency BEFORE committing!
        validate_all_dependency_refs_in_tx(tx)?;

        if simulate_crash_before_commit {
            return Err(AppError::with_detail(
                "plugin.upgrade_interrupted",
                "Simulated crash during coordinated upgrade switch; transaction rolled back atomically",
            ));
        }

        store::bump_all_space_grant_revisions_in_tx(tx, now)?;
        Ok(())
    })?;

    Ok(UpgradeExecutionResult {
        status: "switched".to_string(),
        switched_versions: target_versions,
        active_run_ids: Vec::new(),
        breaking_field_impacts: Vec::new(),
        detail: "Plugin upgrade committed atomically".to_string(),
    })
}

/// Check all staged upgrades and atomically finalize any whose active in-flight runs have finished (`A66`).
pub fn finalize_staged_plugin_upgrades(db: &Database) -> AppResult<Vec<UpgradeExecutionResult>> {
    let staged_rows: Vec<(String, String)> = db.read_snapshot(|conn| {
        let mut stmt = conn.prepare(
            "SELECT plugin_id, staged_upgrade_json
             FROM one_plugin_install_meta
             WHERE staged_upgrade_json IS NOT NULL AND TRIM(staged_upgrade_json) != ''",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })?;

    let mut results = Vec::new();
    for (anchor_pid, raw) in staged_rows {
        let bundle: StagedUpgradeBundle = match serde_json::from_str(&raw) {
            Ok(b) => b,
            Err(_) => {
                // Corrupt staged JSON -> clear cleanly without harming active installed version
                let _ = db.write_tx(|tx| {
                    tx.execute(
                        "UPDATE one_plugin_install_meta SET staged_upgrade_json = NULL WHERE plugin_id = ?1",
                        params![anchor_pid],
                    )?;
                    Ok(())
                });
                continue;
            }
        };
        let res = apply_coordinated_plugin_upgrade(
            db,
            &bundle.space_id,
            &bundle.candidates,
            bundle.allow_breaking_override,
            false,
        )?;
        results.push(res);
    }
    Ok(results)
}

/// Roll back an upgraded plugin to its saved `previous_manifest_json` snapshot atomically (`A66`).
pub fn rollback_plugin_upgrade(db: &Database, plugin_id: &str) -> AppResult<PluginRecord> {
    let pid = plugin_id.trim();
    let now = now_epoch();
    db.write_tx(|tx| {
        let prev_row: Option<(Option<String>, Option<String>, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT previous_version, previous_source_kind, previous_source_ref, previous_manifest_json
                 FROM one_plugin_install_meta WHERE plugin_id = ?1",
                params![pid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((Some(_pver), Some(psrc_kind), Some(psrc_ref), Some(pmanifest_raw))) = prev_row else {
            return Err(AppError::with_detail(
                "plugin.rollback_unavailable",
                format!("Plugin `{pid}` has no previous version snapshot to roll back to"),
            ));
        };
        let prev_manifest: PluginManifest = serde_json::from_str(&pmanifest_raw).map_err(|e| {
            AppError::internal(format!("Corrupted previous_manifest_json for `{pid}`: {e}"))
        })?;
        let restored = upsert_plugin_allowing_version_update_in_tx(
            tx,
            &prev_manifest,
            &psrc_kind,
            &psrc_ref,
            now,
        )?;
        replace_dependency_refs_in_tx(tx, &prev_manifest, now)?;
        tx.execute(
            "UPDATE one_plugin_install_meta
             SET previous_version = NULL,
                 previous_source_kind = NULL,
                 previous_source_ref = NULL,
                 previous_manifest_json = NULL,
                 staged_upgrade_json = NULL,
                 updated_at = ?2
             WHERE plugin_id = ?1",
            params![pid, now],
        )?;
        store::bump_all_space_grant_revisions_in_tx(tx, now)?;
        Ok(restored)
    })
}

/// Read all dependency reference edges currently recorded for `parent_plugin_id`.
pub fn list_dependency_refs_for_parent_in_tx(
    conn: &Connection,
    parent_plugin_id: &str,
) -> AppResult<Vec<(String, String, Vec<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT dep_plugin_id, version_req, required_caps_json
         FROM one_plugin_dependency_refs
         WHERE parent_plugin_id = ?1
         ORDER BY dep_plugin_id ASC",
    )?;
    let rows = stmt
        .query_map(params![parent_plugin_id], |r| {
            let caps_raw: String = r.get(2)?;
            let caps: Vec<String> = serde_json::from_str(&caps_raw).unwrap_or_default();
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, caps))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ============================================================================
// Internal SQL & Graph Helpers
// ============================================================================

fn upsert_plugin_allowing_version_update_in_tx(
    tx: &Connection,
    manifest: &PluginManifest,
    source_kind: &str,
    source_ref: &str,
    now: f64,
) -> AppResult<PluginRecord> {
    let manifest_json = serde_json::to_string(manifest)
        .map_err(|e| AppError::internal(format!("Failed to serialize plugin manifest: {e}")))?;
    tx.execute(
        "INSERT INTO one_plugins (
            plugin_id, version, name, description, source_kind, source_ref, manifest_json, status, installed_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'installed', ?8, ?8)
         ON CONFLICT(plugin_id) DO UPDATE SET
            version = excluded.version,
            name = excluded.name,
            description = excluded.description,
            source_kind = excluded.source_kind,
            source_ref = excluded.source_ref,
            manifest_json = excluded.manifest_json,
            status = 'installed',
            updated_at = excluded.updated_at",
        params![
            manifest.id,
            manifest.version,
            manifest.name,
            manifest.description,
            source_kind,
            source_ref,
            manifest_json,
            now
        ],
    )?;
    store::get_plugin_in_tx(tx, &manifest.id)?
        .ok_or_else(|| AppError::internal("Upgraded plugin disappeared"))
}

fn replace_dependency_refs_in_tx(
    tx: &Connection,
    manifest: &PluginManifest,
    now: f64,
) -> AppResult<usize> {
    tx.execute(
        "DELETE FROM one_plugin_dependency_refs WHERE parent_plugin_id = ?1",
        params![manifest.id],
    )?;
    let mut written = 0usize;
    let mut dedup_edges: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    for dep in &manifest.dependencies {
        let did = dep.plugin_id.trim();
        if did.is_empty() {
            continue;
        }
        let req = dep
            .version_req
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("*")
            .to_string();
        let entry = dedup_edges
            .entry(did.to_string())
            .or_insert_with(|| (req.clone(), BTreeSet::new()));
        if entry.0 == "*" && req != "*" {
            entry.0 = req;
        }
        for cap in &dep.uses {
            let c = cap.trim();
            if !c.is_empty() {
                entry.1.insert(c.to_string());
            }
        }
    }
    for (dep_id, (vreq, caps)) in dedup_edges {
        let caps_json = serde_json::to_string(&caps.into_iter().collect::<Vec<_>>())
            .unwrap_or_else(|_| "[]".to_string());
        tx.execute(
            "INSERT INTO one_plugin_dependency_refs (
                parent_plugin_id, dep_plugin_id, version_req, required_caps_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(parent_plugin_id, dep_plugin_id) DO UPDATE SET
                version_req = excluded.version_req,
                required_caps_json = excluded.required_caps_json,
                updated_at = excluded.updated_at",
            params![manifest.id, dep_id, vreq, caps_json, now],
        )?;
        written += 1;
    }
    Ok(written)
}

fn validate_all_dependency_refs_in_tx(tx: &Connection) -> AppResult<()> {
    let installed: HashMap<String, PluginRecord> = store::list_plugins_in_tx(tx)?
        .into_iter()
        .map(|p| (p.plugin_id.clone(), p))
        .collect();
    let mut stmt = tx.prepare(
        "SELECT parent_plugin_id, dep_plugin_id, version_req FROM one_plugin_dependency_refs",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (parent, dep, vreq) in rows {
        let Some(dep_rec) = installed.get(&dep) else {
            return Err(AppError::with_detail(
                "plugin.dependency_broken_after_upgrade",
                format!("Parent `{parent}` requires `{dep}` which is no longer installed"),
            ));
        };
        if !VersionReq::parse(&vreq)
            .map(|vr| vr.matches_str(&dep_rec.version))
            .unwrap_or(false)
        {
            return Err(AppError::with_detail(
                "plugin.dependency_version_mismatch_after_upgrade",
                format!(
                    "Parent `{parent}` requires `{dep} {vreq}`, incompatible with `{}`",
                    dep_rec.version
                ),
            ));
        }
    }
    Ok(())
}

fn is_elevated_risk(risk_level: &str) -> bool {
    let r = risk_level.trim().to_ascii_lowercase();
    !matches!(r.as_str(), "" | "read_only" | "low" | "safe")
}

fn extract_capability_output_fields(cap: &PluginCapability) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Some(arr) = cap
        .input_schema
        .get("x-output-fields")
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(s.to_string());
            }
        }
    }
    if let Some(props) = cap
        .input_schema
        .get("x-output-schema")
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
    {
        for key in props.keys() {
            if !key.trim().is_empty() {
                out.insert(key.trim().to_string());
            }
        }
    }
    out
}

fn find_workflows_directly_referencing_plugin_in_tx(
    conn: &Connection,
    plugin_id: &str,
) -> AppResult<Vec<AffectedWorkflowNode>> {
    let mut stmt = conn.prepare(
        "SELECT space_id, workflow_id, definition_json FROM one_workflows ORDER BY space_id ASC, workflow_id ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut out = Vec::new();
    for (space_id, wf_id, raw) in rows {
        let Ok(wf) = serde_json::from_str::<WorkflowDefinition>(&raw) else {
            continue;
        };
        let mut hit_steps = Vec::new();
        collect_steps_referencing_plugin(&wf.steps, plugin_id, &mut hit_steps);
        if !hit_steps.is_empty() {
            out.push(AffectedWorkflowNode {
                space_id,
                workflow_id: wf_id,
                workflow_name: wf.name,
                step_ids: hit_steps,
            });
        }
    }
    Ok(out)
}

fn collect_steps_referencing_plugin(
    steps: &[WorkflowStep],
    plugin_id: &str,
    out: &mut Vec<String>,
) {
    let prefix = format!("{plugin_id}:");
    for step in steps {
        let hit_tool = step.tool_source.as_deref().is_some_and(|ts| {
            let clean = ts.trim();
            clean == plugin_id || clean.starts_with(&prefix)
        });
        let hit_skill = step.attached_skills.as_ref().is_some_and(|sks| {
            sks.iter()
                .any(|s| s.trim() == plugin_id || s.trim().starts_with(&prefix))
        });
        if hit_tool || hit_skill {
            out.push(step.id.clone());
        }
        if let Some(ref routes) = step.routes {
            for r in routes {
                collect_steps_referencing_plugin(&r.steps, plugin_id, out);
            }
        }
        if let Some(ref lanes) = step.parallel_branches {
            for lane in lanes {
                collect_steps_referencing_plugin(&lane.steps, plugin_id, out);
            }
        }
    }
}

fn find_breaking_field_impacts_in_tx(
    conn: &Connection,
    plugin_id: &str,
    removed_by_cap: &BTreeMap<String, Vec<String>>,
) -> AppResult<Vec<BreakingFieldImpact>> {
    if removed_by_cap.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT space_id, workflow_id, definition_json FROM one_workflows ORDER BY space_id ASC, workflow_id ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut impacts = Vec::new();
    let prefix = format!("{plugin_id}:");
    for (space_id, wf_id, raw) in rows {
        let Ok(wf) = serde_json::from_str::<WorkflowDefinition>(&raw) else {
            continue;
        };
        let flat = flatten_steps(&wf.steps);
        for (idx, producer) in flat.iter().enumerate() {
            let Some(ref ts) = producer.tool_source else {
                continue;
            };
            let clean_ts = ts.trim();
            if clean_ts != plugin_id && !clean_ts.starts_with(&prefix) {
                continue;
            }
            let removed_fields: Vec<&String> = removed_by_cap
                .iter()
                .filter(|(cap_id, _)| cap_id.as_str() == clean_ts || clean_ts == plugin_id)
                .flat_map(|(_, fields)| fields.iter())
                .collect();
            if removed_fields.is_empty() {
                continue;
            }
            // Inspect every downstream step for references to any removed output field
            for consumer in flat.iter().skip(idx + 1) {
                let text_haystack = format!(
                    "{}\n{}\n{}",
                    consumer.input_hint.as_deref().unwrap_or(""),
                    consumer.prompt.as_deref().unwrap_or(""),
                    consumer.subtitle
                );
                for field in &removed_fields {
                    if text_haystack.contains(field.as_str()) {
                        impacts.push(BreakingFieldImpact {
                            space_id: space_id.clone(),
                            workflow_id: wf_id.clone(),
                            workflow_name: wf.name.clone(),
                            producer_step_id: producer.id.clone(),
                            consumer_step_id: consumer.id.clone(),
                            removed_field: (*field).clone(),
                            detail: format!(
                                "Downstream step `{}` (`{}`) consumes output field `{field}` produced by `{}` (`{clean_ts}`), which is removed in candidate version",
                                consumer.id, consumer.title, producer.id
                            ),
                        });
                    }
                }
            }
        }
    }
    Ok(impacts)
}

fn flatten_steps(steps: &[WorkflowStep]) -> Vec<&WorkflowStep> {
    let mut out = Vec::new();
    for s in steps {
        out.push(s);
        if let Some(ref routes) = s.routes {
            for r in routes {
                out.extend(flatten_steps(&r.steps));
            }
        }
        if let Some(ref lanes) = s.parallel_branches {
            for l in lanes {
                out.extend(flatten_steps(&l.steps));
            }
        }
    }
    out
}

fn find_active_runs_using_plugin_in_tx(
    conn: &Connection,
    plugin_id: &str,
) -> AppResult<Vec<String>> {
    let affected = find_workflows_directly_referencing_plugin_in_tx(conn, plugin_id)?;
    let wf_keys: HashSet<(String, String)> = affected
        .into_iter()
        .map(|a| (a.space_id, a.workflow_id))
        .collect();
    let owned_wfs: HashSet<String> = store::get_plugin_in_tx(conn, plugin_id)?
        .map(|p| p.manifest.contributes.workflows.into_iter().collect())
        .unwrap_or_default();
    if wf_keys.is_empty() && owned_wfs.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT run_id, space_id, source_id
         FROM execution_runs
         WHERE source_kind = 'workflow'
           AND status IN ('pending', 'running', 'waiting', 'paused')
         ORDER BY created_at ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for (run_id, sp, wf_id) in rows {
        if wf_keys.contains(&(sp, wf_id.clone())) || owned_wfs.contains(&wf_id) {
            out.push(run_id);
        }
    }
    Ok(out)
}

fn canonical_json_string(val: &Value) -> String {
    match val {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (idx, k) in keys.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                if let Some(v) = map.get(*k) {
                    out.push_str(&canonical_json_string(v));
                }
            }
            out.push('}');
            out
        }
        Value::Array(arr) => {
            let mut out = String::from("[");
            for (idx, item) in arr.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json_string(item));
            }
            out.push(']');
            out
        }
        _ => serde_json::to_string(val).unwrap_or_else(|_| "null".to_string()),
    }
}

/// Compare two version strings cleanly (`SemVer` ordering with lexical fallback).
pub fn compare_version_strs(a: &str, b: &str) -> Ordering {
    match (SemVer::parse(a), SemVer::parse(b)) {
        (Ok(va), Ok(vb)) => va.cmp(&vb),
        _ => a.cmp(b),
    }
}
