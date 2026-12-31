pub mod acp_client;
pub mod adapter;
pub mod adapters;
pub mod builtin_local;
pub mod catalog;
pub mod claude_control;
pub mod claude_home;
pub mod cli_executor;
pub mod cli_locator;
pub mod codex_app_server;
pub mod codex_home;
pub mod installer;
pub mod ollama;
pub mod output_parser;
pub mod process_runner;
pub mod registry;
pub mod runtime_pool;
pub mod session_cleanup;
pub(crate) mod stdio_rpc;
pub mod stream_decoder;
pub mod usage_collector;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::domain::activity::ExecutionStep;
use crate::domain::runtime_interaction::{
    RuntimeInteractionContext, RuntimeInteractionHandler,
};
use crate::domain::settings::{AcpAgentConfig, ProviderUserConfig};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::PlatformMcpMount;

/// Incremental progress snapshot pushed while a provider turn is streaming.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StreamProgress {
    pub text: String,
    pub thinking: String,
    pub activity: String,
    /// Optional structured execution step delta emitted when a tool/command/edit starts or finishes.
    pub step_update: Option<ExecutionStep>,
    /// Optional provider-native session/thread ID discovered as soon as the CLI/ACP session opens.
    /// Callers persist it immediately so mid-turn interruption or app restart can resume seamlessly.
    pub session_id: Option<String>,
}

/// Callback invoked by providers as live text or tool/thinking activity arrives.
pub type StreamCallback = Arc<dyn Fn(StreamProgress) + Send + Sync>;

/// Runtime context supplied to [`adapter::ProviderAdapter::run_turn`] for CLI, local HTTP & ACP providers.
#[derive(Clone)]
pub struct LocalProviderContext {
    pub sidecar: BuiltinSidecarManager,
    pub runtime_dir: Option<PathBuf>,
    pub ollama_base_url: String,
    pub builtin_default_model: String,
    pub acp_agents: Vec<AcpAgentConfig>,
    pub provider_configs: HashMap<String, ProviderUserConfig>,
    /// Pre-serialized JSON Schema string preserving exact property order.
    pub json_schema: Option<String>,
    /// Optional per-turn loopback One Platform MCP mount (server name, scoped URL, exact tool allowlist).
    pub platform_mcp: Option<PlatformMcpMount>,
    /// Optional provider-agnostic interactive approval / user-input bridge for bidirectional CLI/ACP harnesses.
    pub interaction_handler: Option<Arc<dyn RuntimeInteractionHandler>>,
    /// Caller metadata (`room_id`, `order_id`, `unit_id`, `agent_id`, `agent_name`) attached to emitted prompts.
    pub interaction_ctx: Option<RuntimeInteractionContext>,
    /// Optional shared persistent subprocess pool reused across multi-turn chat slots.
    pub runtime_pool: Option<Arc<runtime_pool::PersistentRuntimePool>>,
    /// Optional canonical slot key (e.g. `slot:chat:{room_id}:{agent_id}`) opting this turn into
    /// persistent subprocess reuse. Left `None` for ephemeral Workbench, Admin, and memory jobs.
    pub persistent_slot_key: Option<String>,
}
