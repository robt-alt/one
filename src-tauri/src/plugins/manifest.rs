use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::error::{AppError, AppResult};

pub const PLUGIN_MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapabilityKind {
    Skill,
    McpTool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginGrantPolicy {
    Always,
    Smart,
    Manual,
    WorkflowOnly,
    Disabled,
}

impl PluginGrantPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Smart => "smart",
            Self::Manual => "manual",
            Self::WorkflowOnly => "workflow_only",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "always" => Ok(Self::Always),
            "smart" => Ok(Self::Smart),
            "manual" => Ok(Self::Manual),
            "workflow_only" => Ok(Self::WorkflowOnly),
            "disabled" => Ok(Self::Disabled),
            other => Err(AppError::validation(format!(
                "Invalid plugin grant policy `{other}`; expected always|smart|manual|workflow_only|disabled"
            ))),
        }
    }

    pub fn allows_agent_discovery(self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSkillEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    pub instructions: String,
}

/// Lifecycle policy for a plugin's MCP runtime (`D09` / `A20`–`A22`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpLifecyclePolicy {
    /// Dormant on boot/browse; start on first call, reuse while warm, reap after idle timeout.
    IdleTimeout,
    /// Start on call and release immediately after the last active request finishes.
    OnDemand,
    /// Started when enabled (and restored on Core startup), kept alive across idle periods,
    /// auto-reconnected with backoff on disconnect, stopped when disabled or Core exits.
    Persistent,
}

impl Default for McpLifecyclePolicy {
    fn default() -> Self {
        Self::IdleTimeout
    }
}

/// Concurrency sharing mode for a plugin's MCP service instance (`D09` / `A21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpConcurrencyMode {
    /// Concurrent callers in the same space & config share a single multiplexed MCP instance.
    Shared,
    /// Stateful single-document/scene service isolated/serialized per caller scope.
    Exclusive,
}

impl Default for McpConcurrencyMode {
    fn default() -> Self {
        Self::Shared
    }
}

/// Process ownership boundary (`D09` / `A22`): One ONLY terminates processes it launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpProcessOwnership {
    /// Subprocess spawned and owned by One Core; terminated cleanly on idle reap / shutdown.
    ManagedByOne,
    /// External desktop app or independently started MCP bridge (e.g. user's Blender/Figma);
    /// One ONLY closes its client transport handle and NEVER kills the external process.
    ExternalAttached,
}

impl Default for McpProcessOwnership {
    fn default() -> Self {
        Self::ManagedByOne
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalMcpRuntimeSpec {
    #[serde(default = "default_stdio_transport")]
    pub transport: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub lifecycle: McpLifecyclePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_secs: Option<u64>,
    #[serde(default)]
    pub concurrency_mode: McpConcurrencyMode,
    #[serde(default)]
    pub ownership: McpProcessOwnership,
    /// Optional local TCP/socket endpoint (e.g. `"127.0.0.1:41900"` or `"tcp://127.0.0.1:41900"`)
    /// for `transport = "tcp"` / `ExternalAttached` user-launched services (`A22`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_endpoint: Option<String>,
}

fn default_stdio_transport() -> String {
    "stdio".to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginContributes {
    #[serde(default)]
    pub skills: Vec<PluginSkillEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_runtime: Option<LocalMcpRuntimeSpec>,
    #[serde(default)]
    pub workflows: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginCapability {
    pub id: String,
    pub name: String,
    pub kind: PluginCapabilityKind,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default = "default_risk_level")]
    pub risk_level: String,
    #[serde(default = "default_input_schema")]
    pub input_schema: Value,
    /// Optional read-only verification tool on the same plugin used by `PluginGateway` to
    /// reconcile write-class operations stuck in `OutcomeUnknown` before any retry (`A06`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_tool: Option<String>,
}

fn default_risk_level() -> String {
    "read_only".to_string()
}

fn default_input_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDependencySpec {
    pub plugin_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_req: Option<String>,
    #[serde(default)]
    pub optional: bool,
    /// Specific capability IDs (or tool names) consumed from this dependency (`D26` / `A61`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    #[serde(default = "default_manifest_version")]
    pub manifest_version: u32,
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub contributes: PluginContributes,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    /// Optional external plugin dependencies declared by workflow-only or composite packages (`A15`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PluginDependencySpec>,
}

/// Normalize category identifiers (`trim`, lowercase, deduplicate, drop empties).
pub fn normalize_categories(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let norm = item.trim().to_ascii_lowercase();
        if !norm.is_empty() && !out.iter().any(|existing| existing == &norm) {
            out.push(norm);
        }
    }
    out
}

/// Compute effective categories for a capability/skill, inheriting plugin-level categories when
/// item-level categories are empty and falling back to `["general"]` so every capability belongs
/// to at least one routable category.
pub fn effective_categories(item_categories: &[String], plugin_categories: &[String]) -> Vec<String> {
    let mut norm = normalize_categories(item_categories);
    if norm.is_empty() {
        norm = normalize_categories(plugin_categories);
    }
    if norm.is_empty() {
        norm.push("general".to_string());
    }
    norm
}

fn default_manifest_version() -> u32 {
    PLUGIN_MANIFEST_VERSION
}

/// Validate a plugin manifest strictly before installing into `one_plugins`.
pub fn validate_manifest(manifest: &PluginManifest) -> AppResult<()> {
    if manifest.manifest_version != PLUGIN_MANIFEST_VERSION {
        return Err(AppError::validation(format!(
            "Unsupported plugin manifest_version {}; expected {}",
            manifest.manifest_version, PLUGIN_MANIFEST_VERSION
        )));
    }
    validate_safe_id("plugin id", &manifest.id)?;
    if manifest.version.trim().is_empty() {
        return Err(AppError::validation("Plugin version cannot be empty"));
    }
    if manifest.name.trim().is_empty() {
        return Err(AppError::validation("Plugin name cannot be empty"));
    }

    if let Some(ref rt) = manifest.contributes.mcp_runtime {
        let transport = rt.transport.trim().to_ascii_lowercase();
        match transport.as_str() {
            "stdio" => {
                if rt.command.trim().is_empty() || rt.command.contains('\0') {
                    return Err(AppError::validation(
                        "Local MCP runtime command cannot be empty or contain NUL bytes",
                    ));
                }
                if let Some(ref cwd) = rt.cwd {
                    if cwd.contains('\0') {
                        return Err(AppError::validation("Local MCP cwd cannot contain NUL bytes"));
                    }
                }
            }
            "tcp" => {
                let ep = rt
                    .external_endpoint
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("");
                if ep.is_empty() || ep.contains('\0') {
                    return Err(AppError::validation(
                        "TCP MCP runtime must specify a non-empty external_endpoint",
                    ));
                }
            }
            other => {
                return Err(AppError::validation(format!(
                    "Unsupported local MCP transport `{other}`; expected `stdio` or `tcp`"
                )));
            }
        }
    }

    let mut seen_caps = HashSet::new();
    for cap in &manifest.capabilities {
        validate_safe_id("capability id", &cap.id)?;
        if cap.name.trim().is_empty() {
            return Err(AppError::validation(format!(
                "Capability `{}` name cannot be empty",
                cap.id
            )));
        }
        if !seen_caps.insert(cap.id.as_str()) {
            return Err(AppError::validation(format!(
                "Duplicate capability id `{}` in plugin `{}`",
                cap.id, manifest.id
            )));
        }
    }

    let mut seen_skills = HashSet::new();
    for sk in &manifest.contributes.skills {
        validate_safe_id("skill id", &sk.id)?;
        if sk.name.trim().is_empty() || sk.instructions.trim().is_empty() {
            return Err(AppError::validation(format!(
                "Skill `{}` must provide non-empty name and instructions",
                sk.id
            )));
        }
        if !seen_skills.insert(sk.id.as_str()) {
            return Err(AppError::validation(format!(
                "Duplicate skill id `{}` in plugin `{}`",
                sk.id, manifest.id
            )));
        }
    }

    for dep in &manifest.dependencies {
        validate_safe_id("dependency plugin_id", &dep.plugin_id)?;
    }

    Ok(())
}

fn validate_safe_id(label: &str, raw: &str) -> AppResult<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation(format!("{label} cannot be empty")));
    }
    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(AppError::validation(format!(
            "{label} `{trimmed}` contains forbidden path traversal characters"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
    {
        return Err(AppError::validation(format!(
            "{label} `{trimmed}` contains unsupported characters"
        )));
    }
    Ok(())
}
