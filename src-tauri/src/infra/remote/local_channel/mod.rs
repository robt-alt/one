use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::application::AppServices;
use crate::domain::remote::{JoinHubClusterInput, SaveNamedTunnelConfigInput};
use crate::infra::files::upload_store::save_path_upload;
use crate::infra::remote::auth::RemoteAuthManager;
use crate::infra::remote::{rpc_dispatch, RemoteGatewayHandle};
use crate::infra::sqlite::legacy_migration::import_from_legacy_dir;
use crate::ipc::run_blocking;
use crate::shared::error::{AppError, AppResult};

#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

/// Wire protocol version checked during Protected Local Channel handshake (`D86` / `T-P0-05`).
pub const LOCAL_CHANNEL_PROTOCOL_VERSION: u32 = 1;
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Callback invoked when an OS-authenticated local client asks Core to enter maintenance mode
/// or perform a graceful shutdown. Arguments: `(reason, mark_maintenance)`.
pub type LocalShutdownCallback = Arc<dyn Fn(&str, bool) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LocalChannelRequest {
    Handshake {
        #[serde(default)]
        expected_data_dir: Option<String>,
        #[serde(default)]
        expected_protocol_version: Option<u32>,
        #[serde(default)]
        client_name: String,
    },
    AdminCall {
        cmd: String,
        #[serde(default)]
        args: Value,
        #[serde(default)]
        space_id: Option<String>,
    },
    PrepareMaintenance {
        #[serde(default)]
        reason: String,
    },
    RequestShutdown {
        #[serde(default)]
        reason: String,
    },
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LocalChannelResponse {
    HandshakeOk {
        pid: u32,
        boot_instance: String,
        data_dir: String,
        base_url: String,
        version: String,
        protocol_version: u32,
        session_token: String,
        expires_in_secs: u64,
    },
    AdminOk {
        result: Value,
    },
    Ack {
        ok: bool,
        detail: String,
    },
    Error {
        code: String,
        detail: String,
    },
}

/// Verified handshake metadata returned to a local client over the Protected Local Channel.
#[derive(Debug, Clone)]
pub struct LocalHandshakeInfo {
    pub pid: u32,
    pub boot_instance: String,
    pub data_dir: String,
    pub base_url: String,
    pub version: String,
    pub protocol_version: u32,
    pub session_token: String,
    pub expires_in_secs: u64,
}

/// Runtime context passed into the Protected Local Channel server.
/// Held strictly inside tracked server tasks and dropped cleanly when `CoreRuntime` shuts down.
#[derive(Clone)]
pub struct LocalChannelContext {
    pub data_dir: String,
    pub boot_instance: String,
    pub base_url: String,
    pub auth: Arc<RemoteAuthManager>,
    pub gateway: RemoteGatewayHandle,
    pub services: AppServices,
    pub on_shutdown_request: Option<LocalShutdownCallback>,
}

/// Running handle to the OS-protected local channel server.
pub struct LocalChannelHandle {
    endpoint: String,
    #[cfg(unix)]
    _cleanup: unix::UnixSocketCleanupGuard,
}

impl LocalChannelHandle {
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

/// Resolve the deterministic Protected Local Channel endpoint string for `runtime_dir`.
/// - Unix: `<runtime_dir>/local/core.sock` (`0700` dir, `0600` socket), falling back to a short
///   per-UID `0700` directory in `temp_dir` when `sun_path` would exceed OS limits (104B on macOS).
/// - Windows: `\\.\pipe\one-core-<sha256_prefix>`.
pub fn resolve_local_endpoint(runtime_dir: &Path) -> String {
    #[cfg(unix)]
    {
        unix::resolve_socket_path(runtime_dir)
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        windows::resolve_pipe_name(runtime_dir)
    }
}

/// Start the OS-authenticated Protected Local Channel server inside `tracker` with `cancel`.
pub async fn start_local_channel_server(
    runtime_dir: &Path,
    ctx: LocalChannelContext,
    cancel: CancellationToken,
    tracker: &TaskTracker,
) -> AppResult<LocalChannelHandle> {
    #[cfg(unix)]
    {
        unix::start_unix_server(runtime_dir, ctx, cancel, tracker).await
    }
    #[cfg(windows)]
    {
        windows::start_windows_server(runtime_dir, ctx, cancel, tracker).await
    }
}

/// Send one framed request to a running Protected Local Channel server and read its response.
pub async fn request_once(
    endpoint: &str,
    req: &LocalChannelRequest,
) -> AppResult<LocalChannelResponse> {
    #[cfg(unix)]
    {
        unix::request_once(endpoint, req).await
    }
    #[cfg(windows)]
    {
        windows::request_once(endpoint, req).await
    }
}

/// Execute a verified local handshake verifying `(data_dir, protocol_version)` and obtaining a
/// short-lived `one_loc_*` session token for local HTTP/WS RPC calls.
pub async fn handshake(
    endpoint: &str,
    expected_data_dir: Option<&Path>,
    client_name: &str,
) -> AppResult<LocalHandshakeInfo> {
    let expected_dir = expected_data_dir.map(normalize_path_str);
    let resp = request_once(
        endpoint,
        &LocalChannelRequest::Handshake {
            expected_data_dir: expected_dir,
            expected_protocol_version: Some(LOCAL_CHANNEL_PROTOCOL_VERSION),
            client_name: client_name.to_string(),
        },
    )
    .await?;

    match resp {
        LocalChannelResponse::HandshakeOk {
            pid,
            boot_instance,
            data_dir,
            base_url,
            version,
            protocol_version,
            session_token,
            expires_in_secs,
        } => Ok(LocalHandshakeInfo {
            pid,
            boot_instance,
            data_dir,
            base_url,
            version,
            protocol_version,
            session_token,
            expires_in_secs,
        }),
        LocalChannelResponse::Error { code, detail } => Err(AppError::with_detail(code, detail)),
        other => Err(AppError::with_detail(
            "local_channel.unexpected_response",
            format!("Unexpected handshake response: {other:?}"),
        )),
    }
}

/// Execute an OS-authenticated local-admin command over the Protected Local Channel.
pub async fn admin_call(
    endpoint: &str,
    cmd: &str,
    args: Value,
    space_id: Option<String>,
) -> AppResult<Value> {
    let resp = request_once(
        endpoint,
        &LocalChannelRequest::AdminCall {
            cmd: cmd.to_string(),
            args,
            space_id,
        },
    )
    .await?;

    match resp {
        LocalChannelResponse::AdminOk { result } => Ok(result),
        LocalChannelResponse::Error { code, detail } => Err(AppError::with_detail(code, detail)),
        other => Err(AppError::with_detail(
            "local_channel.unexpected_response",
            format!("Unexpected admin_call response: {other:?}"),
        )),
    }
}

/// Request Core to enter maintenance mode (writes maintenance marker & initiates clean shutdown).
pub async fn prepare_maintenance(endpoint: &str, reason: &str) -> AppResult<String> {
    let resp = request_once(
        endpoint,
        &LocalChannelRequest::PrepareMaintenance {
            reason: reason.to_string(),
        },
    )
    .await?;
    match resp {
        LocalChannelResponse::Ack { ok: true, detail } => Ok(detail),
        LocalChannelResponse::Error { code, detail } => Err(AppError::with_detail(code, detail)),
        other => Err(AppError::with_detail(
            "local_channel.unexpected_response",
            format!("Unexpected prepare_maintenance response: {other:?}"),
        )),
    }
}

/// Request Core to perform a clean graceful shutdown.
pub async fn request_shutdown(endpoint: &str, reason: &str) -> AppResult<String> {
    let resp = request_once(
        endpoint,
        &LocalChannelRequest::RequestShutdown {
            reason: reason.to_string(),
        },
    )
    .await?;
    match resp {
        LocalChannelResponse::Ack { ok: true, detail } => Ok(detail),
        LocalChannelResponse::Error { code, detail } => Err(AppError::with_detail(code, detail)),
        other => Err(AppError::with_detail(
            "local_channel.unexpected_response",
            format!("Unexpected request_shutdown response: {other:?}"),
        )),
    }
}

/// Fast liveness ping over the Protected Local Channel.
pub async fn ping(endpoint: &str) -> AppResult<()> {
    match request_once(endpoint, &LocalChannelRequest::Ping).await? {
        LocalChannelResponse::Ack { ok: true, .. } => Ok(()),
        LocalChannelResponse::Error { code, detail } => Err(AppError::with_detail(code, detail)),
        other => Err(AppError::with_detail(
            "local_channel.unexpected_response",
            format!("Unexpected ping response: {other:?}"),
        )),
    }
}

pub(crate) async fn handle_authenticated_stream<S>(
    mut stream: S,
    ctx: LocalChannelContext,
    cancel: CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let req = tokio::select! {
            _ = cancel.cancelled() => return,
            res = read_frame::<_, LocalChannelRequest>(&mut stream) => {
                match res {
                    Ok(Some(r)) => r,
                    Ok(None) => return,
                    Err(err) => {
                        let _ = write_frame(
                            &mut stream,
                            &LocalChannelResponse::Error {
                                code: err.code,
                                detail: err.detail,
                            },
                        )
                        .await;
                        return;
                    }
                }
            }
        };

        let (resp, post_shutdown) = process_request(&ctx, req).await;
        if write_frame(&mut stream, &resp).await.is_err() {
            return;
        }
        if let Some((reason, mark_maintenance)) = post_shutdown {
            if let Some(cb) = &ctx.on_shutdown_request {
                cb(&reason, mark_maintenance);
            }
            return;
        }
    }
}

async fn process_request(
    ctx: &LocalChannelContext,
    req: LocalChannelRequest,
) -> (LocalChannelResponse, Option<(String, bool)>) {
    match req {
        LocalChannelRequest::Ping => (
            LocalChannelResponse::Ack {
                ok: true,
                detail: ctx.boot_instance.clone(),
            },
            None,
        ),
        LocalChannelRequest::Handshake {
            expected_data_dir,
            expected_protocol_version,
            client_name,
        } => {
            if let Some(ver) = expected_protocol_version {
                if ver != LOCAL_CHANNEL_PROTOCOL_VERSION {
                    return (
                        LocalChannelResponse::Error {
                            code: "local_channel.protocol_mismatch".to_string(),
                            detail: format!(
                                "Expected protocol v{ver}, Core speaks v{LOCAL_CHANNEL_PROTOCOL_VERSION}"
                            ),
                        },
                        None,
                    );
                }
            }
            if let Some(expected_dir) = expected_data_dir.filter(|s| !s.trim().is_empty()) {
                let expected_norm = normalize_path_str(Path::new(&expected_dir));
                let actual_norm = normalize_path_str(Path::new(&ctx.data_dir));
                if expected_norm != actual_norm {
                    return (
                        LocalChannelResponse::Error {
                            code: "local_channel.data_dir_mismatch".to_string(),
                            detail: format!(
                                "Core data_dir `{actual_norm}` does not match requested `{expected_norm}`"
                            ),
                        },
                        None,
                    );
                }
            }
            let (session_token, expires_in_secs) = ctx
                .auth
                .issue_local_session_token(&ctx.boot_instance, &client_name);
            (
                LocalChannelResponse::HandshakeOk {
                    pid: std::process::id(),
                    boot_instance: ctx.boot_instance.clone(),
                    data_dir: ctx.data_dir.clone(),
                    base_url: ctx.base_url.clone(),
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    protocol_version: LOCAL_CHANNEL_PROTOCOL_VERSION,
                    session_token,
                    expires_in_secs,
                },
                None,
            )
        }
        LocalChannelRequest::AdminCall {
            cmd,
            args,
            space_id,
        } => match dispatch_local_admin_call(ctx, &cmd, args, space_id.as_deref()).await {
            Ok(result) => (LocalChannelResponse::AdminOk { result }, None),
            Err(err) => (
                LocalChannelResponse::Error {
                    code: err.code,
                    detail: err.detail,
                },
                None,
            ),
        },
        LocalChannelRequest::PrepareMaintenance { reason } => {
            ctx.auth.revoke_all_local_session_tokens();
            let detail = if reason.trim().is_empty() {
                "maintenance_requested".to_string()
            } else {
                reason.trim().to_string()
            };
            (
                LocalChannelResponse::Ack {
                    ok: true,
                    detail: detail.clone(),
                },
                Some((detail, true)),
            )
        }
        LocalChannelRequest::RequestShutdown { reason } => {
            ctx.auth.revoke_all_local_session_tokens();
            let detail = if reason.trim().is_empty() {
                "shutdown_requested".to_string()
            } else {
                reason.trim().to_string()
            };
            (
                LocalChannelResponse::Ack {
                    ok: true,
                    detail: detail.clone(),
                },
                Some((detail, false)),
            )
        }
    }
}

/// Dispatch OS-authenticated host-management & local-only helper commands over the Protected
/// Local Channel. Paired remote devices can NEVER reach this dispatcher.
async fn dispatch_local_admin_call(
    ctx: &LocalChannelContext,
    cmd: &str,
    args: Value,
    requested_space: Option<&str>,
) -> AppResult<Value> {
    match cmd {
        // 12 Host-Management Remote Gateway Commands (previously direct Tauri `ipc/remote.rs`)
        "cmd_get_remote_gateway_status" => {
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || gw.status()).await?)
        }
        "cmd_list_remote_nodes" => {
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || Ok(gw.list_nodes(Vec::new()))).await?)
        }
        "cmd_remove_remote_node" => {
            let node_id = req_str(&args, "nodeId", "node_id")?;
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || gw.remove_node(&node_id)).await?)
        }
        "cmd_create_pairing_offer" => {
            let public_base_url = opt_str(&args, "publicBaseUrl", "public_base_url");
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || Ok(gw.create_pairing_offer(public_base_url.as_deref()))).await?)
        }
        "cmd_revoke_remote_device" => {
            let device_id = req_str(&args, "deviceId", "device_id")?;
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || gw.revoke_device(&device_id)).await?)
        }
        "cmd_get_remote_tunnel_status" => {
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || Ok(gw.tunnel_status())).await?)
        }
        "cmd_start_remote_tunnel" => {
            let mode = opt_str(&args, "mode", "mode");
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || gw.start_tunnel(mode.as_deref())).await?)
        }
        "cmd_stop_remote_tunnel" => {
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || Ok(gw.stop_tunnel())).await?)
        }
        "cmd_save_named_tunnel_config" => {
            let input: SaveNamedTunnelConfigInput = req_typed(&args, "input", "input")?;
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || gw.save_named_tunnel_config(&input)).await?)
        }
        "cmd_get_edge_worker_status" => {
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || Ok(gw.edge_worker_status())).await?)
        }
        "cmd_join_hub_cluster" => {
            let input: JoinHubClusterInput = req_typed(&args, "input", "input")?;
            to_val(ctx.gateway.join_hub_cluster(input).await?)
        }
        "cmd_leave_hub_cluster" => {
            let gw = ctx.gateway.clone();
            to_val(run_blocking(move || gw.leave_hub_cluster()).await?)
        }

        // Local-only helpers for thin desktop shell (T-P1-07)
        "cmd_upload_file_path" => {
            let source_path = req_str(&args, "sourcePath", "source_path")?;
            let dir = ctx.services.paths.uploads_dir.clone();
            to_val(
                run_blocking(move || save_path_upload(&dir, &PathBuf::from(source_path.trim())))
                    .await?,
            )
        }
        "cmd_resolve_work_external_target" => {
            let order_id = req_str(&args, "orderId", "order_id")?;
            let unit_id = req_str(&args, "unitId", "unit_id")?;
            let relative_path = opt_str(&args, "relativePath", "relative_path");
            let work = ctx.services.work.clone();
            let path = run_blocking(move || {
                work.resolve_unit_external_target(&order_id, &unit_id, relative_path.as_deref())
            })
            .await?;
            Ok(json!({ "path": path.to_string_lossy().into_owned() }))
        }
        "cmd_resolve_provider_login_spec" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            let svc = ctx.services.provider_setup.clone();
            to_val(run_blocking(move || svc.resolve_login_spec(&provider_id)).await?)
        }
        "cmd_resolve_provider_docs_url" => {
            let provider_id = req_str(&args, "providerId", "provider_id")?;
            let svc = ctx.services.provider_setup.clone();
            let url = run_blocking(move || svc.resolve_docs_url(&provider_id)).await?;
            Ok(json!({ "url": url }))
        }
        "cmd_import_legacy_data" => {
            let source_dir = req_str(&args, "sourceDir", "source_dir")?;
            let paths = ctx.services.paths.clone();
            to_val(
                run_blocking(move || {
                    import_from_legacy_dir(&PathBuf::from(source_dir.trim()), &paths)
                })
                .await?,
            )
        }
        "cmd_list_unread_counts" => {
            let db = ctx.services.db.clone();
            let total: i64 = run_blocking(move || {
                let conn = db.lock();
                let sum: i64 = conn
                    .query_row(
                        "SELECT COALESCE(SUM(unread_count), 0) FROM rooms WHERE dissolved_at IS NULL",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                Ok(sum.max(0))
            })
            .await?;
            Ok(json!({ "total_unread": total }))
        }

        // Allow forwarding any regular business RPC over the local channel as well if requested.
        other => {
            rpc_dispatch::dispatch(&ctx.services, &ctx.auth, other, args, requested_space, true)
                .await
        }
    }
}

pub(crate) async fn write_frame<W, T>(writer: &mut W, payload: &T) -> AppResult<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = serde_json::to_vec(payload)?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(AppError::with_detail(
            "local_channel.frame_too_large",
            format!("Frame size {} exceeds limit {MAX_FRAME_BYTES}", bytes.len()),
        ));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    writer.write_all(&len).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub(crate) async fn read_frame<R, T>(reader: &mut R) -> AppResult<Option<T>>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(AppError::with_detail(
            "local_channel.invalid_frame_len",
            format!("Invalid frame length: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    let val = serde_json::from_slice::<T>(&buf)
        .map_err(|e| AppError::with_detail("local_channel.invalid_json", e.to_string()))?;
    Ok(Some(val))
}

pub(crate) fn normalize_path_str(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical.to_string_lossy().trim_end_matches(['/', '\\']).to_string()
}

fn to_val<T: Serialize>(v: T) -> AppResult<Value> {
    serde_json::to_value(v).map_err(Into::into)
}

fn get_arg<'a>(args: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    let obj = args.as_object()?;
    obj.get(camel).or_else(|| obj.get(snake))
}

fn req_str(args: &Value, camel: &str, snake: &str) -> AppResult<String> {
    get_arg(args, camel, snake)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| {
            AppError::with_detail("local_channel.invalid_args", format!("Missing string arg `{camel}`"))
        })
}

fn opt_str(args: &Value, camel: &str, snake: &str) -> Option<String> {
    get_arg(args, camel, snake)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn req_typed<T: for<'de> Deserialize<'de>>(args: &Value, camel: &str, snake: &str) -> AppResult<T> {
    let val = get_arg(args, camel, snake).cloned().ok_or_else(|| {
        AppError::with_detail("local_channel.invalid_args", format!("Missing arg `{camel}`"))
    })?;
    serde_json::from_value(val)
        .map_err(|e| AppError::with_detail("local_channel.invalid_args", format!("Invalid `{camel}`: {e}")))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
