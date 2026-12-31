use serde_json::{json, Value};
use std::path::PathBuf;
use tauri::State;

use crate::application::provider_setup_service::ProviderLoginLaunchSpec;
use crate::infra::desktop::core_proxy::{CoreConnectionState, CoreProxy};
use crate::infra::desktop::opener::open_path_externally;
use crate::infra::providers::installer::{launch_interactive_login, open_external_url};
use crate::shared::error::{AppError, AppResult};

/// Unified desktop thin-shell proxy command forwarding all business RPCs (over loopback HTTP with
/// short-lived `one_loc_*` session tokens) and host-management admin commands (over the
/// OS-authenticated Protected Local Channel) to local `one-daemon` Core (`D86`).
#[tauri::command]
pub async fn cmd_core_proxy(
    proxy: State<'_, CoreProxy>,
    cmd: String,
    args: Option<Value>,
    space_id: Option<String>,
) -> AppResult<Value> {
    proxy
        .call_command(&cmd, args.unwrap_or_else(|| json!({})), space_id.as_deref())
        .await
}

#[tauri::command]
pub async fn cmd_get_core_connection_state(
    proxy: State<'_, CoreProxy>,
) -> AppResult<CoreConnectionState> {
    Ok(proxy.connection_state())
}

#[tauri::command]
pub async fn cmd_reconnect_core(proxy: State<'_, CoreProxy>) -> AppResult<CoreConnectionState> {
    let _ = proxy.ensure_connected(true, true).await?;
    Ok(proxy.connection_state())
}

#[tauri::command]
pub async fn cmd_stop_local_core(proxy: State<'_, CoreProxy>) -> AppResult<CoreConnectionState> {
    proxy.stop_local_core().await
}

#[tauri::command]
pub async fn cmd_set_proxy_active_space(
    proxy: State<'_, CoreProxy>,
    space_id: String,
) -> AppResult<()> {
    proxy.set_active_space(&space_id);
    Ok(())
}

/// Thin-shell native OS launcher: resolves validated target path from Core over the Protected
/// Local Channel (never opening SQLite in desktop), then executes the native OS opener locally (`T-P1-07`).
pub async fn open_work_externally_via_proxy(
    proxy: &CoreProxy,
    order_id: &str,
    unit_id: &str,
    relative_path: Option<&str>,
    app_target: Option<&str>,
) -> AppResult<()> {
    let resolved = proxy
        .call_command(
            "cmd_resolve_work_external_target",
            json!({
                "orderId": order_id,
                "unitId": unit_id,
                "relativePath": relative_path,
            }),
            None,
        )
        .await?;
    let path_str = resolved
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::not_found("work.unit_not_found"))?
        .to_string();
    let target = app_target.unwrap_or("default").to_string();
    tokio::task::spawn_blocking(move || open_path_externally(&PathBuf::from(path_str), &target))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

/// Thin-shell native terminal launcher: resolves CLI login spec from Core over the Protected
/// Local Channel, then spawns the user's native terminal locally on the desktop (`T-P1-07`).
pub async fn launch_provider_login_via_proxy(
    proxy: &CoreProxy,
    provider_id: &str,
) -> AppResult<String> {
    let spec_val = proxy
        .call_command(
            "cmd_resolve_provider_login_spec",
            json!({ "providerId": provider_id }),
            None,
        )
        .await?;
    let spec: ProviderLoginLaunchSpec = serde_json::from_value(spec_val)
        .map_err(|e| AppError::with_detail("provider.invalid_login_spec", e.to_string()))?;
    tokio::task::spawn_blocking(move || {
        launch_interactive_login(&PathBuf::from(&spec.exe), &spec.args, &spec.extra_env)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

/// Thin-shell native browser launcher: resolves provider docs URL from Core over the Protected
/// Local Channel (or falls back directly to provider registry), then opens the default browser (`T-P1-07`).
pub async fn open_provider_docs_via_proxy(proxy: &CoreProxy, provider_id: &str) -> AppResult<()> {
    let url = match proxy
        .call_command(
            "cmd_resolve_provider_docs_url",
            json!({ "providerId": provider_id }),
            None,
        )
        .await
    {
        Ok(val) => val
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Err(_) => crate::infra::providers::registry::find_adapter(provider_id)
            .and_then(|a| a.install_spec().map(|s| s.docs_url))
            .unwrap_or_default(),
    };
    tokio::task::spawn_blocking(move || open_external_url(&url))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}
