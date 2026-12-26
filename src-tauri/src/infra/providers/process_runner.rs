use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::room::Room;
use crate::infra::providers::adapter::TurnRequest;
use crate::infra::providers::registry::find_adapter;
use crate::infra::providers::{LocalProviderContext, StreamCallback};

pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
/// Pass `0` to disable wall-clock turn timeout (used for Workbench runs so downstream harnesses
/// can execute multi-hour tasks and manage their own command/API timeouts until completion or user cancel).
pub const NO_TIMEOUT_SECS: u64 = 0;

/// Single-responsibility seam allowing `run_provider_turn` to transparently route turns bound to
/// a remote machine (`agent.node_id`) over the Hub's live edge-node WebSocket mesh while keeping
/// all local orchestration, streaming, huddles, and work orders 100% unchanged.
pub trait RemoteTurnDispatcher: Send + Sync {
    fn local_node_id(&self) -> &str;

    #[allow(clippy::too_many_arguments)]
    fn dispatch_remote_turn(
        &self,
        node_id: String,
        provider: String,
        agent: Agent,
        room: Room,
        prompt: String,
        session_id: String,
        fork_from_session_id: String,
        recent_messages: Vec<Message>,
        timeout_secs: u64,
        on_stream: Option<StreamCallback>,
    ) -> Pin<Box<dyn Future<Output = ProviderTurnResult> + Send>>;
}

static GLOBAL_REMOTE_DISPATCHER: RwLock<Option<Arc<dyn RemoteTurnDispatcher>>> = RwLock::new(None);

/// Register the active `NodeHub` dispatcher at process startup (desktop or `one-daemon`).
pub fn register_remote_turn_dispatcher(dispatcher: Arc<dyn RemoteTurnDispatcher>) {
    if let Ok(mut guard) = GLOBAL_REMOTE_DISPATCHER.write() {
        *guard = Some(dispatcher);
    }
}

/// Clear the global remote dispatcher (used by isolated tests).
pub fn clear_remote_turn_dispatcher() {
    if let Ok(mut guard) = GLOBAL_REMOTE_DISPATCHER.write() {
        *guard = None;
    }
}

fn current_remote_dispatcher() -> Option<Arc<dyn RemoteTurnDispatcher>> {
    GLOBAL_REMOTE_DISPATCHER
        .read()
        .ok()
        .and_then(|g| g.clone())
}

fn should_retry_fork_as_fresh(res: &ProviderTurnResult) -> bool {
    if res.returncode == 0 || !res.text.trim().is_empty() {
        return false;
    }
    if matches!(
        res.error_code.as_str(),
        "provider.cli_not_found"
            | "provider.unsupported"
            | "provider.auth_required"
            | "provider.acp_cli_not_found"
            | "provider.acp_executable_not_found"
            | "provider.acp_command_empty"
            | "remote.node_offline"
    ) {
        return false;
    }
    let lower = res.error.to_ascii_lowercase();
    !lower.contains("cancel")
        && !lower.contains("abort")
        && !lower.contains("timed out")
        && !lower.contains("timeout")
        && !lower.contains("authentication required")
}

/// Execute one isolated provider turn locally, or transparently dispatch it to a joined remote
/// computer when `agent.node_id` points to a non-local edge node.
#[allow(clippy::too_many_arguments)]
pub async fn run_provider_turn(
    provider: &str,
    agent: &Agent,
    room: &Room,
    prompt: &str,
    session_id: &str,
    fork_from_session_id: &str,
    recent_messages: &[Message],
    timeout_secs: u64,
    local_ctx: Option<&LocalProviderContext>,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    let target_node = agent.node_id.trim();
    if !target_node.is_empty() && !target_node.eq_ignore_ascii_case("local") {
        if let Some(dispatcher) = current_remote_dispatcher() {
            if target_node != dispatcher.local_node_id() {
                return dispatcher
                    .dispatch_remote_turn(
                        target_node.to_string(),
                        provider.to_string(),
                        agent.clone(),
                        room.clone(),
                        prompt.to_string(),
                        session_id.to_string(),
                        fork_from_session_id.to_string(),
                        recent_messages.to_vec(),
                        timeout_secs,
                        on_stream,
                    )
                    .await;
            }
        } else {
            return ProviderTurnResult::coded_error(
                session_id,
                1,
                "remote.node_offline",
                serde_json::json!({ "node_id": target_node }),
                format!("Remote host node `{target_node}` is offline or not connected"),
            );
        }
    }

    let Some(adapter) = find_adapter(provider) else {
        return ProviderTurnResult::coded_error(
            session_id,
            1,
            "provider.unsupported",
            serde_json::json!({ "provider": provider }),
            format!("Unsupported provider: {provider}"),
        );
    };

    let attempting_fork = session_id.trim().is_empty() && !fork_from_session_id.trim().is_empty();
    let res = adapter
        .run_turn(TurnRequest {
            agent,
            room,
            prompt,
            session_id,
            fork_from_session_id,
            recent_messages,
            timeout_secs,
            local_ctx,
            on_stream: on_stream.clone(),
        })
        .await;

    // Universal cross-CLI fork fallback: if a native session fork fails before producing any
    // response (e.g., cross-worktree CWD mismatch or expired parent session on Claude/Codex/Qoder),
    // transparently retry once with a fresh session so execution never stalls.
    if attempting_fork && should_retry_fork_as_fresh(&res) {
        tracing::warn!(
            "[provider:fork] `{}` fork from `{}` failed ({}); falling back to fresh session",
            provider,
            fork_from_session_id.trim(),
            res.error.trim()
        );
        return adapter
            .run_turn(TurnRequest {
                agent,
                room,
                prompt,
                session_id: "",
                fork_from_session_id: "",
                recent_messages,
                timeout_secs,
                local_ctx,
                on_stream,
            })
            .await;
    }

    res
}
