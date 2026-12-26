use std::collections::HashSet;
use std::path::Path;

use crate::domain::settings::AppSettings;
use crate::infra::providers::adapter::ProbeContext;
use crate::infra::providers::registry::find_adapter;

/// Strictly validate an external CLI session ID before touching local CLI state or spawning a
/// cleanup subcommand. Rejects empty strings, short tokens, path separators, wildcards, and spaces.
pub fn is_safe_session_id(session_id: &str) -> bool {
    let trimmed = session_id.trim();
    if trimmed.len() < 8 || trimmed.len() > 128 {
        return false;
    }
    trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Provider-agnostic best-effort deletion of a single ephemeral CLI session (created by a
/// WorkUnit, parent synthesis, or background memory job).
///
/// Guarantees that any ID present in `protected_session_ids` (such as an active room session or
/// another non-terminal WorkUnit's session) is NEVER deleted.
pub fn cleanup_ephemeral_provider_session(
    provider: &str,
    session_id: &str,
    protected_session_ids: &HashSet<String>,
    settings: &AppSettings,
    runtime_dir: Option<&Path>,
) -> bool {
    let sid = session_id.trim();
    if sid.is_empty() || protected_session_ids.contains(sid) {
        return false;
    }
    let Some(adapter) = find_adapter(provider) else {
        return false;
    };
    let probe_ctx = ProbeContext {
        sidecar: None,
        runtime_dir,
        ollama_base_url: &settings.ollama_base_url,
        acp_agents: &settings.acp_agents,
        provider_configs: Some(&settings.provider_configs),
    };
    adapter.delete_session(sid, &probe_ctx)
}

/// Safely scan `root` up to `max_depth` (without following symlinks) and remove ONLY regular files
/// whose exact filename satisfies `matcher`. Never deletes directories.
pub fn remove_exact_session_files(
    root: &Path,
    max_depth: usize,
    matcher: impl Fn(&str) -> bool,
) -> usize {
    fn walk(
        dir: &Path,
        depth: usize,
        max_depth: usize,
        matcher: &dyn Fn(&str) -> bool,
        removed: &mut usize,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if matcher(&name) && std::fs::remove_file(&path).is_ok() {
                    *removed += 1;
                }
            } else if meta.is_dir() && depth < max_depth {
                walk(&path, depth + 1, max_depth, matcher, removed);
            }
        }
    }

    if !root.is_dir() {
        return 0;
    }
    let mut removed = 0usize;
    walk(root, 0, max_depth, &matcher, &mut removed);
    removed
}
