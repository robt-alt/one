pub mod calibration_feedback;
pub mod experience_distiller;
pub mod journal_scheduler;
pub mod journal_service;
pub mod milestone_service;
pub mod provider_activity;

pub use experience_distiller::ExperienceDistiller;
pub use journal_scheduler::JournalScheduler;
pub use journal_service::{ensure_rollover_handover_snapshot, JournalService};
pub use milestone_service::MilestoneService;
pub use provider_activity::{BackgroundCancelToken, ProviderActivityHub};

use std::future::Future;
use std::path::Path;

use crate::domain::settings::AppSettings;
use crate::infra::providers::adapter::ProbeContext;
use crate::infra::providers::registry::find_adapter;

/// Spawn a background memory task safely whether called inside an active Tokio worker
/// OR from a synchronous OS thread (such as Tauri's `.setup()` hook on the main thread).
pub(crate) fn spawn_memory_task<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        tauri::async_runtime::spawn(fut);
    }
}

/// Best-effort cleanup of a disposable external CLI session spawned by background memory jobs
/// (e.g. `self_fork`, Tier-2/3 delegate Stage Reports, or Milestone closing summary refinement).
/// Never deletes `protected_session_id` (such as a member's active main conversation session).
pub(crate) fn cleanup_disposable_cli_session(
    provider: &str,
    returned_session_id: &str,
    protected_session_id: &str,
    settings: &AppSettings,
    runtime_dir: Option<&Path>,
) {
    let sid = returned_session_id.trim();
    if sid.is_empty() || (!protected_session_id.trim().is_empty() && sid == protected_session_id.trim()) {
        return;
    }
    let Some(adapter) = find_adapter(provider) else {
        return;
    };
    let probe_ctx = ProbeContext {
        sidecar: None,
        runtime_dir,
        ollama_base_url: &settings.ollama_base_url,
        acp_agents: &settings.acp_agents,
        provider_configs: Some(&settings.provider_configs),
    };
    if adapter.delete_session(sid, &probe_ctx) {
        tracing::debug!(
            "[memory:cleanup] removed disposable `{}` session `{}`",
            provider,
            sid
        );
    }
}
