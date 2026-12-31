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
    proxy: State<'_, crate::infra::desktop::core_proxy::CoreProxy>,
    provider_id: String,
) -> AppResult<String> {
    crate::ipc::proxy::launch_provider_login_via_proxy(proxy.inner(), &provider_id).await
}

#[tauri::command]
pub async fn cmd_open_provider_docs(
    proxy: State<'_, crate::infra::desktop::core_proxy::CoreProxy>,
    provider_id: String,
) -> AppResult<()> {
    crate::ipc::proxy::open_provider_docs_via_proxy(proxy.inner(), &provider_id).await
}

#[tauri::command]
pub async fn cmd_test_provider(
    services: State<'_, AppServices>,
    provider_id: String,
) -> AppResult<ProviderTestResult> {
    services.provider_setup.test_provider(&provider_id).await
}
