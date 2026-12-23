use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::infra::providers::cli_locator::resolve_cli;
use crate::infra::work::driver::CapturedArtifact;

const ENV_CANDIDATES: &[&str] = &[
    ".env",
    ".env.local",
    ".env.development",
    ".env.development.local",
    ".env.test",
    ".env.test.local",
];

fn is_git_ignored(repo_dir: &Path, rel_name: &str) -> bool {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_dir)
        .args(["check-ignore", "-q", rel_name])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// Zero-config invisible sandbox hydration executed automatically right after a fresh isolated
/// sandbox is created:
/// - Copies top-level gitignored `.env*` files from the formal directory so local secrets/env work
///   out-of-the-box without ever risking accidental Git commits (`git check-ignore -q` guarded).
/// - On macOS APFS, copy-on-write clones gitignored `node_modules` (`cp -c -R`) in milliseconds
///   with zero extra disk usage while keeping the sandbox 100% isolated from the main repo.
pub fn hydrate_sandbox_env(driver_id: &str, source_dir: &Path, sandbox_dir: &Path) {
    if driver_id != "git_worktree"
        || source_dir == sandbox_dir
        || !source_dir.is_dir()
        || !sandbox_dir.is_dir()
    {
        return;
    }

    for &name in ENV_CANDIDATES {
        let src = source_dir.join(name);
        let dst = sandbox_dir.join(name);
        if src.is_file() && !dst.exists() && is_git_ignored(sandbox_dir, name) {
            let _ = std::fs::copy(&src, &dst);
        }
    }

    #[cfg(target_os = "macos")]
    {
        let src_nm = source_dir.join("node_modules");
        let dst_nm = sandbox_dir.join("node_modules");
        if src_nm.is_dir() && !dst_nm.exists() && is_git_ignored(sandbox_dir, "node_modules") {
            let _ = Command::new("cp")
                .args(["-c", "-R"])
                .arg(&src_nm)
                .arg(&dst_nm)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Zero-config automatic verifier inference for code workspaces.
/// Only triggers when code files were added or modified AND the required host toolchain is present.
/// Non-code domains (3D assets, images, Markdown docs) cleanly return `None` without noise.
pub fn infer_auto_verify_command(
    sandbox_dir: &Path,
    artifacts: &[CapturedArtifact],
) -> Option<String> {
    let changed_code: Vec<&CapturedArtifact> = artifacts
        .iter()
        .filter(|a| a.artifact_kind == "code" && a.change_kind != "deleted")
        .collect();
    if changed_code.is_empty() {
        return None;
    }

    // 1. Node / TypeScript project with hydrated `node_modules`
    let pkg_path = sandbox_dir.join("package.json");
    if pkg_path.is_file() && sandbox_dir.join("node_modules").is_dir() && resolve_cli("npm").is_some()
    {
        if let Ok(raw) = std::fs::read_to_string(&pkg_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(scripts) = val.get("scripts").and_then(|s| s.as_object()) {
                    if scripts.contains_key("typecheck") {
                        return Some("npm run typecheck".to_string());
                    }
                    if scripts.contains_key("build") {
                        return Some("npm run build".to_string());
                    }
                }
            }
        }
    }

    // 2. Rust crate at sandbox root
    if sandbox_dir.join("Cargo.toml").is_file() && resolve_cli("cargo").is_some() {
        return Some("cargo check".to_string());
    }

    // 3. Go module at sandbox root
    if sandbox_dir.join("go.mod").is_file() && resolve_cli("go").is_some() {
        return Some("go build ./...".to_string());
    }

    // 4. Python syntax verification on modified `.py` files
    let py_files: Vec<&str> = changed_code
        .iter()
        .map(|a| a.relative_path.as_str())
        .filter(|p| {
            p.to_ascii_lowercase().ends_with(".py")
                && !p.chars().any(|c| matches!(c, '\0' | '\r' | '\n'))
        })
        .take(12)
        .collect();
    if !py_files.is_empty() {
        #[cfg(not(windows))]
        if resolve_cli("python3").is_some() {
            let quoted: Vec<String> = py_files.into_iter().map(shell_single_quote).collect();
            return Some(format!("python3 -m py_compile {}", quoted.join(" ")));
        }
        #[cfg(windows)]
        {
            let py_cmd = ["python", "py", "python3"]
                .into_iter()
                .find(|bin| resolve_cli(bin).is_some());
            if let Some(bin) = py_cmd {
                let safe_files: Vec<String> = py_files
                    .into_iter()
                    .filter(|p| !p.chars().any(|c| matches!(c, '"' | '%' | '!' | '&' | '|' | '^')))
                    .map(|p| format!("\"{p}\""))
                    .collect();
                if !safe_files.is_empty() {
                    return Some(format!("{bin} -m py_compile {}", safe_files.join(" ")));
                }
            }
        }
    }

    None
}
