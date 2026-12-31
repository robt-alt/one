//! One-managed isolated `CODEX_HOME` directories for Codex CLI turns (N-P1-07 / T-P0-06).
//!
//! Keeps One's Codex threads, SQLite state, and `thread-writer-locks` isolated per space/session
//! inside `<app_data_dir>/runtime/codex_homes/<isolation_ref>` (with legacy migration from
//! `<app_data_dir>/runtime/codex_home` and `~/.codex`) so:
//! 1. Parallel Codex sessions and distinct spaces never collide on `thread-writer-locks` or history;
//! 2. Shared user configuration (`config.toml`, `auth.json`, `skills`, `rules`, `AGENTS.md`, etc.)
//!    is mirrored safely under a per-directory init mutex without ever symlinking `sessions/`;
//! 3. Rollout lineage (`forked_from_id` chain) is copied atomically (stage + rename) on demand;
//! 4. Non-default spaces without portable or isolated credentials refuse silent fallback to `~/.codex`.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::infra::providers::session_cleanup::is_safe_session_id;
use crate::shared::paths::{expand_tilde, home_dir};

const SHARED_CODEX_FILES: &[&str] = &[
    "config.toml",
    "auth.json",
    "credentials.json",
    "models_cache.json",
    "AGENTS.md",
];

const SHARED_CODEX_DIRS: &[&str] = &["skills", "rules", "plugins", "vendor_imports"];

const MAX_LINEAGE_DEPTH: usize = 16;
const MAX_SESSION_SCAN_DEPTH: usize = 5;

/// Result of resolving/preparing a space- or session-scoped `CODEX_HOME` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexIsolationOutcome {
    /// User explicitly configured `CODEX_HOME` via provider config or process env.
    ExplicitOverride(PathBuf),
    /// Verified isolated directory ready for `CODEX_HOME`.
    Isolated { dir: PathBuf, isolation_ref: String },
    /// Isolated auth is required (e.g. non-default space with Keychain-only `~/.codex` or dir failure).
    NeedsIsolatedLogin {
        dir: PathBuf,
        isolation_ref: String,
        reason: String,
    },
    /// Legacy default space with macOS Keychain-only `~/.codex` OAuth (portable creds unavailable).
    UnisolatedKeychainFallback { reason: String },
}

fn dir_init_mutex(dir: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(dir.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Legacy single isolated `CODEX_HOME` directory (retained for migration & backward lookup).
pub fn isolated_codex_home_dir(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("codex_home")
}

/// Root directory containing all space/session-scoped `CODEX_HOME` directories.
pub fn scoped_codex_homes_root(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("codex_homes")
}

/// Compute an irreversible opaque `isolation_ref` and concrete directory path for `(space_id, scope_key)`.
pub fn scoped_codex_home_dir(
    runtime_dir: &Path,
    space_id: &str,
    scope_key: &str,
) -> (PathBuf, String) {
    let clean_space = if space_id.trim().is_empty() {
        DEFAULT_SPACE_ID
    } else {
        space_id.trim()
    };
    let clean_scope = scope_key.trim();
    let mut hasher = Sha256::new();
    hasher.update(b"one-codex-iso-v1:");
    hasher.update(clean_space.as_bytes());
    hasher.update(b":");
    hasher.update(clean_scope.as_bytes());
    let digest = hex::encode(hasher.finalize());
    let isolation_ref = format!("codex_{}", &digest[..16]);
    let dir = scoped_codex_homes_root(runtime_dir).join(&isolation_ref);
    (dir, isolation_ref)
}

/// Returns `true` when Codex authentication is portable across `CODEX_HOME` directories
/// (API key env var, file-based `auth.json`/`credentials.json`, or `config.toml` custom provider).
pub fn has_portable_codex_auth(base_dir: &Path, extra_env: &[(String, String)]) -> bool {
    let has_env_key = extra_env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("OPENAI_API_KEY") && !v.trim().is_empty())
        || std::env::var("OPENAI_API_KEY")
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
    if has_env_key {
        return true;
    }
    if base_dir.join("auth.json").is_file() || base_dir.join("credentials.json").is_file() {
        return true;
    }
    if let Ok(raw) = std::fs::read_to_string(base_dir.join("config.toml")) {
        if raw.contains("model_provider")
            || raw.contains("api_key")
            || raw.contains("openai_base_url")
        {
            return true;
        }
    }
    false
}

fn explicit_codex_home_override(extra_env: &[(String, String)]) -> Option<PathBuf> {
    if let Some((_, val)) = extra_env
        .iter()
        .rev()
        .find(|(k, v)| k.eq_ignore_ascii_case("CODEX_HOME") && !v.trim().is_empty())
    {
        return Some(expand_tilde(val.trim()));
    }
    std::env::var("CODEX_HOME")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(|v| expand_tilde(&v))
}

/// Legacy single-directory preparation helper (kept compatible with existing unit tests).
pub fn prepare_isolated_codex_home(
    runtime_dir: &Path,
    base_dir: &Path,
    extra_env: &[(String, String)],
    migrate_session_ids: &[&str],
) -> Option<PathBuf> {
    if explicit_codex_home_override(extra_env).is_some() {
        return None;
    }
    if !has_portable_codex_auth(base_dir, extra_env) {
        return None;
    }

    let iso = isolated_codex_home_dir(runtime_dir);
    prepare_codex_dir_locked(&iso, base_dir, None, migrate_session_ids).ok()?;
    Some(iso)
}

/// Prepare a space/session-scoped isolated `CODEX_HOME` directory (N-P1-07 / T-P0-06).
///
/// - Serializes directory initialization via a per-path mutex so concurrent turns never clobber links.
/// - Copies requested rollout lineage atomically from legacy `runtime_dir/codex_home` and `base_dir`.
/// - Logs only opaque `isolation_ref` and decision outcome (never credentials).
/// - On non-default spaces with `strict_space_isolation = true` and no portable/isolated credentials,
///   returns [`CodexIsolationOutcome::NeedsIsolatedLogin`] instead of silently leaking `~/.codex`.
pub fn prepare_scoped_codex_home(
    runtime_dir: &Path,
    base_dir: &Path,
    space_id: &str,
    scope_key: &str,
    extra_env: &[(String, String)],
    migrate_session_ids: &[&str],
    strict_space_isolation: bool,
) -> CodexIsolationOutcome {
    if let Some(explicit) = explicit_codex_home_override(extra_env) {
        return CodexIsolationOutcome::ExplicitOverride(explicit);
    }

    let (iso_dir, isolation_ref) = scoped_codex_home_dir(runtime_dir, space_id, scope_key);
    let own_auth = has_portable_codex_auth(&iso_dir, extra_env);
    let base_portable_auth = has_portable_codex_auth(base_dir, extra_env);

    if !own_auth && !base_portable_auth {
        let clean_space = space_id.trim();
        let is_non_default_space =
            !clean_space.is_empty() && clean_space != DEFAULT_SPACE_ID;
        if strict_space_isolation && is_non_default_space {
            tracing::warn!(
                "[codex_home] isolation_ref={} decision=needs_isolated_login (non-default space without portable auth)",
                isolation_ref
            );
            return CodexIsolationOutcome::NeedsIsolatedLogin {
                dir: iso_dir,
                isolation_ref,
                reason: "Non-default workspace requires isolated Codex login (CODEX_HOME) or portable API key to prevent cross-space session history leakage".to_string(),
            };
        }
        tracing::debug!(
            "[codex_home] isolation_ref={} decision=unisolated_keychain_fallback",
            isolation_ref
        );
        return CodexIsolationOutcome::UnisolatedKeychainFallback {
            reason: "Keychain-only ~/.codex auth detected on default space".to_string(),
        };
    }

    let legacy_iso = isolated_codex_home_dir(runtime_dir);
    let legacy_opt = (legacy_iso != iso_dir && legacy_iso.is_dir()).then_some(legacy_iso.as_path());
    match prepare_codex_dir_locked(&iso_dir, base_dir, legacy_opt, migrate_session_ids) {
        Ok(()) => {
            tracing::debug!(
                "[codex_home] isolation_ref={} decision=isolated own_auth={}",
                isolation_ref,
                own_auth
            );
            CodexIsolationOutcome::Isolated {
                dir: iso_dir,
                isolation_ref,
            }
        }
        Err(err) => {
            tracing::warn!(
                "[codex_home] isolation_ref={} decision=prepare_failed err={}",
                isolation_ref,
                err
            );
            CodexIsolationOutcome::NeedsIsolatedLogin {
                dir: iso_dir,
                isolation_ref,
                reason: format!("Failed to initialize isolated CODEX_HOME: {err}"),
            }
        }
    }
}

/// Shared directory resolver for Codex sessions (used by `usage_collector` and `delete_session`).
pub fn list_codex_session_roots(
    runtime_dir: Option<&Path>,
    extra_env: &[(String, String)],
    preferred_isolation_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !roots.contains(&p) {
            roots.push(p);
        }
    };

    if let Some(dir) = preferred_isolation_dir {
        push_unique(dir.join("sessions"));
    }
    if let Some(explicit) = explicit_codex_home_override(extra_env) {
        push_unique(explicit.join("sessions"));
    }
    if let Some(rt_dir) = runtime_dir {
        let scoped_root = scoped_codex_homes_root(rt_dir);
        if let Ok(entries) = std::fs::read_dir(&scoped_root) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("sessions"))
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for d in dirs {
                push_unique(d);
            }
        }
        push_unique(isolated_codex_home_dir(rt_dir).join("sessions"));
    }
    push_unique(home_dir().join(".codex").join("sessions"));
    roots
}

fn prepare_codex_dir_locked(
    iso: &Path,
    base_dir: &Path,
    legacy_iso: Option<&Path>,
    migrate_session_ids: &[&str],
) -> std::io::Result<()> {
    let lock = dir_init_mutex(iso);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    std::fs::create_dir_all(iso)?;
    for name in SHARED_CODEX_FILES {
        sync_shared_entry(&base_dir.join(name), &iso.join(name), false);
    }
    for name in SHARED_CODEX_DIRS {
        sync_shared_entry(&base_dir.join(name), &iso.join(name), true);
    }

    for sid in migrate_session_ids {
        let trimmed = sid.trim();
        if !trimmed.is_empty() {
            if let Some(legacy) = legacy_iso {
                sync_rollout_lineage(legacy, iso, trimmed);
            }
            sync_rollout_lineage(base_dir, iso, trimmed);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn sync_shared_entry(src: &Path, dst: &Path, _is_dir: bool) {
    let src_exists = src.exists();
    match std::fs::symlink_metadata(dst) {
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                // Never clobber a real user-created or space-local file/dir in the isolated home.
                return;
            }
            if !src_exists {
                let _ = std::fs::remove_file(dst);
                return;
            }
            if std::fs::read_link(dst).ok().as_deref() == Some(src) {
                return;
            }
            let _ = std::fs::remove_file(dst);
        }
        Err(_) => {
            if !src_exists {
                return;
            }
        }
    }
    let _ = std::os::unix::fs::symlink(src, dst);
}

#[cfg(not(unix))]
fn sync_shared_entry(src: &Path, dst: &Path, is_dir: bool) {
    if !src.exists() {
        return;
    }
    if !is_dir {
        let needs_copy = match (std::fs::metadata(src), std::fs::metadata(dst)) {
            (Ok(sm), Ok(dm)) => sm.modified().ok() != dm.modified().ok() || sm.len() != dm.len(),
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if needs_copy {
            let _ = copy_file_atomic(src, dst);
        }
    }
}

/// Copy `src` to `dst` via an adjacent temp file + atomic rename so an interrupted copy
/// never leaves a truncated rollout JSONL file in `iso_dir`.
fn copy_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("rollout");
    let tmp = dst.with_file_name(format!(".{file_name}.tmp.{}", uuid::Uuid::new_v4().simple()));
    if let Err(err) = std::fs::copy(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Copy `root_sid` and any `forked_from_id` ancestors missing from `iso_dir/sessions` out of
/// `base_dir/sessions`, preserving exact `YYYY/MM/DD/rollout-*.jsonl` relative paths.
fn sync_rollout_lineage(base_dir: &Path, iso_dir: &Path, root_sid: &str) {
    let base_sessions = base_dir.join("sessions");
    let iso_sessions = iso_dir.join("sessions");
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = Some(root_sid.to_string());

    while let Some(sid) = cur.take() {
        if !is_safe_session_id(&sid) || !seen.insert(sid.clone()) || seen.len() > MAX_LINEAGE_DEPTH
        {
            break;
        }
        let existing_in_iso = find_rollout_file(&iso_sessions, &sid, MAX_SESSION_SCAN_DEPTH);
        let active_path = if let Some(p) = existing_in_iso {
            Some(p)
        } else if let Some(src) = find_rollout_file(&base_sessions, &sid, MAX_SESSION_SCAN_DEPTH) {
            if let Ok(rel) = src.strip_prefix(base_dir) {
                let dst = iso_dir.join(rel);
                if copy_file_atomic(&src, &dst).is_ok() {
                    Some(dst)
                } else {
                    Some(src)
                }
            } else {
                Some(src)
            }
        } else {
            None
        };

        if let Some(path) = active_path {
            cur = read_forked_from_id(&path);
        }
    }
}

fn find_rollout_file(root: &Path, sid: &str, max_depth: usize) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }
    let exact = format!("{sid}.jsonl");
    let suffix = format!("-{sid}.jsonl");
    find_rollout_walk(root, &exact, &suffix, 0, max_depth)
}

fn find_rollout_walk(
    dir: &Path,
    exact: &str,
    suffix: &str,
    depth: usize,
    max_depth: usize,
) -> Option<PathBuf> {
    if depth > max_depth {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if let Some(found) = find_rollout_walk(&path, exact, suffix, depth + 1, max_depth) {
                return Some(found);
            }
        } else if ft.is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == exact || (name.starts_with("rollout-") && name.ends_with(suffix)) {
                return Some(path);
            }
        }
    }
    None
}

fn read_forked_from_id(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    for line in reader.lines().take(5).flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if val.get("type").and_then(|v| v.as_str()) == Some("session_meta") {
                return val
                    .get("payload")
                    .and_then(|p| p.get("forked_from_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "codex_home_tests.rs"]
mod tests;
