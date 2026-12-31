use std::path::Path;
use std::time::Duration;

use crate::domain::maintenance::{CleanupRuleEstimate, CleanupRuleOutcome};
use crate::infra::maintenance::rule::{CleanupRule, MaintenanceContext};

const VACUUM_MIN_FREELIST_BYTES: u64 = 2 * 1024 * 1024;

fn sqlite_disk_bytes(db_path: &Path) -> u64 {
    let base = db_path.to_string_lossy();
    let paths = [
        db_path.to_path_buf(),
        Path::new(&format!("{base}-wal")).to_path_buf(),
        Path::new(&format!("{base}-shm")).to_path_buf(),
    ];
    paths
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

fn wal_file_bytes(db_path: &Path) -> u64 {
    let wal_path = format!("{}-wal", db_path.to_string_lossy());
    std::fs::metadata(wal_path).map(|m| m.len()).unwrap_or(0)
}

fn query_sqlite_free_stats(ctx: &MaintenanceContext<'_>) -> (u64, u64, u64) {
    let conn = ctx.db.lock();
    let page_size: u64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .unwrap_or(4096)
        .max(0) as u64;
    let page_count: u64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as u64;
    let freelist_count: u64 = conn
        .query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as u64;
    (page_size, page_count, freelist_count)
}

/// Reclaims SQLite WAL bloat & free pages via `PRAGMA wal_checkpoint(TRUNCATE)`, `PRAGMA optimize`,
/// and conditional `VACUUM` when freelist fragmentation is significant — never deletes user rows.
pub struct SqliteCompactRule;

impl CleanupRule for SqliteCompactRule {
    fn id(&self) -> &'static str {
        "sqlite_compact"
    }

    fn scan(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleEstimate {
        let (page_size, _page_count, freelist_count) = query_sqlite_free_stats(ctx);
        let freelist_bytes = freelist_count.saturating_mul(page_size);
        let wal_bytes = wal_file_bytes(&ctx.paths.db_path);
        let reclaimable = freelist_bytes.saturating_add(wal_bytes);
        let items = u64::from(freelist_bytes > 0) + u64::from(wal_bytes > 0);
        CleanupRuleEstimate {
            rule_id: self.id().to_string(),
            item_count: items,
            reclaimable_bytes: reclaimable,
        }
    }

    fn clean(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleOutcome {
        let before = sqlite_disk_bytes(&ctx.paths.db_path);
        let (page_size, page_count, freelist_count) = query_sqlite_free_stats(ctx);
        let freelist_bytes = freelist_count.saturating_mul(page_size);
        let should_vacuum = freelist_count > 0
            && (freelist_bytes >= VACUUM_MIN_FREELIST_BYTES
                || (page_count > 0 && freelist_count.saturating_mul(5) >= page_count));

        let _ = ctx
            .db
            .with_drained_readonly_pool(Duration::from_secs(5), || {
                let conn = ctx.db.lock();
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;");
                if should_vacuum {
                    let _ = conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
                }
                Ok(())
            });

        let after = sqlite_disk_bytes(&ctx.paths.db_path);
        let freed = before.saturating_sub(after);
        CleanupRuleOutcome {
            rule_id: self.id().to_string(),
            removed_count: u64::from(freed > 0 || should_vacuum),
            freed_bytes: freed,
            skipped_reason: String::new(),
        }
    }
}
