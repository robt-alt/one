use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// User-configured external CLI agent speaking the Agent Client Protocol (ACP) over stdio.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpAgentConfig {
    pub id: String,
    pub label: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Per-provider user overrides (explicit executable path & scoped runtime environment variables).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderUserConfig {
    #[serde(default)]
    pub binary_path: String,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

/// Global default execution harness / model / reasoning effort for workflows (`D36`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkflowExecutionDefaults {
    #[serde(default)]
    pub harness: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
}

fn default_doc_citation_ttl_minutes() -> i32 {
    30
}

fn default_auto_cleanup_enabled() -> bool {
    true
}

fn default_log_retention_days() -> i32 {
    7
}

fn default_work_autonomy_policy() -> String {
    "gate_start_and_deliver".to_string()
}

pub fn normalize_auto_distill_experience_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "review" | "confirm" | "pending" => "review",
        "auto_save" | "auto" | "approved" => "auto_save",
        _ => "off",
    }
}

fn default_auto_distill_experience_mode() -> String {
    "off".to_string()
}

pub const DEFAULT_MAX_ACTIVE_SESSIONS: i32 = 10;
pub const DEFAULT_AGENT_TASK_LIMIT: i32 = 3;

fn default_max_active_sessions() -> i32 {
    DEFAULT_MAX_ACTIVE_SESSIONS
}

fn default_agent_task_limit() -> i32 {
    DEFAULT_AGENT_TASK_LIMIT
}

pub fn normalize_interruption_recovery_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "manual" => "manual",
        _ => "smart_auto",
    }
}

pub fn parse_recovery_mode(raw: &str) -> crate::execution::wire::RecoveryMode {
    match normalize_interruption_recovery_mode(raw) {
        "manual" => crate::execution::wire::RecoveryMode::Manual,
        _ => crate::execution::wire::RecoveryMode::SmartAuto,
    }
}

fn default_interruption_recovery_mode() -> String {
    "smart_auto".to_string()
}

fn default_active_space_id() -> String {
    crate::domain::space::DEFAULT_SPACE_ID.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub locale: String,
    pub default_workspace: String,
    pub default_auto_relay: bool,
    pub default_max_hops: i32,
    pub default_admin_enabled: bool,
    pub default_admin_agent_id: String,
    pub default_admin_provider: String,
    pub default_admin_model: String,
    pub default_admin_effort: String,
    pub ollama_base_url: String,
    pub builtin_model_id: String,
    pub admin_onboarding_completed: bool,
    #[serde(default = "default_doc_citation_ttl_minutes")]
    pub doc_citation_ttl_minutes: i32,
    #[serde(default)]
    pub acp_agents: Vec<AcpAgentConfig>,
    #[serde(default)]
    pub provider_configs: HashMap<String, ProviderUserConfig>,
    #[serde(default = "default_auto_cleanup_enabled")]
    pub auto_cleanup_enabled: bool,
    #[serde(default = "default_log_retention_days")]
    pub log_retention_days: i32,
    #[serde(default)]
    pub last_cleanup_at: f64,
    #[serde(default)]
    pub user_avatar_url: String,
    #[serde(default)]
    pub default_user_nickname: String,
    #[serde(default = "default_work_autonomy_policy")]
    pub work_autonomy_policy: String,
    /// Post-rework automatic experience distillation policy:
    /// `"off"` (disabled), `"review"` (distill into pending review queue),
    /// or `"auto_save"` (distill and auto-approve directly into active experiences).
    #[serde(default = "default_auto_distill_experience_mode")]
    pub auto_distill_experience_mode: String,
    #[serde(default = "default_active_space_id")]
    pub active_space_id: String,
    /// Global active model-turn cap across all spaces (`1..=64`, default `10`; reserves 1 slot for
    /// real-time user `DirectReply` whenever `> 1`).
    #[serde(default = "default_max_active_sessions")]
    pub max_active_sessions: i32,
    /// Default concurrent distinct-task cap per Agent when `agents.max_parallel_tasks IS NULL`
    /// (`1..=32`, default `3`).
    #[serde(default = "default_agent_task_limit")]
    pub default_agent_task_limit: i32,
    /// Default recovery behavior after abnormal restart/interruption: `"smart_auto"` or `"manual"`.
    #[serde(default = "default_interruption_recovery_mode")]
    pub interruption_recovery_mode: String,
    /// Global default Harness / model / reasoning effort for workflow execution (`D36`).
    #[serde(default)]
    pub workflow_execution_defaults: WorkflowExecutionDefaults,
}

impl AppSettings {
    pub fn with_defaults(default_workspace: &str) -> Self {
        Self {
            locale: "zh-CN".to_string(),
            default_workspace: default_workspace.to_string(),
            default_auto_relay: true,
            default_max_hops: 0,
            default_admin_enabled: true,
            default_admin_agent_id: String::new(),
            default_admin_provider: "agy".to_string(),
            default_admin_model: String::new(),
            default_admin_effort: String::new(),
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            builtin_model_id: "qwen2.5-1.5b".to_string(),
            admin_onboarding_completed: false,
            doc_citation_ttl_minutes: default_doc_citation_ttl_minutes(),
            acp_agents: Vec::new(),
            provider_configs: HashMap::new(),
            auto_cleanup_enabled: default_auto_cleanup_enabled(),
            log_retention_days: default_log_retention_days(),
            last_cleanup_at: 0.0,
            user_avatar_url: String::new(),
            default_user_nickname: String::new(),
            work_autonomy_policy: default_work_autonomy_policy(),
            auto_distill_experience_mode: default_auto_distill_experience_mode(),
            active_space_id: default_active_space_id(),
            max_active_sessions: default_max_active_sessions(),
            default_agent_task_limit: default_agent_task_limit(),
            interruption_recovery_mode: default_interruption_recovery_mode(),
            workflow_execution_defaults: WorkflowExecutionDefaults::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateSettingsInput {
    pub locale: Option<String>,
    pub default_workspace: Option<String>,
    pub default_auto_relay: Option<bool>,
    pub default_max_hops: Option<i32>,
    pub default_admin_enabled: Option<bool>,
    pub default_admin_agent_id: Option<String>,
    pub default_admin_provider: Option<String>,
    pub default_admin_model: Option<String>,
    pub default_admin_effort: Option<String>,
    pub ollama_base_url: Option<String>,
    pub builtin_model_id: Option<String>,
    pub admin_onboarding_completed: Option<bool>,
    pub doc_citation_ttl_minutes: Option<i32>,
    pub acp_agents: Option<Vec<AcpAgentConfig>>,
    pub provider_configs: Option<HashMap<String, ProviderUserConfig>>,
    pub auto_cleanup_enabled: Option<bool>,
    pub log_retention_days: Option<i32>,
    pub last_cleanup_at: Option<f64>,
    pub user_avatar_url: Option<String>,
    pub default_user_nickname: Option<String>,
    pub work_autonomy_policy: Option<String>,
    pub auto_distill_experience_mode: Option<String>,
    pub active_space_id: Option<String>,
    pub max_active_sessions: Option<i32>,
    pub default_agent_task_limit: Option<i32>,
    pub interruption_recovery_mode: Option<String>,
    pub workflow_execution_defaults: Option<WorkflowExecutionDefaults>,
}

/// Outcome returned after updating the global default user nickname and syncing eligible rooms.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncDefaultNicknameResult {
    pub nickname: String,
    pub synced_rooms: usize,
}
