use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub uploads_dir: PathBuf,
    pub models_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    pub sandboxes_dir: PathBuf,
}

impl AppPaths {
    pub fn from_data_dir(data_dir: PathBuf) -> Self {
        let db_path = data_dir.join("agent_wechat.sqlite3");
        let uploads_dir = data_dir.join("uploads");
        let models_dir = data_dir.join("models");
        let runtime_dir = data_dir.join("runtime");
        let logs_dir = data_dir.join("logs");
        let worktrees_dir = data_dir.join("worktrees");
        let sandboxes_dir = data_dir.join("sandboxes");
        Self {
            data_dir,
            db_path,
            uploads_dir,
            models_dir,
            runtime_dir,
            logs_dir,
            worktrees_dir,
            sandboxes_dir,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(&self.uploads_dir)?;
        std::fs::create_dir_all(&self.models_dir)?;
        std::fs::create_dir_all(&self.runtime_dir)?;
        std::fs::create_dir_all(&self.logs_dir)?;
        std::fs::create_dir_all(&self.worktrees_dir)?;
        std::fs::create_dir_all(&self.sandboxes_dir)?;
        Ok(())
    }
}

/// Resolve the effective app data directory, honoring an optional `ONE_DATA_DIR` override
/// (with `~` expansion) so a developer can safely run an isolated `tauri dev` preview instance
/// alongside a stable host `One.app` without SQLite contention.
pub fn resolve_app_data_dir(default_dir: PathBuf) -> (PathBuf, bool) {
    let env_val = std::env::var("ONE_DATA_DIR").ok();
    resolve_app_data_dir_with(default_dir, env_val.as_deref())
}

fn resolve_app_data_dir_with(default_dir: PathBuf, override_val: Option<&str>) -> (PathBuf, bool) {
    if let Some(trimmed) = override_val.map(str::trim).filter(|s| !s.is_empty()) {
        return (expand_tilde(trimmed), true);
    }
    (default_dir, false)
}

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Default base working directory when user has not explicitly configured one.
pub fn default_workspace_dir() -> String {
    let work = home_dir().join("work");
    if work.is_dir() {
        return work.to_string_lossy().into_owned();
    }
    home_dir().to_string_lossy().into_owned()
}

/// Clean, empty neutral directory used as the process working directory when a chat's
/// parent project has no local code repository bound, so CLI agents (agy/codex/qoder)
/// do not accidentally attach to an unrelated workspace on disk.
pub fn unbound_workspace_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("one-unbound-workspace");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Normalize path string by trimming whitespace and trailing directory separators (except root).
pub fn normalize_path_str(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed == "/" || (trimmed.len() == 3 && trimmed.ends_with(":\\")) {
        return trimmed.to_string();
    }
    trimmed.trim_end_matches(['/', '\\']).to_string()
}

/// Expand leading `~` cross-platform.
pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(trimmed)
}

/// Extract clean folder display name without exposing full filesystem path.
pub fn folder_base_name(raw: &str) -> String {
    let norm = normalize_path_str(raw);
    if norm.is_empty() {
        return String::new();
    }
    Path::new(&norm)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(norm)
}

/// Resolve a candidate path into an existing directory (walking up parents or falling back to home).
pub fn resolve_existing_dir(candidate: &str, fallback: &str) -> PathBuf {
    for raw in [candidate, fallback] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut path = expand_tilde(trimmed);
        while !path.exists() {
            match path.parent() {
                Some(parent) if parent != path => path = parent.to_path_buf(),
                _ => break,
            }
        }
        if path.is_dir() {
            return path.canonicalize().unwrap_or(path);
        }
    }
    home_dir()
}

/// Locate the legacy Python prototype data directory for automatic one-time migration.
pub fn detect_legacy_data_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("AGENT_CHAT_LEGACY_DATA_DIR") {
        let p = expand_tilde(&env_dir);
        if p.join("agent_wechat.sqlite3").is_file() {
            return Some(p);
        }
    }
    let candidates = [
        home_dir().join("work").join("agent-wechat").join("data"),
        home_dir().join("agent-wechat").join("data"),
    ];
    candidates
        .into_iter()
        .find(|dir| dir.join("agent_wechat.sqlite3").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_app_data_dir_with_override_expands_tilde_and_falls_back_cleanly() {
        let def = PathBuf::from("/tmp/default-one");
        assert_eq!(resolve_app_data_dir_with(def.clone(), None), (def.clone(), false));
        assert_eq!(resolve_app_data_dir_with(def.clone(), Some("   ")), (def.clone(), false));
        let (custom, is_custom) = resolve_app_data_dir_with(def, Some("~/.one-dev"));
        assert!(is_custom);
        assert_eq!(custom, home_dir().join(".one-dev"));
    }
}
