use tauri::State;

use crate::application::AppServices;
use crate::domain::room::{CreateRoomInput, DissolveRoomResult, Room, UpdateRoomInput};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_rooms(services: State<'_, AppServices>) -> AppResult<Vec<Room>> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.list()).await
}

#[tauri::command]
pub async fn cmd_get_room(
    services: State<'_, AppServices>,
    room_id: String,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.get(&room_id)).await
}

#[tauri::command]
pub async fn cmd_open_or_create_self_memo(
    services: State<'_, AppServices>,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.open_or_create_self_memo()).await
}

#[tauri::command]
pub async fn cmd_create_room(
    services: State<'_, AppServices>,
    input: CreateRoomInput,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.create(&input)).await
}

#[tauri::command]
pub async fn cmd_update_room(
    services: State<'_, AppServices>,
    room_id: String,
    patch: UpdateRoomInput,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.update(&room_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_delete_room(
    services: State<'_, AppServices>,
    room_id: String,
) -> AppResult<bool> {
    let svc = services.inner().clone();
    run_blocking(move || {
        svc.orchestrator.abort_room_tasks_silently(&room_id);
        svc.rooms.delete(&room_id)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn cmd_dissolve_room(
    services: State<'_, AppServices>,
    room_id: String,
) -> AppResult<DissolveRoomResult> {
    let svc = services.inner().clone();
    run_blocking(move || {
        let mut cancelled_chat = svc.orchestrator.abort_room_tasks_silently(&room_id);
        let child_huddles = svc
            .rooms
            .list_child_huddles(&room_id)
            .unwrap_or_default();
        for child in &child_huddles {
            if !child.is_dissolved() {
                cancelled_chat += svc.orchestrator.abort_room_tasks_silently(&child.id);
            }
        }
        let cancelled_work = svc.work.cancel_undelivered_orders_for_room(&room_id);
        svc.rooms.dissolve(
            &room_id,
            Some(&svc.paths.runtime_dir),
            cancelled_chat + cancelled_work,
        )
    })
    .await
}

#[tauri::command]
pub async fn cmd_mark_room_read(
    services: State<'_, AppServices>,
    room_id: String,
    up_to_msg_id: Option<i64>,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    let msg_id = up_to_msg_id.unwrap_or(0);
    run_blocking(move || svc.mark_read(&room_id, msg_id)).await
}

#[tauri::command]
pub async fn cmd_add_room_member(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.add_member(&room_id, &agent_id)).await
}

#[tauri::command]
pub async fn cmd_remove_room_member(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<Room> {
    let svc = services.inner().clone();
    run_blocking(move || {
        let room = svc.rooms.remove_member(&room_id, &agent_id)?;
        svc.interactions.clear_room_agent_grants(&room_id, &agent_id);
        Ok(room)
    })
    .await
}

#[tauri::command]
pub async fn cmd_set_member_nickname(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
    nickname: String,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.set_member_nickname(&room_id, &agent_id, &nickname)).await
}

#[tauri::command]
pub async fn cmd_set_room_role_lead(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<Room> {
    let svc = services.rooms.clone();
    run_blocking(move || svc.set_role_lead(&room_id, &agent_id)).await
}

#[tauri::command]
pub async fn cmd_conclude_role_huddle(
    services: State<'_, AppServices>,
    room_id: String,
) -> AppResult<Room> {
    services
        .orchestrator
        .conclude_role_huddle(&room_id, None, true)
        .await
}

#[tauri::command]
pub async fn cmd_open_peer_review_huddle(
    services: State<'_, AppServices>,
    room_id: String,
    msg_id: i64,
) -> AppResult<Room> {
    let orch = services.orchestrator.clone();
    run_blocking(move || orch.start_peer_review_huddle(&room_id, msg_id)).await
}

#[tauri::command]
pub async fn cmd_reset_member_session(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<Room> {
    let svc = services.inner().clone();
    run_blocking(move || {
        let room = svc.rooms.reset_member_session(&room_id, &agent_id)?;
        svc.interactions.clear_room_agent_grants(&room_id, &agent_id);
        Ok(room)
    })
    .await
}

#[tauri::command]
pub async fn cmd_stop_room(services: State<'_, AppServices>, room_id: String) -> AppResult<usize> {
    let orch = services.orchestrator.clone();
    run_blocking(move || orch.stop_room(&room_id)).await
}

#[tauri::command]
pub async fn cmd_trigger_member(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<bool> {
    let orch = services.orchestrator.clone();
    run_blocking(move || {
        orch.trigger_member(&room_id, &agent_id)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn cmd_retry_failed_message(
    services: State<'_, AppServices>,
    room_id: String,
    msg_id: i64,
) -> AppResult<bool> {
    let orch = services.orchestrator.clone();
    run_blocking(move || {
        orch.retry_failed_message(&room_id, msg_id)?;
        Ok(true)
    })
    .await
}
