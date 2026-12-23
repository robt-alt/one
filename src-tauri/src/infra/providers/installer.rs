use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::infra::providers::cli_locator::{
    build_augmented_path, is_windows_cmd_shim, managed_cli_bin_dir, managed_cli_root_dir,
    resolve_cli,
};
use crate::shared::error::{AppError, AppResult};

fn normalize_npm_install_spec(npm_package: &str) -> String {
    let trimmed = npm_package.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Scoped package `@scope/name` has a leading `@`; check whether another `@tag/@ver` follows.
    let has_tag = if let Some(rest) = trimmed.strip_prefix('@') {
        rest.contains('@')
    } else {
        trimmed.contains('@')
    };
    if has_tag {
        trimmed.to_string()
    } else {
        format!("{trimmed}@latest")
    }
}

/// Install an npm-distributed CLI into an isolated directory under `<runtime_dir>/cli/<provider_id>`
/// without mutating global npm packages or requiring elevated privileges.
pub async fn install_managed_npm_cli<F>(
    runtime_dir: &Path,
    provider_id: &str,
    npm_package: &str,
    expected_cli: &str,
    on_line: F,
) -> AppResult<PathBuf>
where
    F: Fn(String) + Send + Sync + 'static,
{
    let install_spec = normalize_npm_install_spec(npm_package);
    let npm_exe = resolve_cli("npm").ok_or_else(|| {
        AppError::invalid("provider.npm_not_found")
            .with_param("package", npm_package.to_string())
    })?;

    let target_root = managed_cli_root_dir(runtime_dir, provider_id);
    std::fs::create_dir_all(&target_root)?;

    // Ensure a minimal package.json exists so `npm install --prefix` never walks up parent directories.
    let pkg_json = target_root.join("package.json");
    if !pkg_json.is_file() {
        let minimal = format!(
            "{{\n  \"name\": \"one-cli-{provider_id}\",\n  \"private\": true\n}}\n"
        );
        std::fs::write(&pkg_json, minimal)?;
    }

    on_line(format!(
        "$ npm install --prefix {} {}",
        target_root.display(),
        install_spec
    ));

    let mut cmd = if is_windows_cmd_shim(&npm_exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&npm_exe);
        c
    } else {
        Command::new(&npm_exe)
    };
    cmd.args([
        "install",
        "--prefix",
        &target_root.to_string_lossy(),
        "--no-audit",
        "--no-fund",
        &install_spec,
    ])
    .env("PATH", build_augmented_path())
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }

    let mut child = cmd.spawn().map_err(|e| {
        AppError::internal(format!("Failed to start npm install for `{npm_package}`: {e}"))
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let cb = std::sync::Arc::new(on_line);

    let cb_out = cb.clone();
    let out_task = tokio::spawn(async move {
        if let Some(out) = stdout_pipe {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let clean = line.trim_end().to_string();
                if !clean.is_empty() {
                    cb_out(clean);
                }
            }
        }
    });

    let cb_err = cb.clone();
    let err_task = tokio::spawn(async move {
        let mut primary_err = String::new();
        let mut last_err = String::new();
        if let Some(err) = stderr_pipe {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let clean = line.trim_end().to_string();
                if !clean.is_empty() {
                    if primary_err.is_empty()
                        && (clean.contains("npm error ") || clean.contains("ERR!"))
                        && !clean.contains("complete log of this run")
                    {
                        primary_err = clean.clone();
                    }
                    if !clean.contains("complete log of this run") {
                        last_err = clean.clone();
                    }
                    cb_err(clean);
                }
            }
        }
        if !primary_err.is_empty() {
            primary_err
        } else {
            last_err
        }
    });

    let status = tokio::time::timeout(Duration::from_secs(300), child.wait())
        .await
        .map_err(|_| {
            AppError::invalid("provider.install_timeout")
                .with_param("package", npm_package.to_string())
        })?
        .map_err(|e| AppError::internal(format!("npm install wait failed: {e}")))?;

    let _ = out_task.await;
    let last_err = err_task.await.unwrap_or_default();

    if !status.success() {
        return Err(AppError::with_detail("provider.install_failed", last_err)
            .with_param("package", npm_package.to_string()));
    }

    let bin_dir = managed_cli_bin_dir(runtime_dir, provider_id);
    let candidate = if cfg!(target_os = "windows") {
        let cmd_shim = bin_dir.join(format!("{expected_cli}.cmd"));
        if cmd_shim.is_file() {
            cmd_shim
        } else {
            bin_dir.join(expected_cli)
        }
    } else {
        bin_dir.join(expected_cli)
    };

    if candidate.is_file() {
        cb(format!("Installed: {}", candidate.display()));
        return Ok(candidate);
    }

    Err(AppError::invalid("provider.install_binary_missing")
        .with_param("cli", expected_cli.to_string())
        .with_param("dir", bin_dir.to_string_lossy().into_owned()))
}

/// Remove a One-managed isolated CLI installation directory (`<runtime_dir>/cli/<provider_id>`).
/// Never touches global user binaries outside One's runtime directory.
pub fn uninstall_managed_npm_cli(runtime_dir: &Path, provider_id: &str) -> AppResult<bool> {
    let clean_id = provider_id.trim();
    if clean_id.is_empty()
        || clean_id.contains('/')
        || clean_id.contains('\\')
        || clean_id.contains("..")
    {
        return Err(
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        );
    }
    let cli_root = runtime_dir.join("cli");
    let target = managed_cli_root_dir(runtime_dir, clean_id);
    if !target.starts_with(&cli_root) || target == cli_root {
        return Err(AppError::internal("Refusing to remove unexpected CLI runtime path"));
    }
    if !target.exists() {
        return Ok(false);
    }
    // Atomically move aside first so an interrupted delete can never leave a half-broken CLI dir behind.
    let trash_dir = cli_root.join(format!(
        ".removing-{}-{}",
        clean_id,
        uuid::Uuid::new_v4().simple()
    ));
    let dir_to_delete = if std::fs::rename(&target, &trash_dir).is_ok() {
        trash_dir
    } else {
        target
    };
    std::fs::remove_dir_all(&dir_to_delete)?;
    Ok(true)
}

#[cfg(not(target_os = "windows"))]
fn sh_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

/// Launch an interactive native terminal running the provider's official OAuth / login command.
/// Secrets passed via `extra_env` are cleaned up automatically on script exit.
pub fn launch_interactive_login(
    exe: &Path,
    login_args: &[String],
    extra_env: &[(String, String)],
) -> AppResult<String> {
    let display_cmd = if login_args.is_empty() {
        exe.to_string_lossy().into_owned()
    } else {
        format!("{} {}", exe.display(), login_args.join(" "))
    };

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let script_path = std::env::temp_dir().join(format!(
            "one-cli-login-{}.command",
            uuid::Uuid::new_v4().simple()
        ));
        let mut lines = vec![
            "#!/bin/bash".to_string(),
            "trap 'rm -f \"$0\"' EXIT".to_string(),
            format!(
                "export PATH={}",
                sh_quote(&build_augmented_path().to_string_lossy())
            ),
        ];
        for (k, v) in extra_env {
            if !k.trim().is_empty() && !v.trim().is_empty() {
                lines.push(format!("export {}={}", k.trim(), sh_quote(v.trim())));
            }
        }
        let mut invoke_parts = vec![sh_quote(&exe.to_string_lossy())];
        for arg in login_args {
            invoke_parts.push(sh_quote(arg));
        }
        lines.push(invoke_parts.join(" "));
        lines.push("echo ''".to_string());
        lines.push("echo '--- Login command finished. Return to One and click Re-scan. ---'".to_string());
        std::fs::write(&script_path, lines.join("\n") + "\n")?;
        let _ = std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o700));
        std::process::Command::new("open")
            .args(["-a", "Terminal"])
            .arg(&script_path)
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to open Terminal: {e}")))?;
        return Ok(display_cmd);
    }

    #[cfg(target_os = "windows")]
    {
        let mut c = std::process::Command::new("cmd.exe");
        c.args(["/C", "start", "One CLI Login", "cmd.exe", "/K"])
            .arg(exe)
            .args(login_args)
            .env("PATH", build_augmented_path());
        for (k, v) in extra_env {
            if !k.trim().is_empty() && !v.trim().is_empty() {
                c.env(k.trim(), v.trim());
            }
        }
        c.spawn()
            .map_err(|e| AppError::internal(format!("Failed to launch login terminal: {e}")))?;
        return Ok(display_cmd);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut invoke_parts = vec![sh_quote(&exe.to_string_lossy())];
        for arg in login_args {
            invoke_parts.push(sh_quote(arg));
        }
        let shell_cmd = format!("{}; exec bash", invoke_parts.join(" "));
        for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"] {
            if let Some(term_exe) = resolve_cli(term) {
                let mut c = std::process::Command::new(term_exe);
                if term == "gnome-terminal" {
                    c.args(["--", "bash", "-lc", &shell_cmd]);
                } else {
                    c.args(["-e", "bash", "-lc", &shell_cmd]);
                }
                for (k, v) in extra_env {
                    if !k.trim().is_empty() && !v.trim().is_empty() {
                        c.env(k.trim(), v.trim());
                    }
                }
                if c.spawn().is_ok() {
                    return Ok(display_cmd);
                }
            }
        }
        Err(AppError::internal(
            "No supported terminal emulator found; please run the login command manually",
        ))
    }
}

/// Open an official documentation / download URL in the system default browser.
pub fn open_external_url(url: &str) -> AppResult<()> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(AppError::invalid("provider.invalid_docs_url"));
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to open browser: {e}")))?;
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd.exe")
            .args(["/C", "start", "", trimmed])
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to open browser: {e}")))?;
        return Ok(());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to open browser: {e}")))?;
        return Ok(());
    }
}

/// Execute `<exe> --version` with a short timeout to verify that a resolved CLI binary runs cleanly.
pub async fn probe_cli_version(exe: &Path, extra_env: &[(String, String)]) -> Result<String, String> {
    let mut cmd = if is_windows_cmd_shim(exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.arg("--version")
        .env("PATH", build_augmented_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }

    let output = tokio::time::timeout(Duration::from_secs(6), cmd.output())
        .await
        .map_err(|_| "CLI --version check timed out".to_string())?
        .map_err(|e| format!("Failed to execute CLI: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first_line = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let truncated: String = first_line.chars().take(120).collect();

    if output.status.success() || !truncated.is_empty() {
        Ok(truncated)
    } else {
        Err(format!("Exited with status {}", output.status))
    }
}
