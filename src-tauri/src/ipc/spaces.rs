use tauri::State;

use crate::application::AppServices;
use crate::domain::space::{CreateSpaceInput, Space, SpaceSnapshot, SpaceSummary, UpdateSpaceInput};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_spaces(services: State<'_, AppServices>) -> AppResult<Vec<Space>> {
    let svc = services.spaces.clone();
    run_blocking(move || svc.list()).await
}

#[tauri::command]
pub async fn cmd_list_space_summaries(
    services: State<'_, AppServices>,
) -> AppResult<Vec<SpaceSummary>> {
    let svc = services.spaces.clone();
    run_blocking(move || svc.list_summaries()).await
}

#[tauri::command]
pub async fn cmd_create_space(
    services: State<'_, AppServices>,
    input: CreateSpaceInput,
) -> AppResult<Space> {
    let svc = services.spaces.clone();
    run_blocking(move || svc.create(&input)).await
}

#[tauri::command]
pub async fn cmd_update_space(
    services: State<'_, AppServices>,
    space_id: String,
    patch: UpdateSpaceInput,
) -> AppResult<Space> {
    let svc = services.spaces.clone();
    run_blocking(move || svc.update(&space_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_switch_space(
    services: State<'_, AppServices>,
    space_id: String,
) -> AppResult<SpaceSnapshot> {
    let svc = services.spaces.clone();
    run_blocking(move || svc.switch(&space_id)).await
}

#[tauri::command]
pub async fn cmd_delete_space(
    services: State<'_, AppServices>,
    space_id: String,
) -> AppResult<SpaceSnapshot> {
    let svc = services.spaces.clone();
    run_blocking(move || svc.delete(&space_id)).await
}
