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

/// Execute one isolated provider turn by dispatching to the registered [`ProviderAdapter`].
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
    let Some(adapter) = find_adapter(provider) else {
        return ProviderTurnResult::coded_error(
            session_id,
            1,
            "provider.unsupported",
            serde_json::json!({ "provider": provider }),
            format!("Unsupported provider: {provider}"),
        );
    };

    adapter
        .run_turn(TurnRequest {
            agent,
            room,
            prompt,
            session_id,
            fork_from_session_id,
            recent_messages,
            timeout_secs,
            local_ctx,
            on_stream,
        })
        .await
}
