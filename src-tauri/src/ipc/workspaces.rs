use tauri::State;

use crate::application::AppServices;
use crate::domain::workspace::{CreateWorkspaceInput, UpdateWorkspaceInput, Workspace};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_workspaces(services: State<'_, AppServices>) -> AppResult<Vec<Workspace>> {
    let svc = services.workspaces.clone();
    run_blocking(move || svc.list()).await
}

#[tauri::command]
pub async fn cmd_create_workspace(
    services: State<'_, AppServices>,
    input: CreateWorkspaceInput,
) -> AppResult<Workspace> {
    let svc = services.workspaces.clone();
    run_blocking(move || svc.create(&input)).await
}

#[tauri::command]
pub async fn cmd_update_workspace(
    services: State<'_, AppServices>,
    workspace_id: String,
    patch: UpdateWorkspaceInput,
) -> AppResult<Workspace> {
    let svc = services.workspaces.clone();
    run_blocking(move || svc.update(&workspace_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_delete_workspace(
    services: State<'_, AppServices>,
    workspace_id: String,
) -> AppResult<bool> {
    let svc = services.workspaces.clone();
    run_blocking(move || {
        svc.delete(&workspace_id)?;
        Ok(true)
    })
    .await
}
