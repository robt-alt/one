//! Cross-platform Lazy Backup-Before-Write (`lazy_inplace`) engine for oversized non-Git folders.
//!
//! Instead of eagerly copying 5,000+ untouched files into a sandbox, backs up **only the files
//! actually targeted for modification** right before the CLI receives write approval:
//! - Existing files are copied once to `<sb_root>/backups/<rel_path>` (`existed_before = true`);
//! - Newly created files are recorded with `existed_before = false`;
//! - Rollback (`restore_checkpoint` to `r0`) restores every modified file from its backup and
//!   deletes every newly created file — works identically on macOS, Windows, and Linux.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::domain::runtime_interaction::{
    ApprovalCategory, ApprovalDecision, RuntimeInteractionFuture, RuntimeInteractionHandler,
    RuntimeInteractionKind, RuntimeInteractionRequest,
};
use crate::shared::time::now_epoch;

use super::snapshot::{copy_file_cow_or_std, hash_file_fnv64, is_excluded_name};

const LAZY_JOURNAL_FILE: &str = "lazy_journal.json";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LazyBackedUpEntry {
    pub existed_before: bool,
    pub before_size: u64,
    pub before_hash: u64,
    pub first_recorded_at_ms: i64,
    /// `true` when inspected/backed up BEFORE the CLI wrote to this path; `false` when only
    /// observed post-turn from telemetry (so rollback never blindly deletes an unverified file).
    #[serde(default = "default_true")]
    pub prewrite_verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LazyBackupJournal {
    pub entries: BTreeMap<String, LazyBackedUpEntry>,
}

pub fn lazy_backups_dir(sb_root: &Path) -> PathBuf {
    sb_root.join("backups")
}

pub fn load_lazy_journal(sb_root: &Path) -> LazyBackupJournal {
    let path = sb_root.join(LAZY_JOURNAL_FILE);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_lazy_journal(sb_root: &Path, journal: &LazyBackupJournal) -> std::io::Result<()> {
    std::fs::create_dir_all(sb_root)?;
    let path = sb_root.join(LAZY_JOURNAL_FILE);
    let tmp = sb_root.join(format!("{LAZY_JOURNAL_FILE}.tmp"));
    let json = serde_json::to_string_pretty(journal).unwrap_or_else(|_| "{}".to_string());
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, &path)
}

/// Normalize a raw CLI path (absolute or relative to `target_cwd`) into a safe forward-slash
/// relative path strictly inside `target_cwd`. Rejects escapes (`..`) and excluded cache folders.
pub(crate) fn normalize_rel_under_target(target_cwd: &Path, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    let rel_path: PathBuf = if candidate.is_absolute() {
        if let Ok(stripped) = candidate.strip_prefix(target_cwd) {
            stripped.to_path_buf()
        } else {
            let canon_root = std::fs::canonicalize(target_cwd).ok()?;
            // Canonicalize nearest existing ancestor for not-yet-created files.
            let mut tail: Vec<std::ffi::OsString> = Vec::new();
            let mut cur = candidate;
            let canon_existing = loop {
                if cur.exists() {
                    break std::fs::canonicalize(cur).ok()?;
                }
                let name = cur.file_name()?;
                tail.push(name.to_os_string());
                cur = cur.parent()?;
            };
            let mut full = canon_existing;
            for seg in tail.into_iter().rev() {
                full.push(seg);
            }
            full.strip_prefix(&canon_root).ok()?.to_path_buf()
        }
    } else {
        candidate.to_path_buf()
    };

    let mut parts: Vec<String> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => continue,
            Component::Normal(os) => {
                let s = os.to_string_lossy().into_owned();
                if s.is_empty() || is_excluded_name(&s) {
                    return None;
                }
                parts.push(s);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Snapshot original copies of any targeted files strictly BEFORE they are modified.
/// Already-recorded files are never overwritten so `backups/<rel>` always preserves round-0 state.
pub fn backup_paths_before_write(
    target_cwd: &Path,
    sb_root: &Path,
    raw_paths: &[String],
) -> usize {
    if raw_paths.is_empty() {
        return 0;
    }
    let mut journal = load_lazy_journal(sb_root);
    let backups = lazy_backups_dir(sb_root);
    let now_ms = (now_epoch() * 1000.0) as i64;
    let mut newly_recorded = 0usize;

    for raw in raw_paths {
        let Some(rel) = normalize_rel_under_target(target_cwd, raw) else {
            continue;
        };
        if journal.entries.contains_key(&rel) {
            continue;
        }
        let live_path = target_cwd.join(&rel);
        let entry = if live_path.is_file() {
            let backup_dst = backups.join(&rel);
            if copy_file_cow_or_std(&live_path, &backup_dst).is_err() {
                continue;
            }
            let (before_size, before_hash) = hash_file_fnv64(&live_path).unwrap_or((0, 0));
            LazyBackedUpEntry {
                existed_before: true,
                before_size,
                before_hash,
                first_recorded_at_ms: now_ms,
                prewrite_verified: true,
            }
        } else {
            LazyBackedUpEntry {
                existed_before: false,
                before_size: 0,
                before_hash: 0,
                first_recorded_at_ms: now_ms,
                prewrite_verified: true,
            }
        };
        journal.entries.insert(rel, entry);
        newly_recorded += 1;
    }

    if newly_recorded > 0 {
        let _ = save_lazy_journal(sb_root, &journal);
    }
    newly_recorded
}

/// Record any file paths observed in post-turn `ExecutionStep` telemetry that were not already
/// tracked during pre-write approval (e.g. newly created files) so checkpoints still surface them.
pub fn record_post_turn_paths(target_cwd: &Path, sb_root: &Path, raw_paths: &[String]) {
    if raw_paths.is_empty() {
        return;
    }
    let mut journal = load_lazy_journal(sb_root);
    let now_ms = (now_epoch() * 1000.0) as i64;
    let mut changed = false;
    for raw in raw_paths {
        let Some(rel) = normalize_rel_under_target(target_cwd, raw) else {
            continue;
        };
        if journal.entries.contains_key(&rel) {
            continue;
        }
        journal.entries.insert(
            rel,
            LazyBackedUpEntry {
                existed_before: false,
                before_size: 0,
                before_hash: 0,
                first_recorded_at_ms: now_ms,
                prewrite_verified: false,
            },
        );
        changed = true;
    }
    if changed {
        let _ = save_lazy_journal(sb_root, &journal);
    }
}

/// Decorator around [`RuntimeInteractionHandler`] that automatically backs up targeted files
/// immediately before returning `AllowOnce` / `AllowSession` on `ApprovalCategory::FileChange`.
pub struct LazyBackupInteractionHandler {
    inner: Arc<dyn RuntimeInteractionHandler>,
    target_cwd: PathBuf,
    sb_root: PathBuf,
    backup_lock: Arc<Mutex<()>>,
}

impl LazyBackupInteractionHandler {
    pub fn new(
        inner: Arc<dyn RuntimeInteractionHandler>,
        target_cwd: PathBuf,
        sb_root: PathBuf,
    ) -> Self {
        Self {
            inner,
            target_cwd,
            sb_root,
            backup_lock: Arc::new(Mutex::new(())),
        }
    }
}

impl RuntimeInteractionHandler for LazyBackupInteractionHandler {
    fn request(&self, req: RuntimeInteractionRequest) -> RuntimeInteractionFuture<'_> {
        let should_backup = req.kind == RuntimeInteractionKind::Approval
            && req.category == ApprovalCategory::FileChange
            && !req.file_paths.is_empty();
        let file_paths = if should_backup {
            req.file_paths.clone()
        } else {
            Vec::new()
        };
        let inner = self.inner.clone();
        let target_cwd = self.target_cwd.clone();
        let sb_root = self.sb_root.clone();
        let backup_lock = self.backup_lock.clone();

        Box::pin(async move {
            let resp = inner.request(req).await;
            if should_backup
                && matches!(
                    resp.decision,
                    ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession
                )
            {
                let _guard = backup_lock.lock().unwrap_or_else(|e| e.into_inner());
                let _ = backup_paths_before_write(&target_cwd, &sb_root, &file_paths);
            }
            resp
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::work::IsolationMode;
    use crate::infra::work::driver::WorkDriver;
    use crate::infra::work::drivers::file_asset::FileAssetDriver;
    use crate::shared::paths::AppPaths;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn lazy_inplace_backs_up_only_touched_files_and_restores_cleanly_on_rollback() {
        let tmp = tempfile::tempdir().unwrap();
        let big_dir = tmp.path().join("big_non_git");
        std::fs::create_dir_all(big_dir.join("src")).unwrap();
        for i in 0..8 {
            std::fs::write(big_dir.join(format!("src/file_{i}.txt")), format!("orig-{i}")).unwrap();
        }
        let paths = AppPaths::from_data_dir(tmp.path().join("data"));
        let driver = FileAssetDriver;
        let cancel = AtomicBool::new(false);

        // Oversized non-Git folder in InPlace mode -> instant lazy_inplace (<1ms, 0 copied files)
        let sb = driver
            .prepare_sandbox_with_limits(
                "wu_lazy_1",
                &big_dir,
                &IsolationMode::InPlace,
                &paths,
                5,
                10 * 1024 * 1024,
                &cancel,
                None,
            )
            .unwrap();
        assert_eq!(sb.meta.get("lazy_inplace").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(sb.sandbox_path, big_dir);
        let sb_root = PathBuf::from(sb.meta.get("sandbox_root").unwrap().as_str().unwrap());

        // Path traversal outside target_cwd is ignored safely
        assert_eq!(
            backup_paths_before_write(&big_dir, &sb_root, &["../../etc/passwd".to_string()]),
            0
        );

        // Pre-write backup of 1 modified existing file + 1 newly created file (7 untouched files never copied!)
        let count = backup_paths_before_write(
            &big_dir,
            &sb_root,
            &[
                "src/file_2.txt".to_string(),
                big_dir.join("new_dir/created.txt").to_string_lossy().into_owned(),
            ],
        );
        assert_eq!(count, 2);
        assert!(lazy_backups_dir(&sb_root).join("src/file_2.txt").is_file());
        assert!(!lazy_backups_dir(&sb_root).join("src/file_0.txt").exists());

        // Simulate CLI edits
        std::fs::write(big_dir.join("src/file_2.txt"), "edited-by-agent").unwrap();
        std::fs::create_dir_all(big_dir.join("new_dir")).unwrap();
        std::fs::write(big_dir.join("new_dir/created.txt"), "brand-new").unwrap();

        // Simulate a post-turn telemetry-only edit on an existing file without pre-write approval
        std::fs::write(big_dir.join("src/file_5.txt"), "unverified-edit").unwrap();
        record_post_turn_paths(&big_dir, &sb_root, &["src/file_5.txt".to_string()]);

        // Checkpoint captures the 3 tracked changed files with full diff preview
        let cp = driver.capture_checkpoint(&sb, 1).unwrap();
        assert_eq!(cp.artifacts.len(), 3);
        let preview = driver
            .read_artifact_preview(&sb, "src/file_2.txt", "r0", "r1")
            .unwrap();
        assert_eq!(preview.change_kind, "modified");
        assert!(preview.diff_text.contains("-orig-2"));
        assert!(preview.diff_text.contains("+edited-by-agent"));

        // Rollback to r0: restores verified backup of file_2, deletes verified new file,
        // and NEVER blindly deletes an unverified post-turn file (src/file_5.txt)!
        driver.restore_checkpoint(&sb, "r0").unwrap();
        assert_eq!(
            std::fs::read_to_string(big_dir.join("src/file_2.txt")).unwrap(),
            "orig-2"
        );
        assert!(!big_dir.join("new_dir/created.txt").exists());
        assert!(!big_dir.join("new_dir").exists());
        assert!(
            big_dir.join("src/file_5.txt").is_file(),
            "Rollback must never blindly delete a file without a pre-write verification record"
        );
    }

    #[test]
    fn single_child_git_parent_gets_blank_sandbox_or_lazy_inplace_while_multi_repo_blocks_inplace() {
        let tmp = tempfile::tempdir().unwrap();
        let single_parent = tmp.path().join("skydive_like");
        std::fs::create_dir_all(single_parent.join("freefall/.git")).unwrap();
        std::fs::write(single_parent.join("freefall/huge.txt"), "do-not-copy").unwrap();

        let paths = AppPaths::from_data_dir(tmp.path().join("data"));
        let driver = FileAssetDriver;

        // 1 child .git repo + Sandbox -> instant Blank Isolated Sandbox (never copies sibling repo)
        let blank_sb = driver
            .prepare_sandbox("wu_single_blank", &single_parent, &IsolationMode::Sandbox, &paths)
            .unwrap();
        assert_eq!(
            blank_sb.meta.get("blank_sandbox").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(!blank_sb.sandbox_path.join("freefall").exists());

        // 1 child .git repo + explicit InPlace -> instant lazy_inplace (zero eager copy)
        let lazy_sb = driver
            .prepare_sandbox("wu_single_lazy", &single_parent, &IsolationMode::InPlace, &paths)
            .unwrap();
        assert_eq!(
            lazy_sb.meta.get("lazy_inplace").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(lazy_sb.sandbox_path, single_parent);

        // 2+ child .git repos + InPlace -> still strictly blocked as aggregate workspace
        let multi_parent = tmp.path().join("multi_work");
        std::fs::create_dir_all(multi_parent.join("repo_a/.git")).unwrap();
        std::fs::create_dir_all(multi_parent.join("repo_b/.git")).unwrap();
        let err = driver
            .prepare_sandbox("wu_multi_inplace", &multi_parent, &IsolationMode::InPlace, &paths)
            .unwrap_err();
        assert_eq!(err.code, "work.aggregate_workspace_blocked");
    }
}
