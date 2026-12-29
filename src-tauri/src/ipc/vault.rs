use tauri::State;

use crate::application::AppServices;
use crate::domain::vault::{
    AdoptMemoryToSkillInput, AdoptMemoryToSkillResult, CreateMemoryInput, CreateSkillInput, Memory,
    Skill, UpdateMemoryInput, UpdateSkillInput,
};
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_memories(
    services: State<'_, AppServices>,
    scope: Option<String>,
    agent_id: Option<String>,
) -> AppResult<Vec<Memory>> {
    let svc = services.vault.clone();
    run_blocking(move || svc.list_memories(scope.as_deref(), agent_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_create_memory(
    services: State<'_, AppServices>,
    input: CreateMemoryInput,
) -> AppResult<Memory> {
    let svc = services.vault.clone();
    run_blocking(move || svc.create_memory(&input)).await
}

#[tauri::command]
pub async fn cmd_update_memory(
    services: State<'_, AppServices>,
    mem_id: String,
    patch: UpdateMemoryInput,
) -> AppResult<Memory> {
    let svc = services.vault.clone();
    run_blocking(move || svc.update_memory(&mem_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_review_memory(
    services: State<'_, AppServices>,
    mem_id: String,
    action: String,
    root_workspace_id: Option<String>,
) -> AppResult<Memory> {
    let svc = services.vault.clone();
    run_blocking(move || svc.review_memory(&mem_id, &action, root_workspace_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_adopt_memory_to_skill(
    services: State<'_, AppServices>,
    input: AdoptMemoryToSkillInput,
) -> AppResult<AdoptMemoryToSkillResult> {
    let svc = services.vault.clone();
    run_blocking(move || svc.adopt_memory_to_skill(&input)).await
}

#[tauri::command]
pub async fn cmd_delete_memory(
    services: State<'_, AppServices>,
    mem_id: String,
) -> AppResult<bool> {
    let svc = services.vault.clone();
    run_blocking(move || {
        svc.delete_memory(&mem_id)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn cmd_list_skills(services: State<'_, AppServices>) -> AppResult<Vec<Skill>> {
    let svc = services.vault.clone();
    run_blocking(move || svc.list_skills()).await
}

#[tauri::command]
pub async fn cmd_create_skill(
    services: State<'_, AppServices>,
    input: CreateSkillInput,
) -> AppResult<Skill> {
    let svc = services.vault.clone();
    run_blocking(move || svc.create_skill(&input)).await
}

#[tauri::command]
pub async fn cmd_update_skill(
    services: State<'_, AppServices>,
    skill_id: String,
    patch: UpdateSkillInput,
) -> AppResult<Skill> {
    let svc = services.vault.clone();
    run_blocking(move || svc.update_skill(&skill_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_delete_skill(
    services: State<'_, AppServices>,
    skill_id: String,
) -> AppResult<bool> {
    let svc = services.vault.clone();
    run_blocking(move || {
        svc.delete_skill(&skill_id)?;
        Ok(true)
    })
    .await
}
