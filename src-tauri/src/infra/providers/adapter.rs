use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::{
    ProviderAuthSpec, ProviderCapabilities, ProviderCatalog, ProviderInstallSpec,
    ProviderTurnResult,
};
use crate::domain::usage::TurnUsage;
use crate::domain::room::Room;
use crate::domain::settings::{AcpAgentConfig, ProviderUserConfig};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::{LocalProviderContext, StreamCallback};
use crate::sessions::{OpenedSession, SendPermit};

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

/// Abort reason returned by [`TurnControl::authorize_prompt_send`] BEFORE any prompt bytes
/// are transmitted over the provider transport (P0-8 / P0-9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnAbortReason {
    Cancelled,
    HandshakeRejected(String),
    PermitAlreadyConsumed,
}

impl TurnAbortReason {
    pub fn into_turn_result(self, session_id: &str) -> ProviderTurnResult {
        match self {
            Self::Cancelled => ProviderTurnResult::coded_error(
                session_id,
                130,
                "provider.cancelled",
                serde_json::json!({}),
                "Turn cancelled before prompt transmission",
            ),
            Self::HandshakeRejected(detail) => ProviderTurnResult::coded_error(
                session_id,
                1,
                "provider.session_unavailable",
                serde_json::json!({ "detail": detail }),
                detail,
            ),
            Self::PermitAlreadyConsumed => ProviderTurnResult::coded_error(
                session_id,
                1,
                "provider.send_permit_exhausted",
                serde_json::json!({}),
                "SendPermit for this controlled turn was already consumed; duplicate send blocked",
            ),
        }
    }
}

/// Handshake verification callback invoked after opening/verifying the native session and
/// immediately before sending the business prompt body (P0-8).
pub type SessionHandshakeCallback =
    Arc<dyn Fn(OpenedSession) -> Result<Option<SendPermit>, String> + Send + Sync>;

/// Per-turn execution control envelope threaded from `run_provider_turn_controlled` into every
/// provider transport (P0-8 / P0-9).
pub struct TurnControl {
    pub turn_id: String,
    pub space_id: String,
    pub strict_session_mode: bool,
    pub cancel: CancellationToken,
    pub mcp_scope_turn_id: Option<String>,
    send_permit: Mutex<Option<SendPermit>>,
    prompt_sent: AtomicBool,
    on_session_opened: Option<SessionHandshakeCallback>,
}

impl TurnControl {
    /// Construct a strict controlled-turn envelope (`strict_session_mode = true`) bound to an
    /// explicit `turn_id`, `space_id`, and cooperative `CancellationToken`.
    pub fn new(
        turn_id: impl Into<String>,
        space_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            turn_id: turn_id.into(),
            space_id: space_id.into(),
            strict_session_mode: true,
            cancel,
            mcp_scope_turn_id: None,
            send_permit: Mutex::new(None),
            prompt_sent: AtomicBool::new(false),
            on_session_opened: None,
        }
    }

    /// Construct a strict controlled turn using a fresh standalone cancellation token.
    pub fn standalone(turn_id: impl Into<String>, space_id: impl Into<String>) -> Self {
        Self::new(turn_id, space_id, CancellationToken::new())
    }

    pub fn with_send_permit(self, permit: SendPermit) -> Self {
        if let Ok(mut guard) = self.send_permit.lock() {
            *guard = Some(permit);
        }
        self
    }

    pub fn with_mcp_scope_turn_id(mut self, scope_turn_id: impl Into<String>) -> Self {
        let trimmed = scope_turn_id.into();
        if !trimmed.trim().is_empty() {
            self.mcp_scope_turn_id = Some(trimmed);
        }
        self
    }

    pub fn with_session_handshake(mut self, cb: SessionHandshakeCallback) -> Self {
        self.on_session_opened = Some(cb);
        self
    }

    pub fn with_strict_session_mode(mut self, strict: bool) -> Self {
        self.strict_session_mode = strict;
        self
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn was_prompt_sent(&self) -> bool {
        self.prompt_sent.load(Ordering::Acquire)
    }

    /// Single-use prompt transmission gate (P0-8).
    ///
    /// Every controlled transport MUST call this immediately before writing business prompt bytes:
    /// 1. Aborts immediately if `cancel` is already triggered.
    /// 2. Invokes `on_session_opened` handshake callback (if attached) and captures any returned `SendPermit`.
    /// 3. Re-checks `cancel` after handshake.
    /// 4. Consumes `SendPermit` exactly once and latches `prompt_sent = true`, making any second
    ///    write attempt on the same controlled turn structurally impossible.
    pub fn authorize_prompt_send(&self, opened: OpenedSession) -> Result<(), TurnAbortReason> {
        if self.cancel.is_cancelled() {
            return Err(TurnAbortReason::Cancelled);
        }
        if let Some(ref cb) = self.on_session_opened {
            match cb(opened) {
                Ok(Some(permit)) => {
                    if let Ok(mut guard) = self.send_permit.lock() {
                        *guard = Some(permit);
                    }
                }
                Ok(None) => {}
                Err(reason) => return Err(TurnAbortReason::HandshakeRejected(reason)),
            }
        }
        if self.cancel.is_cancelled() {
            return Err(TurnAbortReason::Cancelled);
        }
        if let Ok(mut guard) = self.send_permit.lock() {
            if let Some(ref mut permit) = *guard {
                if !permit.consume() {
                    return Err(TurnAbortReason::PermitAlreadyConsumed);
                }
            }
        }
        if self.strict_session_mode
            && self
                .prompt_sent
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err(TurnAbortReason::PermitAlreadyConsumed);
        }
        self.prompt_sent.store(true, Ordering::Release);
        Ok(())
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
    /// Enforces P0-8 strict session verification and disables silent post-prompt retries/fallbacks.
    pub strict_session_mode: bool,
    /// Optional per-turn execution control envelope (`CancellationToken`, `SendPermit`, `space_id`).
    pub control: Option<&'a TurnControl>,
}

impl<'a> TurnRequest<'a> {
    /// Resolve explicit space ownership for this turn (preferring `control.space_id` over `room.space_id`).
    pub fn effective_space_id(&self) -> &str {
        if let Some(ctrl) = self.control {
            let sid = ctrl.space_id.trim();
            if !sid.is_empty() {
                return sid;
            }
        }
        self.room.space_id.trim()
    }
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

    /// Best-effort post-turn usage enrichment from provider-local session transcripts when the
    /// wire protocol did not emit complete telemetry. Driven by adapter capability rather than
    /// hardcoded provider branches in `usage_collector.rs`.
    fn collect_local_session_usage(
        &self,
        _session_id: &str,
        _runtime_dir: Option<&Path>,
        _preferred_isolation_dir: Option<&Path>,
    ) -> Option<TurnUsage> {
        None
    }

    fn run_turn<'a>(&'a self, req: TurnRequest<'a>) -> BoxFuture<'a, ProviderTurnResult>;
}
