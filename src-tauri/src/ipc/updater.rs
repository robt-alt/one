use tauri::State;

use crate::application::updater_service::UpdaterService;
use crate::domain::updater::AppUpdateState;
use crate::infra::desktop::core_proxy::CoreProxy;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_get_app_update_state(
    updater: State<'_, UpdaterService>,
) -> AppResult<AppUpdateState> {
    Ok(updater.get_state())
}

#[tauri::command]
pub async fn cmd_check_app_update(
    updater: State<'_, UpdaterService>,
    silent: Option<bool>,
) -> AppResult<AppUpdateState> {
    if silent.unwrap_or(false) {
        updater.check_update_if_stale().await
    } else {
        updater.check_update("manual").await
    }
}

#[tauri::command]
pub async fn cmd_install_app_update(
    updater: State<'_, UpdaterService>,
    proxy: State<'_, CoreProxy>,
) -> AppResult<AppUpdateState> {
    let proxy_clone = proxy.inner().clone();
    updater
        .start_install_with_prepare(Some(Box::pin(async move {
            proxy_clone.prepare_core_for_update().await
        })))
        .await
}
