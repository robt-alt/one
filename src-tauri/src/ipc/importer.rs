use serde::Serialize;
use tauri::State;

use crate::application::AppServices;
use crate::domain::harness::{
    HarnessConversation, HarnessImportInput, HarnessPreview, HarnessSourceMeta,
};
use crate::domain::room::Room;
use crate::shared::error::AppResult;

#[derive(Debug, Serialize)]
pub struct HarnessListPayload {
    pub items: Vec<HarnessConversation>,
    pub sources: Vec<HarnessSourceMeta>,
}

#[tauri::command]
pub async fn cmd_list_harness_sessions(
    services: State<'_, AppServices>,
    source: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
) -> AppResult<HarnessListPayload> {
    let svc = services.importer.clone();
    let src = source.unwrap_or_else(|| "all".to_string());
    let q = query.unwrap_or_default();
    let lim = limit.unwrap_or(80);
    tokio::task::spawn_blocking(move || {
        let (items, sources) = svc.list(&src, &q, lim)?;
        Ok(HarnessListPayload { items, sources })
    })
    .await
    .map_err(|e| crate::shared::error::AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_preview_harness_session(
    services: State<'_, AppServices>,
    source: String,
    session_id: String,
    limit: Option<usize>,
) -> AppResult<HarnessPreview> {
    let svc = services.importer.clone();
    let lim = limit.unwrap_or(14);
    tokio::task::spawn_blocking(move || svc.preview(&source, &session_id, lim))
        .await
        .map_err(|e| crate::shared::error::AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_import_harness_session(
    services: State<'_, AppServices>,
    input: HarnessImportInput,
) -> AppResult<Room> {
    let svc = services.importer.clone();
    crate::ipc::run_blocking(move || svc.import_clone(&input)).await
}
