use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::SystemTime;

use crate::domain::maintenance::{CleanupRuleEstimate, CleanupRuleOutcome};
use crate::infra::maintenance::rule::{CleanupRule, MaintenanceContext};

const MAX_LOGS_DIR_BYTES: u64 = 50 * 1024 * 1024;
const MAX_SIDECAR_LOG_BYTES: u64 = 10 * 1024 * 1024;
const KEEP_SIDECAR_TAIL_BYTES: u64 = 256 * 1024;

struct LogPlan {
    remove_files: Vec<(PathBuf, u64)>,
    truncate_sidecar: Option<(PathBuf, u64)>,
}

fn plan_log_cleanup(ctx: &MaintenanceContext<'_>) -> LogPlan {
    let retention_secs = ctx.log_retention_days.max(1).saturating_mul(86_400);
    let mut remove_files = Vec::new();
    let mut kept: Vec<(PathBuf, u64, SystemTime)> = Vec::new();

    if let Ok(entries) = std::fs::read_dir(&ctx.paths.logs_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let size = meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if MaintenanceContext::is_older_than(Some(mtime), retention_secs) {
                remove_files.push((path, size));
            } else {
                kept.push((path, size, mtime));
            }
        }
    }

    // Also enforce a hard 50 MB total ceiling on `AppData/logs` by pruning oldest files first.
    let mut kept_total: u64 = kept.iter().map(|(_, s, _)| *s).sum();
    if kept_total > MAX_LOGS_DIR_BYTES {
        kept.sort_by_key(|(_, _, mtime)| *mtime);
        for (path, size, _) in kept {
            if kept_total <= MAX_LOGS_DIR_BYTES {
                break;
            }
            kept_total = kept_total.saturating_sub(size);
            remove_files.push((path, size));
        }
    }

    let sidecar_log = ctx.paths.runtime_dir.join("llama-server.log");
    let truncate_sidecar = std::fs::metadata(&sidecar_log)
        .ok()
        .filter(|m| m.is_file() && m.len() > MAX_SIDECAR_LOG_BYTES)
        .map(|m| (sidecar_log, m.len().saturating_sub(KEEP_SIDECAR_TAIL_BYTES)));

    LogPlan {
        remove_files,
        truncate_sidecar,
    }
}

fn truncate_file_to_tail(path: &PathBuf, keep_bytes: u64) -> std::io::Result<u64> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len <= keep_bytes {
        return Ok(0);
    }
    let start = len - keep_bytes;
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::with_capacity(keep_bytes as usize);
    file.read_to_end(&mut tail)?;
    drop(file);
    std::fs::write(path, tail)?;
    Ok(len - keep_bytes)
}

/// Prunes expired log files under `AppData/logs/` (retention days + 50 MB cap) and trims
/// overgrown `llama-server.log` files cleanly.
pub struct ExpiredLogsRule;

impl CleanupRule for ExpiredLogsRule {
    fn id(&self) -> &'static str {
        "expired_logs"
    }

    fn scan(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleEstimate {
        let plan = plan_log_cleanup(ctx);
        let mut count = plan.remove_files.len() as u64;
        let mut bytes: u64 = plan.remove_files.iter().map(|(_, b)| *b).sum();
        if let Some((_, reclaim)) = plan.truncate_sidecar {
            count += 1;
            bytes = bytes.saturating_add(reclaim);
        }
        CleanupRuleEstimate {
            rule_id: self.id().to_string(),
            item_count: count,
            reclaimable_bytes: bytes,
        }
    }

    fn clean(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleOutcome {
        let plan = plan_log_cleanup(ctx);
        let mut removed = 0u64;
        let mut freed = 0u64;

        for (path, size) in plan.remove_files {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
                freed = freed.saturating_add(size);
            }
        }
        if let Some((path, _)) = plan.truncate_sidecar {
            if let Ok(reclaimed) = truncate_file_to_tail(&path, KEEP_SIDECAR_TAIL_BYTES) {
                if reclaimed > 0 {
                    removed += 1;
                    freed = freed.saturating_add(reclaimed);
                }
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
