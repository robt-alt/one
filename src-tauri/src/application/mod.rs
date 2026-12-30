pub mod agent_service;
pub mod cloud_auth_service;
pub mod cloud_team_service;
pub mod group_admin_service;
pub mod importer_service;
pub mod local_runtime_service;
pub mod maintenance_service;
pub mod mcp_tools;
pub mod memory;
pub mod orchestrator;
pub mod project_doc_service;
pub mod provider_setup_service;
pub mod references;
pub mod room_doc_service;
pub mod room_service;
pub mod runtime_interaction_hub;
pub mod settings_service;
pub mod space_service;
pub mod updater_service;
pub mod vault_service;
pub mod work;
pub mod workspace_service;

use std::sync::Arc;

use crate::application::{
    agent_service::AgentService,
    cloud_auth_service::CloudAuthService,
    cloud_team_service::CloudTeamService,
    importer_service::ImporterService,
    local_runtime_service::LocalRuntimeService,
    maintenance_service::MaintenanceService,
    memory::{
        ExperienceDistiller, JournalScheduler, JournalService, MilestoneService,
        ProviderActivityHub,
    },
    orchestrator::OrchestratorService,
    project_doc_service::ProjectDocService,
    provider_setup_service::ProviderSetupService,
    room_doc_service::RoomDocService,
    room_service::RoomService,
    runtime_interaction_hub::RuntimeInteractionHub,
    settings_service::SettingsService,
    space_service::SpaceService,
    updater_service::UpdaterService,
    vault_service::VaultService,
    work::WorkService,
    workspace_service::WorkspaceService,
};
use crate::application::mcp_tools::build_default_platform_tool_groups;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::OnePlatformMcpServer;
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::sqlite::Database;
use crate::shared::events::EventBus;
use crate::shared::paths::AppPaths;

/// Unified application service container injected into Tauri state and tests.
#[derive(Clone)]
pub struct AppServices {
    pub paths: AppPaths,
    pub db: Database,
    pub spaces: SpaceService,
    pub workspaces: WorkspaceService,
    pub project_docs: ProjectDocService,
    pub room_docs: RoomDocService,
    pub agents: AgentService,
    pub rooms: RoomService,
    pub vault: VaultService,
    pub settings: SettingsService,
    pub importer: ImporterService,
    pub local_runtime: LocalRuntimeService,
    pub provider_setup: ProviderSetupService,
    pub maintenance: MaintenanceService,
    pub updater: UpdaterService,
    pub work: WorkService,
    pub cloud_auth: CloudAuthService,
    pub cloud_teams: CloudTeamService,
    pub milestones: MilestoneService,
    pub journals: JournalService,
    pub journal_scheduler: JournalScheduler,
    pub experience_distiller: ExperienceDistiller,
    pub provider_activity: ProviderActivityHub,
    pub orchestrator: OrchestratorService,
    pub platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    pub runtime_pool: Arc<PersistentRuntimePool>,
    pub interactions: Arc<RuntimeInteractionHub>,
}

impl AppServices {
    pub fn new(paths: AppPaths, db: Database, events: Arc<dyn EventBus>) -> Self {
        let sidecar = BuiltinSidecarManager::new(paths.clone());
        let local_runtime = LocalRuntimeService::new(
            paths.clone(),
            db.clone(),
            events.clone(),
            sidecar.clone(),
        );
        let runtime_pool = Arc::new(PersistentRuntimePool::new());
        let provider_setup = ProviderSetupService::new(
            paths.clone(),
            db.clone(),
            events.clone(),
            sidecar.clone(),
        )
        .with_runtime_pool(runtime_pool.clone());
        let maintenance = MaintenanceService::new(
            paths.clone(),
            db.clone(),
            events.clone(),
            local_runtime.clone(),
            provider_setup.clone(),
        );
        let updater = UpdaterService::new(events.clone());
        let interactions = Arc::new(RuntimeInteractionHub::new(events.clone()));
        let work = WorkService::new(
            paths.clone(),
            db.clone(),
            events.clone(),
            sidecar.clone(),
        );
        work.set_interactions(interactions.clone());
        let platform_tool_groups =
            build_default_platform_tool_groups(db.clone(), events.clone(), work.clone());
        let platform_mcp = OnePlatformMcpServer::start(platform_tool_groups).map(Arc::new);
        if let Some(ref mcp) = platform_mcp {
            work.set_platform_mcp(mcp.clone());
            let mcp_for_evict = mcp.clone();
            runtime_pool.set_slot_evict_hook(Arc::new(move |slot_key| {
                mcp_for_evict.evict_slot(slot_key);
            }));
        }
        let provider_activity = ProviderActivityHub::new();
        let experience_distiller =
            ExperienceDistiller::new(db.clone(), sidecar.clone(), events.clone());
        let milestones = MilestoneService::new(db.clone(), sidecar.clone(), events.clone());
        let journals = JournalService::new(
            db.clone(),
            sidecar.clone(),
            provider_activity.clone(),
            events.clone(),
        )
        .with_experience_distiller(experience_distiller.clone())
        .with_runtime_pool(runtime_pool.clone());
        let journal_scheduler = JournalScheduler::new(journals.clone());
        let orchestrator = OrchestratorService::new(
            db.clone(),
            events.clone(),
            sidecar,
            work.clone(),
            platform_mcp.clone(),
        );
        orchestrator.set_interactions(interactions.clone());
        orchestrator.set_provider_activity(provider_activity.clone());
        orchestrator.set_experience_distiller(experience_distiller.clone());
        orchestrator.set_milestones(milestones.clone());
        orchestrator.set_runtime_pool(runtime_pool.clone());
        work.set_provider_activity(provider_activity.clone());
        work.set_experience_distiller(experience_distiller.clone());
        work.set_handoff_sink(Arc::new(orchestrator.clone()));
        let project_docs = ProjectDocService::new(db.clone(), events.clone());
        let room_docs = RoomDocService::new(db.clone(), project_docs.clone(), events.clone());
        let cloud_auth = CloudAuthService::new(paths.data_dir.clone(), events.clone());
        let cloud_teams = CloudTeamService::new(cloud_auth.clone());
        let spaces = SpaceService::new(
            db.clone(),
            work.clone(),
            interactions.clone(),
            runtime_pool.clone(),
            events.clone(),
        );
        Self {
            local_runtime,
            provider_setup,
            maintenance,
            updater,
            cloud_auth,
            cloud_teams,
            milestones,
            journals,
            journal_scheduler,
            experience_distiller,
            provider_activity,
            orchestrator,
            platform_mcp,
            runtime_pool: runtime_pool.clone(),
            interactions,
            work,
            paths,
            spaces,
            workspaces: WorkspaceService::new(db.clone(), events.clone()),
            project_docs,
            room_docs,
            agents: AgentService::new(db.clone(), events.clone())
                .with_runtime_pool(runtime_pool.clone()),
            rooms: RoomService::new(db.clone(), events.clone())
                .with_runtime_pool(runtime_pool),
            vault: VaultService::new(db.clone(), events.clone()),
            settings: SettingsService::new(db.clone(), events.clone()),
            importer: ImporterService::new(db.clone(), events),
            db,
        }
    }

    pub fn shutdown_runtime_pool(&self) {
        self.runtime_pool.shutdown_all_blocking();
    }

    pub fn shutdown_mcp(&self) {
        if let Some(ref srv) = self.platform_mcp {
            srv.shutdown();
        }
    }
}
