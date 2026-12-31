use tauri::State;

use crate::application::AppServices;
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;
use crate::triggers::{SaveScheduleRuleInput, ScheduleRule, TriggerOnceResult};
use crate::workflows::{
    StartWorkflowRunInput, SubmitWorkflowConfirmInput, WorkflowDefinition, WorkflowRun,
};

#[tauri::command]
pub async fn cmd_list_workflows(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<Vec<WorkflowDefinition>> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.list_workflows(space_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_save_workflow(
    state: State<'_, AppServices>,
    workflow: WorkflowDefinition,
) -> AppResult<WorkflowDefinition> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.save_workflow(workflow)).await
}

#[tauri::command]
pub async fn cmd_publish_workflow(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    workflow_id: String,
) -> AppResult<WorkflowDefinition> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.publish_workflow(space_id.as_deref(), &workflow_id)).await
}

#[tauri::command]
pub async fn cmd_delete_workflow(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    workflow_id: String,
) -> AppResult<bool> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.delete_workflow(space_id.as_deref(), &workflow_id)).await
}

#[tauri::command]
pub async fn cmd_start_workflow_run(
    state: State<'_, AppServices>,
    input: StartWorkflowRunInput,
) -> AppResult<WorkflowRun> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.start_workflow_run(input, 0)).await
}

#[tauri::command]
pub async fn cmd_list_workflow_runs(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<Vec<WorkflowRun>> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.list_workflow_runs(space_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_get_workflow_run(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
) -> AppResult<Option<WorkflowRun>> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.get_workflow_run(space_id.as_deref(), &run_id)).await
}

#[tauri::command]
pub async fn cmd_submit_workflow_confirm(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
    payload: SubmitWorkflowConfirmInput,
) -> AppResult<WorkflowRun> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.submit_run_confirmation(space_id.as_deref(), &run_id, payload)).await
}

#[tauri::command]
pub async fn cmd_resume_workflow_run(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
) -> AppResult<WorkflowRun> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.resume_interrupted_run(space_id.as_deref(), &run_id)).await
}

#[tauri::command]
pub async fn cmd_cancel_workflow_run(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
) -> AppResult<WorkflowRun> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.cancel_workflow_run(space_id.as_deref(), &run_id)).await
}

#[tauri::command]
pub async fn cmd_discard_workflow_run(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
) -> AppResult<bool> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.discard_workflow_run(space_id.as_deref(), &run_id)).await
}

#[tauri::command]
pub async fn cmd_list_schedules(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<Vec<ScheduleRule>> {
    let svc = state.triggers.clone();
    run_blocking(move || svc.list_schedules(space_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_save_schedule(
    state: State<'_, AppServices>,
    input: SaveScheduleRuleInput,
) -> AppResult<ScheduleRule> {
    let svc = state.triggers.clone();
    run_blocking(move || svc.save_schedule(input)).await
}

#[tauri::command]
pub async fn cmd_toggle_schedule(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    schedule_id: String,
    enabled: bool,
) -> AppResult<ScheduleRule> {
    let svc = state.triggers.clone();
    run_blocking(move || svc.toggle_schedule(space_id.as_deref(), &schedule_id, enabled)).await
}

#[tauri::command]
pub async fn cmd_delete_schedule(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    schedule_id: String,
) -> AppResult<bool> {
    let svc = state.triggers.clone();
    run_blocking(move || svc.delete_schedule(space_id.as_deref(), &schedule_id)).await
}

#[tauri::command]
pub async fn cmd_trigger_schedule_once(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    schedule_id: String,
    is_catch_up: Option<bool>,
) -> AppResult<TriggerOnceResult> {
    let svc = state.triggers.clone();
    run_blocking(move || {
        svc.trigger_once(space_id.as_deref(), &schedule_id, is_catch_up.unwrap_or(false))
    })
    .await
}
