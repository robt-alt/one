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
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalMcpRuntimeSpec {
    #[serde(default = "default_stdio_transport")]
    pub transport: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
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
    #[serde(default = "default_risk_level")]
    pub risk_level: String,
    #[serde(default = "default_input_schema")]
    pub input_schema: Value,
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
    pub contributes: PluginContributes,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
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
        if rt.transport.trim() != "stdio" {
            return Err(AppError::validation(format!(
                "Unsupported local MCP transport `{}`; only `stdio` is supported in Wave 1",
                rt.transport
            )));
        }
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
