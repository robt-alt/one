use tauri::State;

use crate::application::AppServices;
use crate::domain::milestone::{CreateMilestoneInput, RoomMilestone, UpdateMilestoneInput};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_room_milestones(
    services: State<'_, AppServices>,
    room_id: String,
) -> AppResult<Vec<RoomMilestone>> {
    let svc = services.milestones.clone();
    run_blocking(move || svc.list_milestones(&room_id)).await
}

#[tauri::command]
pub async fn cmd_create_room_milestone(
    services: State<'_, AppServices>,
    room_id: String,
    input: CreateMilestoneInput,
) -> AppResult<RoomMilestone> {
    let svc = services.milestones.clone();
    run_blocking(move || svc.create_milestone(&room_id, &input)).await
}

#[tauri::command]
pub async fn cmd_update_room_milestone(
    services: State<'_, AppServices>,
    milestone_id: String,
    input: UpdateMilestoneInput,
) -> AppResult<RoomMilestone> {
    let svc = services.milestones.clone();
    run_blocking(move || svc.update_milestone(&milestone_id, &input)).await
}

#[tauri::command]
pub async fn cmd_delete_room_milestone(
    services: State<'_, AppServices>,
    milestone_id: String,
) -> AppResult<bool> {
    let svc = services.milestones.clone();
    run_blocking(move || svc.delete_milestone(&milestone_id)).await
}
