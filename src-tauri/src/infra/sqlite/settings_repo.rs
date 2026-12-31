use rusqlite::params;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::domain::settings::{
    normalize_auto_distill_experience_mode, normalize_interruption_recovery_mode, AcpAgentConfig,
    AppSettings, ProviderUserConfig, UpdateSettingsInput, WorkflowExecutionDefaults,
};
use crate::domain::work::ApprovalPolicy;
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct SettingsRepo {
    db: Database,
}

impl SettingsRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn get(&self, default_workspace: &str) -> AppResult<AppSettings> {
        let mut settings = AppSettings::with_defaults(default_workspace);
        let conn = self.db.lock();
        let mut stmt = conn.prepare("SELECT key, value_json FROM settings")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for pair in rows {
            let (key, val_json) = pair?;
            let Ok(val) = serde_json::from_str::<Value>(&val_json) else {
                continue;
            };
            match key.as_str() {
                "locale" => {
                    if let Some(s) = val.as_str() {
                        if !s.trim().is_empty() {
                            settings.locale = s.trim().to_string();
                        }
                    }
                }
                "default_workspace" => {
                    if let Some(s) = val.as_str() {
                        settings.default_workspace = s.to_string();
                    }
                }
                "default_auto_relay" => {
                    if let Some(b) = val.as_bool() {
                        settings.default_auto_relay = b;
                    }
                }
                "default_max_hops" => {
                    if let Some(n) = val.as_i64() {
                        settings.default_max_hops = n.clamp(0, 50) as i32;
                    }
                }
                "default_admin_enabled" => {
                    if let Some(b) = val.as_bool() {
                        settings.default_admin_enabled = b;
                    }
                }
                "default_admin_agent_id" => {
                    if let Some(s) = val.as_str() {
                        settings.default_admin_agent_id = s.to_string();
                    }
                }
                "default_admin_provider" => {
                    if let Some(s) = val.as_str() {
                        settings.default_admin_provider = s.to_string();
                    }
                }
                "default_admin_model" => {
                    if let Some(s) = val.as_str() {
                        settings.default_admin_model = s.to_string();
                    }
                }
                "default_admin_effort" => {
                    if let Some(s) = val.as_str() {
                        settings.default_admin_effort = s.to_string();
                    }
                }
                "ollama_base_url" => {
                    if let Some(s) = val.as_str() {
                        if !s.trim().is_empty() {
                            settings.ollama_base_url = s.trim().to_string();
                        }
                    }
                }
                "builtin_model_id" => {
                    if let Some(s) = val.as_str() {
                        if !s.trim().is_empty() {
                            settings.builtin_model_id = s.trim().to_string();
                        }
                    }
                }
                "admin_onboarding_completed" => {
                    if let Some(b) = val.as_bool() {
                        settings.admin_onboarding_completed = b;
                    }
                }
                "doc_citation_ttl_minutes" => {
                    if let Some(n) = val.as_i64() {
                        settings.doc_citation_ttl_minutes = n.clamp(0, 1440) as i32;
                    }
                }
                "acp_agents" => {
                    if let Ok(list) = serde_json::from_value::<Vec<AcpAgentConfig>>(val) {
                        settings.acp_agents = sanitize_acp_agents(list);
                    }
                }
                "provider_configs" => {
                    if let Ok(map) =
                        serde_json::from_value::<HashMap<String, ProviderUserConfig>>(val)
                    {
                        settings.provider_configs = sanitize_provider_configs(map);
                    }
                }
                "auto_cleanup_enabled" => {
                    if let Some(b) = val.as_bool() {
                        settings.auto_cleanup_enabled = b;
                    }
                }
                "log_retention_days" => {
                    if let Some(n) = val.as_i64() {
                        settings.log_retention_days = n.clamp(1, 90) as i32;
                    }
                }
                "last_cleanup_at" => {
                    if let Some(f) = val.as_f64() {
                        if f.is_finite() && f >= 0.0 {
                            settings.last_cleanup_at = f;
                        }
                    }
                }
                "user_avatar_url" => {
                    if let Some(s) = val.as_str() {
                        settings.user_avatar_url = s.trim().to_string();
                    }
                }
                "default_user_nickname" => {
                    if let Some(s) = val.as_str() {
                        settings.default_user_nickname = s.trim().to_string();
                    }
                }
                "work_autonomy_policy" => {
                    if let Some(s) = val.as_str() {
                        settings.work_autonomy_policy =
                            ApprovalPolicy::from_str_lossy(s).as_str().to_string();
                    }
                }
                "auto_distill_experience_mode" => {
                    if let Some(s) = val.as_str() {
                        settings.auto_distill_experience_mode =
                            normalize_auto_distill_experience_mode(s).to_string();
                    }
                }
                "active_space_id" => {
                    if let Some(s) = val.as_str() {
                        if !s.trim().is_empty() {
                            settings.active_space_id = s.trim().to_string();
                        }
                    }
                }
                "max_active_sessions" => {
                    if let Some(n) = val.as_i64() {
                        settings.max_active_sessions = n.clamp(1, 64) as i32;
                    }
                }
                "default_agent_task_limit" => {
                    if let Some(n) = val.as_i64() {
                        settings.default_agent_task_limit = n.clamp(1, 32) as i32;
                    }
                }
                "interruption_recovery_mode" => {
                    if let Some(s) = val.as_str() {
                        settings.interruption_recovery_mode =
                            normalize_interruption_recovery_mode(s).to_string();
                    }
                }
                "workflow_execution_defaults" => {
                    if let Ok(cfg) = serde_json::from_value::<WorkflowExecutionDefaults>(val) {
                        settings.workflow_execution_defaults = WorkflowExecutionDefaults {
                            harness: cfg.harness.trim().to_string(),
                            model: cfg.model.trim().to_string(),
                            reasoning_effort: cfg.reasoning_effort.trim().to_string(),
                        };
                    }
                }
                _ => {}
            }
        }
        Ok(settings)
    }

    pub fn update(&self, patch: &UpdateSettingsInput, default_workspace: &str) -> AppResult<AppSettings> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            let upsert = |key: &str, val: Value| -> rusqlite::Result<()> {
                conn.execute(
                    r#"
                    INSERT INTO settings (key, value_json, updated_at)
                    VALUES (?1, ?2, ?3)
                    ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at
                    "#,
                    params![key, val.to_string(), ts],
                )?;
                Ok(())
            };
            if let Some(ref locale) = patch.locale {
                upsert("locale", Value::String(locale.trim().to_string()))?;
            }
            if let Some(ref ws) = patch.default_workspace {
                upsert("default_workspace", Value::String(ws.trim().to_string()))?;
            }
            if let Some(b) = patch.default_auto_relay {
                upsert("default_auto_relay", Value::Bool(b))?;
            }
            if let Some(hops) = patch.default_max_hops {
                upsert("default_max_hops", Value::from(hops.clamp(0, 50)))?;
            }
            if let Some(b) = patch.default_admin_enabled {
                upsert("default_admin_enabled", Value::Bool(b))?;
            }
            if let Some(ref s) = patch.default_admin_agent_id {
                upsert("default_admin_agent_id", Value::String(s.trim().to_string()))?;
            }
            if let Some(ref s) = patch.default_admin_provider {
                upsert("default_admin_provider", Value::String(s.trim().to_string()))?;
            }
            if let Some(ref s) = patch.default_admin_model {
                upsert("default_admin_model", Value::String(s.trim().to_string()))?;
            }
            if let Some(ref s) = patch.default_admin_effort {
                upsert("default_admin_effort", Value::String(s.trim().to_string()))?;
            }
            if let Some(ref s) = patch.ollama_base_url {
                let cleaned = s.trim().trim_end_matches('/').to_string();
                let val = if cleaned.is_empty() {
                    "http://127.0.0.1:11434".to_string()
                } else {
                    cleaned
                };
                upsert("ollama_base_url", Value::String(val))?;
            }
            if let Some(ref s) = patch.builtin_model_id {
                upsert("builtin_model_id", Value::String(s.trim().to_string()))?;
            }
            if let Some(b) = patch.admin_onboarding_completed {
                upsert("admin_onboarding_completed", Value::Bool(b))?;
            }
            if let Some(mins) = patch.doc_citation_ttl_minutes {
                upsert("doc_citation_ttl_minutes", Value::from(mins.clamp(0, 1440)))?;
            }
            if let Some(ref list) = patch.acp_agents {
                let cleaned = sanitize_acp_agents(list.clone());
                if let Ok(val) = serde_json::to_value(&cleaned) {
                    upsert("acp_agents", val)?;
                }
            }
            if let Some(ref map) = patch.provider_configs {
                let cleaned = sanitize_provider_configs(map.clone());
                if let Ok(val) = serde_json::to_value(&cleaned) {
                    upsert("provider_configs", val)?;
                }
            }
            if let Some(b) = patch.auto_cleanup_enabled {
                upsert("auto_cleanup_enabled", Value::Bool(b))?;
            }
            if let Some(days) = patch.log_retention_days {
                upsert("log_retention_days", Value::from(days.clamp(1, 90)))?;
            }
            if let Some(ts_clean) = patch.last_cleanup_at {
                if ts_clean.is_finite() && ts_clean >= 0.0 {
                    upsert("last_cleanup_at", Value::from(ts_clean))?;
                }
            }
            if let Some(ref avatar_url) = patch.user_avatar_url {
                upsert("user_avatar_url", Value::String(avatar_url.trim().to_string()))?;
            }
            if let Some(ref nick) = patch.default_user_nickname {
                upsert("default_user_nickname", Value::String(nick.trim().to_string()))?;
            }
            if let Some(ref policy) = patch.work_autonomy_policy {
                let normalized = ApprovalPolicy::from_str_lossy(policy).as_str().to_string();
                upsert("work_autonomy_policy", Value::String(normalized))?;
            }
            if let Some(ref mode) = patch.auto_distill_experience_mode {
                let normalized = normalize_auto_distill_experience_mode(mode).to_string();
                upsert("auto_distill_experience_mode", Value::String(normalized))?;
            }
            if let Some(ref sid) = patch.active_space_id {
                let cleaned = sid.trim();
                if !cleaned.is_empty() {
                    upsert("active_space_id", Value::String(cleaned.to_string()))?;
                }
            }
            if let Some(n) = patch.max_active_sessions {
                upsert("max_active_sessions", Value::from(n.clamp(1, 64)))?;
            }
            if let Some(n) = patch.default_agent_task_limit {
                upsert("default_agent_task_limit", Value::from(n.clamp(1, 32)))?;
            }
            if let Some(ref mode) = patch.interruption_recovery_mode {
                let normalized = normalize_interruption_recovery_mode(mode).to_string();
                upsert("interruption_recovery_mode", Value::String(normalized))?;
            }
            if let Some(ref wf_defaults) = patch.workflow_execution_defaults {
                let cleaned = WorkflowExecutionDefaults {
                    harness: wf_defaults.harness.trim().to_string(),
                    model: wf_defaults.model.trim().to_string(),
                    reasoning_effort: wf_defaults.reasoning_effort.trim().to_string(),
                };
                if let Ok(val) = serde_json::to_value(&cleaned) {
                    upsert("workflow_execution_defaults", val)?;
                }
            }
        }
        self.get(default_workspace)
    }
}

fn sanitize_provider_configs(
    items: HashMap<String, ProviderUserConfig>,
) -> HashMap<String, ProviderUserConfig> {
    let mut out = HashMap::new();
    for (raw_id, cfg) in items {
        let id = raw_id.trim().to_string();
        if id.is_empty() {
            continue;
        }
        let binary_path = cfg.binary_path.trim().to_string();
        let mut env = HashMap::new();
        for (raw_k, raw_v) in cfg.env {
            let k = raw_k.trim().to_string();
            let v = raw_v.trim().to_string();
            if !k.is_empty() && !v.is_empty() {
                env.insert(k, v);
            }
        }
        if !binary_path.is_empty() || !env.is_empty() {
            out.insert(id, ProviderUserConfig { binary_path, env });
        }
    }
    out
}

fn sanitize_acp_agents(items: Vec<AcpAgentConfig>) -> Vec<AcpAgentConfig> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let command = item.command.trim().to_string();
        if command.is_empty() {
            continue;
        }
        let label = {
            let trimmed = item.label.trim();
            if trimmed.is_empty() {
                command.clone()
            } else {
                trimmed.to_string()
            }
        };
        let raw_id = item.id.trim();
        let id = if !raw_id.is_empty() {
            raw_id.to_string()
        } else {
            let slug: String = label
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let trimmed_slug = slug.trim_matches('-').to_string();
            if trimmed_slug.is_empty() {
                format!("acp-{}", out.len() + 1)
            } else {
                trimmed_slug
            }
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let args: Vec<String> = item
            .args
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        out.push(AcpAgentConfig {
            id,
            label,
            command,
            args,
        });
    }
    out
}
