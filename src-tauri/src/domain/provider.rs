use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::domain::activity::ExecutionStep;
use crate::domain::usage::TurnUsage;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderCapabilities {
    /// Transport mechanism: `"cli"` | `"local_http"` | `"acp"`.
    pub transport: String,
    pub supports_streaming: bool,
    pub supports_thinking: bool,
    pub supports_session_resume: bool,
    pub supports_native_fork: bool,
    pub supports_images: bool,
    pub supports_reasoning_effort: bool,
    pub supports_json_schema: bool,
    pub cache_model_catalog: bool,
    pub uses_managed_models: bool,
    #[serde(default)]
    pub supports_platform_mcp: bool,
    /// D37: True ONLY when the adapter provably executes pure text/JSON completion with ZERO
    /// built-in or external tools (e.g. `builtin` llama-server / `ollama` HTTP). CLI `ReadOnly`
    /// sandboxes still expose local/external tools and MUST declare `false` (fail-closed).
    #[serde(default)]
    pub supports_strict_toolless: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderInstallSpec {
    /// `"none"` | `"npm_managed"` | `"external_guide"`
    pub strategy: String,
    #[serde(default)]
    pub npm_package: String,
    #[serde(default)]
    pub command_hint: String,
    #[serde(default)]
    pub docs_url: String,
    #[serde(default)]
    pub requires_node: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderAuthField {
    pub env_key: String,
    pub label_key: String,
    #[serde(default)]
    pub secret: bool,
    /// `"text"` | `"folder"` | `"file"` (defaults to `"text"` when omitted).
    #[serde(default)]
    pub input_kind: String,
    #[serde(default)]
    pub required_when_no_oauth: bool,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub default_value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderAuthSpec {
    #[serde(default)]
    pub fields: Vec<ProviderAuthField>,
    #[serde(default)]
    pub supports_oauth_login: bool,
    #[serde(default)]
    pub login_args: Vec<String>,
    #[serde(default)]
    pub login_hint: String,
    #[serde(default)]
    pub supports_custom_binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: String,
    pub label: String,
    pub cli: String,
    pub description: String,
    pub accent: String,
    pub default_emoji: String,
    pub available: bool,
    #[serde(default)]
    pub installed: bool,
    /// `"ready"` | `"needs_auth"` | `"not_installed"` | `"unknown"`
    #[serde(default)]
    pub auth_status: String,
    #[serde(default)]
    pub auth_detail: String,
    #[serde(default)]
    pub managed_install: bool,
    pub resolved_path: String,
    pub capabilities: ProviderCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_spec: Option<ProviderInstallSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_spec: Option<ProviderAuthSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderInstallState {
    pub provider_id: String,
    /// `"install"` | `"uninstall"`
    #[serde(default)]
    pub action: String,
    /// `"idle"` | `"running"` | `"done"` | `"error"`
    pub status: String,
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default)]
    pub error_code: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderTestResult {
    pub ok: bool,
    pub installed: bool,
    pub auth_status: String,
    pub resolved_path: String,
    pub version: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub variant_map: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCatalog {
    pub provider: String,
    pub default_model: String,
    pub default_effort: String,
    pub models: Vec<ModelInfo>,
    pub fallback_efforts: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderTurnResult {
    pub text: String,
    pub thinking: String,
    pub session_id: String,
    pub raw_stdout: String,
    pub raw_stderr: String,
    pub returncode: i32,
    pub error: String,
    /// Optional structured error key mapped to frontend `errors.json`.
    pub error_code: String,
    /// Optional interpolation params for `error_code`.
    pub error_params: serde_json::Value,
    /// Structured write/command tool actions denied by a read-only CLI sandbox during this turn.
    pub denied_actions: Vec<String>,
    /// Normalized provider-agnostic execution steps collected during this turn.
    pub activity_steps: Vec<ExecutionStep>,
    /// Optional provider-normalized token/cache/latency/session telemetry collected for this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TurnUsage>,
    /// True when the prompt payload was already sent (or attempted) before a pipe disconnect,
    /// EOF, timeout, or disguised executor error — callers MUST verify/reconcile rather than
    /// blindly cold-retrying (P0-8).
    #[serde(default)]
    pub outcome_unknown: bool,
    /// Optional provider-native turn identifier observed before completion or interruption
    /// (e.g. Codex `turn.id`) for post-disconnect verification.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub native_turn_id: String,
}

impl ProviderTurnResult {
    pub fn coded_error(
        session_id: impl Into<String>,
        returncode: i32,
        error_code: impl Into<String>,
        error_params: serde_json::Value,
        fallback_detail: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            returncode,
            error: fallback_detail.into(),
            error_code: error_code.into(),
            error_params,
            ..Default::default()
        }
    }
}
