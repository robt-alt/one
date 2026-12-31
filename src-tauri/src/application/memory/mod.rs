pub mod calibration_feedback;
pub mod experience_distiller;
pub mod journal_scheduler;
pub mod journal_service;
pub mod milestone_service;
pub mod provider_activity;
pub mod skill_evolution;

pub use experience_distiller::ExperienceDistiller;
pub use journal_scheduler::JournalScheduler;
pub use journal_service::{ensure_rollover_handover_snapshot, JournalService};
pub use milestone_service::MilestoneService;
pub use provider_activity::{BackgroundCancelToken, ProviderActivityHub};
pub use skill_evolution::{
    apply_p1_skill_evolution_schema, AdoptSkillDraftInput, AdoptSkillDraftResult,
    DraftEvidenceRef, ExplicitSkillSaveInput, ExplicitSkillSaveResult, SkillDiffLine,
    SkillDraftDiffPreview, SkillDraftProposalOutcome, SkillEvolutionDraft, SkillEvolutionService,
    VerifiedMethodReport,
};

use std::collections::HashSet;
use std::future::Future;
use std::path::Path;

use crate::domain::settings::AppSettings;
use crate::infra::providers::session_cleanup::cleanup_ephemeral_provider_session;

/// Spawn a background memory task safely whether called inside an active Tokio worker
/// OR from a synchronous OS thread (such as Tauri's `.setup()` hook on the main thread).
pub(crate) fn spawn_memory_task<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    crate::shared::runtime::spawn_bg(fut);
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
    let mut protected = HashSet::new();
    let prot = protected_session_id.trim();
    if !prot.is_empty() {
        protected.insert(prot.to_string());
    }
    if cleanup_ephemeral_provider_session(provider, returned_session_id, &protected, settings, runtime_dir) {
        tracing::debug!(
            "[memory:cleanup] removed disposable `{}` session `{}`",
            provider,
            returned_session_id.trim()
        );
    }
}
