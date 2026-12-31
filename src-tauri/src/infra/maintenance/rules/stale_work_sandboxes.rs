use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::domain::maintenance::{CleanupRuleEstimate, CleanupRuleOutcome};
use crate::infra::maintenance::rule::{CleanupRule, MaintenanceContext};
use crate::infra::maintenance::storage_stats::dir_footprint;
use crate::infra::sqlite::work_repo::WorkRepo;

fn collect_stale_unit_dirs(
    root: &Path,
    active_unit_ids: &std::collections::HashSet<String>,
    grace_secs: u64,
    precomputed: Option<&HashMap<PathBuf, (u64, u64)>>,
    out: &mut Vec<(PathBuf, u64)>,
) {
    let Ok(project_dirs) = std::fs::read_dir(root) else {
        return;
    };
    for proj_entry in project_dirs.flatten() {
        let proj_path = proj_entry.path();
        if !proj_path.is_dir() {
            continue;
        }
        let Ok(unit_dirs) = std::fs::read_dir(&proj_path) else {
            continue;
        };
        for unit_entry in unit_dirs.flatten() {
            let unit_path = unit_entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&unit_path) else {
                continue;
            };
            if !meta.is_dir() {
                continue;
            }
            let unit_id = unit_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if unit_id.is_empty() || active_unit_ids.contains(&unit_id) {
                continue;
            }
            if MaintenanceContext::is_older_than(meta.modified().ok(), grace_secs) {
                let bytes = precomputed
                    .and_then(|map| map.get(&unit_path).map(|(b, _)| *b))
                    .unwrap_or_else(|| dir_footprint(&unit_path).0);
                out.push((unit_path, bytes));
            }
        }
    }
}

/// Safely reclaims orphaned / delivered WorkOrder sandboxes (`AppData/worktrees` & `AppData/sandboxes`)
/// while strictly protecting every active (non-terminal) work unit.
pub struct StaleWorkSandboxesRule;

impl CleanupRule for StaleWorkSandboxesRule {
    fn id(&self) -> &'static str {
        "stale_work_sandboxes"
    }

    fn scan(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleEstimate {
        let Ok(active_ids) = WorkRepo::new(ctx.db.clone()).active_unit_ids_checked() else {
            tracing::warn!("[maintenance] stale_work_sandboxes scan aborted: protected unit query failed");
            return CleanupRuleEstimate {
                rule_id: self.id().to_string(),
                item_count: 0,
                reclaimable_bytes: 0,
            };
        };
        let mut targets = Vec::new();
        collect_stale_unit_dirs(
            &ctx.paths.worktrees_dir,
            &active_ids,
            ctx.temp_grace_secs,
            ctx.sandbox_unit_footprints,
            &mut targets,
        );
        collect_stale_unit_dirs(
            &ctx.paths.sandboxes_dir,
            &active_ids,
            ctx.temp_grace_secs,
            ctx.sandbox_unit_footprints,
            &mut targets,
        );
        let bytes = targets.iter().map(|(_, b)| *b).sum();
        CleanupRuleEstimate {
            rule_id: self.id().to_string(),
            item_count: targets.len() as u64,
            reclaimable_bytes: bytes,
        }
    }

    fn clean(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleOutcome {
        let repo = WorkRepo::new(ctx.db.clone());
        let Ok(active_ids) = repo.active_unit_ids_checked() else {
            tracing::warn!("[maintenance] stale_work_sandboxes clean aborted: protected unit query failed");
            return CleanupRuleOutcome {
                rule_id: self.id().to_string(),
                removed_count: 0,
                freed_bytes: 0,
                skipped_reason: "protected_unit_query_failed".to_string(),
            };
        };
        let mut targets = Vec::new();
        collect_stale_unit_dirs(
            &ctx.paths.worktrees_dir,
            &active_ids,
            ctx.temp_grace_secs,
            ctx.sandbox_unit_footprints,
            &mut targets,
        );
        collect_stale_unit_dirs(
            &ctx.paths.sandboxes_dir,
            &active_ids,
            ctx.temp_grace_secs,
            ctx.sandbox_unit_footprints,
            &mut targets,
        );

        let mut removed = 0u64;
        let mut freed = 0u64;
        for (path, bytes) in targets {
            // N-P1-07: Re-verify protection immediately prior to removing each directory so any
            // newly claimed attempt or unresolved delivery operation is never deleted mid-flight.
            let unit_id = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let Ok(rechecked) = repo.active_unit_ids_checked() else {
                return CleanupRuleOutcome {
                    rule_id: self.id().to_string(),
                    removed_count: removed,
                    freed_bytes: freed,
                    skipped_reason: "protected_unit_recheck_failed".to_string(),
                };
            };
            if unit_id.is_empty() || rechecked.contains(&unit_id) {
                continue;
            }
            if std::fs::remove_dir_all(&path).is_ok() {
                removed += 1;
                freed = freed.saturating_add(bytes);
            }
        }
        CleanupRuleOutcome {
            rule_id: self.id().to_string(),
            removed_count: removed,
            freed_bytes: freed,
            skipped_reason: String::new(),
        }
    }
}
