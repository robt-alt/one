use tauri::State;

use crate::application::AppServices;
use crate::domain::doc_diff::{DocRevisionSummary, DocStructuredDiff};
use crate::domain::room_doc::{
    CreateRoomDocInput, PromoteRoomDocInput, PromoteRoomDocResult, RoomDoc, UpdateRoomDocInput,
};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_room_docs(
    services: State<'_, AppServices>,
    room_id: String,
) -> AppResult<Vec<RoomDoc>> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.list_by_room(&room_id)).await
}

#[tauri::command]
pub async fn cmd_create_room_doc(
    services: State<'_, AppServices>,
    room_id: String,
    input: CreateRoomDocInput,
) -> AppResult<RoomDoc> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.create(&room_id, &input)).await
}

#[tauri::command]
pub async fn cmd_update_room_doc(
    services: State<'_, AppServices>,
    room_id: String,
    doc_id: i64,
    patch: UpdateRoomDocInput,
) -> AppResult<RoomDoc> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.update(&room_id, doc_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_delete_room_doc(
    services: State<'_, AppServices>,
    room_id: String,
    doc_id: i64,
) -> AppResult<bool> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.delete(&room_id, doc_id)).await
}

#[tauri::command]
pub async fn cmd_promote_room_doc(
    services: State<'_, AppServices>,
    room_id: String,
    doc_id: i64,
    input: PromoteRoomDocInput,
) -> AppResult<PromoteRoomDocResult> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.promote_to_project_space(&room_id, doc_id, &input)).await
}

#[tauri::command]
pub async fn cmd_list_room_doc_revisions(
    services: State<'_, AppServices>,
    room_id: String,
    doc_id: i64,
) -> AppResult<Vec<DocRevisionSummary>> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.list_revisions(&room_id, doc_id)).await
}

#[tauri::command]
pub async fn cmd_diff_room_doc_revisions(
    services: State<'_, AppServices>,
    room_id: String,
    doc_id: i64,
    from_version: i64,
    to_version: i64,
) -> AppResult<DocStructuredDiff> {
    let svc = services.room_docs.clone();
    run_blocking(move || svc.diff_revisions(&room_id, doc_id, from_version, to_version)).await
}
