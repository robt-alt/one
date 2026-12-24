use tauri::State;

use crate::application::AppServices;
use crate::domain::updater::AppUpdateState;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_get_app_update_state(
    services: State<'_, AppServices>,
) -> AppResult<AppUpdateState> {
    Ok(services.updater.get_state())
}

#[tauri::command]
pub async fn cmd_check_app_update(
    services: State<'_, AppServices>,
    silent: Option<bool>,
) -> AppResult<AppUpdateState> {
    if silent.unwrap_or(false) {
        services.updater.check_update_if_stale().await
    } else {
        services.updater.check_update("manual").await
    }
}

#[tauri::command]
pub async fn cmd_install_app_update(
    services: State<'_, AppServices>,
) -> AppResult<AppUpdateState> {
    let app_services = services.inner().clone();
    services.updater.start_install(app_services).await
}
