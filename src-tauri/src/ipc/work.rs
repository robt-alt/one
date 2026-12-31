use tauri::State;

use crate::application::AppServices;
use crate::domain::work::{
    ArtifactPreview, AskWorkOrderAgentInput, AskWorkOrderAgentResult, CreateWorkOrderInput,
    DeliverWorkOrderInput, QuickLaunchWorkOrderInput, ReworkWorkOrderInput,
    UpdateWorkOrderMetaInput, WorkArtifact, WorkDeliveryResult, WorkOrder, WorkRosterSnapshot,
};
use crate::ipc::run_blocking;
use crate::shared::error::{AppError, AppResult};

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
    proxy: State<'_, crate::infra::desktop::core_proxy::CoreProxy>,
    order_id: String,
    unit_id: String,
    relative_path: Option<String>,
    app_target: Option<String>,
) -> AppResult<()> {
    crate::ipc::proxy::open_work_externally_via_proxy(
        proxy.inner(),
        &order_id,
        &unit_id,
        relative_path.as_deref(),
        app_target.as_deref(),
    )
    .await
}

/// P0 read-only space-scoped WorkSnapshot projection (2.2 / 4.2).
#[tauri::command]
pub async fn cmd_get_work_snapshot(
    services: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<crate::execution::wire::WorkSnapshot<crate::work::query::ProjectedWorkOrder>> {
    let query = services.work_query.clone();
    let db = services.db.clone();
    run_blocking(move || {
        let sid = space_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| db.active_space_id());
        query.list_snapshot(&sid)
    })
    .await
}

/// P0 recursive ownership-tree pause (graceful or immediate escalation) (3.2 / N-P0-03).
#[tauri::command]
pub async fn cmd_pause_work_order_tree(
    services: State<'_, AppServices>,
    order_id: String,
    mode: Option<String>,
    space_id: Option<String>,
) -> AppResult<String> {
    let db = services.db.clone();
    let engine = services.execution.clone();
    run_blocking(move || {
        let sid = space_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| db.active_space_id());
        let pause_mode = if mode.as_deref() == Some("immediate") {
            crate::execution::wire::PauseMode::Immediate
        } else {
            crate::execution::wire::PauseMode::Graceful
        };
        let now = crate::shared::time::now_epoch();
        let pause_id = db.write_tx(|tx| {
            crate::work::control::pause_order_tree_in_tx(
                tx,
                &sid,
                &order_id,
                "local_owner",
                pause_mode,
                now,
            )
        })?;
        if pause_mode == crate::execution::wire::PauseMode::Immediate {
            if let Ok(Some((_, projected))) =
                crate::work::query::WorkQueryService::new(db).get_order_snapshot(&sid, &order_id)
            {
                if let Some(run_id) = projected.execution.run_id {
                    engine.signal_cancel_for_run(&sid, &run_id);
                }
            }
        }
        Ok(pause_id)
    })
    .await
}

/// P0 release a specific direct pause_id while preserving independent child pauses (3.2 / A255).
#[tauri::command]
pub async fn cmd_resume_work_order_pause(
    services: State<'_, AppServices>,
    order_id: String,
    pause_id: String,
    space_id: Option<String>,
) -> AppResult<Vec<String>> {
    let db = services.db.clone();
    let engine = services.execution.clone();
    run_blocking(move || {
        let sid = space_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| db.active_space_id());
        let now = crate::shared::time::now_epoch();
        let boot = engine.boot_instance().to_string();
        let registered = engine.registered_kinds();
        db.write_tx(|tx| {
            crate::work::control::resume_order_pause_in_tx(
                tx,
                &sid,
                &order_id,
                &pause_id,
                now,
                &boot,
                &registered,
            )
        })
    })
    .await
}

/// P0 answer any open execution wait (Human confirmation, acceptance, or D83 `continue_run`).
#[tauri::command]
pub async fn cmd_answer_execution_wait(
    services: State<'_, AppServices>,
    run_id: String,
    wait_id: String,
    action: String,
    space_id: Option<String>,
    feedback: Option<String>,
    request_id: Option<String>,
) -> AppResult<crate::execution::ports::CommitReceipt> {
    let db = services.db.clone();
    let engine = services.execution.clone();
    run_blocking(move || {
        let sid = space_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| db.active_space_id());
        let req_id = request_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| crate::shared::id::uid("wans"));
        engine.execute_command(crate::execution::ports::EngineCommand {
            request_id: req_id.clone(),
            space_id: sid,
            actor_id: "local_owner".to_string(),
            run_id,
            expected_revision: None,
            action: crate::execution::ports::EngineAction::AnswerWait {
                wait_id,
                answer: crate::execution::wire::Answer {
                    v: crate::execution::wire::V1,
                    actor_id: "local_owner".to_string(),
                    request_id: req_id,
                    action,
                    revision: 1,
                    materials: std::collections::BTreeMap::new(),
                    feedback,
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })
    })
    .await
}
