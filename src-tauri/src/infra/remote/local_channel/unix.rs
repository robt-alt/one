use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::infra::remote::local_channel::{
    handle_authenticated_stream, read_frame, write_frame, LocalChannelContext, LocalChannelHandle,
    LocalChannelRequest, LocalChannelResponse,
};
use crate::shared::error::{AppError, AppResult};

/// macOS `sockaddr_un.sun_path` is 104 bytes including NUL; leave safe headroom.
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;

/// RAII cleanup guard removing `<socket_path>` when `LocalChannelHandle` is dropped.
pub struct UnixSocketCleanupGuard {
    socket_path: PathBuf,
}

impl Drop for UnixSocketCleanupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

/// Resolve the Unix domain socket path for `runtime_dir`.
/// Uses `<runtime_dir>/local/core.sock` whenever within OS `sun_path` limits, otherwise uses a
/// deterministic per-UID `0700` directory in `/tmp` so deep data directories & temp test paths
/// always bind reliably on macOS and Linux.
pub fn resolve_socket_path(runtime_dir: &Path) -> PathBuf {
    let preferred = runtime_dir.join("local").join("core.sock");
    if preferred.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        return preferred;
    }
    let uid = nix::unistd::geteuid().as_raw();
    let canonical = fs::canonicalize(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hex::encode(hasher.finalize());
    let short = &digest[..16];
    PathBuf::from("/tmp")
        .join(format!("one-lc-{uid}-{short}"))
        .join("core.sock")
}

/// Ensure the parent directory exists, is NOT a symlink, is owned by current UID, and is `0700`.
fn ensure_private_socket_dir(dir: &Path) -> AppResult<()> {
    let my_uid = nix::unistd::geteuid().as_raw();
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(AppError::forbidden("local_channel.unsafe_socket_dir")
                .with_param("path", dir.to_string_lossy().into_owned()));
        }
        if meta.uid() != my_uid {
            return Err(AppError::forbidden("local_channel.socket_dir_owner_mismatch"));
        }
        if (meta.mode() & 0o077) != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != my_uid {
        return Err(AppError::forbidden("local_channel.unsafe_socket_dir"));
    }
    Ok(())
}

/// Verify client-side before connecting that both parent dir (`0700`, same UID, non-symlink) and
/// socket file (`0600`, same UID, real Unix socket, non-symlink) pass strict OS permission checks.
pub fn verify_socket_permissions(socket_path: &Path) -> AppResult<()> {
    let my_uid = nix::unistd::geteuid().as_raw();
    let parent = socket_path
        .parent()
        .ok_or_else(|| AppError::invalid("local_channel.invalid_endpoint"))?;
    let dir_meta = fs::symlink_metadata(parent).map_err(|e| {
        AppError::with_detail("local_channel.unreachable", format!("socket dir unavailable: {e}"))
    })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Err(AppError::forbidden("local_channel.unsafe_socket_dir"));
    }
    if dir_meta.uid() != my_uid || (dir_meta.mode() & 0o077) != 0 {
        return Err(AppError::forbidden("local_channel.unsafe_socket_dir_permissions"));
    }

    let sock_meta = fs::symlink_metadata(socket_path).map_err(|e| {
        AppError::with_detail("local_channel.unreachable", format!("socket unavailable: {e}"))
    })?;
    if sock_meta.file_type().is_symlink() || !sock_meta.file_type().is_socket() {
        return Err(AppError::forbidden("local_channel.unsafe_socket_file"));
    }
    if sock_meta.uid() != my_uid || (sock_meta.mode() & 0o077) != 0 {
        return Err(AppError::forbidden("local_channel.unsafe_socket_permissions"));
    }
    Ok(())
}

pub async fn start_unix_server(
    runtime_dir: &Path,
    ctx: LocalChannelContext,
    cancel: CancellationToken,
    tracker: &TaskTracker,
) -> AppResult<LocalChannelHandle> {
    let socket_path = resolve_socket_path(runtime_dir);
    let parent = socket_path
        .parent()
        .ok_or_else(|| AppError::invalid("local_channel.invalid_endpoint"))?;
    ensure_private_socket_dir(parent)?;

    // Remove any stale socket file inside our verified 0700 directory (Core holds DirectoryLock).
    if let Ok(meta) = fs::symlink_metadata(&socket_path) {
        if meta.file_type().is_symlink() || meta.file_type().is_socket() {
            let _ = fs::remove_file(&socket_path);
        } else {
            return Err(AppError::forbidden("local_channel.unsafe_socket_file"));
        }
    }

    let listener = UnixListener::bind(&socket_path).map_err(|e| {
        AppError::with_detail(
            "local_channel.bind_failed",
            format!("Failed to bind {}: {e}", socket_path.display()),
        )
    })?;
    fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;

    let expected_uid = nix::unistd::geteuid().as_raw();
    let endpoint_str = socket_path.to_string_lossy().into_owned();
    let cleanup = UnixSocketCleanupGuard {
        socket_path: socket_path.clone(),
    };
    let conn_tracker = tracker.clone();
    let server_cancel = cancel.clone();

    tracker.spawn(async move {
        loop {
            tokio::select! {
                _ = server_cancel.cancelled() => {
                    tracing::info!("[local_channel:unix] shutting down listener");
                    break;
                }
                accept_res = listener.accept() => {
                    let Ok((stream, _addr)) = accept_res else {
                        continue;
                    };
                    // Mandatory OS peer UID verification (SO_PEERCRED on Linux / LOCAL_PEERCRED/getpeereid on macOS).
                    match stream.peer_cred() {
                        Ok(cred) if cred.uid() == expected_uid => {}
                        Ok(cred) => {
                            tracing::warn!(
                                "[local_channel:unix] rejected peer uid={} (expected uid={})",
                                cred.uid(),
                                expected_uid
                            );
                            continue;
                        }
                        Err(err) => {
                            tracing::warn!("[local_channel:unix] peer_cred check failed: {err}");
                            continue;
                        }
                    }
                    let conn_ctx = ctx.clone();
                    let conn_cancel = server_cancel.clone();
                    conn_tracker.spawn(async move {
                        handle_authenticated_stream(stream, conn_ctx, conn_cancel).await;
                    });
                }
            }
        }
    });

    Ok(LocalChannelHandle {
        endpoint: endpoint_str,
        _cleanup: cleanup,
    })
}

pub async fn request_once(
    endpoint: &str,
    req: &LocalChannelRequest,
) -> AppResult<LocalChannelResponse> {
    let socket_path = Path::new(endpoint);
    verify_socket_permissions(socket_path)?;
    let mut stream = UnixStream::connect(socket_path).await.map_err(|e| {
        AppError::with_detail("local_channel.connect_failed", format!("{endpoint}: {e}"))
    })?;
    write_frame(&mut stream, req).await?;
    let resp: LocalChannelResponse = read_frame(&mut stream)
        .await?
        .ok_or_else(|| AppError::with_detail("local_channel.eof", "Core closed local channel before replying"))?;
    Ok(resp)
}
