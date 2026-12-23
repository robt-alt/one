use std::path::PathBuf;
use tauri::State;

use crate::application::AppServices;
use crate::domain::settings::{AppSettings, SyncDefaultNicknameResult, UpdateSettingsInput};
use crate::infra::sqlite::legacy_migration::{import_from_legacy_dir, MigrationReport};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_get_settings(services: State<'_, AppServices>) -> AppResult<AppSettings> {
    let svc = services.settings.clone();
    run_blocking(move || svc.get()).await
}

#[tauri::command]
pub async fn cmd_update_settings(
    services: State<'_, AppServices>,
    patch: UpdateSettingsInput,
) -> AppResult<AppSettings> {
    let svc = services.settings.clone();
    run_blocking(move || svc.update(&patch)).await
}

#[tauri::command]
pub async fn cmd_apply_admin_to_all(services: State<'_, AppServices>) -> AppResult<usize> {
    let svc = services.settings.clone();
    run_blocking(move || svc.apply_admin_to_all()).await
}

#[tauri::command]
pub async fn cmd_set_default_user_nickname(
    services: State<'_, AppServices>,
    nickname: String,
) -> AppResult<SyncDefaultNicknameResult> {
    let svc = services.settings.clone();
    run_blocking(move || svc.set_default_user_nickname(&nickname)).await
}

/// Allow user to manually import a legacy `agent-wechat/data` directory (e.g. when moving to Windows).
#[tauri::command]
pub async fn cmd_import_legacy_data(
    services: State<'_, AppServices>,
    source_dir: String,
) -> AppResult<MigrationReport> {
    let paths = services.paths.clone();
    run_blocking(move || {
        let src = PathBuf::from(source_dir.trim());
        import_from_legacy_dir(&src, &paths)
    })
    .await
}
