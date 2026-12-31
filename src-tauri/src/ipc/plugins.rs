use std::time::Duration;

use tauri::State;

use crate::application::AppServices;
use crate::ipc::run_blocking;
use crate::plugins::{
    AgentDiscoveryScope, AgentPluginGrantRow, GatewayInvocationResponse, GatewayInvokeRequest,
    ImportLocalMcpInput, InstalledPluginView, IntentDiscoveryOptions, IntentDiscoveryResult,
    PluginConnectionDiagnostic, PluginOperationRecord, PluginRuntimeStatus,
    SetAgentDiscoveryScopeInput,
};
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_plugins(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<Vec<InstalledPluginView>> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.list_plugins_for_space(space_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_import_local_mcp_plugin(
    state: State<'_, AppServices>,
    input: ImportLocalMcpInput,
) -> AppResult<InstalledPluginView> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.import_local_mcp_plugin(input)).await
}

#[tauri::command]
pub async fn cmd_set_space_plugin_enabled(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    plugin_id: String,
    enabled: bool,
    config_json: Option<String>,
) -> AppResult<InstalledPluginView> {
    let svc = state.plugins.clone();
    run_blocking(move || {
        svc.set_space_plugin_enabled(
            space_id.as_deref(),
            &plugin_id,
            enabled,
            config_json.as_deref(),
        )
    })
    .await
}

#[tauri::command]
pub async fn cmd_set_agent_plugin_grant(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    agent_id: String,
    plugin_id: String,
    policy: String,
) -> AppResult<AgentPluginGrantRow> {
    let svc = state.plugins.clone();
    run_blocking(move || {
        svc.set_agent_plugin_grant(space_id.as_deref(), &agent_id, &plugin_id, &policy)
    })
    .await
}

#[tauri::command]
pub async fn cmd_list_agent_plugin_grants(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    agent_id: Option<String>,
) -> AppResult<Vec<AgentPluginGrantRow>> {
    let svc = state.plugins.clone();
    run_blocking(move || {
        svc.list_agent_plugin_grants(space_id.as_deref(), agent_id.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn cmd_uninstall_plugin(
    state: State<'_, AppServices>,
    plugin_id: String,
) -> AppResult<bool> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.uninstall_plugin(&plugin_id)).await
}

#[tauri::command]
pub async fn cmd_get_agent_discovery_scope(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    agent_id: String,
) -> AppResult<AgentDiscoveryScope> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.get_agent_discovery_scope(space_id.as_deref(), &agent_id)).await
}

#[tauri::command]
pub async fn cmd_set_agent_discovery_scope(
    state: State<'_, AppServices>,
    input: SetAgentDiscoveryScopeInput,
) -> AppResult<AgentDiscoveryScope> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.set_agent_discovery_scope(input)).await
}

#[tauri::command]
pub async fn cmd_discover_capabilities_for_intent(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    agent_id: String,
    intent: String,
    top_k: Option<usize>,
    allow_local_predictor: Option<bool>,
) -> AppResult<IntentDiscoveryResult> {
    let mut opts = IntentDiscoveryOptions::default();
    if let Some(k) = top_k {
        opts.top_k = k.clamp(1, 50);
    }
    if let Some(allow) = allow_local_predictor {
        opts.allow_local_predictor = allow;
    }
    state
        .plugins
        .discover_for_intent(space_id.as_deref(), &agent_id, &intent, opts)
        .await
}

#[tauri::command]
pub async fn cmd_list_plugin_runtime_status(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<Vec<PluginRuntimeStatus>> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.list_runtime_status(space_id.as_deref())).await
}

#[tauri::command]
pub async fn cmd_stop_plugin_runtime(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    plugin_id: String,
) -> AppResult<usize> {
    state
        .plugins
        .stop_plugin_runtime(space_id.as_deref(), &plugin_id)
        .await
}

#[tauri::command]
pub async fn cmd_invoke_plugin_gateway(
    state: State<'_, AppServices>,
    input: GatewayInvokeRequest,
) -> AppResult<GatewayInvocationResponse> {
    let sync_wait = input.sync_wait_ms.map(Duration::from_millis);
    state
        .plugins
        .invoke_via_gateway_async(
            input.space_id.as_deref(),
            &input.agent_id,
            &input.capability_id,
            input.arguments,
            input.idempotency_key.as_deref(),
            sync_wait,
            None,
        )
        .await
}

#[tauri::command]
pub async fn cmd_get_plugin_operation(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    operation_id: String,
) -> AppResult<Option<PluginOperationRecord>> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.get_plugin_operation(space_id.as_deref(), &operation_id)).await
}

#[tauri::command]
pub async fn cmd_list_plugin_operations(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    status: Option<String>,
) -> AppResult<Vec<PluginOperationRecord>> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.list_plugin_operations(space_id.as_deref(), status.as_deref())).await
}

#[tauri::command]
pub async fn cmd_cancel_plugin_operation(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    operation_id: String,
) -> AppResult<PluginOperationRecord> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.cancel_plugin_operation(space_id.as_deref(), &operation_id)).await
}

#[tauri::command]
pub async fn cmd_reconcile_plugin_operation(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    operation_id: String,
) -> AppResult<PluginOperationRecord> {
    state
        .plugins
        .reconcile_plugin_operation(space_id.as_deref(), &operation_id)
        .await
}

#[tauri::command]
pub async fn cmd_diagnose_plugin_connection(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    plugin_id: String,
) -> AppResult<PluginConnectionDiagnostic> {
    state
        .plugins
        .diagnose_plugin_connection(space_id.as_deref(), &plugin_id)
        .await
}

#[tauri::command]
pub async fn cmd_reconnect_plugin(
    state: State<'_, AppServices>,
    space_id: Option<String>,
    plugin_id: String,
) -> AppResult<PluginConnectionDiagnostic> {
    state
        .plugins
        .reconnect_plugin(space_id.as_deref(), &plugin_id)
        .await
}

#[tauri::command]
pub async fn cmd_get_space_grant_revision(
    state: State<'_, AppServices>,
    space_id: Option<String>,
) -> AppResult<i64> {
    let svc = state.plugins.clone();
    run_blocking(move || svc.get_space_grant_revision(space_id.as_deref())).await
}
