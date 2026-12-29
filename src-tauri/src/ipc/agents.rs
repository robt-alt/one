use tauri::State;

use crate::application::AppServices;
use crate::domain::agent::{Agent, CreateAgentInput, UpdateAgentInput};
use crate::domain::agent_templates::{list_agent_templates, AgentIdentityTemplate};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room::Room;
use crate::ipc::run_blocking;
use crate::shared::error::AppResult;

#[tauri::command]
pub async fn cmd_list_agents(services: State<'_, AppServices>) -> AppResult<Vec<Agent>> {
    let svc = services.agents.clone();
    run_blocking(move || svc.list()).await
}

#[tauri::command]
pub async fn cmd_create_agent(
    services: State<'_, AppServices>,
    input: CreateAgentInput,
) -> AppResult<Agent> {
    let svc = services.inner().clone();
    run_blocking(move || {
        let agent = svc.agents.create(&input)?;
        svc.local_runtime
            .warmup_if_managed(&agent.provider, &agent.model);
        Ok(agent)
    })
    .await
}

#[tauri::command]
pub async fn cmd_update_agent(
    services: State<'_, AppServices>,
    agent_id: String,
    patch: UpdateAgentInput,
) -> AppResult<Agent> {
    let svc = services.inner().clone();
    let clear_grants = patch.sandbox_mode.is_some() || patch.provider.is_some();
    run_blocking(move || {
        let agent = svc.agents.update(&agent_id, &patch)?;
        if clear_grants {
            svc.interactions.clear_agent_grants(&agent_id);
        }
        svc.local_runtime
            .warmup_if_managed(&agent.provider, &agent.model);
        Ok(agent)
    })
    .await
}

#[tauri::command]
pub async fn cmd_delete_agent(
    services: State<'_, AppServices>,
    agent_id: String,
) -> AppResult<bool> {
    let svc = services.inner().clone();
    run_blocking(move || {
        svc.agents.delete(&agent_id)?;
        svc.interactions.cancel_for_agent(&agent_id);
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn cmd_open_or_create_dm(
    services: State<'_, AppServices>,
    agent_id: String,
    workspace_id: Option<String>,
) -> AppResult<Room> {
    let svc = services.agents.clone();
    run_blocking(move || svc.open_or_create_dm(&agent_id, workspace_id.as_deref().unwrap_or("")))
        .await
}

#[tauri::command]
pub async fn cmd_list_order_ephemeral_agents(
    services: State<'_, AppServices>,
    order_id: String,
) -> AppResult<Vec<Agent>> {
    let svc = services.agents.clone();
    run_blocking(move || svc.list_ephemeral_by_order(&order_id)).await
}

#[tauri::command]
pub async fn cmd_promote_ephemeral_agent(
    services: State<'_, AppServices>,
    agent_id: String,
    name: Option<String>,
) -> AppResult<Agent> {
    let svc = services.agents.clone();
    run_blocking(move || svc.promote_ephemeral(&agent_id, name.as_deref())).await
}

#[tauri::command]
pub async fn cmd_list_agent_templates(
    services: State<'_, AppServices>,
    locale: Option<String>,
) -> AppResult<Vec<AgentIdentityTemplate>> {
    let settings_svc = services.settings.clone();
    run_blocking(move || {
        let code = match locale.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => c.to_string(),
            None => settings_svc
                .get()
                .map(|s| s.locale)
                .unwrap_or_else(|_| "zh-CN".to_string()),
        };
        Ok(list_agent_templates(PromptLocale::from_code(&code)).to_vec())
    })
    .await
}
