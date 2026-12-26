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
#[path = "lazy_backup_tests.rs"]
mod tests;
