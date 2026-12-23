use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::infra::work::driver::{SandboxHandle, MAX_DIFF_PREVIEW_BYTES};
use crate::shared::error::{AppError, AppResult};

/// Safety fuse caps for recursive FileAsset sandbox cloning (prevents copying giant folders or parent workspaces).
pub(crate) const MAX_SANDBOX_FILES: usize = 5_000;
pub(crate) const MAX_SANDBOX_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
pub(super) const AGGREGATE_CHILD_GIT_THRESHOLD: usize = 1;

/// Large cache / build directories excluded automatically from FileAsset sandbox cloning & hashing.
const DEFAULT_EXCLUDES: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "dist",
    "build",
    ".next",
    "Library",
    "Temp",
    "Obj",
    "Logs",
    "__pycache__",
    ".venv",
    "venv",
    ".DS_Store",
    "release-artifacts",
    "one-outputs",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct FileFingerprint {
    pub(super) size: u64,
    pub(super) hash: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(super) struct SnapshotManifest {
    pub(super) files: BTreeMap<String, FileFingerprint>,
}

pub(super) fn is_excluded_name(name: &str) -> bool {
    DEFAULT_EXCLUDES.iter().any(|ex| ex.eq_ignore_ascii_case(name))
}

/// Fast 64-bit FNV-1a streaming hash (zero external dependencies).
pub(super) fn hash_file_fnv64(path: &Path) -> std::io::Result<(u64, u64)> {
    let mut file = File::open(path)?;
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut size: u64 = 0;
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size = size.saturating_add(n as u64);
        for &b in &buf[..n] {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    Ok((size, hash))
}

const COW_MIN_BYTES: u64 = 256 * 1024;

pub(super) fn copy_file_cow_or_std(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(target_os = "macos")]
    {
        // Only fork `/bin/cp -c -p` for larger binary assets when destination does not yet exist;
        // small files copy far faster via direct `std::fs::copy` without subprocess overhead.
        if !dst.exists()
            && std::fs::metadata(src)
                .map(|m| m.len() >= COW_MIN_BYTES)
                .unwrap_or(false)
        {
            let status = std::process::Command::new("cp")
                .args(["-c", "-p"])
                .arg(src)
                .arg(dst)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            if status.map(|s| s.success()).unwrap_or(false) {
                return Ok(());
            }
        }
    }
    std::fs::copy(src, dst)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PreflightOutcome {
    /// Directory directly hosts multiple independent Git repositories (e.g. a parent `~/work` workspace).
    AggregateMultiRepo { child_git_repos: usize },
    /// Directory exceeds safe recursive sandbox copy limits.
    TooLarge { files_seen: usize, bytes_seen: u64 },
    /// Safe to clone and hash in full.
    SmallEnough { files_seen: usize, bytes_seen: u64 },
}

pub(super) fn check_cancelled(cancel: &AtomicBool) -> AppResult<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::new("work.cancelled"));
    }
    Ok(())
}

/// Fast metadata-only preflight inspection before copying a single byte.
/// - Depth-1 `.git` detection finishes in <1ms and catches parent multi-repo folders like `~/work`.
/// - Recursive metadata walk stops immediately once either file count or total byte cap is exceeded.
pub(super) fn preflight_inspect_dir(
    root: &Path,
    max_files: usize,
    max_bytes: u64,
    cancel: &AtomicBool,
) -> AppResult<PreflightOutcome> {
    check_cancelled(cancel)?;
    let mut child_git_repos = 0usize;
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            check_cancelled(cancel)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_excluded_name(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            if path.join(".git").exists() {
                child_git_repos += 1;
                if child_git_repos >= 2 {
                    break;
                }
            }
        }
    }
    if child_git_repos >= AGGREGATE_CHILD_GIT_THRESHOLD {
        return Ok(PreflightOutcome::AggregateMultiRepo { child_git_repos });
    }

    fn walk_meta(
        dir: &Path,
        max_files: usize,
        max_bytes: u64,
        cancel: &AtomicBool,
        files_seen: &mut usize,
        bytes_seen: &mut u64,
    ) -> AppResult<bool> {
        check_cancelled(cancel)?;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(false);
        };
        for entry in entries.flatten() {
            check_cancelled(cancel)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_excluded_name(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if walk_meta(&path, max_files, max_bytes, cancel, files_seen, bytes_seen)? {
                    return Ok(true);
                }
            } else if meta.is_file() {
                *files_seen = files_seen.saturating_add(1);
                *bytes_seen = bytes_seen.saturating_add(meta.len());
                if *files_seen > max_files || *bytes_seen > max_bytes {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    let mut files_seen = 0usize;
    let mut bytes_seen = 0u64;
    if walk_meta(root, max_files, max_bytes, cancel, &mut files_seen, &mut bytes_seen)? {
        return Ok(PreflightOutcome::TooLarge {
            files_seen,
            bytes_seen,
        });
    }
    Ok(PreflightOutcome::SmallEnough {
        files_seen,
        bytes_seen,
    })
}

pub(super) struct CopyProgress<'a> {
    pub(super) cancel: &'a AtomicBool,
    pub(super) copied_count: usize,
    pub(super) total_files: usize,
    pub(super) phase_label: &'a str,
    pub(super) on_progress: Option<&'a (dyn Fn(String) + Send + Sync)>,
}

pub(super) fn copy_tree_filtered_cancellable(
    src_root: &Path,
    dst_root: &Path,
    cur_rel: &Path,
    ctx: &mut CopyProgress<'_>,
) -> AppResult<()> {
    check_cancelled(ctx.cancel)?;
    let src_dir = if cur_rel.as_os_str().is_empty() {
        src_root.to_path_buf()
    } else {
        src_root.join(cur_rel)
    };
    let dst_dir = if cur_rel.as_os_str().is_empty() {
        dst_root.to_path_buf()
    } else {
        dst_root.join(cur_rel)
    };
    std::fs::create_dir_all(&dst_dir)?;

    let Ok(entries) = std::fs::read_dir(&src_dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        check_cancelled(ctx.cancel)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_excluded_name(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = if cur_rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            cur_rel.join(&name)
        };
        if meta.is_dir() {
            copy_tree_filtered_cancellable(src_root, dst_root, &rel, ctx)?;
        } else if meta.is_file() {
            copy_file_cow_or_std(&path, &dst_root.join(&rel))?;
            ctx.copied_count += 1;
            if let Some(cb) = ctx.on_progress {
                if ctx.copied_count.is_multiple_of(150) || ctx.copied_count == ctx.total_files {
                    cb(format!(
                        "{} ({}/{})",
                        ctx.phase_label,
                        ctx.copied_count,
                        ctx.total_files.max(ctx.copied_count)
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn scan_manifest_cancellable(root: &Path, cancel: &AtomicBool) -> AppResult<SnapshotManifest> {
    fn walk(
        root: &Path,
        rel: &Path,
        cancel: &AtomicBool,
        out: &mut BTreeMap<String, FileFingerprint>,
    ) -> AppResult<()> {
        check_cancelled(cancel)?;
        let dir = if rel.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel)
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            check_cancelled(cancel)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_excluded_name(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let next_rel = if rel.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel.join(&name)
            };
            if meta.is_dir() {
                walk(root, &next_rel, cancel, out)?;
            } else if meta.is_file() {
                if let Ok((size, hash)) = hash_file_fnv64(&path) {
                    let key = next_rel.to_string_lossy().replace('\\', "/");
                    out.insert(key, FileFingerprint { size, hash });
                }
            }
        }
        Ok(())
    }

    let mut files = BTreeMap::new();
    walk(root, Path::new(""), cancel, &mut files)?;
    Ok(SnapshotManifest { files })
}

pub(super) fn scan_manifest(root: &Path) -> SnapshotManifest {
    let never_cancel = AtomicBool::new(false);
    scan_manifest_cancellable(root, &never_cancel).unwrap_or_default()
}

pub(super) fn load_manifest(path: &Path) -> SnapshotManifest {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub(super) fn save_manifest(path: &Path, manifest: &SnapshotManifest) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(manifest)?;
    std::fs::write(path, body)?;
    Ok(())
}

pub(super) fn build_simple_unified_diff(relative_path: &str, before: &str, after: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("--- a/{relative_path}\n+++ b/{relative_path}\n"));
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    let max_len = old_lines.len().max(new_lines.len());
    out.push_str(&format!("@@ -1,{} +1,{} @@\n", old_lines.len(), new_lines.len()));
    for i in 0..max_len {
        let o = old_lines.get(i).copied();
        let n = new_lines.get(i).copied();
        match (o, n) {
            (Some(ol), Some(nl)) if ol == nl => {
                out.push(' ');
                out.push_str(ol);
                out.push('\n');
            }
            (Some(ol), Some(nl)) => {
                out.push('-');
                out.push_str(ol);
                out.push('\n');
                out.push('+');
                out.push_str(nl);
                out.push('\n');
            }
            (Some(ol), None) => {
                out.push('-');
                out.push_str(ol);
                out.push('\n');
            }
            (None, Some(nl)) => {
                out.push('+');
                out.push_str(nl);
                out.push('\n');
            }
            (None, None) => {}
        }
        if out.len() >= MAX_DIFF_PREVIEW_BYTES {
            break;
        }
    }
    out
}

pub(super) fn snapshot_root(sandbox: &SandboxHandle) -> PathBuf {
    sandbox
        .meta
        .get("sandbox_root")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| sandbox.sandbox_path.clone())
}

pub(super) fn prune_empty_subdirs(root: &Path, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            if DEFAULT_EXCLUDES.contains(&name) {
                continue;
            }
        }
        prune_empty_subdirs(root, &p);
    }
    if dir != root {
        if let Ok(mut rd) = std::fs::read_dir(dir) {
            if rd.next().is_none() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}
