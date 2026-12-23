use tauri::State;

use crate::application::AppServices;
use crate::domain::runtime_interaction::{RuntimeInteractionRequest, RuntimeInteractionResponse};
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_pending_interactions(
    services: State<'_, AppServices>,
) -> AppResult<Vec<RuntimeInteractionRequest>> {
    Ok(services.interactions.list_pending())
}

#[tauri::command]
pub async fn cmd_respond_runtime_interaction(
    services: State<'_, AppServices>,
    request_id: String,
    response: RuntimeInteractionResponse,
) -> AppResult<bool> {
    services.interactions.respond(&request_id, response)
}
