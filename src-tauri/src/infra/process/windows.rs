use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use std::time::Duration;

use tokio::fs::File as TokioFile;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, FALSE, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, STILL_ACTIVE, TRUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOW,
};

use crate::execution::wire::ProcessIdentity;
use crate::infra::process::{build_process_identity, now_epoch_secs, ProcessStdio, ProcessTreeSpec};

pub type ManagedStdin = TokioFile;
pub type ManagedStdout = TokioFile;
pub type ManagedStderr = TokioFile;

struct OwnedWinHandle(HANDLE);

// Safety: Win32 process/job/thread handles are kernel objects safe to transfer across threads.
unsafe impl Send for OwnedWinHandle {}
unsafe impl Sync for OwnedWinHandle {}

impl OwnedWinHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = null_mut();
        }
    }
}

/// Windows Job-Object isolated subprocess handle (P0-9 / N-P1-02).
///
/// Creates an anonymous Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`,
/// spawns the target suspended via `CreateProcessW(CREATE_SUSPENDED)`, assigns the process
/// to the Job Object, and only then calls `ResumeThread`. Closing the Job or calling
/// [`terminate_tree`] kills the process and all descendants (including `cmd.exe /C` subtrees).
pub struct ManagedChild {
    job: OwnedWinHandle,
    process: OwnedWinHandle,
    pid: u32,
    job_id: String,
    started_at: f64,
    stdin: Option<ManagedStdin>,
    stdout: Option<ManagedStdout>,
    stderr: Option<ManagedStderr>,
    exit_status: Option<ExitStatus>,
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"')) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn build_command_line(program: &Path, args: &[String]) -> Vec<u16> {
    let mut cmdline = quote_win_arg(&program.to_string_lossy());
    for arg in args {
        cmdline.push(' ');
        cmdline.push_str(&quote_win_arg(arg));
    }
    to_wide_null(OsStr::new(&cmdline))
}

fn build_environment_block(extra: &[(OsString, OsString)]) -> Vec<u16> {
    let mut map: std::collections::BTreeMap<String, (OsString, OsString)> =
        std::collections::BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        map.insert(k.to_string_lossy().to_ascii_uppercase(), (k, v));
    }
    for (k, v) in extra {
        map.insert(k.to_string_lossy().to_ascii_uppercase(), (k.clone(), v.clone()));
    }
    let mut block: Vec<u16> = Vec::new();
    for (_, (k, v)) in map {
        block.extend(k.encode_wide());
        block.push('=' as u16);
        block.extend(v.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn open_nul_handle(for_write: bool) -> io::Result<OwnedWinHandle> {
    let nul = to_wide_null(OsStr::new("NUL"));
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: TRUE,
    };
    let access = if for_write {
        FILE_GENERIC_WRITE
    } else {
        FILE_GENERIC_READ
    };
    let h = unsafe {
        CreateFileW(
            nul.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(OwnedWinHandle(h))
}

fn create_inheritable_pipe(child_reads: bool) -> io::Result<(OwnedWinHandle, OwnedWinHandle)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: TRUE,
    };
    let mut read_h: HANDLE = null_mut();
    let mut write_h: HANDLE = null_mut();
    let ok = unsafe { CreatePipe(&mut read_h, &mut write_h, &sa, 0) };
    if ok == FALSE {
        return Err(io::Error::last_os_error());
    }
    let read_owned = OwnedWinHandle(read_h);
    let write_owned = OwnedWinHandle(write_h);
    let (child_end, parent_end) = if child_reads {
        (read_owned, write_owned)
    } else {
        (write_owned, read_owned)
    };
    // Clear inherit flag on the parent end so child never keeps its own pipe open.
    let cleared = unsafe { SetHandleInformation(parent_end.raw(), HANDLE_FLAG_INHERIT, 0) };
    if cleared == FALSE {
        return Err(io::Error::last_os_error());
    }
    Ok((child_end, parent_end))
}

fn owned_handle_to_tokio_file(mut handle: OwnedWinHandle) -> TokioFile {
    let raw = handle.0 as RawHandle;
    handle.0 = null_mut(); // Ownership transferred to std::fs::File.
    let std_file = unsafe { std::fs::File::from_raw_handle(raw) };
    TokioFile::from_std(std_file)
}

impl ManagedChild {
    pub fn spawn(spec: ProcessTreeSpec) -> io::Result<Self> {
        // 1. Create anonymous Job Object with KILL_ON_JOB_CLOSE.
        let job_raw = unsafe { CreateJobObjectW(null(), null()) };
        if job_raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedWinHandle(job_raw);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set_ok = unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set_ok == FALSE {
            return Err(io::Error::last_os_error());
        }

        // 2. Prepare child/parent stdio handles.
        let (child_stdin, parent_stdin) = match spec.stdin {
            ProcessStdio::Piped => {
                let (c, p) = create_inheritable_pipe(true)?;
                (c, Some(p))
            }
            ProcessStdio::Null => (open_nul_handle(false)?, None),
        };
        let (child_stdout, parent_stdout) = match spec.stdout {
            ProcessStdio::Piped => {
                let (c, p) = create_inheritable_pipe(false)?;
                (c, Some(p))
            }
            ProcessStdio::Null => (open_nul_handle(true)?, None),
        };
        let (child_stderr, parent_stderr) = match spec.stderr {
            ProcessStdio::Piped => {
                let (c, p) = create_inheritable_pipe(false)?;
                (c, Some(p))
            }
            ProcessStdio::Null => (open_nul_handle(true)?, None),
        };

        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdInput = child_stdin.raw();
        startup.hStdOutput = child_stdout.raw();
        startup.hStdError = child_stderr.raw();

        let mut proc_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let mut cmdline = build_command_line(&spec.program, &spec.args);
        let env_block = build_environment_block(&spec.env);
        let cwd_wide = spec.cwd.as_ref().map(|d| to_wide_null(d.as_os_str()));

        let mut flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT;
        if spec.hide_window {
            flags |= CREATE_NO_WINDOW;
        }

        // 3. CreateProcessW suspended so zero instructions run before Job assignment.
        let created = unsafe {
            CreateProcessW(
                null(),
                cmdline.as_mut_ptr(),
                null(),
                null(),
                TRUE,
                flags,
                env_block.as_ptr().cast(),
                cwd_wide.as_ref().map_or(null(), |w| w.as_ptr()),
                &startup,
                &mut proc_info,
            )
        };
        // Close child-side stdio handles in parent immediately regardless of spawn result.
        drop(child_stdin);
        drop(child_stdout);
        drop(child_stderr);

        if created == FALSE {
            return Err(io::Error::last_os_error());
        }

        let process = OwnedWinHandle(proc_info.hProcess);
        let thread = OwnedWinHandle(proc_info.hThread);
        let pid = proc_info.dwProcessId;

        // 4. Assign suspended process into Job Object; if assignment fails, terminate & clean up.
        let assigned = unsafe { AssignProcessToJobObject(job.raw(), process.raw()) };
        if assigned == FALSE {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = TerminateProcess(process.raw(), 1);
                let _ = WaitForSingleObject(process.raw(), 1000);
            }
            drop(thread);
            return Err(err);
        }

        // 5. Resume main thread only after confirmed Job assignment.
        let prev_suspend = unsafe { ResumeThread(thread.raw()) };
        if prev_suspend == u32::MAX {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = TerminateJobObject(job.raw(), 1);
                let _ = WaitForSingleObject(process.raw(), 1000);
            }
            drop(thread);
            return Err(err);
        }
        drop(thread);

        let started_at = now_epoch_secs();
        let job_id = format!("winjob_{pid}_{}", (started_at * 1000.0) as u64);

        Ok(Self {
            job,
            process,
            pid,
            job_id,
            started_at,
            stdin: parent_stdin.map(owned_handle_to_tokio_file),
            stdout: parent_stdout.map(owned_handle_to_tokio_file),
            stderr: parent_stderr.map(owned_handle_to_tokio_file),
            exit_status: None,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    pub fn is_isolated(&self) -> bool {
        true
    }

    pub fn process_identity(&self) -> ProcessIdentity {
        build_process_identity(self.pid, self.started_at, None, Some(self.job_id.clone()))
    }

    pub fn take_stdin(&mut self) -> Option<ManagedStdin> {
        self.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ManagedStdout> {
        self.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ManagedStderr> {
        self.stderr.take()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(st) = self.exit_status {
            return Ok(Some(st));
        }
        let mut code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(self.process.raw(), &mut code) };
        if ok == FALSE {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
        }
        if code == STILL_ACTIVE as u32 {
            Ok(None)
        } else {
            let st = ExitStatus::from_raw(code);
            self.exit_status = Some(st);
            Ok(Some(st))
        }
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(st) = self.exit_status {
            return Ok(st);
        }
        let raw_usize = self.process.raw() as usize;
        let code = tokio::task::spawn_blocking(move || -> io::Result<u32> {
            let handle = raw_usize as HANDLE;
            let wait_rc = unsafe { WaitForSingleObject(handle, u32::MAX) };
            if wait_rc != WAIT_OBJECT_0 {
                return Err(io::Error::last_os_error());
            }
            let mut exit_code: u32 = 0;
            let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
            if ok == FALSE {
                return Err(io::Error::last_os_error());
            }
            Ok(exit_code)
        })
        .await
        .map_err(|e| io::Error::other(e.to_string()))??;
        let st = ExitStatus::from_raw(code);
        self.exit_status = Some(st);
        Ok(st)
    }

    pub async fn terminate_tree(&mut self, grace: Duration) -> io::Result<Option<ExitStatus>> {
        if let Some(st) = self.exit_status {
            unsafe {
                let _ = TerminateJobObject(self.job.raw(), 1);
            }
            return Ok(Some(st));
        }
        if !grace.is_zero() {
            if let Ok(Ok(st)) = tokio::time::timeout(grace, self.wait()).await {
                unsafe {
                    let _ = TerminateJobObject(self.job.raw(), 1);
                }
                return Ok(Some(st));
            }
        }
        unsafe {
            let _ = TerminateJobObject(self.job.raw(), 1);
        }
        match tokio::time::timeout(Duration::from_millis(500), self.wait()).await {
            Ok(Ok(st)) => Ok(Some(st)),
            Ok(Err(e)) => Err(e),
            Err(_) => Ok(None),
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        // Explicit TerminateJobObject + closing job handle kills entire subtree immediately.
        unsafe {
            let _ = TerminateJobObject(self.job.raw(), 1);
        }
    }
}
