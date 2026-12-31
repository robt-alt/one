use tauri::State;

use crate::application::AppServices;
use crate::ipc::run_blocking;
use crate::plugins::{AgentPluginGrantRow, ImportLocalMcpInput, InstalledPluginView};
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
