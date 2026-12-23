use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;

use crate::shared::error::{AppError, AppResult};

const MAX_LOG_TAIL_CHARS: usize = 8000;
pub const DEFAULT_VERIFY_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone)]
pub struct CommandVerifyOutcome {
    pub passed: bool,
    pub exit_code: i32,
    pub summary: String,
    pub log_tail: String,
    pub duration_ms: i64,
}

/// Execute a host project script (`setup_cmd` or `verify_cmd`) inside `sandbox_path`
/// asynchronously with `stdin(null)`, `kill_on_drop(true)`, and a hard timeout so
/// WorkOrder cancellation or hanging commands never deadlock the pipeline or orphan processes.
pub async fn run_shell_command(
    sandbox_path: &Path,
    command_line: &str,
) -> AppResult<CommandVerifyOutcome> {
    run_shell_command_with_timeout(sandbox_path, command_line, DEFAULT_VERIFY_TIMEOUT_SECS).await
}

pub async fn run_shell_command_with_timeout(
    sandbox_path: &Path,
    command_line: &str,
    timeout_secs: u64,
) -> AppResult<CommandVerifyOutcome> {
    let trimmed = command_line.trim();
    if trimmed.is_empty() {
        return Ok(CommandVerifyOutcome {
            passed: true,
            exit_code: 0,
            summary: "No verification command configured".to_string(),
            log_tail: String::new(),
            duration_ms: 0,
        });
    }

    let started = Instant::now();
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", trimmed]);
        c.creation_flags(0x08000000);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-lc", trimmed]);
        c
    };

    cmd.current_dir(sandbox_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = cmd
        .spawn()
        .map_err(|e| AppError::internal(format!("Failed to launch command '{trimmed}': {e}")))?;

    let wait_res =
        tokio::time::timeout(Duration::from_secs(timeout_secs.max(1)), child.wait_with_output())
            .await;

    let duration_ms = started.elapsed().as_millis() as i64;

    let output = match wait_res {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return Err(AppError::internal(format!(
                "Failed waiting on command '{trimmed}': {e}"
            )));
        }
        Err(_) => {
            return Ok(CommandVerifyOutcome {
                passed: false,
                exit_code: -1,
                summary: format!("Timed out after {timeout_secs}s"),
                log_tail: format!("Command timed out after {timeout_secs}s: {trimmed}"),
                duration_ms,
            });
        }
    };

    let exit_code = output.status.code().unwrap_or(-1);
    let passed = output.status.success();

    let mut combined = String::new();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stderr.trim());
    }

    let log_tail: String = if combined.chars().count() > MAX_LOG_TAIL_CHARS {
        let skip = combined.chars().count() - MAX_LOG_TAIL_CHARS;
        combined.chars().skip(skip).collect()
    } else {
        combined
    };

    let summary = if passed {
        format!("Passed (exit 0, {duration_ms}ms)")
    } else {
        format!("Failed (exit {exit_code}, {duration_ms}ms)")
    };

    Ok(CommandVerifyOutcome {
        passed,
        exit_code,
        summary,
        log_tail,
        duration_ms,
    })
}
