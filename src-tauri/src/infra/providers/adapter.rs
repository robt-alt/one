use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::{
    ProviderAuthSpec, ProviderCapabilities, ProviderCatalog, ProviderInstallSpec,
    ProviderTurnResult,
};
use crate::domain::room::Room;
use crate::domain::settings::{AcpAgentConfig, ProviderUserConfig};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::{LocalProviderContext, StreamCallback};

/// Heap-allocated async result returned by [`ProviderAdapter::run_turn`] without extra crate dependencies.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Static identity & presentation metadata owned by each provider adapter.
#[derive(Debug, Clone, Copy)]
pub struct ProviderMeta {
    pub id: &'static str,
    pub label: &'static str,
    pub cli: &'static str,
    pub description: &'static str,
    pub accent: &'static str,
    pub default_emoji: &'static str,
}

/// Environment/runtime configuration passed to adapters when probing availability or loading catalogs.
#[derive(Clone, Copy)]
pub struct ProbeContext<'a> {
    pub sidecar: Option<&'a BuiltinSidecarManager>,
    pub runtime_dir: Option<&'a Path>,
    pub ollama_base_url: &'a str,
    pub acp_agents: &'a [AcpAgentConfig],
    pub provider_configs: Option<&'a HashMap<String, ProviderUserConfig>>,
}

impl<'a> ProbeContext<'a> {
    pub fn default_loopback() -> Self {
        Self {
            sidecar: None,
            runtime_dir: None,
            ollama_base_url: crate::infra::providers::ollama::DEFAULT_OLLAMA_URL,
            acp_agents: &[],
            provider_configs: None,
        }
    }

    pub fn user_config(&self, provider_id: &str) -> Option<&'a ProviderUserConfig> {
        self.provider_configs.and_then(|m| m.get(provider_id))
    }

    pub fn custom_binary_path(&self, provider_id: &str) -> &'a str {
        self.user_config(provider_id)
            .map(|c| c.binary_path.as_str())
            .unwrap_or("")
    }

    pub fn env_value(&self, provider_id: &str, key: &str) -> Option<String> {
        if let Some(cfg) = self.user_config(provider_id) {
            if let Some(val) = cfg.env.get(key) {
                if !val.trim().is_empty() {
                    return Some(val.trim().to_string());
                }
            }
        }
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
}

/// Availability & auth probe result produced by a single [`ProviderAdapter`].
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    pub available: bool,
    pub installed: bool,
    /// `"ready"` | `"needs_auth"` | `"not_installed"` | `"unknown"`
    pub auth_status: String,
    pub auth_detail: String,
    pub managed_install: bool,
    pub resolved_path: String,
}

impl Default for ProbeOutcome {
    fn default() -> Self {
        Self {
            available: false,
            installed: false,
            auth_status: "not_installed".to_string(),
            auth_detail: String::new(),
            managed_install: false,
            resolved_path: String::new(),
        }
    }
}

impl ProbeOutcome {
    pub fn ready(resolved_path: String, managed_install: bool, auth_detail: impl Into<String>) -> Self {
        Self {
            available: true,
            installed: true,
            auth_status: "ready".to_string(),
            auth_detail: auth_detail.into(),
            managed_install,
            resolved_path,
        }
    }

    pub fn needs_auth(
        resolved_path: String,
        managed_install: bool,
        auth_detail: impl Into<String>,
    ) -> Self {
        Self {
            available: false,
            installed: true,
            auth_status: "needs_auth".to_string(),
            auth_detail: auth_detail.into(),
            managed_install,
            resolved_path,
        }
    }
}

/// Self-contained execution payload passed to [`ProviderAdapter::run_turn`].
pub struct TurnRequest<'a> {
    pub agent: &'a Agent,
    pub room: &'a Room,
    pub prompt: &'a str,
    pub session_id: &'a str,
    pub fork_from_session_id: &'a str,
    pub recent_messages: &'a [Message],
    pub timeout_secs: u64,
    pub local_ctx: Option<&'a LocalProviderContext>,
    pub on_stream: Option<StreamCallback>,
}

/// Capability-driven plugin contract implemented by every CLI / HTTP / protocol provider.
///
/// Adding a new provider only requires implementing this trait in `adapters/<name>.rs`
/// and registering one static reference in `registry.rs`.
pub trait ProviderAdapter: Send + Sync {
    fn meta(&self) -> ProviderMeta;

    fn capabilities(&self) -> ProviderCapabilities;

    /// Declarative installation capability consumed by the generic installer & setup UI.
    fn install_spec(&self) -> Option<ProviderInstallSpec> {
        None
    }

    /// Declarative auth & binary override capability consumed by the generic setup UI & login runner.
    fn auth_spec(&self) -> Option<ProviderAuthSpec> {
        None
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome;

    fn load_catalog(&self, ctx: &ProbeContext<'_>) -> ProviderCatalog;

    /// Cache key for catalog TTL lookup; override when catalog depends on an external endpoint.
    fn catalog_cache_key(&self, _ctx: &ProbeContext<'_>) -> String {
        self.meta().id.to_string()
    }

    /// Translate UI `(model, effort)` selection into concrete provider arguments.
    fn resolve_model_args(
        &self,
        model: &str,
        effort: &str,
        _ctx: &ProbeContext<'_>,
    ) -> (String, String) {
        (model.trim().to_string(), effort.trim().to_ascii_lowercase())
    }

    /// Best-effort deletion of a single external CLI session created exclusively by One
    /// (invoked when dissolving a chat room). Implementations MUST strictly validate `session_id`
    /// and never delete directories or user-imported conversations.
    /// Returns `true` if a matching external session was cleaned up.
    fn delete_session(&self, _session_id: &str, _ctx: &ProbeContext<'_>) -> bool {
        false
    }

    fn run_turn<'a>(&'a self, req: TurnRequest<'a>) -> BoxFuture<'a, ProviderTurnResult>;
}
