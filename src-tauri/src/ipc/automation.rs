use tauri::State;

use crate::application::AppServices;
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;
use crate::triggers::{
    ConfirmEventWritebackInput, EventReceiptRecord, EventSourceView, EventTriggerRule,
    EventWritebackRecord, PrepareEventWritebackInput, ReviseEventWritebackInput,
    SaveEventRuleInput, SaveEventSourceInput, SaveScheduleRuleInput, ScheduleNotificationRecord,
    ScheduleRule, ScheduleTriggerRecord, TriggerOnceResult,
};
use crate::workflows::{
    AdoptWorkflowDraftInput, AdoptWorkflowDraftResult, ApplyWorkflowNlPatchInput,
    ApplyWorkflowNlPatchResult, CloneWorkflowInput, CloneWorkflowResult,
    ExportWorkflowTemplateInput, ExtractWorkflowFromTasksInput, HybridRecoveryReport,
    ImportTemplateBundleInput, ImportTemplateBundleResult, PreviewTemplateImportInput,
    PreviewWorkflowPlanInput, RecoveryBudgetStatus, StartWorkflowRunInput,
    SubmitWorkflowConfirmInput, TemplateImportPreview, WorkflowArtifactRecord,
    WorkflowBindingReport, WorkflowDefinition, WorkflowEvolutionDraft, WorkflowPlanPreview,
    WorkflowRun, WorkflowTemplateBundle,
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
    expected_definition_version: Option<i64>,
) -> AppResult<WorkflowDefinition> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.save_workflow_checked(workflow, expected_definition_version)).await
}

#[tauri::command]
pub async fn cmd_apply_workflow_nl_patch(
    state: State<'_, AppServices>,
    input: ApplyWorkflowNlPatchInput,
) -> AppResult<ApplyWorkflowNlPatchResult> {
    let svc = state.workflows.clone();
    svc.apply_nl_patch(input).await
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
pub async fn cmd_preview_workflow_plan(
    state: State<'_, AppServices>,
    input: PreviewWorkflowPlanInput,
) -> AppResult<WorkflowPlanPreview> {
    let svc = state.workflows.clone();
    run_blocking(move || {
        svc.preview_workflow_plan(
            input.space_id.as_deref(),
            &input.workflow_id,
            input.partial.as_ref(),
            input.initial_input.as_deref(),
        )
    })
    .await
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
pub async fn cmd_analyze_workflow_bindings(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    workflow_id: String,
) -> AppResult<WorkflowBindingReport> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.analyze_workflow_bindings(space_id.as_deref(), &workflow_id)).await
}

#[tauri::command]
pub async fn cmd_inspect_hybrid_recovery(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
) -> AppResult<HybridRecoveryReport> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.inspect_hybrid_recovery(space_id.as_deref(), &run_id)).await
}

#[tauri::command]
pub async fn cmd_list_workflow_run_artifacts(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    run_id: String,
) -> AppResult<Vec<WorkflowArtifactRecord>> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.list_run_artifacts(space_id.as_deref(), &run_id)).await
}

#[tauri::command]
pub async fn cmd_get_workflow_recovery_budget(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    root_run_id: String,
) -> AppResult<RecoveryBudgetStatus> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.get_recovery_budget_status(space_id.as_deref(), &root_run_id)).await
}

#[tauri::command]
pub async fn cmd_grant_workflow_recovery_rounds(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    root_run_id: String,
    request_id: String,
    extra_rounds: u32,
) -> AppResult<RecoveryBudgetStatus> {
    let svc = state.workflows.clone();
    run_blocking(move || {
        svc.grant_extra_recovery_rounds(
            space_id.as_deref(),
            &root_run_id,
            &request_id,
            extra_rounds,
        )
    })
    .await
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

#[tauri::command]
pub async fn cmd_list_schedule_triggers(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    schedule_id: String,
) -> AppResult<Vec<ScheduleTriggerRecord>> {
    let svc = state.triggers.clone();
    run_blocking(move || svc.list_schedule_triggers(space_id.as_deref(), &schedule_id)).await
}

#[tauri::command]
pub async fn cmd_list_schedule_notifications(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    schedule_id: Option<String>,
) -> AppResult<Vec<ScheduleNotificationRecord>> {
    let svc = state.triggers.clone();
    run_blocking(move || svc.list_schedule_notifications(space_id.as_deref(), schedule_id.as_deref()))
        .await
}

#[tauri::command]
pub async fn cmd_clone_workflow(
    state: State<'_, AppServices>,
    input: CloneWorkflowInput,
) -> AppResult<CloneWorkflowResult> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.clone_workflow(input)).await
}

#[tauri::command]
pub async fn cmd_list_workflow_drafts(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    status: Option<String>,
) -> AppResult<Vec<WorkflowEvolutionDraft>> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.list_workflow_drafts(space_id.as_deref(), status.as_deref())).await
}

#[tauri::command]
pub async fn cmd_extract_workflow_from_orders(
    state: State<'_, AppServices>,
    input: ExtractWorkflowFromTasksInput,
) -> AppResult<WorkflowEvolutionDraft> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.extract_workflow_draft_from_orders(input)).await
}

#[tauri::command]
pub async fn cmd_adopt_workflow_draft(
    state: State<'_, AppServices>,
    input: AdoptWorkflowDraftInput,
) -> AppResult<AdoptWorkflowDraftResult> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.adopt_workflow_draft(input)).await
}

#[tauri::command]
pub async fn cmd_dismiss_workflow_draft(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    draft_id: String,
) -> AppResult<WorkflowEvolutionDraft> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.dismiss_workflow_draft(space_id.as_deref(), &draft_id)).await
}

// ============================================================================
// External Event Gateway IPC (`Wave 2D — Slice 2D-1`)
// ============================================================================

#[tauri::command]
pub async fn cmd_list_event_sources(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<Vec<EventSourceView>> {
    let svc = state.events.clone();
    run_blocking(move || svc.list_event_sources(space_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_save_event_source(
    state: State<'_, AppServices>,
    input: SaveEventSourceInput,
) -> AppResult<EventSourceView> {
    let svc = state.events.clone();
    run_blocking(move || svc.save_event_source(input)).await
}

#[tauri::command]
pub async fn cmd_delete_event_source(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    source_id: String,
) -> AppResult<bool> {
    let svc = state.events.clone();
    run_blocking(move || svc.delete_event_source(space_id.as_deref(), &source_id)).await
}

#[tauri::command]
pub async fn cmd_list_event_rules(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    source_id: Option<String>,
) -> AppResult<Vec<EventTriggerRule>> {
    let svc = state.events.clone();
    run_blocking(move || svc.list_event_rules(space_id.as_deref(), source_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_save_event_rule(
    state: State<'_, AppServices>,
    input: SaveEventRuleInput,
) -> AppResult<EventTriggerRule> {
    let svc = state.events.clone();
    run_blocking(move || svc.save_event_rule(input)).await
}

#[tauri::command]
pub async fn cmd_toggle_event_rule(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    rule_id: String,
    enabled: bool,
) -> AppResult<EventTriggerRule> {
    let svc = state.events.clone();
    run_blocking(move || svc.toggle_event_rule(space_id.as_deref(), &rule_id, enabled)).await
}

#[tauri::command]
pub async fn cmd_delete_event_rule(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    rule_id: String,
) -> AppResult<bool> {
    let svc = state.events.clone();
    run_blocking(move || svc.delete_event_rule(space_id.as_deref(), &rule_id)).await
}

#[tauri::command]
pub async fn cmd_list_event_receipts(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    source_id: Option<String>,
    limit: Option<usize>,
) -> AppResult<Vec<EventReceiptRecord>> {
    let svc = state.events.clone();
    run_blocking(move || svc.list_event_receipts(space_id.as_deref(), source_id.as_deref(), limit))
        .await
}

#[tauri::command]
pub async fn cmd_prepare_event_writeback(
    state: State<'_, AppServices>,
    input: PrepareEventWritebackInput,
) -> AppResult<EventWritebackRecord> {
    let svc = state.events.clone();
    run_blocking(move || svc.prepare_event_writeback(input)).await
}

#[tauri::command]
pub async fn cmd_revise_event_writeback(
    state: State<'_, AppServices>,
    input: ReviseEventWritebackInput,
) -> AppResult<EventWritebackRecord> {
    let svc = state.events.clone();
    run_blocking(move || svc.revise_event_writeback(input)).await
}

#[tauri::command]
pub async fn cmd_confirm_event_writeback(
    state: State<'_, AppServices>,
    input: ConfirmEventWritebackInput,
) -> AppResult<EventWritebackRecord> {
    state.events.confirm_and_send_event_writeback(input).await
}

#[tauri::command]
pub async fn cmd_list_event_writebacks(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    receipt_id: Option<String>,
) -> AppResult<Vec<EventWritebackRecord>> {
    let svc = state.events.clone();
    run_blocking(move || svc.list_event_writebacks(space_id.as_deref(), receipt_id.as_deref()))
        .await
}

#[tauri::command]
pub async fn cmd_export_workflow_template_bundle(
    state: State<'_, AppServices>,
    input: ExportWorkflowTemplateInput,
) -> AppResult<WorkflowTemplateBundle> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.export_template_bundle(input)).await
}

#[tauri::command]
pub async fn cmd_preview_template_bundle_import(
    state: State<'_, AppServices>,
    input: PreviewTemplateImportInput,
) -> AppResult<TemplateImportPreview> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.preview_template_bundle_import(input)).await
}

#[tauri::command]
pub async fn cmd_import_template_bundle(
    state: State<'_, AppServices>,
    input: ImportTemplateBundleInput,
) -> AppResult<ImportTemplateBundleResult> {
    let svc = state.workflows.clone();
    run_blocking(move || svc.import_template_bundle(input)).await
}
