use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::domain::maintenance::StorageCategoryStat;
use crate::shared::paths::AppPaths;

/// Recursively sum file sizes & file count under `path` without following symlinks into cycles.
pub fn dir_footprint(path: &Path) -> (u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0);
    }
    if meta.is_file() {
        return (meta.len(), 1);
    }
    if !meta.is_dir() {
        return (0, 0);
    }
    let mut bytes = 0u64;
    let mut count = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let (b, c) = dir_footprint(&entry.path());
            bytes = bytes.saturating_add(b);
            count = count.saturating_add(c);
        }
    }
    (bytes, count)
}

fn sqlite_bundle_footprint(db_path: &Path) -> (u64, u64) {
    let base = db_path.to_string_lossy();
    let files = [
        db_path.to_path_buf(),
        Path::new(&format!("{base}-wal")).to_path_buf(),
        Path::new(&format!("{base}-shm")).to_path_buf(),
    ];
    let mut bytes = 0u64;
    let mut count = 0u64;
    for f in files {
        if let Ok(m) = std::fs::metadata(&f) {
            if m.is_file() {
                bytes = bytes.saturating_add(m.len());
                count += 1;
            }
        }
    }
    (bytes, count)
}

/// Sum a two-level sandbox root (`<root>/<project>/<unit_id>`) while indexing each unit dir's
/// `(bytes, item_count)` so downstream maintenance rules never have to traverse the same trees twice.
fn index_sandbox_root(
    root: &Path,
    unit_index: &mut HashMap<PathBuf, (u64, u64)>,
) -> (u64, u64) {
    let Ok(project_dirs) = std::fs::read_dir(root) else {
        return (0, 0);
    };
    let mut total_bytes = 0u64;
    let mut total_count = 0u64;
    for proj_entry in project_dirs.flatten() {
        let proj_path = proj_entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&proj_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            total_bytes = total_bytes.saturating_add(meta.len());
            total_count = total_count.saturating_add(1);
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        if let Ok(unit_dirs) = std::fs::read_dir(&proj_path) {
            for unit_entry in unit_dirs.flatten() {
                let unit_path = unit_entry.path();
                let (b, c) = dir_footprint(&unit_path);
                total_bytes = total_bytes.saturating_add(b);
                total_count = total_count.saturating_add(c);
                unit_index.insert(unit_path, (b, c));
            }
        }
    }
    (total_bytes, total_count)
}

/// Compute disk usage across One's 5 logical storage buckets and return a per-unit footprint index
/// for `worktrees/` and `sandboxes/` so `StaleWorkSandboxesRule` avoids walking those trees twice.
pub fn compute_storage_categories_with_index(
    paths: &AppPaths,
) -> (Vec<StorageCategoryStat>, HashMap<PathBuf, (u64, u64)>) {
    let (db_bytes, db_count) = sqlite_bundle_footprint(&paths.db_path);
    let (uploads_bytes, uploads_count) = dir_footprint(&paths.uploads_dir);
    let (models_bytes, models_count) = dir_footprint(&paths.models_dir);

    let cli_root = paths.runtime_dir.join("cli");
    let (cli_bytes, cli_count) = dir_footprint(&cli_root);

    // Logs, runtime cache & isolated work sandboxes
    let (logs_bytes, logs_count) = dir_footprint(&paths.logs_dir);
    let llama_log = paths.runtime_dir.join("llama-server.log");
    let (llama_bytes, llama_count) = dir_footprint(&llama_log);
    let mut unit_index = HashMap::new();
    let (wt_bytes, wt_count) = index_sandbox_root(&paths.worktrees_dir, &mut unit_index);
    let (sb_bytes, sb_count) = index_sandbox_root(&paths.sandboxes_dir, &mut unit_index);

    let categories = vec![
        StorageCategoryStat {
            key: "database".to_string(),
            bytes: db_bytes,
            item_count: db_count,
        },
        StorageCategoryStat {
            key: "uploads".to_string(),
            bytes: uploads_bytes,
            item_count: uploads_count,
        },
        StorageCategoryStat {
            key: "models".to_string(),
            bytes: models_bytes,
            item_count: models_count,
        },
        StorageCategoryStat {
            key: "managed_clis".to_string(),
            bytes: cli_bytes,
            item_count: cli_count,
        },
        StorageCategoryStat {
            key: "logs_cache".to_string(),
            bytes: logs_bytes
                .saturating_add(llama_bytes)
                .saturating_add(wt_bytes)
                .saturating_add(sb_bytes),
            item_count: logs_count
                .saturating_add(llama_count)
                .saturating_add(wt_count)
                .saturating_add(sb_count),
        },
    ];
    (categories, unit_index)
}

/// Compute disk usage across One's 5 logical storage buckets.
pub fn compute_storage_categories(paths: &AppPaths) -> Vec<StorageCategoryStat> {
    compute_storage_categories_with_index(paths).0
}
