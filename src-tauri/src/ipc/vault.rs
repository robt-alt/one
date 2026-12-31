use tauri::State;

use crate::application::memory::{
    AdoptSkillDraftInput, AdoptSkillDraftResult, ExplicitSkillSaveInput, ExplicitSkillSaveResult,
    SkillDraftDiffPreview, SkillEvolutionDraft,
};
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

#[tauri::command]
pub async fn cmd_list_skill_evolution_drafts(
    services: State<'_, AppServices>,
    space_id: Option<String>,
    status: Option<String>,
) -> AppResult<Vec<SkillEvolutionDraft>> {
    let svc = services.skill_evolution.clone();
    run_blocking(move || svc.list_drafts(space_id.as_deref(), status.as_deref())).await
}

#[tauri::command]
pub async fn cmd_preview_skill_evolution_draft(
    services: State<'_, AppServices>,
    draft_id: String,
) -> AppResult<SkillDraftDiffPreview> {
    let svc = services.skill_evolution.clone();
    run_blocking(move || svc.preview_draft(&draft_id)).await
}

#[tauri::command]
pub async fn cmd_adopt_skill_evolution_draft(
    services: State<'_, AppServices>,
    input: AdoptSkillDraftInput,
) -> AppResult<AdoptSkillDraftResult> {
    let svc = services.skill_evolution.clone();
    run_blocking(move || svc.adopt_draft(&input)).await
}

#[tauri::command]
pub async fn cmd_dismiss_skill_evolution_draft(
    services: State<'_, AppServices>,
    draft_id: String,
) -> AppResult<SkillEvolutionDraft> {
    let svc = services.skill_evolution.clone();
    run_blocking(move || svc.dismiss_draft(&draft_id)).await
}

#[tauri::command]
pub async fn cmd_save_explicit_skill_method(
    services: State<'_, AppServices>,
    input: ExplicitSkillSaveInput,
) -> AppResult<ExplicitSkillSaveResult> {
    let svc = services.skill_evolution.clone();
    run_blocking(move || svc.save_explicit_skill_method(&input)).await
}
