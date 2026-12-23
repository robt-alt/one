use std::path::{Path, PathBuf};

use crate::domain::maintenance::{CleanupRuleEstimate, CleanupRuleOutcome};
use crate::infra::maintenance::rule::{CleanupRule, MaintenanceContext};
use crate::infra::maintenance::storage_stats::dir_footprint;

struct StaleTarget {
    path: PathBuf,
    is_dir: bool,
    bytes: u64,
}

fn collect_part_files(dir: &Path, grace_secs: u64, out: &mut Vec<StaleTarget>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.ends_with(".part") {
            continue;
        }
        if MaintenanceContext::is_older_than(meta.modified().ok(), grace_secs) {
            out.push(StaleTarget {
                path,
                is_dir: false,
                bytes: meta.len(),
            });
        }
    }
}

fn find_stale_temp_targets(ctx: &MaintenanceContext<'_>) -> Vec<StaleTarget> {
    if ctx.active_transfers {
        return Vec::new();
    }
    let mut targets = Vec::new();

    // 1. Stale `.part` files left behind by interrupted model/engine downloads
    collect_part_files(&ctx.paths.models_dir, ctx.temp_grace_secs, &mut targets);
    collect_part_files(&ctx.paths.runtime_dir, ctx.temp_grace_secs, &mut targets);

    // 2. Stale `.removing-*` staging directories left behind by interrupted CLI uninstalls
    let cli_root = ctx.paths.runtime_dir.join("cli");
    if let Ok(entries) = std::fs::read_dir(&cli_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with(".removing-")
                && MaintenanceContext::is_older_than(meta.modified().ok(), ctx.temp_grace_secs)
            {
                let (bytes, _) = dir_footprint(&path);
                targets.push(StaleTarget {
                    path,
                    is_dir: meta.is_dir(),
                    bytes,
                });
            }
        }
    }

    // 3. Stale One temp artifacts in OS temp dir (interrupted codex temp dirs & login scripts)
    let os_tmp = std::env::temp_dir();
    if let Ok(entries) = std::fs::read_dir(&os_tmp) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let is_one_temp = (name.starts_with("one-cli-login-") && name.ends_with(".command"))
                || name.starts_with("agent_chat_codex_");
            if !is_one_temp {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if MaintenanceContext::is_older_than(meta.modified().ok(), ctx.temp_grace_secs.max(60)) {
                let (bytes, _) = dir_footprint(&path);
                targets.push(StaleTarget {
                    path,
                    is_dir: meta.is_dir(),
                    bytes,
                });
            }
        }
    }

    targets
}

/// Cleans stale `.part` downloads, `.removing-*` CLI trash dirs, and orphaned OS temp artifacts.
pub struct StaleTempFilesRule;

impl CleanupRule for StaleTempFilesRule {
    fn id(&self) -> &'static str {
        "stale_temp_files"
    }

    fn scan(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleEstimate {
        let targets = find_stale_temp_targets(ctx);
        let bytes = targets.iter().map(|t| t.bytes).sum();
        CleanupRuleEstimate {
            rule_id: self.id().to_string(),
            item_count: targets.len() as u64,
            reclaimable_bytes: bytes,
        }
    }

    fn clean(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleOutcome {
        if ctx.active_transfers {
            return CleanupRuleOutcome {
                rule_id: self.id().to_string(),
                removed_count: 0,
                freed_bytes: 0,
                skipped_reason: "active_transfers".to_string(),
            };
        }
        let targets = find_stale_temp_targets(ctx);
        let mut removed = 0u64;
        let mut freed = 0u64;
        for t in targets {
            let ok = if t.is_dir {
                std::fs::remove_dir_all(&t.path).is_ok()
            } else {
                std::fs::remove_file(&t.path).is_ok()
            };
            if ok {
                removed += 1;
                freed = freed.saturating_add(t.bytes);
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
