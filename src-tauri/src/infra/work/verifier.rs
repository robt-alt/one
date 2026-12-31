use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

use crate::infra::process::{
    run_managed_command_to_output, ManagedOutputOutcome, ProcessStdio, ProcessTreeSpec,
};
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
/// inside an isolated process tree (`process_group(0)` / Windows Job Object) with a hard
/// timeout so cancellation or hanging scripts never orphan grandchild processes (P0-9).
pub async fn run_shell_command(
    sandbox_path: &Path,
    command_line: &str,
) -> AppResult<CommandVerifyOutcome> {
    run_shell_command_with_cancel(sandbox_path, command_line, DEFAULT_VERIFY_TIMEOUT_SECS, None)
        .await
}

pub async fn run_shell_command_with_timeout(
    sandbox_path: &Path,
    command_line: &str,
    timeout_secs: u64,
) -> AppResult<CommandVerifyOutcome> {
    run_shell_command_with_cancel(sandbox_path, command_line, timeout_secs, None).await
}

pub async fn run_shell_command_with_cancel(
    sandbox_path: &Path,
    command_line: &str,
    timeout_secs: u64,
    cancel: Option<&CancellationToken>,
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
    let spec = ProcessTreeSpec::new("cmd.exe")
        .args(["/C", trimmed])
        .cwd(sandbox_path)
        .stdin(ProcessStdio::Null)
        .stdout(ProcessStdio::Piped)
        .stderr(ProcessStdio::Piped);
    #[cfg(not(windows))]
    let spec = ProcessTreeSpec::new("sh")
        .args(["-lc", trimmed])
        .cwd(sandbox_path)
        .stdin(ProcessStdio::Null)
        .stdout(ProcessStdio::Piped)
        .stderr(ProcessStdio::Piped);

    let outcome = run_managed_command_to_output(
        spec,
        Some(Duration::from_secs(timeout_secs.max(1))),
        cancel,
    )
    .await
    .map_err(|e| AppError::internal(format!("Failed to launch command '{trimmed}': {e}")))?;

    let duration_ms = started.elapsed().as_millis() as i64;

    let (status, stdout_bytes, stderr_bytes) = match outcome {
        ManagedOutputOutcome::Exited {
            status,
            stdout,
            stderr,
        } => (status, stdout, stderr),
        ManagedOutputOutcome::TimedOut { stdout, stderr } => {
            let tail = format_combined_log_tail(&stdout, &stderr);
            return Ok(CommandVerifyOutcome {
                passed: false,
                exit_code: -1,
                summary: format!("Timed out after {timeout_secs}s"),
                log_tail: if tail.is_empty() {
                    format!("Command timed out after {timeout_secs}s: {trimmed}")
                } else {
                    format!("Command timed out after {timeout_secs}s: {trimmed}\n{tail}")
                },
                duration_ms,
            });
        }
        ManagedOutputOutcome::Cancelled { stdout, stderr } => {
            let tail = format_combined_log_tail(&stdout, &stderr);
            return Ok(CommandVerifyOutcome {
                passed: false,
                exit_code: 130,
                summary: format!("Cancelled ({duration_ms}ms)"),
                log_tail: if tail.is_empty() {
                    format!("Command cancelled: {trimmed}")
                } else {
                    format!("Command cancelled: {trimmed}\n{tail}")
                },
                duration_ms,
            });
        }
    };

    let exit_code = status.code().unwrap_or(-1);
    let passed = status.success();
    let log_tail = format_combined_log_tail(&stdout_bytes, &stderr_bytes);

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

fn format_combined_log_tail(stdout_bytes: &[u8], stderr_bytes: &[u8]) -> String {
    let mut combined = String::new();
    let stdout = String::from_utf8_lossy(stdout_bytes);
    let stderr = String::from_utf8_lossy(stderr_bytes);
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stderr.trim());
    }
    if combined.chars().count() > MAX_LOG_TAIL_CHARS {
        let skip = combined.chars().count() - MAX_LOG_TAIL_CHARS;
        combined.chars().skip(skip).collect()
    } else {
        combined
    }
}
