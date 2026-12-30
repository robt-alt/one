use serde::Serialize;
use tauri::State;

use crate::application::AppServices;
use crate::domain::{
    agent::Agent,
    cloud_auth::CloudAuthState,
    project_doc::{ProjectDoc, ProjectDocProposal},
    provider::{ProviderCatalog, ProviderInfo},
    room::Room,
    runtime_interaction::RuntimeInteractionRequest,
    settings::AppSettings,
    space::{Space, SpaceSummary},
    vault::{Memory, Skill},
    work::WorkOrder,
    workspace::Workspace,
};
use crate::infra::providers::catalog::get_provider_catalog_with_context;
use crate::infra::providers::registry::{is_valid_provider, list_providers_with_context};
use crate::shared::error::{AppError, AppResult};

#[derive(Debug, Serialize)]
pub struct BootstrapPayload {
    pub providers: Vec<ProviderInfo>,
    pub default_workspace: String,
    pub uploads_dir: String,
    pub settings: AppSettings,
    pub active_space_id: String,
    pub spaces: Vec<Space>,
    pub space_summaries: Vec<SpaceSummary>,
    pub workspaces: Vec<Workspace>,
    pub project_docs: Vec<ProjectDoc>,
    pub project_doc_proposals: Vec<ProjectDocProposal>,
    pub agents: Vec<Agent>,
    pub rooms: Vec<Room>,
    pub memories: Vec<Memory>,
    pub skills: Vec<Skill>,
    pub work_orders: Vec<WorkOrder>,
    pub pending_interactions: Vec<RuntimeInteractionRequest>,
    pub cloud_auth: CloudAuthState,
}

#[tauri::command]
pub async fn cmd_bootstrap(services: State<'_, AppServices>) -> AppResult<BootstrapPayload> {
    let svc_settings = services.settings.clone();
    let settings = crate::ipc::run_blocking(move || svc_settings.get()).await?;
    let default_workspace = settings.default_workspace.clone();
    let sidecar = services.local_runtime.sidecar().clone();
    let runtime_dir = services.paths.runtime_dir.clone();
    let uploads_dir = services.paths.uploads_dir.to_string_lossy().into_owned();
    let ollama_url = settings.ollama_base_url.clone();
    let acp_agents = settings.acp_agents.clone();
    let provider_configs = settings.provider_configs.clone();
    let svc_db = services.inner().clone();

    // Probe CLI providers and hydrate SQLite collections concurrently on the blocking pool
    // so neither stalls the WebView main thread or async Tokio workers.
    let providers_fut = tokio::task::spawn_blocking(move || {
        list_providers_with_context(
            Some(&sidecar),
            Some(&runtime_dir),
            &ollama_url,
            &acp_agents,
            Some(&provider_configs),
        )
    });
    let db_fut = tokio::task::spawn_blocking(move || -> AppResult<_> {
        let active_space_id = svc_db.spaces.active_space_id();
        let snapshot = svc_db.spaces.snapshot_for_space(&active_space_id)?;
        let agents = svc_db.agents.list()?;
        let skills = svc_db.vault.list_skills()?;
        Ok((snapshot, agents, skills))
    });

    let (providers_res, db_res) = tokio::join!(providers_fut, db_fut);
    let providers = providers_res.map_err(|e| AppError::internal(e.to_string()))?;
    let (snapshot, agents, skills) = db_res.map_err(|e| AppError::internal(e.to_string()))??;

    let cloud_auth = services.cloud_auth.get_state();

    Ok(BootstrapPayload {
        providers,
        default_workspace,
        uploads_dir,
        settings,
        active_space_id: snapshot.active_space_id,
        spaces: snapshot.spaces,
        space_summaries: snapshot.space_summaries,
        workspaces: snapshot.workspaces,
        project_docs: snapshot.project_docs,
        project_doc_proposals: snapshot.project_doc_proposals,
        agents,
        rooms: snapshot.rooms,
        memories: snapshot.memories,
        skills,
        work_orders: snapshot.work_orders,
        pending_interactions: snapshot.pending_interactions,
        cloud_auth,
    })
}

#[tauri::command]
pub async fn cmd_list_providers(
    services: State<'_, AppServices>,
) -> AppResult<Vec<ProviderInfo>> {
    let svc_settings = services.settings.clone();
    let settings = crate::ipc::run_blocking(move || svc_settings.get()).await?;
    let sidecar = services.local_runtime.sidecar().clone();
    let runtime_dir = services.paths.runtime_dir.clone();
    let ollama_url = settings.ollama_base_url;
    let acp_agents = settings.acp_agents;
    let provider_configs = settings.provider_configs;
    tokio::task::spawn_blocking(move || {
        list_providers_with_context(
            Some(&sidecar),
            Some(&runtime_dir),
            &ollama_url,
            &acp_agents,
            Some(&provider_configs),
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))
}

#[tauri::command]
pub async fn cmd_get_provider_models(
    services: State<'_, AppServices>,
    provider: String,
    refresh: Option<bool>,
) -> AppResult<ProviderCatalog> {
    if !is_valid_provider(&provider) {
        return Err(AppError::invalid("provider.unsupported").with_param("provider", provider));
    }
    let do_refresh = refresh.unwrap_or(false);
    let svc_settings = services.settings.clone();
    let settings = crate::ipc::run_blocking(move || svc_settings.get()).await.ok();
    let ollama_url = settings
        .as_ref()
        .map(|s| s.ollama_base_url.clone())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
    let runtime_dir = services.paths.runtime_dir.clone();
    let acp_agents = settings
        .as_ref()
        .map(|s| s.acp_agents.clone())
        .unwrap_or_default();
    let provider_configs = settings
        .map(|s| s.provider_configs)
        .unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        get_provider_catalog_with_context(
            &provider,
            do_refresh,
            Some(&runtime_dir),
            &ollama_url,
            &acp_agents,
            Some(&provider_configs),
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))
}
