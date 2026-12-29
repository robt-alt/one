use tauri::State;

use crate::application::AppServices;
use crate::domain::work::{
    ArtifactPreview, AskWorkOrderAgentInput, AskWorkOrderAgentResult, CreateWorkOrderInput,
    DeliverWorkOrderInput, DriverDetectionInfo, QuickLaunchWorkOrderInput, ReworkWorkOrderInput,
    UpdateWorkOrderMetaInput, WorkArtifact, WorkDeliveryResult, WorkOrder, WorkRosterSnapshot,
};
use crate::ipc::run_blocking;
use crate::shared::error::{AppError, AppResult};

#[tauri::command]
pub async fn cmd_detect_work_driver(
    services: State<'_, AppServices>,
    cwd: String,
) -> AppResult<DriverDetectionInfo> {
    let svc = services.work.clone();
    tokio::task::spawn_blocking(move || svc.detect_driver(&cwd))
        .await
        .map_err(|e| AppError::internal(e.to_string()))
}

#[tauri::command]
pub async fn cmd_list_work_orders(services: State<'_, AppServices>) -> AppResult<Vec<WorkOrder>> {
    let svc = services.work.clone();
    run_blocking(move || svc.list_orders()).await
}

#[tauri::command]
pub async fn cmd_get_work_order(
    services: State<'_, AppServices>,
    order_id: String,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.get_order(&order_id)).await
}

#[tauri::command]
pub async fn cmd_create_work_order(
    services: State<'_, AppServices>,
    input: CreateWorkOrderInput,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.create_order(&input)).await
}

#[tauri::command]
pub async fn cmd_update_work_order_meta(
    services: State<'_, AppServices>,
    order_id: String,
    patch: UpdateWorkOrderMetaInput,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.update_order_meta(&order_id, &patch)).await
}

#[tauri::command]
pub async fn cmd_preview_work_roster(
    services: State<'_, AppServices>,
    workspace_id: Option<String>,
    squad_agent_ids: Option<Vec<String>>,
) -> AppResult<WorkRosterSnapshot> {
    let svc = services.work.clone();
    let ws = workspace_id.unwrap_or_default();
    run_blocking(move || svc.preview_work_roster(&ws, squad_agent_ids.as_deref())).await
}

#[tauri::command]
pub async fn cmd_plan_work_order(
    services: State<'_, AppServices>,
    order_id: String,
) -> AppResult<WorkOrder> {
    services.work.plan_order_now(&order_id).await
}

#[tauri::command]
pub async fn cmd_ask_work_order_agent(
    services: State<'_, AppServices>,
    input: AskWorkOrderAgentInput,
) -> AppResult<AskWorkOrderAgentResult> {
    services.work.ask_order_agent(&input).await
}

#[tauri::command]
pub async fn cmd_quick_launch_work_order(
    services: State<'_, AppServices>,
    input: QuickLaunchWorkOrderInput,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.quick_launch_from_room(&input, &[])).await
}

#[tauri::command]
pub async fn cmd_approve_work_order(
    services: State<'_, AppServices>,
    order_id: String,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.approve_or_resume(&order_id)).await
}

#[tauri::command]
pub async fn cmd_retry_work_order_with_mode(
    services: State<'_, AppServices>,
    order_id: String,
    mode: String,
    target_subdir: Option<String>,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.retry_order_with_mode(&order_id, &mode, target_subdir.as_deref()))
        .await
}

#[tauri::command]
pub async fn cmd_rework_work_order(
    services: State<'_, AppServices>,
    order_id: String,
    input: ReworkWorkOrderInput,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.request_rework(&order_id, &input)).await
}

#[tauri::command]
pub async fn cmd_append_work_review_stage(
    services: State<'_, AppServices>,
    order_id: String,
    agent_ids: Vec<String>,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    run_blocking(move || svc.assign_review_agents(&order_id, &agent_ids)).await
}

#[tauri::command]
pub async fn cmd_read_work_artifact_preview(
    services: State<'_, AppServices>,
    order_id: String,
    unit_id: String,
    relative_path: String,
    checkpoint_id: Option<String>,
) -> AppResult<ArtifactPreview> {
    let svc = services.work.clone();
    run_blocking(move || {
        svc.read_artifact_preview(
            &order_id,
            &unit_id,
            &relative_path,
            checkpoint_id.as_deref(),
        )
    })
    .await
}

#[tauri::command]
pub async fn cmd_list_checkpoint_artifacts(
    services: State<'_, AppServices>,
    checkpoint_id: String,
) -> AppResult<Vec<WorkArtifact>> {
    let svc = services.work.clone();
    run_blocking(move || svc.list_checkpoint_artifacts(&checkpoint_id)).await
}

#[tauri::command]
pub async fn cmd_restore_work_checkpoint(
    services: State<'_, AppServices>,
    order_id: String,
    unit_id: String,
    checkpoint_id: String,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    tokio::task::spawn_blocking(move || svc.restore_checkpoint(&order_id, &unit_id, &checkpoint_id))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_deliver_work_order(
    services: State<'_, AppServices>,
    order_id: String,
    input: DeliverWorkOrderInput,
) -> AppResult<WorkDeliveryResult> {
    let svc = services.work.clone();
    tokio::task::spawn_blocking(move || svc.deliver_order(&order_id, &input))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_stop_work_order(
    services: State<'_, AppServices>,
    order_id: String,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    tokio::task::spawn_blocking(move || svc.stop_order(&order_id))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_cancel_work_order(
    services: State<'_, AppServices>,
    order_id: String,
    cleanup_sandboxes: Option<bool>,
) -> AppResult<WorkOrder> {
    let svc = services.work.clone();
    let cleanup = cleanup_sandboxes.unwrap_or(true);
    tokio::task::spawn_blocking(move || svc.cancel_order(&order_id, cleanup))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_delete_work_order(
    services: State<'_, AppServices>,
    order_id: String,
) -> AppResult<bool> {
    let svc = services.work.clone();
    tokio::task::spawn_blocking(move || svc.delete_order(&order_id))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn cmd_open_work_externally(
    services: State<'_, AppServices>,
    order_id: String,
    unit_id: String,
    relative_path: Option<String>,
    app_target: Option<String>,
) -> AppResult<()> {
    let svc = services.work.clone();
    let target = app_target.unwrap_or_else(|| "default".to_string());
    tokio::task::spawn_blocking(move || {
        svc.open_unit_externally(&order_id, &unit_id, relative_path.as_deref(), &target)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}
