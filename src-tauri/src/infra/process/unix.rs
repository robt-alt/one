use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use nix::sys::signal::{killpg, Signal};
use nix::unistd::{getpgid, getpgrp, Pid};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

use crate::execution::wire::ProcessIdentity;
use crate::infra::process::{build_process_identity, now_epoch_secs, ProcessStdio, ProcessTreeSpec};

pub type ManagedStdin = ChildStdin;
pub type ManagedStdout = ChildStdout;
pub type ManagedStderr = ChildStderr;

/// Unix process-group isolated subprocess handle (P0-9 / N-P1-02).
///
/// Always launches with `process_group(0)` and verifies `getpgid(child_pid) == child_pid != self_pgrp`
/// before ever issuing `killpg`. Never signals an unverified or already-reaped process group.
pub struct ManagedChild {
    child: Child,
    pid: Option<u32>,
    started_at: f64,
    verified_pgid: Option<Pid>,
    reaped: bool,
    exit_status: Option<ExitStatus>,
}

fn stdio_to_std(mode: ProcessStdio) -> Stdio {
    match mode {
        ProcessStdio::Null => Stdio::null(),
        ProcessStdio::Piped => Stdio::piped(),
    }
}

fn verify_exclusive_pgid(pid: u32) -> Option<Pid> {
    let raw = i32::try_from(pid).ok()?;
    if raw <= 0 {
        return None;
    }
    let child_pid = Pid::from_raw(raw);
    let pgid = getpgid(Some(child_pid)).ok()?;
    let self_pgrp = getpgrp();
    if pgid.as_raw() == raw && pgid.as_raw() > 0 && pgid != self_pgrp {
        Some(pgid)
    } else {
        None
    }
}

fn pgid_still_belongs_to_child(pid: Option<u32>, verified_pgid: Pid) -> bool {
    let self_pgrp = getpgrp();
    if verified_pgid.as_raw() <= 0 || verified_pgid == self_pgrp {
        return false;
    }
    match pid.and_then(|p| i32::try_from(p).ok()).filter(|&r| r > 0) {
        Some(raw) => match getpgid(Some(Pid::from_raw(raw))) {
            Ok(actual) => actual == verified_pgid,
            Err(_) => false,
        },
        None => false,
    }
}

impl ManagedChild {
    pub fn spawn(spec: ProcessTreeSpec) -> io::Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(stdio_to_std(spec.stdin))
            .stdout(stdio_to_std(spec.stdout))
            .stderr(stdio_to_std(spec.stderr))
            .process_group(0)
            .kill_on_drop(true);

        if let Some(cwd) = spec.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in spec.env {
            cmd.env(k, v);
        }

        let child = cmd.spawn()?;
        let pid = child.id();
        let started_at = now_epoch_secs();
        let verified_pgid = pid.and_then(verify_exclusive_pgid);
        if verified_pgid.is_none() {
            tracing::warn!(
                "[process:unix] child pid={:?} pgid could not be verified as exclusive; killpg disabled for this handle",
                pid
            );
        }

        Ok(Self {
            child,
            pid,
            started_at,
            verified_pgid,
            reaped: false,
            exit_status: None,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn is_isolated(&self) -> bool {
        self.verified_pgid.is_some()
    }

    pub fn process_identity(&self) -> ProcessIdentity {
        build_process_identity(
            self.pid.unwrap_or(0),
            self.started_at,
            self.verified_pgid.map(|p| i64::from(p.as_raw())),
            None,
        )
    }

    pub fn take_stdin(&mut self) -> Option<ManagedStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ManagedStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ManagedStderr> {
        self.child.stderr.take()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.reaped {
            return Ok(self.exit_status);
        }
        match self.child.try_wait()? {
            Some(status) => {
                self.reaped = true;
                self.exit_status = Some(status);
                Ok(Some(status))
            }
            None => Ok(None),
        }
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.exit_status {
            return Ok(status);
        }
        let status = self.child.wait().await?;
        self.reaped = true;
        self.exit_status = Some(status);
        Ok(status)
    }

    /// Gracefully terminate the verified exclusive process group (`SIGTERM` -> `grace` -> `SIGKILL`),
    /// then reap the direct child handle. Refuses to signal unverified groups.
    pub async fn terminate_tree(&mut self, grace: Duration) -> io::Result<Option<ExitStatus>> {
        if self.reaped {
            return Ok(self.exit_status);
        }

        if let Some(pgid) = self.verified_pgid {
            if !grace.is_zero() && pgid_still_belongs_to_child(self.pid, pgid) {
                let _ = killpg(pgid, Signal::SIGTERM);
                match tokio::time::timeout(grace, self.child.wait()).await {
                    Ok(Ok(status)) => {
                        self.reaped = true;
                        self.exit_status = Some(status);
                        // If any background descendant in the dedicated group ignored SIGTERM
                        // after the group leader exited, terminate remaining group members now.
                        // POSIX prevents PID reuse while any process still holds this PGID.
                        if killpg(pgid, None).is_ok() {
                            let _ = killpg(pgid, Signal::SIGKILL);
                        }
                        return Ok(Some(status));
                    }
                    Ok(Err(e)) => return Err(e),
                    Err(_) => {
                        // Grace period expired; fall through to verified SIGKILL.
                    }
                }
            }

            if pgid_still_belongs_to_child(self.pid, pgid) {
                let _ = killpg(pgid, Signal::SIGKILL);
            } else {
                let _ = self.child.start_kill();
            }
        } else {
            let _ = self.child.start_kill();
        }

        match tokio::time::timeout(Duration::from_millis(500), self.child.wait()).await {
            Ok(Ok(status)) => {
                self.reaped = true;
                self.exit_status = Some(status);
                Ok(Some(status))
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Ok(None),
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if !self.reaped {
            if let Some(pgid) = self.verified_pgid {
                if pgid_still_belongs_to_child(self.pid, pgid) {
                    let _ = killpg(pgid, Signal::SIGKILL);
                }
            }
            let _ = self.child.start_kill();
        }
    }
}
