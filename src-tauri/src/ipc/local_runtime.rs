use serde::Deserialize;
use tauri::State;

use crate::application::AppServices;
use crate::domain::local_runtime::{DownloadTaskState, LocalRuntimeStatus, OllamaStatus};
use crate::domain::settings::AppSettings;
use crate::shared::error::AppResult;

#[derive(Debug, Deserialize)]
pub struct ConfigureAdminInput {
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default = "default_true")]
    pub mark_onboarded: bool,
}

fn default_true() -> bool {
    true
}

#[tauri::command]
pub async fn cmd_get_local_runtime_status(
    services: State<'_, AppServices>,
) -> AppResult<LocalRuntimeStatus> {
    services.local_runtime.status().await
}

#[tauri::command]
pub async fn cmd_test_ollama(
    services: State<'_, AppServices>,
    base_url: Option<String>,
) -> AppResult<OllamaStatus> {
    services
        .local_runtime
        .test_ollama(base_url.as_deref())
        .await
}

#[tauri::command]
pub async fn cmd_start_builtin_setup(
    services: State<'_, AppServices>,
    model_id: Option<String>,
    bind_admin: Option<bool>,
) -> AppResult<DownloadTaskState> {
    services.local_runtime.start_builtin_setup(
        model_id.as_deref().unwrap_or("qwen2.5-1.5b"),
        bind_admin.unwrap_or(true),
    )
}

#[tauri::command]
pub async fn cmd_start_ollama_pull(
    services: State<'_, AppServices>,
    model_name: String,
    bind_admin: Option<bool>,
) -> AppResult<DownloadTaskState> {
    services
        .local_runtime
        .start_ollama_pull(&model_name, bind_admin.unwrap_or(false))
}

#[tauri::command]
pub async fn cmd_cancel_local_download(services: State<'_, AppServices>) -> AppResult<bool> {
    services.local_runtime.cancel_download()
}

#[tauri::command]
pub async fn cmd_delete_managed_model(
    services: State<'_, AppServices>,
    model_id: String,
) -> AppResult<LocalRuntimeStatus> {
    services.local_runtime.delete_managed_model(&model_id).await
}

#[tauri::command]
pub async fn cmd_configure_admin(
    services: State<'_, AppServices>,
    input: ConfigureAdminInput,
) -> AppResult<AppSettings> {
    let svc = services.local_runtime.clone();
    crate::ipc::run_blocking(move || {
        svc.configure_admin(
            &input.provider,
            &input.model,
            &input.effort,
            input.mark_onboarded,
        )
    })
    .await
}

#[tauri::command]
pub async fn cmd_complete_admin_onboarding(
    services: State<'_, AppServices>,
) -> AppResult<AppSettings> {
    let svc = services.local_runtime.clone();
    crate::ipc::run_blocking(move || svc.mark_onboarding_completed()).await
}
