use tauri::State;

use crate::application::memory::journal_service::StageGenerationOutcome;
use crate::application::AppServices;
use crate::domain::journal::AgentJournal;
use crate::domain::milestone::{CreateMilestoneInput, RoomMilestone, UpdateMilestoneInput};
use crate::domain::room::Room;
use crate::ipc::run_blocking;
use crate::shared::error::{AppError, AppResult};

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

#[tauri::command]
pub async fn cmd_list_room_journals(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: Option<String>,
    kind: Option<String>,
) -> AppResult<Vec<AgentJournal>> {
    let svc = services.journals.clone();
    run_blocking(move || svc.list_journals(&room_id, agent_id.as_deref(), kind.as_deref(), 60))
        .await
}

#[tauri::command]
pub async fn cmd_generate_member_stage_report(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<AgentJournal> {
    let svc = services.journals.clone();
    match svc.generate_stage_report(&room_id, &agent_id, true, None).await? {
        StageGenerationOutcome::Created { journal, .. }
        | StageGenerationOutcome::ExtendedExisting(journal) => Ok(journal),
        StageGenerationOutcome::SkippedMinActivity => {
            Err(AppError::invalid("journal.nothing_to_summarize"))
        }
        StageGenerationOutcome::CancelledForForeground => {
            Err(AppError::invalid("journal.cancelled_for_foreground"))
        }
    }
}

#[tauri::command]
pub async fn cmd_generate_room_weekly_rollup(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: Option<String>,
) -> AppResult<Vec<AgentJournal>> {
    let svc = services.journals.clone();
    svc.generate_weekly_rollup(&room_id, agent_id.as_deref())
        .await
}

#[tauri::command]
pub async fn cmd_delete_room_journal(
    services: State<'_, AppServices>,
    journal_id: String,
) -> AppResult<bool> {
    let svc = services.journals.clone();
    run_blocking(move || svc.delete_journal(&journal_id)).await
}

#[tauri::command]
pub async fn cmd_update_room_journal_docs(
    services: State<'_, AppServices>,
    journal_id: String,
    room_doc_ids: Vec<i64>,
) -> AppResult<AgentJournal> {
    let svc = services.journals.clone();
    run_blocking(move || svc.update_journal_room_docs(&journal_id, &room_doc_ids)).await
}

#[tauri::command]
pub async fn cmd_rollover_member_session_with_memory(
    services: State<'_, AppServices>,
    room_id: String,
    agent_id: String,
) -> AppResult<Room> {
    let svc = services.journals.clone();
    let interactions = services.interactions.clone();
    run_blocking(move || {
        let room = svc.rollover_member_session(&room_id, &agent_id)?;
        interactions.clear_room_agent_grants(&room_id, &agent_id);
        Ok(room)
    })
    .await
}

#[tauri::command]
pub async fn cmd_resolve_goal_shift(
    services: State<'_, AppServices>,
    room_id: String,
    prompt_msg_id: i64,
    action: String,
) -> AppResult<Room> {
    let orch = services.orchestrator.clone();
    run_blocking(move || orch.resolve_goal_shift(&room_id, prompt_msg_id, &action)).await
}
