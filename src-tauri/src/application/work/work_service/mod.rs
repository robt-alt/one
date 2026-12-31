mod delivery;
mod engine_bridge;
mod room_intake;
mod room_reporting;
mod stage_settlement;

pub use engine_bridge::WorkEngineBridge;

use serde_json::{json, Map};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::application::memory::{ExperienceDistiller, ProviderActivityHub};
use crate::application::runtime_interaction_hub::RuntimeInteractionHub;
use crate::application::work::handoff::ChatHandoffSink;
use crate::application::work::order_discussion_service::run_order_agent_discussion;
use crate::application::work::order_lifecycle::{
    check_parent_all_children_settled, find_ready_dependent_orders, record_child_rollup_on_parent,
    WakeupAction,
};
use crate::application::work::plan_materializer::{
    build_dynamic_spawns_meta_patch, has_unfinished_predecessors, instantiate_ephemeral_specialist,
    materialize_plan_into_order,
};
use crate::application::work::planner_service::{
    is_strong_planner_provider, persist_plan_state, preview_roster, resolve_strong_planner_agent,
    run_chief_plan_for_order, should_run_chief_planning,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::decider::{
    can_approve_or_resume, can_rework, decide_after_stage_complete,
    find_preceding_produce_stage_index, initial_order_status_for_effect,
    resolve_rework_produce_stage_index, validate_create_input, StageAdvanceDecision,
};
use crate::domain::work::planner::{
    sanitize_relative_subdir, DynamicSpawnSpec, WorkPlanState, MAX_DYNAMIC_SPAWNS_PER_ORDER,
};
use crate::domain::work::{
    AskWorkOrderAgentInput, AskWorkOrderAgentResult, CreateWorkOrderInput, EffectLevel,
    IsolationMode, ReworkWorkOrderInput, UpdateWorkOrderMetaInput, WorkOrder, WorkOrderStatus,
    WorkRosterSnapshot, WorkStageKind, WorkStageStatus, WorkUnitStatus, WritePermissionRequest,
};
use crate::infra::work::drivers::direct_action::resolve_safe_additive_subdir;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::OnePlatformMcpServer;
use crate::infra::providers::usage_collector::collect_local_session_usage;
use crate::infra::sqlite::{
    agent_repo::AgentRepo, message_repo::MessageRepo, project_doc_repo::ProjectDocRepo,
    room_repo::RoomRepo, settings_repo::SettingsRepo,
    work_repo::{NewWorkOrderRecord, NewWorkStageRecord, NewWorkUnitRecord, WorkRepo},
    workspace_repo::WorkspaceRepo,
    Database,
};
use crate::infra::work::registry::detect_best_driver;
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::{default_workspace_dir, AppPaths};

/// RAII lock guarding per-order state transitions (`deliver_order`, `assign_review_agents`)
/// against concurrent double-click / auto-deliver races.
struct OrderMutationGuard {
    in_flight: Arc<Mutex<HashSet<String>>>,
    order_id: String,
}

impl Drop for OrderMutationGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.in_flight.lock() {
            set.remove(&self.order_id);
        }
    }
}

/// Outcome returned when an agent requests Workbench execution via One Platform MCP (or fallback
/// directive) and passes through One's backend capability & write-permission engineering gate.
#[derive(Debug, Clone)]
pub enum AgentWorkRequestOutcome {
    /// Immediately started in Workbench (zero-copy read-only parallel work, or write work under
    /// `FullAuto` / `SandboxAuto` policy).
    Launched(WorkOrder),
    /// Engineering checks passed (active room, real local directory), awaiting explicit user
    /// authorization via the chat message action button (zero zombie drafts in Workbench).
    AwaitingUserPermission(WritePermissionRequest),
}

/// Outcome returned when a chat Reviewer issues `APPROVED` or `BLOCK` against an active
/// `AwaitingReview` sandbox WorkOrder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatReviewVerdictOutcome {
    AutoDelivering {
        order_id: String,
    },
    ReadyToDeliver {
        order_id: String,
    },
    NeedsRework {
        order_id: String,
        parent_agent_id: String,
        parent_name: String,
        round_next: i32,
    },
    MaxReworkReached {
        order_id: String,
    },
}

/// Domain-neutral Work Execution orchestration service.
/// Coordinates scoped Parent-Agent single-step execution (with private sub-agent fan-out & parent
/// synthesis back to group chat) as well as manual multi-stage Workbench pipelines.
#[derive(Clone)]
pub struct WorkService {
    paths: AppPaths,
    db: Database,
    events: Arc<dyn EventBus>,
    sidecar: BuiltinSidecarManager,
    pub(crate) work_repo: WorkRepo,
    ws_repo: WorkspaceRepo,
    doc_repo: ProjectDocRepo,
    room_repo: RoomRepo,
    msg_repo: MessageRepo,
    pub(crate) agent_repo: AgentRepo,
    settings_repo: SettingsRepo,
    pending_rework_feedback: Arc<Mutex<HashMap<String, String>>>,
    delivering_orders: Arc<Mutex<HashSet<String>>>,
    planning_orders: Arc<Mutex<HashSet<String>>>,
    handoff_sink: Arc<OnceLock<Weak<dyn ChatHandoffSink>>>,
    platform_mcp: Arc<OnceLock<Weak<OnePlatformMcpServer>>>,
    interactions: Arc<OnceLock<Arc<RuntimeInteractionHub>>>,
    provider_activity: Arc<OnceLock<ProviderActivityHub>>,
    experience_distiller: Arc<OnceLock<ExperienceDistiller>>,
    execution_engine: Arc<OnceLock<Arc<crate::execution::engine::ExecutionEngine>>>,
}

impl WorkService {
    pub fn new(
        paths: AppPaths,
        db: Database,
        events: Arc<dyn EventBus>,
        sidecar: BuiltinSidecarManager,
    ) -> Self {
        Self {
            paths,
            work_repo: WorkRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            doc_repo: ProjectDocRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            msg_repo: MessageRepo::new(db.clone()),
            agent_repo: AgentRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            events,
            sidecar,
            pending_rework_feedback: Arc::new(Mutex::new(HashMap::new())),
            delivering_orders: Arc::new(Mutex::new(HashSet::new())),
            planning_orders: Arc::new(Mutex::new(HashSet::new())),
            handoff_sink: Arc::new(OnceLock::new()),
            platform_mcp: Arc::new(OnceLock::new()),
            interactions: Arc::new(OnceLock::new()),
            provider_activity: Arc::new(OnceLock::new()),
            experience_distiller: Arc::new(OnceLock::new()),
            execution_engine: Arc::new(OnceLock::new()),
        }
    }

    pub fn set_handoff_sink(&self, sink: Weak<dyn ChatHandoffSink>) {
        let _ = self.handoff_sink.set(sink);
    }

    pub fn set_platform_mcp(&self, mcp: Weak<OnePlatformMcpServer>) {
        let _ = self.platform_mcp.set(mcp);
    }

    pub(super) fn handoff_sink(&self) -> Option<Arc<dyn ChatHandoffSink>> {
        self.handoff_sink.get().and_then(Weak::upgrade)
    }

    pub(super) fn platform_mcp(&self) -> Option<Arc<OnePlatformMcpServer>> {
        self.platform_mcp.get().and_then(Weak::upgrade)
    }

    pub fn set_interactions(&self, hub: Arc<RuntimeInteractionHub>) {
        let _ = self.interactions.set(hub);
    }

    pub fn set_provider_activity(&self, hub: ProviderActivityHub) {
        let _ = self.provider_activity.set(hub);
    }

    pub fn set_experience_distiller(&self, distiller: ExperienceDistiller) {
        let _ = self.experience_distiller.set(distiller);
    }

    pub fn set_execution_engine(
        &self,
        engine: Arc<crate::execution::engine::ExecutionEngine>,
    ) {
        let _ = self.execution_engine.set(engine);
    }

    /// Start or idempotently attach a `WorkOrder` to the shared P0 `ExecutionEngine` (`4.1`).
    pub fn start_or_attach_execution_run(
        &self,
        order_id: &str,
        source: &str,
        request_id: &str,
        actor_id: &str,
    ) -> AppResult<crate::work::intake::AttachedRunResult> {
        let engine = self.execution_engine_or_fallback();
        let order = self.get_order(order_id)?;
        let recovery_mode = self
            .settings_repo
            .get("")
            .map(|s| crate::domain::settings::parse_recovery_mode(&s.interruption_recovery_mode))
            .unwrap_or(crate::execution::wire::RecoveryMode::SmartAuto);
        let intake = crate::work::intake::WorkIntakeService::new(self.db.clone(), engine);
        intake.start_or_attach_order_run(
            &order,
            source,
            request_id,
            actor_id,
            recovery_mode,
        )
    }

    fn acquire_order_mutation_guard(&self, order_id: &str) -> AppResult<OrderMutationGuard> {
        let mut in_flight = self
            .delivering_orders
            .lock()
            .map_err(|_| AppError::internal("order mutation lock poisoned"))?;
        if !in_flight.insert(order_id.to_string()) {
            return Err(AppError::invalid("work.busy"));
        }
        Ok(OrderMutationGuard {
            in_flight: self.delivering_orders.clone(),
            order_id: order_id.to_string(),
        })
    }

    pub fn list_orders(&self) -> AppResult<Vec<WorkOrder>> {
        let sid = self.db.active_space_id();
        self.list_orders_in_space(&sid)
    }

    pub fn list_orders_in_space(&self, space_id: &str) -> AppResult<Vec<WorkOrder>> {
        self.work_repo.list_orders_in_space(space_id)
    }

    pub fn get_order(&self, order_id: &str) -> AppResult<WorkOrder> {
        let mut order = self
            .work_repo
            .get_order(order_id)?
            .ok_or_else(|| {
                AppError::not_found("work.not_found").with_param("order_id", order_id)
            })?;

        let mut hydrated_any = false;
        for stage in &mut order.stages {
            for unit in &mut stage.units {
                let has_usage = unit.sandbox_meta.get("usage").is_some();
                let already_checked = unit
                    .sandbox_meta
                    .get("usage_checked")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if has_usage || already_checked || unit.provider_session_id.trim().is_empty() {
                    continue;
                }
                let is_terminal = matches!(
                    unit.status,
                    WorkUnitStatus::Completed
                        | WorkUnitStatus::Delivered
                        | WorkUnitStatus::Failed
                        | WorkUnitStatus::Cancelled
                );
                let provider = self
                    .agent_repo
                    .get(&unit.agent_id)
                    .ok()
                    .flatten()
                    .map(|a| a.provider)
                    .unwrap_or_default();
                if provider.trim().is_empty() {
                    continue;
                }
                if let Some(mut usage) = collect_local_session_usage(
                    &provider,
                    &unit.provider_session_id,
                    Some(&self.paths.runtime_dir),
                ) {
                    if usage.duration_ms == 0 {
                        if let (Some(first), Some(last)) =
                            (unit.activity_steps.first(), unit.activity_steps.last())
                        {
                            let end = last.finished_at_ms.unwrap_or(last.started_at_ms);
                            if end > first.started_at_ms {
                                usage.duration_ms = (end - first.started_at_ms) as u64;
                            }
                        } else if unit.updated_at > unit.created_at {
                            usage.duration_ms = ((unit.updated_at - unit.created_at) * 1000.0) as u64;
                        }
                    }
                    if let Ok(val) = serde_json::to_value(&usage) {
                        unit.sandbox_meta.insert("usage".to_string(), val);
                        hydrated_any = true;
                    }
                }
                if is_terminal {
                    unit.sandbox_meta
                        .insert("usage_checked".to_string(), serde_json::Value::Bool(true));
                    let _ = self
                        .work_repo
                        .update_unit_sandbox_meta(&unit.id, &unit.sandbox_meta);
                } else if unit.sandbox_meta.get("usage").is_some() {
                    let _ = self
                        .work_repo
                        .update_unit_sandbox_meta(&unit.id, &unit.sandbox_meta);
                }
            }
        }
        if hydrated_any {
            self.emit_order_update(&order);
        }
        Ok(order)
    }

    fn emit_order_update(&self, order: &WorkOrder) {
        self.events.emit(DomainEvent::WorkOrderUpdated {
            order: order.clone(),
        });
    }

    fn emit_orders_list(&self) {
        let sid = self.db.active_space_id();
        self.emit_orders_list_for_space(&sid);
    }

    fn emit_orders_list_for_space(&self, space_id: &str) {
        if let Ok(orders) = self.work_repo.list_orders_in_space(space_id) {
            self.events.emit(DomainEvent::WorkOrdersChanged { orders });
        }
    }

    fn is_source_room_dissolved(&self, room_id: &str) -> bool {
        let rid = room_id.trim();
        if rid.is_empty() {
            return false;
        }
        self.room_repo
            .get(rid)
            .ok()
            .flatten()
            .map(|r| r.is_dissolved())
            .unwrap_or(false)
    }

    fn ensure_order_room_active(&self, order: &WorkOrder) -> AppResult<()> {
        if self.is_source_room_dissolved(&order.source_room_id) {
            return Err(AppError::forbidden("room.dissolved"));
        }
        Ok(())
    }

    fn is_source_room_writable(&self, room_id: &str) -> bool {
        let rid = room_id.trim();
        if rid.is_empty() {
            return false;
        }
        self.room_repo
            .get(rid)
            .ok()
            .flatten()
            .map(|r| !r.is_dissolved())
            .unwrap_or(false)
    }


    pub fn create_order(&self, input: &CreateWorkOrderInput) -> AppResult<WorkOrder> {
        let sid = self.db.active_space_id();
        self.create_order_in_space(&sid, input)
    }

    pub fn create_order_in_space(
        &self,
        fallback_space_id: &str,
        input: &CreateWorkOrderInput,
    ) -> AppResult<WorkOrder> {
        self.create_order_with_subdir_hint_in_space(fallback_space_id, input, false, "")
    }

    pub fn create_order_with_subdir_hint(
        &self,
        input: &CreateWorkOrderInput,
        explicit_launch: bool,
        target_subdir_hint: &str,
    ) -> AppResult<WorkOrder> {
        let sid = self.db.active_space_id();
        self.create_order_with_subdir_hint_in_space(&sid, input, explicit_launch, target_subdir_hint)
    }

    pub fn create_order_with_subdir_hint_in_space(
        &self,
        fallback_space_id: &str,
        input: &CreateWorkOrderInput,
        explicit_launch: bool,
        target_subdir_hint: &str,
    ) -> AppResult<WorkOrder> {
        validate_create_input(input)
            .map_err(|(code, detail)| AppError::with_detail(code, detail))?;
        if !input.source_room_id.trim().is_empty() {
            if let Some(room) = self.room_repo.get(input.source_room_id.trim())? {
                if room.is_dissolved() {
                    return Err(AppError::forbidden("room.dissolved"));
                }
            }
        }

        let mut stages = Vec::with_capacity(input.stages.len());
        let mut has_sandbox_mutating = false;
        let mut has_direct_action = false;
        let mut unit_spawn_plans: Vec<(usize, usize, DynamicSpawnSpec, String)> = Vec::new();
        let mut unit_subdirs: Vec<Vec<String>> = Vec::with_capacity(input.stages.len());

        for (idx, st) in input.stages.iter().enumerate() {
            let mut units = Vec::with_capacity(st.units.len());
            let mut stage_subdirs = Vec::with_capacity(st.units.len());
            for (u_idx, u) in st.units.iter().enumerate() {
                let resolved_cwd = if !u.target_cwd.trim().is_empty() {
                    u.target_cwd.trim().to_string()
                } else if !u.workspace_id.trim().is_empty() {
                    self.ws_repo.resolve_effective_cwd(&u.workspace_id)?
                } else if !input.root_workspace_id.trim().is_empty() {
                    self.ws_repo.resolve_effective_cwd(&input.root_workspace_id)?
                } else {
                    String::new()
                };

                let driver_id = if !u.driver_id.trim().is_empty() {
                    u.driver_id.trim().to_string()
                } else if st.stage_kind == WorkStageKind::Review {
                    "knowledge_doc".to_string()
                } else if !resolved_cwd.is_empty() {
                    detect_best_driver(&PathBuf::from(&resolved_cwd)).driver_id
                } else {
                    "knowledge_doc".to_string()
                };

                if st.stage_kind == WorkStageKind::Produce {
                    if driver_id.eq_ignore_ascii_case("direct_action") {
                        has_direct_action = true;
                    } else if !driver_id.eq_ignore_ascii_case("knowledge_doc") {
                        has_sandbox_mutating = true;
                    }
                }

                let clean_unit_subdir = sanitize_relative_subdir(&u.target_subdir);
                if u.agent_id.trim().is_empty() {
                    if let Some(ref sp) = u.spawn_spec {
                        unit_spawn_plans.push((idx, u_idx, sp.clone(), clean_unit_subdir.clone()));
                    }
                }
                stage_subdirs.push(clean_unit_subdir);

                units.push(NewWorkUnitRecord {
                    title: if u.title.trim().is_empty() {
                        format!("{} #{}", input.title.trim(), units.len() + 1)
                    } else {
                        u.title.trim().to_string()
                    },
                    brief_override: u.brief_override.clone(),
                    workspace_id: if !u.workspace_id.trim().is_empty() {
                        u.workspace_id.clone()
                    } else {
                        input.root_workspace_id.clone()
                    },
                    target_cwd: resolved_cwd,
                    driver_id,
                    agent_id: u.agent_id.clone(),
                });
            }
            unit_subdirs.push(stage_subdirs);
            let default_role = if st.stage_kind == WorkStageKind::Review {
                "review"
            } else {
                "execution"
            };
            stages.push(NewWorkStageRecord {
                title: if st.title.trim().is_empty() {
                    format!("Stage {}", idx + 1)
                } else {
                    st.title.trim().to_string()
                },
                role_key: if st.role_key.trim().is_empty() {
                    default_role.to_string()
                } else {
                    st.role_key.trim().to_string()
                },
                stage_kind: st.stage_kind.clone(),
                units,
            });
        }

        // Pre-validate dynamic specialist spawn cap and resolve strong runtime source BEFORE
        // touching SQLite so failures never leave half-created orders with empty agent IDs.
        let spawn_runtime_ctx = if unit_spawn_plans.is_empty() {
            None
        } else {
            if unit_spawn_plans.len() > MAX_DYNAMIC_SPAWNS_PER_ORDER {
                return Err(AppError::with_detail(
                    "work.plan_spawn_cap_exceeded",
                    format!(
                        "Requested {} dynamic specialists, exceeding cap {MAX_DYNAMIC_SPAWNS_PER_ORDER}",
                        unit_spawn_plans.len()
                    ),
                ));
            }
            let settings = self.settings_repo.get("")?;
            let locale = PromptLocale::from_code(&settings.locale);
            let parent_strong = if !input.parent_agent_id.trim().is_empty() {
                self.agent_repo
                    .get(input.parent_agent_id.trim())?
                    .filter(|a| is_strong_planner_provider(&a.provider))
            } else {
                None
            };
            let runtime_source = match parent_strong {
                Some(ag) => ag,
                None => resolve_strong_planner_agent(&self.agent_repo, &settings, &[])?,
            };
            Some((runtime_source, locale))
        };

        let resolved_effect = if has_sandbox_mutating {
            EffectLevel::Mutating
        } else if has_direct_action {
            match input.effect_level {
                Some(EffectLevel::Additive) => EffectLevel::Additive,
                _ => EffectLevel::Action,
            }
        } else {
            EffectLevel::ReadOnly
        };

        let waiting_on_deps =
            has_unfinished_predecessors(&self.work_repo, &input.depends_on_order_ids)?;
        let init_status = if stages.is_empty() || waiting_on_deps {
            WorkOrderStatus::PendingApproval
        } else {
            initial_order_status_for_effect(
                &input.approval_policy,
                &resolved_effect,
                explicit_launch,
            )
        };

        let resolved_root_ws_id = if input.root_workspace_id.trim().is_empty() {
            if !input.source_room_id.trim().is_empty() {
                self.room_repo
                    .get(input.source_room_id.trim())?
                    .map(|r| r.workspace_id)
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or_default()
            } else {
                self.ws_repo
                    .ensure_default_in_space(fallback_space_id, "")
                    .map(|w| w.id)
                    .unwrap_or_default()
            }
        } else {
            input.root_workspace_id.clone()
        };

        let rec = NewWorkOrderRecord {
            space_id: fallback_space_id.trim().to_string(),
            title: input.title.clone(),
            brief: input.brief.clone(),
            root_workspace_id: resolved_root_ws_id,
            source_room_id: input.source_room_id.clone(),
            source_msg_id: input.source_msg_id,
            source_doc_ids: input.source_doc_ids.clone(),
            isolation_mode: input.isolation_mode.clone(),
            approval_policy: input.approval_policy.clone(),
            effect_level: resolved_effect.clone(),
            status: init_status.clone(),
            max_rework_rounds: input.max_rework_rounds.unwrap_or(2),
            parent_agent_id: input.parent_agent_id.clone(),
            next_role: input.next_role.clone(),
            target_order_id: input.target_order_id.clone(),
            parent_order_id: input.parent_order_id.clone(),
            depends_on_order_ids: input.depends_on_order_ids.clone(),
            execution_mode: input.execution_mode.clone(),
            raw_input: input.raw_input.clone(),
            task_meta: input.task_meta.clone(),
            stages,
        };

        let mut order = self.work_repo.create_order(&rec)?;

        if let Some((runtime_source, locale)) = spawn_runtime_ctx {
            let mut spawn_entries = Vec::with_capacity(unit_spawn_plans.len());
            for (s_idx, u_idx, spec, subdir) in unit_spawn_plans {
                if let Some(unit) = order
                    .stages
                    .get_mut(s_idx)
                    .and_then(|st| st.units.get_mut(u_idx))
                {
                    let inst = instantiate_ephemeral_specialist(
                        &self.agent_repo,
                        &order.id,
                        &spec,
                        &subdir,
                        &runtime_source,
                        locale,
                    )?;
                    self.work_repo.update_unit_agent_id(&unit.id, &inst.agent.id)?;
                    unit.agent_id = inst.agent.id;
                    spawn_entries.push(inst.meta_entry);
                }
            }
            if !spawn_entries.is_empty() {
                let patch = build_dynamic_spawns_meta_patch(&order.task_meta, spawn_entries);
                if let Some(updated) = self.work_repo.update_order_meta(
                    &order.id,
                    &UpdateWorkOrderMetaInput {
                        task_meta_patch: Some(patch),
                        ..Default::default()
                    },
                )? {
                    order = updated;
                }
            }
        }

        let clean_subdir_hint = sanitize_relative_subdir(target_subdir_hint);
        for (s_idx, st) in order.stages.iter_mut().enumerate() {
            if st.stage_kind != WorkStageKind::Produce {
                continue;
            }
            for (u_idx, u) in st.units.iter_mut().enumerate() {
                let per_unit_subdir = unit_subdirs
                    .get(s_idx)
                    .and_then(|row| row.get(u_idx))
                    .map(String::as_str)
                    .unwrap_or("");
                let effective_subdir = if !per_unit_subdir.is_empty() {
                    per_unit_subdir
                } else {
                    clean_subdir_hint.as_str()
                };
                if u.driver_id.eq_ignore_ascii_case("direct_action") {
                    u.sandbox_meta
                        .insert("effect_level".to_string(), json!(resolved_effect.as_str()));
                    if resolved_effect == EffectLevel::Additive {
                        if let Some(safe_sub) = resolve_safe_additive_subdir(
                            &PathBuf::from(u.target_cwd.trim()),
                            &order.title,
                            &order.id,
                            order.created_at,
                            effective_subdir,
                        ) {
                            u.sandbox_meta
                                .insert("direct_subdir".to_string(), json!(safe_sub));
                        }
                    } else if !effective_subdir.is_empty() {
                        u.sandbox_meta
                            .insert("direct_subdir".to_string(), json!(effective_subdir));
                    }
                    let _ = self.work_repo.update_unit_sandbox(
                        &u.id,
                        &u.driver_id,
                        &u.sandbox_path,
                        &u.sandbox_meta,
                    );
                } else if !clean_subdir_hint.is_empty()
                    && u.driver_id.eq_ignore_ascii_case("file_asset")
                {
                    u.sandbox_meta
                        .insert("force_blank_sandbox".to_string(), json!(true));
                    u.sandbox_meta.insert(
                        "suggested_target_subdir".to_string(),
                        json!(effective_subdir),
                    );
                    let _ = self.work_repo.update_unit_sandbox(
                        &u.id,
                        &u.driver_id,
                        &u.sandbox_path,
                        &u.sandbox_meta,
                    );
                } else if !per_unit_subdir.is_empty() {
                    u.sandbox_meta.insert(
                        "suggested_target_subdir".to_string(),
                        json!(per_unit_subdir),
                    );
                    let _ = self
                        .work_repo
                        .update_unit_sandbox_meta(&u.id, &u.sandbox_meta);
                }
            }
        }

        // Legacy inline anchor message only for non-scoped manual launches (scoped parent-agent
        // orders appear cleanly in the top floating progress bar without extra system noise).
        if self.is_source_room_writable(&order.source_room_id) && !order.is_scoped_parent_order() {
            let mut meta = Map::new();
            meta.insert("is_work_order_card".to_string(), json!(true));
            meta.insert("work_order_id".to_string(), json!(order.id));
            if let Ok(msg) = self.msg_repo.add(
                &order.source_room_id,
                "system",
                "work",
                "WorkOrder",
                &order.title,
                &[],
                &[],
                &meta,
                None,
            ) {
                let _ = self.work_repo.set_card_msg_id(&order.id, msg.id);
                order.card_msg_id = Some(msg.id);
                self.events.emit(DomainEvent::MessageCreated { message: msg });
                if let Ok(Some(room)) = self.room_repo.get(&order.source_room_id) {
                    self.events.emit(DomainEvent::RoomUpdated { room });
                }
            }
        }

        self.emit_order_update(&order);
        self.emit_orders_list();

        if init_status == WorkOrderStatus::Running {
            let _ = self.schedule_order_via_engine(&order.id, "create_order", None);
        } else if !waiting_on_deps
            && order.stages.is_empty()
            && should_run_chief_planning(&order.execution_mode)
        {
            self.spawn_plan_order(order.id.clone());
        }

        Ok(order)
    }

    /// Preview the real SQLite candidate roster + historical delivered subdirs for a workspace
    /// (optionally narrowed to explicit `squad_agent_ids`).
    pub fn preview_work_roster(
        &self,
        workspace_id: &str,
        squad_agent_ids: Option<&[String]>,
    ) -> AppResult<WorkRosterSnapshot> {
        preview_roster(
            &self.agent_repo,
            &self.work_repo,
            &self.ws_repo,
            workspace_id,
            squad_agent_ids,
        )
    }

    /// Run one Roster-Aware Chief planning pass on `order_id` asynchronously, persist the
    /// validated `WorkPlanState` into `work_orders.task_meta_json["planDraft"]`, and when ready on
    /// an empty-stage order, materialize its DAG waves + silent ephemeral specialists and launch.
    pub async fn plan_order_now(&self, order_id: &str) -> AppResult<WorkOrder> {
        let _plan_guard = {
            let mut guard = self.planning_orders.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.insert(order_id.to_string()) {
                return Err(AppError::with_detail(
                    "work.plan_in_progress",
                    "Chief planning is already running for this task",
                ));
            }
            OrderMutationGuard {
                in_flight: self.planning_orders.clone(),
                order_id: order_id.to_string(),
            }
        };

        let order = self.get_order(order_id)?;
        let svc = self.clone();
        let planned = run_chief_plan_for_order(
            &order,
            &self.agent_repo,
            &self.work_repo,
            &self.ws_repo,
            &self.doc_repo,
            &self.settings_repo,
            &self.sidecar,
            self.paths.runtime_dir.clone(),
            move |updated| {
                svc.emit_order_update(updated);
            },
        )
        .await?;

        if !planned.stages.is_empty() {
            return Ok(planned);
        }

        let Some(plan_state) = planned
            .task_meta
            .get("planDraft")
            .and_then(|v| serde_json::from_value::<WorkPlanState>(v.clone()).ok())
            .filter(|s| s.status == "ready")
        else {
            return Ok(planned);
        };
        let Some(draft) = plan_state.draft.clone() else {
            return Ok(planned);
        };

        let settings = self.settings_repo.get("")?;
        let locale = PromptLocale::from_code(&settings.locale);
        let materialize_res = (|| -> AppResult<_> {
            let planner_agent = self
                .agent_repo
                .get(&plan_state.planner_agent_id)?
                .ok_or_else(|| AppError::not_found("agent.not_found"))?;
            materialize_plan_into_order(
                &planned,
                &draft,
                &planner_agent,
                &self.agent_repo,
                &self.work_repo,
                &self.ws_repo,
                locale,
            )
        })();

        match materialize_res {
            Ok(materialized) => {
                for child in &materialized.spawned_children {
                    self.emit_order_update(child);
                }
                self.emit_order_update(&materialized.order);
                self.emit_orders_list();
                for oid in materialized.launch_order_ids {
                    let _ = self.schedule_order_via_engine(&oid, "chief_plan", None);
                }
                Ok(materialized.order)
            }
            Err(err) => {
                let failed_state = WorkPlanState {
                    status: "failed".to_string(),
                    planner_agent_id: plan_state.planner_agent_id,
                    planner_provider: plan_state.planner_provider,
                    updated_at: crate::shared::time::now_epoch(),
                    error: err.to_string(),
                    roster_count: plan_state.roster_count,
                    warnings: plan_state.warnings,
                    draft: None,
                };
                if let Ok(updated) = persist_plan_state(&self.work_repo, &planned.id, &failed_state)
                {
                    self.emit_order_update(&updated);
                }
                Err(err)
            }
        }
    }

    /// Fire-and-forget background Chief planning for newly created `chief_auto` / `squad` orders.
    pub fn spawn_plan_order(&self, order_id: String) {
        let svc = self.clone();
        let _ = crate::shared::runtime::spawn_abortable(async move {
            let _ = svc.plan_order_now(&order_id).await;
        });
    }

    pub fn update_order_meta(
        &self,
        order_id: &str,
        patch: &UpdateWorkOrderMetaInput,
    ) -> AppResult<WorkOrder> {
        let updated = self
            .work_repo
            .update_order_meta(order_id, patch)?
            .ok_or_else(|| {
                AppError::not_found("work.not_found").with_param("order_id", order_id)
            })?;
        self.emit_order_update(&updated);
        Ok(updated)
    }

    pub fn approve_or_resume(&self, order_id: &str) -> AppResult<WorkOrder> {
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if order.stages.is_empty() {
            return Err(AppError::with_detail(
                "work.stages_required",
                "This task has no AI execution stages assigned yet",
            ));
        }
        if !can_approve_or_resume(&order.status) {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!("Cannot start/resume order in status '{}'", order.status.as_str()),
            ));
        }

        // Handle human override on a paused Review/Stage gate: when the current stage itself
        // already finished and paused in `AwaitingGate`, approving means overriding that gate and
        // advancing to the next stage (or directly to `ReadyToDeliver`) instead of re-running an
        // already-completed stage with zero pending units.
        let stage_idx =
            (order.current_stage_index.max(0) as usize).min(order.stages.len().saturating_sub(1));
        if order.status == WorkOrderStatus::AwaitingStageGate {
            if let Some(st) = order.stages.get(stage_idx) {
                if st.status == WorkStageStatus::AwaitingGate {
                    self.work_repo
                        .update_stage_state(&st.id, &WorkStageStatus::Completed, None)?;
                    let adv = decide_after_stage_complete(&order, stage_idx);
                    let is_auto_deliver = adv == StageAdvanceDecision::AutoDeliver;
                    let should_run = self.apply_stage_advance(order_id, &order, adv);
                    let updated = self.get_order(order_id)?;
                    if should_run {
                        let _ = self.schedule_order_via_engine(order_id, "stage_gate_approve", None);
                    } else if is_auto_deliver {
                        self.spawn_auto_deliver(order_id.to_string());
                    }
                    return Ok(updated);
                }
            }
        }

        // When resuming an order that was paused by a `blocked_upstream` review verdict, rewind
        // cleanly to its preceding Produce stage (without consuming a rework round) so the
        // downstream unit can complete its work now that the upstream prerequisite is resolved.
        if order.is_paused_by_upstream_blocker() {
            if let Some(prod_idx) = find_preceding_produce_stage_index(&order.stages, stage_idx) {
                for st in order.stages.iter().skip(prod_idx) {
                    let _ = self
                        .work_repo
                        .update_stage_state(&st.id, &WorkStageStatus::Pending, None);
                    for u in &st.units {
                        if u.sandbox_meta.contains_key("error_code")
                            || u.sandbox_meta.contains_key("error_params")
                        {
                            let mut cleaned_meta = u.sandbox_meta.clone();
                            cleaned_meta.remove("error_code");
                            cleaned_meta.remove("error_params");
                            let _ = self.work_repo.update_unit_sandbox(
                                &u.id,
                                &u.driver_id,
                                &u.sandbox_path,
                                &cleaned_meta,
                            );
                        }
                        let _ = self.work_repo.update_unit_state(
                            &u.id,
                            &WorkUnitStatus::Pending,
                            None,
                            Some(0),
                            None,
                            None,
                            Some(""),
                        );
                    }
                }
                self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::Running,
                    prod_idx as i32,
                    order.rework_count,
                    None,
                )?;
                let updated = self.get_order(order_id)?;
                self.emit_order_update(&updated);
                self.emit_orders_list();
                let _ = self.schedule_order_via_engine(order_id, "resume_upstream_blocker", None);
                return Ok(updated);
            }
        }

        // Reset incomplete units in the active stage back to Pending so they re-run cleanly.
        // Already-completed Produce sibling units stay intact (breakpoint resume); for an
        // interrupted Review stage, reset ALL co-reviewers so every verdict is collected together.
        if let Some(st) = order.stages.get(stage_idx) {
            let is_interrupted_review = st.stage_kind == WorkStageKind::Review
                && (st.status == WorkStageStatus::Failed || order.status == WorkOrderStatus::Paused);
            if matches!(
                st.status,
                WorkStageStatus::Failed | WorkStageStatus::Running | WorkStageStatus::Synthesizing
            ) {
                let _ = self
                    .work_repo
                    .update_stage_state(&st.id, &WorkStageStatus::Pending, None);
            }
            for u in &st.units {
                if is_interrupted_review
                    || matches!(
                        u.status,
                        WorkUnitStatus::Failed
                            | WorkUnitStatus::Cancelled
                            | WorkUnitStatus::Preparing
                            | WorkUnitStatus::Running
                            | WorkUnitStatus::Verifying
                    )
                {
                    if u.sandbox_meta.contains_key("error_code")
                        || u.sandbox_meta.contains_key("error_params")
                    {
                        let mut cleaned_meta = u.sandbox_meta.clone();
                        cleaned_meta.remove("error_code");
                        cleaned_meta.remove("error_params");
                        let _ = self.work_repo.update_unit_sandbox(
                            &u.id,
                            &u.driver_id,
                            &u.sandbox_path,
                            &cleaned_meta,
                        );
                    }
                    let _ = self.work_repo.update_unit_state(
                        &u.id,
                        &WorkUnitStatus::Pending,
                        None,
                        Some(0),
                        None,
                        None,
                        Some(""),
                    );
                }
            }
        }

        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Running,
            stage_idx as i32,
            order.rework_count,
            None,
        )?;
        let updated = self.get_order(order_id)?;
        self.emit_order_update(&updated);
        let _ = self.schedule_order_via_engine(order_id, "approve_or_resume", None);
        Ok(updated)
    }

    /// Explicitly retry a failed/paused WorkOrder under a user-chosen file-sandbox recovery mode:
    /// - `"blank_sandbox"`: zero-copy Blank Isolated Sandbox (`IsolationMode::Sandbox` + `force_blank_sandbox`)
    /// - `"in_place"`: unified cross-platform Lazy Backup-Before-Write (`IsolationMode::InPlace`)
    pub fn retry_order_with_mode(
        &self,
        order_id: &str,
        mode: &str,
        target_subdir: Option<&str>,
    ) -> AppResult<WorkOrder> {
        let _mutation_guard = self.acquire_order_mutation_guard(order_id)?;
        if self.is_order_actively_executing(order_id) {
            return Err(AppError::invalid("work.busy"));
        }
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if !can_approve_or_resume(&order.status) {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!(
                    "Cannot retry order in status '{}'",
                    order.status.as_str()
                ),
            ));
        }

        let (target_isolation, force_blank) = match mode.trim() {
            "blank_sandbox" => (crate::domain::work::IsolationMode::Sandbox, true),
            "in_place" => (crate::domain::work::IsolationMode::InPlace, false),
            other => {
                return Err(AppError::with_detail(
                    "work.invalid_transition",
                    format!("Unsupported retry mode '{other}'"),
                ));
            }
        };

        self.work_repo
            .update_order_isolation_mode(order_id, &target_isolation)?;

        let stage_idx =
            (order.current_stage_index.max(0) as usize).min(order.stages.len().saturating_sub(1));
        let clean_subdir = target_subdir
            .unwrap_or("")
            .trim()
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();

        if let Some(st) = order.stages.get(stage_idx) {
            if st.status == WorkStageStatus::Failed {
                let _ = self
                    .work_repo
                    .update_stage_state(&st.id, &WorkStageStatus::Pending, None);
            }
            for u in &st.units {
                if u.status == WorkUnitStatus::Failed
                    || u.status == WorkUnitStatus::Cancelled
                    || u.status == WorkUnitStatus::Pending
                {
                    let mut meta = u.sandbox_meta.clone();
                    meta.remove("error_code");
                    meta.remove("error_params");
                    meta.remove("lazy_inplace");
                    meta.remove("blank_sandbox");
                    meta.remove("force_blank_sandbox");
                    if force_blank && u.driver_id.eq_ignore_ascii_case("file_asset") {
                        meta.insert("force_blank_sandbox".to_string(), json!(true));
                        if !clean_subdir.is_empty() {
                            meta.insert(
                                "suggested_target_subdir".to_string(),
                                json!(clean_subdir),
                            );
                        }
                    }
                    let _ = self
                        .work_repo
                        .update_unit_sandbox(&u.id, &u.driver_id, "", &meta);
                    let _ = self.work_repo.update_unit_state(
                        &u.id,
                        &WorkUnitStatus::Pending,
                        None,
                        Some(0),
                        None,
                        None,
                        Some(""),
                    );
                }
            }
        }

        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Running,
            stage_idx as i32,
            order.rework_count,
            None,
        )?;
        let updated = self.get_order(order_id)?;
        self.emit_order_update(&updated);
        self.emit_orders_list();
        let _ = self.schedule_order_via_engine(order_id, "retry_with_mode", None);
        Ok(updated)
    }

    pub fn request_rework(&self, order_id: &str, input: &ReworkWorkOrderInput) -> AppResult<WorkOrder> {
        let feedback = input.feedback.trim();
        if feedback.is_empty() {
            return Err(AppError::invalid("work.feedback_required"));
        }
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if !can_rework(&order.status) {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!("Cannot request rework in status '{}'", order.status.as_str()),
            ));
        }

        // Locate the intended Produce stage (by explicit target units or <= current stage).
        let prod_idx = resolve_rework_produce_stage_index(
            &order.stages,
            order.current_stage_index,
            &input.target_unit_ids,
        )
        .ok_or_else(|| AppError::invalid("work.no_produce_stage"))?;
        let prod_stage = &order.stages[prod_idx];
        let matched_targets: HashSet<String> = prod_stage
            .units
            .iter()
            .filter(|u| input.target_unit_ids.iter().any(|tid| tid == &u.id))
            .map(|u| u.id.clone())
            .collect();
        let target_set: HashSet<String> = if matched_targets.is_empty() {
            prod_stage.units.iter().map(|u| u.id.clone()).collect()
        } else {
            matched_targets
        };

        for u in &prod_stage.units {
            if target_set.contains(&u.id) {
                self.work_repo.update_unit_state(
                    &u.id,
                    &WorkUnitStatus::ChangesRequested,
                    None,
                    Some(0),
                    None,
                    None,
                    Some(""),
                )?;
            }
        }
        // Reset target stage and all downstream stages (plus downstream units such as Review)
        // back to Pending so downstream review actually re-executes after manual rework.
        for (offset, st) in order.stages.iter().skip(prod_idx).enumerate() {
            self.work_repo
                .update_stage_state(&st.id, &WorkStageStatus::Pending, None)?;
            if offset > 0 {
                for u in &st.units {
                    self.work_repo.update_unit_state(
                        &u.id,
                        &WorkUnitStatus::Pending,
                        None,
                        Some(0),
                        None,
                        None,
                        Some(""),
                    )?;
                }
            }
        }
        let next_rework_count = if order.is_paused_by_upstream_blocker() {
            order.rework_count
        } else {
            order.rework_count + 1
        };
        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Running,
            prod_idx as i32,
            next_rework_count,
            None,
        )?;

        let updated = self.get_order(order_id)?;
        self.emit_order_update(&updated);
        let _ = self.schedule_order_via_engine(
            order_id,
            "request_rework",
            Some(feedback.to_string()),
        );
        Ok(updated)
    }

    /// Explicitly assign one or more agents (from the current room OR Contacts, of ANY role) to
    /// run a real sandbox Review & QA stage against an existing WorkOrder's intact sandbox.
    pub fn assign_review_agents(
        &self,
        order_id: &str,
        agent_ids: &[String],
    ) -> AppResult<WorkOrder> {
        let _mutation_guard = self.acquire_order_mutation_guard(order_id)?;
        if self.is_order_actively_executing(order_id) {
            return Err(AppError::invalid("work.busy"));
        }
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if matches!(
            order.status,
            WorkOrderStatus::Running
                | WorkOrderStatus::Paused
                | WorkOrderStatus::Delivered
                | WorkOrderStatus::Cancelled
                | WorkOrderStatus::PendingApproval
        ) {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!(
                    "Cannot start sandbox review while order status is '{}'",
                    order.status.as_str()
                ),
            ));
        }

        let mut deduped_ids: Vec<String> = Vec::new();
        for raw in agent_ids {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !deduped_ids.iter().any(|x| x == trimmed) {
                deduped_ids.push(trimmed.to_string());
            }
        }
        if deduped_ids.is_empty() {
            return Err(AppError::with_detail(
                "work.unit_agent_required",
                "Select at least one agent for sandbox review & testing",
            ));
        }

        let prod_stage = order
            .stages
            .iter()
            .rev()
            .find(|s| s.stage_kind == WorkStageKind::Produce)
            .ok_or_else(|| AppError::invalid("work.no_produce_stage"))?;

        let is_knowledge = prod_stage
            .units
            .iter()
            .all(|u| u.driver_id.eq_ignore_ascii_case("knowledge_doc"));
        if !is_knowledge {
            let has_intact_dir = prod_stage.units.iter().any(|u| {
                !u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                    && ((!u.sandbox_path.trim().is_empty()
                        && std::path::Path::new(u.sandbox_path.trim()).is_dir())
                        || (order.isolation_mode == IsolationMode::InPlace
                            && !u.target_cwd.trim().is_empty()
                            && std::path::Path::new(u.target_cwd.trim()).is_dir()))
            });
            if !has_intact_dir {
                return Err(AppError::with_detail(
                    "work.sandbox_missing",
                    "The isolated sandbox directory is no longer available on disk.",
                ));
            }
        }

        let room_opt = if !order.source_room_id.trim().is_empty() {
            self.room_repo.get(order.source_room_id.trim()).ok().flatten()
        } else {
            None
        };

        let (ws_id, target_cwd) = prod_stage
            .units
            .iter()
            .find(|u| !u.driver_id.eq_ignore_ascii_case("knowledge_doc"))
            .or_else(|| prod_stage.units.first())
            .map(|u| (u.workspace_id.clone(), u.target_cwd.clone()))
            .unwrap_or_else(|| (order.root_workspace_id.clone(), String::new()));

        let mut units: Vec<NewWorkUnitRecord> = Vec::with_capacity(deduped_ids.len());
        for aid in &deduped_ids {
            let agent = self
                .agent_repo
                .get(aid)?
                .ok_or_else(|| AppError::not_found("agent.not_found"))?;
            let title = room_opt
                .as_ref()
                .and_then(|r| {
                    r.members
                        .iter()
                        .find(|m| m.agent.id == agent.id)
                        .map(|m| m.effective_name().trim().to_string())
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| agent.name.clone());
            units.push(NewWorkUnitRecord {
                title,
                brief_override: String::new(),
                workspace_id: ws_id.clone(),
                target_cwd: target_cwd.clone(),
                driver_id: String::new(),
                agent_id: agent.id,
            });
        }

        let fallback_ws = default_workspace_dir();
        let locale = self
            .settings_repo
            .get(&fallback_ws)
            .map(|s| PromptLocale::from_code(&s.locale))
            .unwrap_or(PromptLocale::ZhCn);
        let stage_title = match locale {
            PromptLocale::ZhCn => "审查与测试".to_string(),
            PromptLocale::EnUs => "Review & QA".to_string(),
        };

        let new_stage_idx = self.work_repo.append_stage(
            order_id,
            &NewWorkStageRecord {
                title: stage_title,
                role_key: "review".to_string(),
                stage_kind: WorkStageKind::Review,
                units,
            },
        )?;

        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Running,
            new_stage_idx,
            order.rework_count,
            None,
        )?;
        let updated = self.get_order(order_id)?;
        self.emit_order_update(&updated);
        self.emit_orders_list();
        let _ = self.schedule_order_via_engine(order_id, "assign_review_agents", None);
        Ok(updated)
    }

    /// Cancel all undelivered, non-cancelled WorkOrders belonging to `room_id` and immediately
    /// clean up their isolation sandboxes/worktrees (used right before dissolving a room so no
    /// undelivered sandbox can ever be stranded on disk; already-`Delivered` orders stay intact
    /// as read-only archived history).
    pub fn cancel_undelivered_orders_for_room(&self, room_id: &str) -> usize {
        let Ok(orders) = self.work_repo.list_orders() else {
            return 0;
        };
        let mut count = 0usize;
        for ord in orders {
            if ord.source_room_id == room_id
                && !matches!(
                    ord.status,
                    WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled
                )
                && self.cancel_order(&ord.id, true).is_ok()
            {
                count += 1;
            }
        }
        count
    }

    /// Gracefully stop a running WorkOrder without destroying sandboxes or already-completed
    /// sibling units. In-flight units are aborted, partial sandbox edits are checkpointed on a
    /// best-effort basis, and only unfinished units reset to `Pending` with their persisted
    /// `provider_session_id` preserved so Resume picks up from the breakpoint.
    pub fn stop_order(&self, order_id: &str) -> AppResult<WorkOrder> {
        let _mutation_guard = self.acquire_order_mutation_guard(order_id)?;
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if order.status == WorkOrderStatus::Paused {
            return Ok(order);
        }
        if order.status != WorkOrderStatus::Running {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!("Cannot stop order in status '{}'", order.status.as_str()),
            ));
        }

        self.pause_order_via_engine(&order);

        // Re-read after abort so any unit that completed or persisted its session ID right before
        // stopping is preserved accurately.
        let latest = self.get_order(order_id)?;
        let stop_ms = crate::domain::activity::now_epoch_ms();
        for st in &latest.stages {
            if matches!(
                st.status,
                WorkStageStatus::Running | WorkStageStatus::Synthesizing
            ) {
                let _ = self
                    .work_repo
                    .update_stage_state(&st.id, &WorkStageStatus::Pending, None);
            }
            for u in &st.units {
                if matches!(
                    u.status,
                    WorkUnitStatus::Preparing
                        | WorkUnitStatus::Running
                        | WorkUnitStatus::Verifying
                ) {
                    if st.stage_kind == WorkStageKind::Produce
                        && !u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                        && !u.sandbox_path.trim().is_empty()
                    {
                        let handle =
                            crate::application::work::unit_runner::sandbox_handle_from_unit(
                                u, &latest,
                            );
                        if let Some(driver) =
                            crate::infra::work::registry::find_driver(&u.driver_id)
                        {
                            let round_num = (u.current_round + 1).max(1);
                            if let Ok(cap) = driver.capture_checkpoint(&handle, round_num) {
                                if !cap.artifacts.is_empty() {
                                    let _ = self.work_repo.record_checkpoint(
                                        &u.id,
                                        round_num,
                                        &cap.ref_token,
                                        &cap.summary,
                                        &cap.artifacts,
                                    );
                                }
                            }
                        }
                    }
                    if !u.activity_steps.is_empty() {
                        let mut settled = u.activity_steps.clone();
                        for step in &mut settled {
                            if step.status == crate::domain::activity::StepStatus::Running {
                                step.status = crate::domain::activity::StepStatus::Error;
                                if step.finished_at_ms.is_none() {
                                    step.finished_at_ms = Some(stop_ms);
                                }
                            }
                        }
                        let _ = self.work_repo.update_unit_activity_steps(&u.id, &settled);
                    }
                    let _ = self.work_repo.update_unit_state(
                        &u.id,
                        &WorkUnitStatus::Pending,
                        None,
                        None,
                        None,
                        None,
                        Some(""),
                    );
                }
            }
        }

        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Paused,
            latest.current_stage_index,
            latest.rework_count,
            None,
        )?;
        let updated = self.get_order(order_id)?;
        self.emit_order_update(&updated);
        self.emit_orders_list();
        Ok(updated)
    }

    pub fn cancel_order(&self, order_id: &str, cleanup_sandboxes: bool) -> AppResult<WorkOrder> {
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        self.cancel_order_via_engine(order_id, &format!("work_service_cancel:{order_id}"));
        if cleanup_sandboxes {
            self.cleanup_order_sandboxes(&order);
        }
        for st in &order.stages {
            for u in &st.units {
                if !matches!(u.status, WorkUnitStatus::Delivered) {
                    let _ = self.work_repo.update_unit_state(
                        &u.id,
                        &WorkUnitStatus::Cancelled,
                        None,
                        None,
                        None,
                        None,
                        None,
                    );
                }
            }
        }
        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Cancelled,
            order.current_stage_index,
            order.rework_count,
            None,
        )?;
        self.reap_order_sessions(&order);
        let updated = self.get_order(order_id)?;
        // When cancelling a fractal parent order, also cancel any active non-terminal child branches
        // so no orphaned child pipelines keep running in the background.
        if updated.stages.is_empty() {
            if let Ok(all_orders) = self.work_repo.list_orders() {
                for child in all_orders {
                    if child.parent_order_id.trim() == updated.id
                        && !matches!(
                            child.status,
                            WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled
                        )
                    {
                        let _ = self.cancel_order(&child.id, cleanup_sandboxes);
                    }
                }
            }
        }
        self.emit_order_update(&updated);
        self.emit_orders_list();
        self.on_order_terminal_settled(&updated);
        Ok(updated)
    }

    /// Post-settlement coordination hook triggered when an order reaches `Delivered` or `Cancelled`:
    /// 1. When a child branch delivers, rolls up a distilled conclusion entry into its parent order;
    /// 2. When all direct children of a fractal parent have settled, advances the parent to `ReadyToDeliver`;
    /// 3. Wakes any queued downstream order whose `depends_on_order_ids` are now all satisfied.
    pub(super) fn on_order_terminal_settled(&self, settled: &WorkOrder) {
        let mut list_dirty = false;
        if settled.status == WorkOrderStatus::Delivered {
            if let Ok(Some(updated_parent)) =
                record_child_rollup_on_parent(&self.work_repo, settled)
            {
                self.emit_order_update(&updated_parent);
                list_dirty = true;
            }
        }
        if !settled.parent_order_id.trim().is_empty() {
            if let Ok(Some((parent_ready, should_auto_deliver))) =
                check_parent_all_children_settled(&self.work_repo, &settled.parent_order_id)
            {
                self.emit_order_update(&parent_ready);
                list_dirty = true;
                if should_auto_deliver {
                    self.spawn_auto_deliver(parent_ready.id.clone());
                }
            }
        }
        if let Ok(ready_list) = find_ready_dependent_orders(&self.work_repo, &settled.id) {
            for (dep_order, action) in ready_list {
                if self.is_source_room_dissolved(&dep_order.source_room_id) {
                    continue;
                }
                match action {
                    WakeupAction::LaunchPipeline => {
                        if self
                            .work_repo
                            .update_order_state(
                                &dep_order.id,
                                &WorkOrderStatus::Running,
                                0,
                                dep_order.rework_count,
                                None,
                            )
                            .is_ok()
                        {
                            if let Ok(fresh) = self.get_order(&dep_order.id) {
                                self.emit_order_update(&fresh);
                                list_dirty = true;
                            }
                            let _ = self.schedule_order_via_engine(
                                &dep_order.id,
                                "dep_order_wakeup",
                                None,
                            );
                        }
                    }
                    WakeupAction::PlanAndLaunch => {
                        self.spawn_plan_order(dep_order.id);
                    }
                }
            }
        }
        if list_dirty {
            self.emit_orders_list();
        }
    }

    /// Invoke a real read-only backend Agent (explicit permanent/ephemeral Agent or strong Chief)
    /// from the L1 task sidebar `@mention` composer and persist its reply onto the QuestionCard.
    pub async fn ask_order_agent(
        &self,
        input: &AskWorkOrderAgentInput,
    ) -> AppResult<AskWorkOrderAgentResult> {
        let svc = self.clone();
        run_order_agent_discussion(
            input,
            &self.agent_repo,
            &self.work_repo,
            &self.ws_repo,
            &self.doc_repo,
            &self.settings_repo,
            &self.sidecar,
            self.paths.runtime_dir.clone(),
            move |updated| {
                svc.emit_order_update(updated);
            },
        )
        .await
    }

    pub fn delete_order(&self, order_id: &str) -> AppResult<bool> {
        if let Ok(order) = self.get_order(order_id) {
            self.ensure_order_room_active(&order)?;
            self.cancel_order_via_engine(order_id, &format!("work_service_delete:{order_id}"));
            self.cleanup_order_sandboxes(&order);
            self.reap_order_sessions(&order);
        } else {
            self.cancel_order_via_engine(order_id, &format!("work_service_delete:{order_id}"));
        }
        let deleted = self.work_repo.delete_order(order_id)?;
        if deleted {
            self.emit_orders_list();
        }
        Ok(deleted)
    }
}

#[cfg(test)]
#[path = "work_service_tests.rs"]
mod tests;
