//! Cross-platform process tree isolation and cooperative termination (P0-9 / N-P1-02).
//!
//! - Unix: spawns every CLI, persistent harness, and shell verification command in its own
//!   dedicated process group (`process_group(0)`), verifies `getpgid(pid) == pid != self_pgrp`,
//!   and signals the verified group with `SIGTERM` -> grace -> `SIGKILL` (`killpg`).
//! - Windows: creates an anonymous Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`,
//!   starts the child `CREATE_SUSPENDED` via `CreateProcessW`, assigns it to the Job Object
//!   before `ResumeThread`, and terminates the entire Job (including `cmd.exe /C` descendants)
//!   on cancellation, timeout, or drop.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::execution::wire::ProcessIdentity;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{ManagedChild, ManagedStderr, ManagedStdin, ManagedStdout};
#[cfg(windows)]
pub use windows::{ManagedChild, ManagedStderr, ManagedStdout, ManagedStdin};

/// Standard I/O configuration for a managed subprocess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStdio {
    Null,
    Piped,
}

/// Cross-platform spawn specification consumed by [`ManagedChild::spawn`].
#[derive(Debug, Clone)]
pub struct ProcessTreeSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub stdin: ProcessStdio,
    pub stdout: ProcessStdio,
    pub stderr: ProcessStdio,
    pub hide_window: bool,
}

impl ProcessTreeSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            stdin: ProcessStdio::Null,
            stdout: ProcessStdio::Piped,
            stderr: ProcessStdio::Piped,
            hide_window: true,
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, val: impl Into<OsString>) -> Self {
        self.env.push((key.into(), val.into()));
        self
    }

    pub fn envs<I, K, V>(mut self, pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        for (k, v) in pairs {
            self.env.push((k.into(), v.into()));
        }
        self
    }

    pub fn stdin(mut self, mode: ProcessStdio) -> Self {
        self.stdin = mode;
        self
    }

    pub fn stdout(mut self, mode: ProcessStdio) -> Self {
        self.stdout = mode;
        self
    }

    pub fn stderr(mut self, mode: ProcessStdio) -> Self {
        self.stderr = mode;
        self
    }
}

/// Captured outcome of [`run_managed_command_to_output`].
#[derive(Debug)]
pub enum ManagedOutputOutcome {
    Exited {
        status: ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    Cancelled {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
}

pub(crate) fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Spawn a managed subprocess tree and collect its stdout/stderr with optional timeout and
/// cooperative [`CancellationToken`]. On cancellation or timeout, tears down the entire
/// isolated process group / Job Object before returning.
pub async fn run_managed_command_to_output(
    spec: ProcessTreeSpec,
    timeout: Option<Duration>,
    cancel: Option<&CancellationToken>,
) -> io::Result<ManagedOutputOutcome> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Ok(ManagedOutputOutcome::Cancelled {
            stdout: Vec::new(),
            stderr: Vec::new(),
        });
    }

    let mut child = ManagedChild::spawn(spec)?;
    let stdout_pipe = child.take_stdout();
    let stderr_pipe = child.take_stderr();

    let stdout_handle = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf).await;
        }
        buf
    });
    let stderr_handle = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_end(&mut buf).await;
        }
        buf
    });

    enum WaitOutcome {
        Exited(io::Result<ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let wait_outcome = match (timeout, cancel) {
        (Some(limit), Some(tok)) => {
            tokio::select! {
                _ = tok.cancelled() => WaitOutcome::Cancelled,
                res = tokio::time::timeout(limit, child.wait()) => match res {
                    Ok(exit_res) => WaitOutcome::Exited(exit_res),
                    Err(_) => WaitOutcome::TimedOut,
                }
            }
        }
        (Some(limit), None) => match tokio::time::timeout(limit, child.wait()).await {
            Ok(exit_res) => WaitOutcome::Exited(exit_res),
            Err(_) => WaitOutcome::TimedOut,
        },
        (None, Some(tok)) => {
            tokio::select! {
                _ = tok.cancelled() => WaitOutcome::Cancelled,
                exit_res = child.wait() => WaitOutcome::Exited(exit_res),
            }
        }
        (None, None) => WaitOutcome::Exited(child.wait().await),
    };

    match wait_outcome {
        WaitOutcome::Exited(Ok(status)) => {
            let stdout = tokio::time::timeout(Duration::from_millis(500), stdout_handle)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let stderr = tokio::time::timeout(Duration::from_millis(500), stderr_handle)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            Ok(ManagedOutputOutcome::Exited {
                status,
                stdout,
                stderr,
            })
        }
        WaitOutcome::Exited(Err(err)) => {
            let _ = child.terminate_tree(Duration::from_millis(250)).await;
            Err(err)
        }
        WaitOutcome::TimedOut => {
            let _ = child.terminate_tree(Duration::from_millis(400)).await;
            let stdout = tokio::time::timeout(Duration::from_millis(300), stdout_handle)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let stderr = tokio::time::timeout(Duration::from_millis(300), stderr_handle)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            Ok(ManagedOutputOutcome::TimedOut { stdout, stderr })
        }
        WaitOutcome::Cancelled => {
            let _ = child.terminate_tree(Duration::from_millis(400)).await;
            let stdout = tokio::time::timeout(Duration::from_millis(300), stdout_handle)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let stderr = tokio::time::timeout(Duration::from_millis(300), stderr_handle)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            Ok(ManagedOutputOutcome::Cancelled { stdout, stderr })
        }
    }
}

/// Ensure [`ProcessIdentity`] is always constructible with platform metadata.
pub fn build_process_identity(
    pid: u32,
    started_at: f64,
    process_group: Option<i64>,
    job_id: Option<String>,
) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        started_at,
        process_group,
        job_id,
    }
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
