use tauri::State;

use crate::application::AppServices;
use crate::domain::provider::{ProviderInfo, ProviderInstallState, ProviderTestResult};
use crate::domain::settings::ProviderUserConfig;
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_save_provider_config(
    services: State<'_, AppServices>,
    provider_id: String,
    config: ProviderUserConfig,
) -> AppResult<ProviderInfo> {
    let svc = services.provider_setup.clone();
    run_blocking(move || svc.save_config(&provider_id, config)).await
}

#[tauri::command]
pub async fn cmd_install_provider(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<ProviderInstallState> {
    services.provider_setup.start_install(&provider_id)
}

#[tauri::command]
pub async fn cmd_uninstall_provider(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<ProviderInstallState> {
    services.provider_setup.start_uninstall(&provider_id)
}

#[tauri::command]
pub async fn cmd_get_provider_install_state(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<ProviderInstallState> {
    let svc = services.provider_setup.clone();
    run_blocking(move || Ok(svc.get_install_state(&provider_id))).await
}

#[tauri::command]
pub async fn cmd_launch_provider_login(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<String> {
    let svc = services.provider_setup.clone();
    run_blocking(move || svc.launch_login(&provider_id)).await
}

#[tauri::command]
pub async fn cmd_open_provider_docs(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<()> {
    let svc = services.provider_setup.clone();
    run_blocking(move || svc.open_docs(&provider_id)).await
}

#[tauri::command]
pub async fn cmd_test_provider(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<ProviderTestResult> {
    services.provider_setup.test_provider(&provider_id).await
}
