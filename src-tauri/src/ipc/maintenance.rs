use tauri::State;

use crate::application::AppServices;
use crate::domain::maintenance::{MaintenanceRunState, StorageReport};
use crate::shared::error::{AppError, AppResult};

#[tauri::command]
pub async fn cmd_get_storage_report(
    services: State<'_, AppServices>,
) -> AppResult<StorageReport> {
    let svc = services.maintenance.clone();
    tokio::task::spawn_blocking(move || svc.scan_storage())
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_run_cleanup(
    services: State<'_, AppServices>,
) -> AppResult<MaintenanceRunState> {
    services.maintenance.start_cleanup("manual")
}

#[tauri::command]
pub async fn cmd_get_maintenance_state(
    services: State<'_, AppServices>,
) -> AppResult<MaintenanceRunState> {
    let svc = services.maintenance.clone();
    crate::ipc::run_blocking(move || Ok(svc.get_state())).await
}
