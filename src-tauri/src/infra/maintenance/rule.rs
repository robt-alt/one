use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::domain::maintenance::{CleanupRuleEstimate, CleanupRuleOutcome};
use crate::infra::sqlite::Database;
use crate::shared::paths::AppPaths;

/// Default grace period before an unreferenced upload file is treated as an orphan (24 hours).
pub const DEFAULT_ORPHAN_GRACE_SECS: u64 = 24 * 60 * 60;
/// Default grace period before stale `.part` / temp leftovers are removed (6 hours).
pub const DEFAULT_TEMP_GRACE_SECS: u64 = 6 * 60 * 60;

/// Shared context passed to every registered [`CleanupRule`] during scan and clean passes.
pub struct MaintenanceContext<'a> {
    pub paths: &'a AppPaths,
    pub db: &'a Database,
    pub log_retention_days: u64,
    pub orphan_grace_secs: u64,
    pub temp_grace_secs: u64,
    pub user_avatar_url: &'a str,
    /// When true, active download/install temp files are skipped to avoid mid-flight interference.
    pub active_transfers: bool,
    /// Optional precomputed `(bytes, item_count)` map for unit directories under `worktrees/` and
    /// `sandboxes/` so `StaleWorkSandboxesRule` reuses `storage_stats` instead of walking them twice.
    pub sandbox_unit_footprints: Option<&'a HashMap<PathBuf, (u64, u64)>>,
}

impl<'a> MaintenanceContext<'a> {
    pub fn is_older_than(modified: Option<SystemTime>, grace_secs: u64) -> bool {
        if grace_secs == 0 {
            return true;
        }
        let Some(mtime) = modified else {
            return false;
        };
        SystemTime::now()
            .duration_since(mtime)
            .map(|age| age >= Duration::from_secs(grace_secs))
            .unwrap_or(false)
    }
}

/// Open-Closed plugin contract for all maintenance cleanup rules.
/// Adding a new cleanup rule (e.g., future P2 stale worktrees) only requires implementing
/// this trait in `rules/<name>.rs` and registering one entry in `registry.rs`.
pub trait CleanupRule: Send + Sync {
    fn id(&self) -> &'static str;

    /// Read-only scan estimating item count & reclaimable bytes without mutating disk or DB.
    fn scan(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleEstimate;

    /// Execute safe cleanup and return actual items removed & bytes reclaimed.
    fn clean(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleOutcome;
}
