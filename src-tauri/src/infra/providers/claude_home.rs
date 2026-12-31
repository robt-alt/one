//! Space-scoped `CLAUDE_CONFIG_DIR` resolution & isolation for Claude Code CLI (T-P0-06).
//!
//! Shared single-source resolver used by `adapters/claude_code.rs` (launch, probe, session cleanup)
//! and `usage_collector.rs` (local session transcript telemetry) so launch, history lookup, and
//! usage accounting always agree on the exact config directory boundary.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use sha2::{Digest, Sha256};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::shared::paths::{expand_tilde, home_dir};

const SHARED_CLAUDE_FILES: &[&str] = &[
    ".credentials.json",
    "credentials.json",
    "settings.json",
    "CLAUDE.md",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeIsolationOutcome {
    ExplicitOverride(PathBuf),
    Isolated { dir: PathBuf, isolation_ref: String },
    NeedsIsolatedLogin {
        dir: PathBuf,
        isolation_ref: String,
        reason: String,
    },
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

pub fn scoped_claude_homes_root(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("claude_homes")
}

/// Compute an irreversible opaque `isolation_ref` and concrete `CLAUDE_CONFIG_DIR` for `space_id`.
pub fn scoped_claude_config_dir(runtime_dir: &Path, space_id: &str) -> (PathBuf, String) {
    let clean_space = if space_id.trim().is_empty() {
        DEFAULT_SPACE_ID
    } else {
        space_id.trim()
    };
    let mut hasher = Sha256::new();
    hasher.update(b"one-claude-iso-v1:");
    hasher.update(clean_space.as_bytes());
    let digest = hex::encode(hasher.finalize());
    let isolation_ref = format!("claude_{}", &digest[..16]);
    let dir = scoped_claude_homes_root(runtime_dir).join(&isolation_ref);
    (dir, isolation_ref)
}

pub fn explicit_claude_config_dir(extra_env: &[(String, String)]) -> Option<PathBuf> {
    if let Some((_, val)) = extra_env
        .iter()
        .rev()
        .find(|(k, v)| k.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR") && !v.trim().is_empty())
    {
        return Some(expand_tilde(val.trim()));
    }
    std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(|v| expand_tilde(&v))
}

/// Returns `true` when Claude authentication is portable across `CLAUDE_CONFIG_DIR` directories
/// (API key / auth token env var, or file-based `.credentials.json` / `credentials.json`).
pub fn has_portable_claude_auth(base_dir: &Path, extra_env: &[(String, String)]) -> bool {
    let has_env_key = extra_env.iter().any(|(k, v)| {
        (k.eq_ignore_ascii_case("ANTHROPIC_API_KEY")
            || k.eq_ignore_ascii_case("ANTHROPIC_AUTH_TOKEN"))
            && !v.trim().is_empty()
    }) || std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
        || std::env::var("ANTHROPIC_AUTH_TOKEN")
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
    if has_env_key {
        return true;
    }
    base_dir.join(".credentials.json").is_file() || base_dir.join("credentials.json").is_file()
}

/// Check if an isolated Claude config dir has its own local OAuth/API metadata (`.claude.json` or credentials file).
pub fn has_isolated_claude_login(iso_dir: &Path) -> bool {
    if iso_dir.join(".credentials.json").is_file() || iso_dir.join("credentials.json").is_file() {
        return true;
    }
    if let Ok(raw) = std::fs::read_to_string(iso_dir.join(".claude.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            let has_oauth = val.get("oauthAccount").is_some_and(|v| !v.is_null());
            let has_key = val
                .get("primaryApiKey")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            if has_oauth || has_key {
                return true;
            }
        }
    }
    false
}

/// Resolve and prepare space-isolated `CLAUDE_CONFIG_DIR` following the exact T-P0-06 boundary.
pub fn prepare_scoped_claude_config_dir(
    runtime_dir: &Path,
    base_dir: &Path,
    space_id: &str,
    extra_env: &[(String, String)],
    strict_space_isolation: bool,
) -> ClaudeIsolationOutcome {
    if let Some(explicit) = explicit_claude_config_dir(extra_env) {
        return ClaudeIsolationOutcome::ExplicitOverride(explicit);
    }

    let (iso_dir, isolation_ref) = scoped_claude_config_dir(runtime_dir, space_id);
    let own_auth = has_isolated_claude_login(&iso_dir);
    let portable_auth = has_portable_claude_auth(base_dir, extra_env);

    if !own_auth && !portable_auth {
        let clean_space = space_id.trim();
        let is_non_default_space =
            !clean_space.is_empty() && clean_space != DEFAULT_SPACE_ID;
        if strict_space_isolation && is_non_default_space {
            tracing::warn!(
                "[claude_home] isolation_ref={} decision=needs_isolated_login (non-default space without portable auth)",
                isolation_ref
            );
            return ClaudeIsolationOutcome::NeedsIsolatedLogin {
                dir: iso_dir,
                isolation_ref,
                reason: "Non-default workspace requires isolated Claude login (CLAUDE_CONFIG_DIR) or portable API key to prevent cross-space history leakage".to_string(),
            };
        }
        tracing::debug!(
            "[claude_home] isolation_ref={} decision=unisolated_keychain_fallback",
            isolation_ref
        );
        return ClaudeIsolationOutcome::UnisolatedKeychainFallback {
            reason: "Keychain-only ~/.claude OAuth on default space".to_string(),
        };
    }

    let lock = dir_init_mutex(&iso_dir);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = std::fs::create_dir_all(&iso_dir) {
        return ClaudeIsolationOutcome::NeedsIsolatedLogin {
            dir: iso_dir,
            isolation_ref,
            reason: format!("Failed to initialize isolated CLAUDE_CONFIG_DIR: {err}"),
        };
    }
    for name in SHARED_CLAUDE_FILES {
        sync_shared_file(&base_dir.join(name), &iso_dir.join(name));
    }
    tracing::debug!(
        "[claude_home] isolation_ref={} decision=isolated own_auth={}",
        isolation_ref,
        own_auth
    );
    ClaudeIsolationOutcome::Isolated {
        dir: iso_dir,
        isolation_ref,
    }
}

/// Shared directory resolver for Claude `projects/` transcripts across launch, cleanup, and usage.
pub fn list_claude_project_roots(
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
        push_unique(dir.join("projects"));
    }
    if let Some(explicit) = explicit_claude_config_dir(extra_env) {
        push_unique(explicit.join("projects"));
    }
    if let Some(rt_dir) = runtime_dir {
        let scoped_root = scoped_claude_homes_root(rt_dir);
        if let Ok(entries) = std::fs::read_dir(&scoped_root) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path().join("projects"))
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for d in dirs {
                push_unique(d);
            }
        }
    }
    push_unique(home_dir().join(".claude").join("projects"));
    roots
}

#[cfg(unix)]
fn sync_shared_file(src: &Path, dst: &Path) {
    if !src.is_file() {
        return;
    }
    match std::fs::symlink_metadata(dst) {
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                return;
            }
            if std::fs::read_link(dst).ok().as_deref() == Some(src) {
                return;
            }
            let _ = std::fs::remove_file(dst);
        }
        Err(_) => {}
    }
    let _ = std::os::unix::fs::symlink(src, dst);
}

#[cfg(not(unix))]
fn sync_shared_file(src: &Path, dst: &Path) {
    if !src.is_file() || dst.exists() {
        return;
    }
    let _ = std::fs::copy(src, dst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_home_isolates_spaces_with_portable_auth_and_blocks_cross_space_keychain_leak() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("user_claude");
        let rt = tmp.path().join("runtime");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("settings.json"), r#"{"theme":"light"}"#).unwrap();

        // Without portable auth, default space falls back while non-default space requires isolated login.
        let has_host_key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
            || std::env::var("ANTHROPIC_AUTH_TOKEN")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
        if !has_host_key {
            let def = prepare_scoped_claude_config_dir(&rt, &base, DEFAULT_SPACE_ID, &[], true);
            assert!(matches!(def, ClaudeIsolationOutcome::UnisolatedKeychainFallback { .. }));

            let sp_b = prepare_scoped_claude_config_dir(&rt, &base, "space_b", &[], true);
            assert!(matches!(sp_b, ClaudeIsolationOutcome::NeedsIsolatedLogin { .. }));
        }

        // With portable API key env, two spaces receive distinct isolated CLAUDE_CONFIG_DIR roots.
        let env = vec![("ANTHROPIC_API_KEY".to_string(), "sk-ant-test".to_string())];
        let iso_a = match prepare_scoped_claude_config_dir(&rt, &base, DEFAULT_SPACE_ID, &env, true)
        {
            ClaudeIsolationOutcome::Isolated { dir, .. } => dir,
            other => panic!("expected Isolated for space A, got {other:?}"),
        };
        let iso_b = match prepare_scoped_claude_config_dir(&rt, &base, "space_b", &env, true) {
            ClaudeIsolationOutcome::Isolated { dir, .. } => dir,
            other => panic!("expected Isolated for space B, got {other:?}"),
        };
        assert_ne!(iso_a, iso_b, "distinct spaces must get distinct CLAUDE_CONFIG_DIR paths");
        assert!(iso_a.join("settings.json").exists());
        assert!(iso_b.join("settings.json").exists());
        assert!(!iso_a.join("projects").exists(), "projects history must never be symlinked");

        // Shared resolver discovers both scoped roots.
        std::fs::create_dir_all(iso_b.join("projects")).unwrap();
        let roots = list_claude_project_roots(Some(&rt), &[], Some(&iso_b));
        assert_eq!(roots[0], iso_b.join("projects"));
    }
}
