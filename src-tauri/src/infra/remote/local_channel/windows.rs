use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::path::Path;
use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::infra::remote::local_channel::{
    handle_authenticated_stream, read_frame, write_frame, LocalChannelContext, LocalChannelHandle,
    LocalChannelRequest, LocalChannelResponse,
};
use crate::shared::error::{AppError, AppResult};

/// Resolve the deterministic local Windows Named Pipe path for `runtime_dir`.
pub fn resolve_pipe_name(runtime_dir: &Path) -> String {
    let canonical = std::fs::canonicalize(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!(r"\\.\pipe\one-core-{}", &digest[..16])
}

struct OwnedSecurityDescriptor {
    ptr: *mut c_void,
}

unsafe impl Send for OwnedSecurityDescriptor {}

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                LocalFree(self.ptr);
            }
        }
    }
}

/// Build an explicit DACL security descriptor granting `GENERIC_ALL` strictly to the current
/// process user's SID (`D:(A;;GA;;;{USER_SID})`) so other local users & remote SMB clients cannot
/// open the Named Pipe (`D86` / `T-P0-05`).
fn build_current_user_security_descriptor() -> AppResult<OwnedSecurityDescriptor> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(AppError::with_detail(
                "local_channel.windows_token_failed",
                "OpenProcessToken failed",
            ));
        }

        let mut needed: u32 = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return Err(AppError::with_detail(
                "local_channel.windows_token_failed",
                "GetTokenInformation returned zero size",
            ));
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(AppError::with_detail(
                "local_channel.windows_token_failed",
                "GetTokenInformation(TokenUser) failed",
            ));
        }

        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_wstr: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid_wstr) == 0 || sid_wstr.is_null() {
            return Err(AppError::with_detail(
                "local_channel.windows_sid_failed",
                "ConvertSidToStringSidW failed",
            ));
        }
        let mut len = 0usize;
        while *sid_wstr.add(len) != 0 {
            len += 1;
        }
        let sid_str = String::from_utf16_lossy(std::slice::from_raw_parts(sid_wstr, len));
        LocalFree(sid_wstr as *mut c_void);

        let sddl = format!("D:(A;;GA;;;{sid_str})");
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd_ptr: *mut c_void = std::ptr::null_mut();
        let mut sd_size: u32 = 0;
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut sd_ptr,
            &mut sd_size,
        ) == 0
            || sd_ptr.is_null()
        {
            return Err(AppError::with_detail(
                "local_channel.windows_sddl_failed",
                "ConvertStringSecurityDescriptorToSecurityDescriptorW failed",
            ));
        }

        Ok(OwnedSecurityDescriptor { ptr: sd_ptr })
    }
}

fn create_pipe_instance(
    pipe_name: &str,
    first_instance: bool,
    sd: &OwnedSecurityDescriptor,
) -> AppResult<tokio::net::windows::named_pipe::NamedPipeServer> {
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.ptr,
        bInheritHandle: 0,
    };
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first_instance)
        .reject_remote_clients(true);
    unsafe {
        opts.create_with_security_attributes_raw(pipe_name, &mut sa as *mut _ as *mut c_void)
            .map_err(|e| {
                AppError::with_detail(
                    "local_channel.bind_failed",
                    format!("Failed to create Windows named pipe {pipe_name}: {e}"),
                )
            })
    }
}

pub async fn start_windows_server(
    runtime_dir: &Path,
    ctx: LocalChannelContext,
    cancel: CancellationToken,
    tracker: &TaskTracker,
) -> AppResult<LocalChannelHandle> {
    let pipe_name = resolve_pipe_name(runtime_dir);
    let sd = build_current_user_security_descriptor()?;
    let mut server = create_pipe_instance(&pipe_name, true, &sd)?;

    let endpoint_str = pipe_name.clone();
    let conn_tracker = tracker.clone();
    let server_cancel = cancel.clone();

    tracker.spawn(async move {
        let _sd_owner = sd;
        loop {
            tokio::select! {
                _ = server_cancel.cancelled() => {
                    tracing::info!("[local_channel:windows] shutting down named pipe server");
                    break;
                }
                res = server.connect() => {
                    if let Err(err) = res {
                        tracing::warn!("[local_channel:windows] connect failed: {err}");
                        break;
                    }
                    let connected = server;
                    match create_pipe_instance(&pipe_name, false, &_sd_owner) {
                        Ok(next) => server = next,
                        Err(err) => {
                            tracing::error!("[local_channel:windows] failed to create next pipe instance: {err}");
                            let conn_ctx = ctx.clone();
                            let conn_cancel = server_cancel.clone();
                            conn_tracker.spawn(async move {
                                handle_authenticated_stream(connected, conn_ctx, conn_cancel).await;
                            });
                            break;
                        }
                    }
                    let conn_ctx = ctx.clone();
                    let conn_cancel = server_cancel.clone();
                    conn_tracker.spawn(async move {
                        handle_authenticated_stream(connected, conn_ctx, conn_cancel).await;
                    });
                }
            }
        }
    });

    Ok(LocalChannelHandle {
        endpoint: endpoint_str,
    })
}

pub async fn request_once(
    endpoint: &str,
    req: &LocalChannelRequest,
) -> AppResult<LocalChannelResponse> {
    let mut client = ClientOptions::new().open(endpoint).map_err(|e| {
        AppError::with_detail("local_channel.connect_failed", format!("{endpoint}: {e}"))
    })?;
    write_frame(&mut client, req).await?;
    let resp: LocalChannelResponse = read_frame(&mut client)
        .await?
        .ok_or_else(|| AppError::with_detail("local_channel.eof", "Core closed named pipe before replying"))?;
    Ok(resp)
}
