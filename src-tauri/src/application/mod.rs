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

use std::sync::{Arc, Weak};

use crate::application::{
    agent_service::AgentService,
    cloud_auth_service::CloudAuthService,
    cloud_team_service::CloudTeamService,
    importer_service::ImporterService,
    local_runtime_service::LocalRuntimeService,
    maintenance_service::MaintenanceService,
    memory::{
        ExperienceDistiller, JournalScheduler, JournalService, MilestoneService,
        ProviderActivityHub, SkillEvolutionService,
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
    work::{WorkEngineBridge, WorkService},
    workspace_service::WorkspaceService,
};
use crate::application::mcp_tools::build_default_platform_tool_groups;
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{ExecutorRegistry, SystemClock};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::OnePlatformMcpServer;
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::sqlite::{
    agent_repo::AgentRepo, settings_repo::SettingsRepo, Database,
};
use crate::plugins::PluginService;
use crate::sessions::{CapacityLimits, SessionManager};
use crate::shared::events::EventBus;
use crate::shared::id::uid;
use crate::shared::paths::AppPaths;
use crate::shared::runtime::spawn_bg;
use crate::triggers::{
    BuiltinLocalEventTriageEvaluator, EventGatewayService, TriggerService,
};
use crate::work::executor::{
    AgentNodeExecutor, HumanNodeExecutor, ProductionAgentTurnDriver, TaskNodeExecutor,
};
use crate::work::intake::WorkIntakeService;
use crate::work::query::WorkQueryService;
use crate::workflows::{
    ToolNodeExecutor, WorkflowNodeExecutor, WorkflowPlatformToolGroup, WorkflowService,
};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Weak diagnostic probes allowing tests and shutdown assertions to prove that zero `Arc`
/// reference cycles survive after `AppServices` is dropped (`N-P1-01`).
#[derive(Clone)]
pub struct CoreLifecycleProbes {
    pub platform_mcp: Option<Weak<OnePlatformMcpServer>>,
    pub handoff_sink: Weak<dyn crate::application::work::handoff::ChatHandoffSink>,
    pub work_bridge: Weak<WorkEngineBridge>,
    pub execution: Weak<ExecutionEngine>,
}

impl CoreLifecycleProbes {
    pub fn all_dropped(&self) -> bool {
        let mcp_dead = self
            .platform_mcp
            .as_ref()
            .map(|w| w.upgrade().is_none())
            .unwrap_or(true);
        mcp_dead
            && self.handoff_sink.upgrade().is_none()
            && self.work_bridge.upgrade().is_none()
            && self.execution.upgrade().is_none()
    }
}

/// Build live `CapacityLimits` from persisted `AppSettings` and per-agent `max_parallel_tasks`
/// overrides (`NULL` entries inherit `default_agent_task_limit`).
pub fn load_capacity_limits_from_db(db: &Database) -> CapacityLimits {
    let settings = SettingsRepo::new(db.clone())
        .get("")
        .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(""));
    let agent_overrides = AgentRepo::new(db.clone())
        .list_parallel_overrides()
        .unwrap_or_default();
    CapacityLimits {
        global_max: settings.max_active_sessions.max(1) as usize,
        default_per_agent_max: settings.default_agent_task_limit.max(1) as usize,
        direct_reply_reservation: 1,
        agent_overrides,
    }
}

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
    pub skill_evolution: SkillEvolutionService,
    pub provider_activity: ProviderActivityHub,
    pub orchestrator: OrchestratorService,
    pub platform_mcp: Option<Arc<OnePlatformMcpServer>>,
    pub runtime_pool: Arc<PersistentRuntimePool>,
    pub interactions: Arc<RuntimeInteractionHub>,
    /// P0 unified Core runtime services (D69 / D73 / D78 / D86).
    pub boot_instance: String,
    pub sessions: SessionManager,
    pub execution: Arc<ExecutionEngine>,
    pub work_query: WorkQueryService,
    pub work_intake: WorkIntakeService,
    pub plugins: PluginService,
    pub workflows: WorkflowService,
    pub triggers: TriggerService,
    pub events: Arc<EventGatewayService>,
    pub core_shutdown: CancellationToken,
    handoff_sink_owner: Arc<dyn crate::application::work::handoff::ChatHandoffSink>,
    work_bridge_owner: Arc<WorkEngineBridge>,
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
        let plugins = PluginService::new(db.clone()).with_local_sidecar(sidecar.clone());
        let platform_tool_groups = build_default_platform_tool_groups(
            db.clone(),
            events.clone(),
            work.clone(),
            plugins.clone(),
        );
        let platform_mcp = OnePlatformMcpServer::start(platform_tool_groups).map(Arc::new);
        if let Some(ref mcp) = platform_mcp {
            work.set_platform_mcp(Arc::downgrade(mcp));
            let mcp_for_evict = Arc::downgrade(mcp);
            runtime_pool.set_slot_evict_hook(Arc::new(move |slot_key| {
                if let Some(srv) = mcp_for_evict.upgrade() {
                    srv.evict_slot(slot_key);
                }
            }));
        }
        let provider_activity = ProviderActivityHub::new();
        let experience_distiller =
            ExperienceDistiller::new(db.clone(), sidecar.clone(), events.clone());
        let skill_evolution = SkillEvolutionService::new(db.clone(), events.clone());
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
            sidecar.clone(),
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
        let handoff_sink_owner: Arc<dyn crate::application::work::handoff::ChatHandoffSink> =
            Arc::new(orchestrator.clone());
        work.set_handoff_sink(Arc::downgrade(&handoff_sink_owner));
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
        let boot_instance = uid("core");
        let clock = Arc::new(SystemClock::new());
        let initial_limits = load_capacity_limits_from_db(&db);
        let sessions = SessionManager::new(
            db.clone(),
            clock.clone(),
            boot_instance.clone(),
            initial_limits,
        );
        let cond_sidecar = sidecar.clone();
        let cond_runtime_dir = paths.runtime_dir.clone();
        let wf_sidecar = sidecar.clone();
        let wf_runtime_dir = paths.runtime_dir.clone();
        let event_sidecar = sidecar.clone();
        let agent_driver = Arc::new(ProductionAgentTurnDriver::new(
            paths.clone(),
            db.clone(),
            sidecar,
            runtime_pool.clone(),
            platform_mcp.as_ref().map(Arc::downgrade),
        ));
        let workflow_executor = Arc::new(WorkflowNodeExecutor::new(db.clone()));
        let mut registry = ExecutorRegistry::new();
        registry.register(Arc::new(AgentNodeExecutor::new(
            sessions.clone(),
            agent_driver.clone(),
        )));
        registry.register(Arc::new(HumanNodeExecutor));
        registry.register(Arc::new(TaskNodeExecutor::new(db.clone())));
        registry.register(Arc::new(ToolNodeExecutor::new(plugins.clone())));
        registry.register(workflow_executor.clone());
        registry.register(Arc::new(
            crate::workflows::ConditionNodeExecutor::new(
                db.clone(),
                Some(cond_sidecar),
                Some(cond_runtime_dir),
            ),
        ));
        let execution = Arc::new(ExecutionEngine::new(
            db.clone(),
            Arc::new(registry),
            clock,
            boot_instance.clone(),
        ));
        workflow_executor.set_engine(Arc::downgrade(&execution));
        let work_query = WorkQueryService::new(db.clone());
        let work_intake = WorkIntakeService::new(db.clone(), execution.clone());
        work.set_execution_engine(execution.clone());
        let work_bridge_owner = Arc::new(WorkEngineBridge::new(work.clone()));
        let bound_runner_owner: Arc<dyn crate::work::executor::BoundWorkUnitRunner> =
            work_bridge_owner.clone();
        agent_driver.set_bound_unit_runner(Arc::downgrade(&bound_runner_owner));
        let wave_observer_owner: Arc<dyn crate::execution::ports::RunWaveObserver> =
            work_bridge_owner.clone();
        execution.set_wave_observer(Arc::downgrade(&wave_observer_owner));
        let mut workflows = WorkflowService::new(db.clone(), execution.clone())
            .with_sidecar(wf_sidecar, wf_runtime_dir)
            .with_plugins(plugins.clone());
        if let Some(ref mcp) = platform_mcp {
            workflows = workflows.with_mcp_server(Arc::downgrade(mcp));
        }
        let triggers = TriggerService::new(db.clone(), workflows.clone());
        let events_gateway = Arc::new(
            EventGatewayService::new(db.clone(), workflows.clone(), plugins.clone())
                .with_semantic_evaluator(Arc::new(BuiltinLocalEventTriageEvaluator::new(
                    event_sidecar,
                    "",
                ))),
        );
        if let Some(ref mcp) = platform_mcp {
            mcp.register_group(Arc::new(WorkflowPlatformToolGroup::new(
                workflows.clone(),
                triggers.clone(),
            )));
        }
        let core_shutdown = CancellationToken::new();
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
            skill_evolution,
            provider_activity,
            orchestrator,
            platform_mcp,
            runtime_pool: runtime_pool.clone(),
            interactions,
            boot_instance,
            execution,
            work_query,
            work_intake,
            plugins,
            workflows,
            triggers,
            events: events_gateway,
            core_shutdown,
            handoff_sink_owner,
            work_bridge_owner,
            work,
            paths,
            spaces,
            workspaces: WorkspaceService::new(db.clone(), events.clone()),
            project_docs,
            room_docs,
            agents: AgentService::new(db.clone(), events.clone())
                .with_runtime_pool(runtime_pool.clone())
                .with_session_manager(sessions.clone()),
            rooms: RoomService::new(db.clone(), events.clone())
                .with_runtime_pool(runtime_pool),
            vault: VaultService::new(db.clone(), events.clone()),
            settings: SettingsService::new(db.clone(), events.clone())
                .with_session_manager(sessions.clone()),
            importer: ImporterService::new(db.clone(), events),
            sessions,
            db,
        }
    }

    pub fn weak_lifecycle_probes(&self) -> CoreLifecycleProbes {
        CoreLifecycleProbes {
            platform_mcp: self.platform_mcp.as_ref().map(Arc::downgrade),
            handoff_sink: Arc::downgrade(&self.handoff_sink_owner),
            work_bridge: Arc::downgrade(&self.work_bridge_owner),
            execution: Arc::downgrade(&self.execution),
        }
    }

    /// Run startup recovery for unresolved turns & interrupted runs, then start the background
    /// event-driven + 15s due-scan ExecutionEngine loop and local cron ticker inside `tracker`
    /// so `CoreRuntime::shutdown()` deterministically drains every DB-holding task (`T-P0-05`).
    pub fn start_core_loops_tracked(&self, tracker: &TaskTracker) {
        if let Ok(recovered_turns) = self.sessions.recover_checking_leases_on_startup() {
            if recovered_turns > 0 {
                tracing::info!(
                    "[core:{}] restored {} checking session lease(s) on startup",
                    self.boot_instance,
                    recovered_turns
                );
            }
        }
        let engine = self.execution.clone();
        let shutdown = self.core_shutdown.clone();
        let boot = self.boot_instance.clone();
        let inner_tracker = tracker.clone();
        tracker.spawn(async move {
            match engine.recover_on_startup().await {
                Ok(rep) => {
                    if rep.reconciled_attempts > 0
                        || !rep.manual_interruption_waits.is_empty()
                        || rep.auto_handed_over_nodes > 0
                    {
                        tracing::info!(
                            "[core:{}] startup recovery: reconciled={}, manual_waits={}, auto_handover={}",
                            boot,
                            rep.reconciled_attempts,
                            rep.manual_interruption_waits.len(),
                            rep.auto_handed_over_nodes
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!("[core:{}] startup recovery error: {}", boot, err);
                }
            }
            if !shutdown.is_cancelled() {
                engine.start_background_loop_tracked(shutdown, &inner_tracker);
            }
        });
        self.triggers
            .start_background_ticker_tracked(self.core_shutdown.clone(), tracker);
        self.plugins
            .start_runtime_loops_tracked(self.core_shutdown.clone(), tracker);
    }

    /// Run startup recovery for unresolved turns & interrupted runs, then start the background
    /// event-driven + 15s due-scan ExecutionEngine loop (D83 / D87 / N-P1-03).
    pub fn start_core_loops(&self) {
        if let Ok(recovered_turns) = self.sessions.recover_checking_leases_on_startup() {
            if recovered_turns > 0 {
                tracing::info!(
                    "[core:{}] restored {} checking session lease(s) on startup",
                    self.boot_instance,
                    recovered_turns
                );
            }
        }
        let engine = self.execution.clone();
        let shutdown = self.core_shutdown.clone();
        let boot = self.boot_instance.clone();
        spawn_bg(async move {
            match engine.recover_on_startup().await {
                Ok(rep) => {
                    if rep.reconciled_attempts > 0
                        || !rep.manual_interruption_waits.is_empty()
                        || rep.auto_handed_over_nodes > 0
                    {
                        tracing::info!(
                            "[core:{}] startup recovery: reconciled={}, manual_waits={}, auto_handover={}",
                            boot,
                            rep.reconciled_attempts,
                            rep.manual_interruption_waits.len(),
                            rep.auto_handed_over_nodes
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!("[core:{}] startup recovery error: {}", boot, err);
                }
            }
            let _ = engine.start_background_loop(shutdown);
        });
        self.triggers
            .start_background_ticker(self.core_shutdown.clone());
        self.plugins.restore_persistent_listeners(None);
    }

    pub fn shutdown_core_loops(&self) {
        self.core_shutdown.cancel();
    }

    pub async fn shutdown_plugin_runtime(&self) {
        self.plugins.shutdown_runtime_pool().await;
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
