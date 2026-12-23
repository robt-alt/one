use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::shared::paths::{expand_tilde, home_dir};

fn extra_search_dirs() -> &'static [PathBuf] {
    static CACHED: OnceLock<Vec<PathBuf>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let home = home_dir();
            let mut dirs = vec![
                home.join(".local").join("bin"),
                home.join(".cargo").join("bin"),
                home.join(".volta").join("bin"),
                home.join(".asdf").join("shims"),
                home.join(".npm-global").join("bin"),
            ];

            // Pick up nvm-managed Node/CLI binaries (newest version first) so GUI apps detect CLIs without restart.
            let nvm_versions = home.join(".nvm").join("versions").join("node");
            if let Ok(entries) = std::fs::read_dir(&nvm_versions) {
                let mut bins: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path().join("bin"))
                    .filter(|p| p.is_dir())
                    .collect();
                bins.sort();
                bins.reverse();
                dirs.extend(bins);
            }

            #[cfg(target_os = "windows")]
            {
                if let Ok(appdata) = std::env::var("APPDATA") {
                    dirs.push(PathBuf::from(appdata).join("npm"));
                }
                if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
                    let p = PathBuf::from(local_appdata);
                    dirs.push(p.join("Programs"));
                    dirs.push(p.join("Microsoft").join("WinGet").join("Links"));
                }
                dirs.push(home.join("scoop").join("shims"));
            }

            #[cfg(not(target_os = "windows"))]
            {
                dirs.push(PathBuf::from("/opt/homebrew/bin"));
                dirs.push(PathBuf::from("/usr/local/bin"));
            }

            dirs
        })
        .as_slice()
}

/// Root directory where One installs managed npm CLI packages for a given provider.
pub fn managed_cli_root_dir(runtime_dir: &Path, provider_id: &str) -> PathBuf {
    runtime_dir.join("cli").join(provider_id)
}

/// Executable bin directory inside a One-managed CLI installation.
pub fn managed_cli_bin_dir(runtime_dir: &Path, provider_id: &str) -> PathBuf {
    managed_cli_root_dir(runtime_dir, provider_id)
        .join("node_modules")
        .join(".bin")
}

#[cfg(target_os = "windows")]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(not(target_os = "windows"))]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

fn find_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        let direct = dir.join(name);
        if is_executable_file(&direct) {
            return Some(direct);
        }
        for ext in pathext.split(';').filter(|s| !s.is_empty()) {
            let lower = ext.to_ascii_lowercase();
            let cand = dir.join(format!("{name}{lower}"));
            if is_executable_file(&cand) {
                return Some(cand);
            }
            let cand_orig = dir.join(format!("{name}{ext}"));
            if is_executable_file(&cand_orig) {
                return Some(cand_orig);
            }
        }
        None
    }

    #[cfg(not(target_os = "windows"))]
    {
        let cand = dir.join(name);
        if is_executable_file(&cand) {
            Some(cand)
        } else {
            None
        }
    }
}

/// Resolve a CLI executable across `PATH` and OS-standard user install locations (macOS & Windows).
pub fn resolve_cli(name: &str) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Some(found) = find_in_dir(&dir, name) {
                return Some(found);
            }
        }
    }
    for dir in extra_search_dirs() {
        if let Some(found) = find_in_dir(dir, name) {
            return Some(found);
        }
    }
    None
}

/// Resolve a provider's CLI executable in priority order:
/// 1. User-configured explicit `binary_path` (supports `~`)
/// 2. One-managed isolated install directory (`<runtime_dir>/cli/<provider_id>/node_modules/.bin`)
/// 3. System `PATH` and standard user install locations
///
/// Returns `(resolved_path, is_managed_install)`.
pub fn resolve_cli_for_provider(
    provider_id: &str,
    cli_name: &str,
    custom_binary_path: &str,
    runtime_dir: Option<&Path>,
) -> Option<(PathBuf, bool)> {
    let custom = custom_binary_path.trim();
    if !custom.is_empty() {
        let p = expand_tilde(custom);
        if is_executable_file(&p) {
            return Some((p, false));
        }
        return None;
    }

    if let Some(rt_dir) = runtime_dir {
        let bin_dir = managed_cli_bin_dir(rt_dir, provider_id);
        if let Some(found) = find_in_dir(&bin_dir, cli_name) {
            return Some((found, true));
        }
    }

    resolve_cli(cli_name).map(|p| (p, false))
}

/// Build an augmented OS-native `PATH` value so GUI-launched apps find user CLI tools cleanly.
pub fn build_augmented_path() -> OsString {
    let mut existing: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    for extra in extra_search_dirs().iter().rev() {
        if !existing.contains(extra) {
            existing.insert(0, extra.clone());
        }
    }
    std::env::join_paths(existing).unwrap_or_default()
}

/// Check whether a resolved executable is a Windows batch/cmd shim requiring `cmd.exe /C`.
pub fn is_windows_cmd_shim(exe: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        exe.extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(), "cmd" | "bat"))
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = exe;
        false
    }
}
