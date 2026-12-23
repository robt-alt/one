//! One-managed isolated `CODEX_HOME` directory for Codex CLI turns.
//!
//! Keeps One's Codex threads, SQLite state, and `thread-writer-locks` completely isolated inside
//! `<app_data_dir>/runtime/codex_home` so:
//! 1. One's group/agent conversations never clutter the user's Codex Desktop sidebar;
//! 2. Codex Desktop never acquires `thread-writer-locks` on One's active sessions (eliminating
//!    `already has an active writer` lock collisions);
//! 3. Shared user configuration (`config.toml`, `auth.json`, `skills`, `rules`, `AGENTS.md`, etc.)
//!    is mirrored via symlinks, and any existing or imported rollout lineage (`forked_from_id`
//!    chain) from `~/.codex/sessions` is migrated on demand into the isolated home.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::infra::providers::session_cleanup::is_safe_session_id;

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

/// Canonical isolated `CODEX_HOME` directory managed by One under `runtime_dir`.
pub fn isolated_codex_home_dir(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("codex_home")
}

/// Returns `true` when Codex authentication is portable across `CODEX_HOME` directories
/// (API key env var, file-based `auth.json`/`credentials.json`, or `config.toml` custom provider).
/// When `false` (e.g. macOS Keychain-only OAuth keyed strictly to `~/.codex`), callers stay on
/// `~/.codex` so user login is never broken.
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

/// Prepare One's isolated `CODEX_HOME` directory and migrate any required rollout lineage from
/// `base_dir/sessions` so existing active turns and imported sessions resume seamlessly.
///
/// Returns `None` when:
/// - The user explicitly configured a custom `CODEX_HOME` (in provider settings or process env), or
/// - Portable auth cannot be verified (protecting macOS Keychain-only `~/.codex` OAuth logins).
pub fn prepare_isolated_codex_home(
    runtime_dir: &Path,
    base_dir: &Path,
    extra_env: &[(String, String)],
    migrate_session_ids: &[&str],
) -> Option<PathBuf> {
    let explicit_override = extra_env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("CODEX_HOME") && !v.trim().is_empty())
        || std::env::var("CODEX_HOME")
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
    if explicit_override {
        return None;
    }
    if !has_portable_codex_auth(base_dir, extra_env) {
        return None;
    }

    let iso = isolated_codex_home_dir(runtime_dir);
    if std::fs::create_dir_all(&iso).is_err() {
        return None;
    }

    for name in SHARED_CODEX_FILES {
        sync_shared_entry(&base_dir.join(name), &iso.join(name), false);
    }
    for name in SHARED_CODEX_DIRS {
        sync_shared_entry(&base_dir.join(name), &iso.join(name), true);
    }

    for sid in migrate_session_ids {
        let trimmed = sid.trim();
        if !trimmed.is_empty() {
            sync_rollout_lineage(base_dir, &iso, trimmed);
        }
    }

    Some(iso)
}

#[cfg(unix)]
fn sync_shared_entry(src: &Path, dst: &Path, _is_dir: bool) {
    let src_exists = src.exists();
    match std::fs::symlink_metadata(dst) {
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                // Never clobber a real user-created file/dir in the isolated home.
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
            let _ = std::fs::copy(src, dst);
        }
    }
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
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::copy(&src, &dst).is_ok() {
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

fn read_forked_from_id(rollout_path: &Path) -> Option<String> {
    let file = File::open(rollout_path).ok()?;
    let mut reader = BufReader::new(file);
    let mut first_line = String::new();
    if reader.read_line(&mut first_line).ok()? == 0 {
        return None;
    }
    let val: Value = serde_json::from_str(first_line.trim()).ok()?;
    val.get("payload")
        .and_then(|p| p.get("forked_from_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_codex_home_mirrors_shared_config_and_migrates_fork_lineage_without_linking_sessions(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("user_codex");
        let runtime = tmp.path().join("one_runtime");
        std::fs::create_dir_all(base.join("skills")).unwrap();
        std::fs::create_dir_all(base.join("sessions/2026/12/24")).unwrap();
        std::fs::create_dir_all(base.join("thread-writer-locks")).unwrap();
        std::fs::write(
            base.join("config.toml"),
            "model_provider = \"custom\"\nmodel = \"gpt-5\"\n",
        )
        .unwrap();
        std::fs::write(base.join("skills/demo.txt"), "skill").unwrap();

        let parent_sid = "01a2a3ea-6abb-7a91-be00-65c9058d263c";
        let child_sid = "01a2a3ec-a848-75c1-9c6a-7358ba82e881";
        let parent_rel = format!("sessions/2026/12/24/rollout-2026-12-24T01-19-38-{parent_sid}.jsonl");
        let child_rel = format!("sessions/2026/12/24/rollout-2026-12-24T01-22-05-{child_sid}.jsonl");
        std::fs::write(
            base.join(&parent_rel),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{parent_sid}\",\"forked_from_id\":null}}}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            base.join(&child_rel),
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{child_sid}\",\"forked_from_id\":\"{parent_sid}\"}}}}\n"
            ),
        )
        .unwrap();

        // Explicit user override disables automatic isolation
        let explicit = vec![("CODEX_HOME".to_string(), "/custom/codex".to_string())];
        assert!(prepare_isolated_codex_home(&runtime, &base, &explicit, &[child_sid]).is_none());

        // Portable config auth activates isolated CODEX_HOME and migrates full fork lineage
        let iso = prepare_isolated_codex_home(&runtime, &base, &[], &[child_sid])
            .expect("should prepare isolated codex_home");
        assert_eq!(iso, runtime.join("codex_home"));
        assert!(iso.join("config.toml").exists());
        assert!(iso.join(&child_rel).is_file());
        assert!(iso.join(&parent_rel).is_file());
        // Must NEVER link user's sessions dir or thread-writer-locks into isolated home
        assert!(!iso
            .join("sessions")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!iso.join("thread-writer-locks").exists());
    }

    #[test]
    fn non_portable_keychain_only_codex_home_stays_unisolated() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("keychain_only_codex");
        let runtime = tmp.path().join("one_runtime");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("config.toml"), "model = \"gpt-5\"\n").unwrap();

        // Only verify when the host test environment doesn't export OPENAI_API_KEY
        if std::env::var("OPENAI_API_KEY")
            .ok()
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
        {
            assert!(!has_portable_codex_auth(&base, &[]));
            assert!(prepare_isolated_codex_home(&runtime, &base, &[], &[]).is_none());
        }
    }
}
