use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::time::Instant;

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::room::Room;
use crate::infra::providers::adapter::{TurnControl, TurnRequest};
use crate::infra::providers::registry::find_adapter;
use crate::infra::providers::usage_collector::{
    collect_local_session_usage_with_scope, parse_claude_stream_usage,
};
use crate::infra::providers::{LocalProviderContext, StreamCallback};

pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
/// Pass `0` to disable wall-clock turn timeout (used for Workbench runs so downstream harnesses
/// can execute multi-hour tasks and manage their own command/API timeouts until completion or user cancel).
pub const NO_TIMEOUT_SECS: u64 = 0;

/// Single-responsibility seam allowing provider turns to transparently route turns bound to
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

enum RegisteredDispatcher {
    Scoped {
        instance_id: String,
        weak: Weak<dyn RemoteTurnDispatcher>,
    },
    LegacyStrong(Arc<dyn RemoteTurnDispatcher>),
}

static GLOBAL_REMOTE_DISPATCHER: RwLock<Option<RegisteredDispatcher>> = RwLock::new(None);

/// Register the active `NodeHub` dispatcher scoped to `instance_id` using a `Weak` reference so
/// shutting down `CoreRuntime` deterministically releases `NodeHub` and its `Database` handle
/// (`T-P0-05` / `N-P1-01`).
pub fn register_remote_turn_dispatcher_scoped(
    instance_id: impl Into<String>,
    dispatcher: Weak<dyn RemoteTurnDispatcher>,
) {
    if let Ok(mut guard) = GLOBAL_REMOTE_DISPATCHER.write() {
        *guard = Some(RegisteredDispatcher::Scoped {
            instance_id: instance_id.into(),
            weak: dispatcher,
        });
    }
}

/// Unregister `instance_id` ONLY if it is still the active dispatcher (prevents a late teardown
/// of an older Core instance from clearing a freshly started Core instance).
pub fn unregister_remote_turn_dispatcher(instance_id: &str) {
    if let Ok(mut guard) = GLOBAL_REMOTE_DISPATCHER.write() {
        let matches_id = matches!(
            guard.as_ref(),
            Some(RegisteredDispatcher::Scoped { instance_id: cur, .. }) if cur == instance_id
        );
        if matches_id {
            *guard = None;
        }
    }
}

/// Register the active `NodeHub` dispatcher at process startup (legacy fallback).
pub fn register_remote_turn_dispatcher(dispatcher: Arc<dyn RemoteTurnDispatcher>) {
    if let Ok(mut guard) = GLOBAL_REMOTE_DISPATCHER.write() {
        *guard = Some(RegisteredDispatcher::LegacyStrong(dispatcher));
    }
}

fn current_remote_dispatcher() -> Option<Arc<dyn RemoteTurnDispatcher>> {
    GLOBAL_REMOTE_DISPATCHER
        .read()
        .ok()
        .and_then(|g| match g.as_ref() {
            Some(RegisteredDispatcher::Scoped { weak, .. }) => weak.upgrade(),
            Some(RegisteredDispatcher::LegacyStrong(arc)) => Some(arc.clone()),
            None => None,
        })
}

fn should_retry_fork_as_fresh(res: &ProviderTurnResult) -> bool {
    if res.returncode == 0 || !res.text.trim().is_empty() || res.outcome_unknown {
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
            | "provider.cancelled"
            | "provider.outcome_unknown"
            | "provider.session_unavailable"
            | "provider.send_permit_exhausted"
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

/// Legacy uncontrolled entry point retained strictly for backward-compatible unit tests.
/// All production model calls MUST use [`run_provider_turn_controlled`].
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
    run_provider_turn_inner(
        provider,
        agent,
        room,
        prompt,
        session_id,
        fork_from_session_id,
        recent_messages,
        timeout_secs,
        local_ctx,
        on_stream,
        false,
        None,
    )
    .await
}

/// Canonical controlled provider turn execution entry point (P0-8 / P0-9 / Slice 2A-3).
///
/// Propagates cooperative [`CancellationToken`], single-use [`SendPermit`], explicit `space_id`,
/// and `strict_session_mode` into every CLI, stdio bidirectional, and local HTTP adapter while
/// blocking blind post-prompt cold retries and silent cross-session fallbacks.
#[allow(clippy::too_many_arguments)]
pub async fn run_provider_turn_controlled(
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
    control: &TurnControl,
) -> ProviderTurnResult {
    run_provider_turn_inner(
        provider,
        agent,
        room,
        prompt,
        session_id,
        fork_from_session_id,
        recent_messages,
        timeout_secs,
        local_ctx,
        on_stream,
        control.strict_session_mode,
        Some(control),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_provider_turn_inner(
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
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> ProviderTurnResult {
    if control.is_some_and(TurnControl::is_cancelled) {
        return ProviderTurnResult::coded_error(
            session_id,
            130,
            "provider.cancelled",
            serde_json::json!({ "provider": provider }),
            format!("Provider `{provider}` turn cancelled before dispatch"),
        );
    }

    let target_node = agent.node_id.trim();
    if !target_node.is_empty() && !target_node.eq_ignore_ascii_case("local") {
        if let Some(dispatcher) = current_remote_dispatcher() {
            if target_node != dispatcher.local_node_id() {
                let remote_fut = dispatcher.dispatch_remote_turn(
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
                );
                if let Some(ctrl) = control {
                    let cancel_tok = ctrl.cancel.clone();
                    return tokio::select! {
                        biased;
                        _ = cancel_tok.cancelled() => ProviderTurnResult {
                            session_id: session_id.to_string(),
                            returncode: 130,
                            error: format!("Remote turn on node `{target_node}` cancelled"),
                            error_code: "provider.cancelled".to_string(),
                            error_params: serde_json::json!({ "node_id": target_node }),
                            outcome_unknown: true,
                            ..Default::default()
                        },
                        res = remote_fut => res,
                    };
                }
                return remote_fut.await;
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
    let started = Instant::now();
    let ttft_slot = Arc::new(AtomicU64::new(0));
    let wrap_stream = |inner: Option<StreamCallback>,
                       start_ts: Instant,
                       slot: Arc<AtomicU64>|
     -> Option<StreamCallback> {
        Some(Arc::new(move |prog| {
            if (!prog.text.trim().is_empty() || !prog.thinking.trim().is_empty())
                && slot.load(Ordering::Relaxed) == 0
            {
                let ms = start_ts.elapsed().as_millis().max(1) as u64;
                let _ = slot.compare_exchange(0, ms, Ordering::Relaxed, Ordering::Relaxed);
            }
            if let Some(ref cb) = inner {
                cb(prog);
            }
        }))
    };

    let mut res = adapter
        .run_turn(TurnRequest {
            agent,
            room,
            prompt,
            session_id,
            fork_from_session_id,
            recent_messages,
            timeout_secs,
            local_ctx,
            on_stream: wrap_stream(on_stream.clone(), started, ttft_slot.clone()),
            strict_session_mode,
            control,
        })
        .await;

    // P0-8: In `strict_session_mode`, NEVER enter the silent fork->fresh second turn retry;
    // the caller / SessionManager inspects the explicit error and decides whether to re-acquire.
    let mut active_started = started;
    let mut active_ttft = ttft_slot;
    if !strict_session_mode
        && attempting_fork
        && should_retry_fork_as_fresh(&res)
        && !control.is_some_and(TurnControl::is_cancelled)
    {
        tracing::warn!(
            "[provider:fork] `{}` fork from `{}` failed ({}); falling back to fresh session",
            provider,
            fork_from_session_id.trim(),
            res.error.trim()
        );
        active_started = Instant::now();
        active_ttft = Arc::new(AtomicU64::new(0));
        res = adapter
            .run_turn(TurnRequest {
                agent,
                room,
                prompt,
                session_id: "",
                fork_from_session_id: "",
                recent_messages,
                timeout_secs,
                local_ctx,
                on_stream: wrap_stream(on_stream, active_started, active_ttft.clone()),
                strict_session_mode: false,
                control,
            })
            .await;
    }

    // Post-turn normalized telemetry enrichment (TTFT, wall duration, and local transcript parsing
    // for providers whose wire stream omits full per-step / session token counts).
    let elapsed_ms = active_started.elapsed().as_millis() as u64;
    let measured_ttft = match active_ttft.load(Ordering::Relaxed) {
        0 => None,
        ms => Some(ms),
    };
    let prov_lower = provider.trim().to_ascii_lowercase();
    let needs_local_log = matches!(prov_lower.as_str(), "agy" | "qodercli")
        || (prov_lower == "codex"
            && (res.usage.is_none()
                || res.usage.as_ref().is_some_and(|u| u.session.is_none())))
        || (prov_lower == "claude" && res.usage.is_none() && res.raw_stdout.is_empty());
    if needs_local_log && !res.session_id.trim().is_empty() {
        let p_owned = prov_lower.clone();
        let sid_owned = res.session_id.trim().to_string();
        let rt_dir = local_ctx.and_then(|c| c.runtime_dir.clone());
        if let Ok(Some(local_u)) = tokio::task::spawn_blocking(move || {
            collect_local_session_usage_with_scope(&p_owned, &sid_owned, rt_dir.as_deref(), None)
        })
        .await
        {
            if let Some(ref mut existing) = res.usage {
                // Preserve wire-reported context_window / cost if local log lacked them.
                let mut merged = local_u;
                if merged.context_window.is_none() {
                    merged.context_window = existing.context_window;
                }
                if merged.cost_usd.is_none() {
                    merged.cost_usd = existing.cost_usd;
                }
                *existing = merged;
            } else {
                res.usage = Some(local_u);
            }
        }
    } else if prov_lower == "claude" && res.usage.is_none() && !res.raw_stdout.is_empty() {
        res.usage = parse_claude_stream_usage(&res.raw_stdout);
    }

    if let Some(ref mut u) = res.usage {
        if u.provider.is_empty() {
            u.provider = provider.to_string();
        }
        if u.model.is_empty() && !agent.model.trim().is_empty() {
            u.model = agent.model.trim().to_string();
        }
        u.duration_ms = elapsed_ms;
        if u.ttft_ms.is_none() {
            u.ttft_ms = measured_ttft;
        }
        u.normalize();
    }

    res
}

#[cfg(test)]
#[path = "controlled_turn_tests.rs"]
mod controlled_turn_tests;
