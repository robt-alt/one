use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use crate::domain::settings::parse_recovery_mode;
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{EngineAction, EngineCommand, NodeKind};
use crate::execution::store::{self as exec_store, RunSnapshot};
use crate::execution::wire::{
    Answer, ConfigSource, ExecutionStatus, MaterialVersion, NodeReason, NodeSpec, PlanDecision,
    Recovery, RecoveryMode, RunConfig, WaitScope, WorkflowSettings, V1,
};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::mcp::OnePlatformMcpServer;
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::plugins::PluginService;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::paths::default_workspace_dir;
use crate::shared::time::now_epoch;
use crate::workflows::binding::{self, WorkflowBindingReport};
use crate::workflows::clone::{self, CloneWorkflowInput, CloneWorkflowResult};
use crate::workflows::compiler::{compile_workflow, preview_workflow_plan};
use crate::workflows::control::{
    self, ArtifactSweepSummary, HybridRecoveryReport, RecoveryBudgetStatus,
    TempPluginOverrideRecord,
};
use crate::workflows::evolution::{
    self, AdoptWorkflowDraftInput, AdoptWorkflowDraftResult, ExtractWorkflowFromTasksInput,
    ProposeWorkflowUpgradeInput, UpdateWorkflowDraftStepsInput, UpdateWorkflowDraftStepsResult,
    WorkflowEvolutionDraft,
};
use crate::workflows::followup::{
    self, WorkflowFollowUpInput, WorkflowFollowUpResult,
};
use crate::workflows::model::{
    PartialRunSelection, StartWorkflowRunInput, SubmitWorkflowConfirmInput, WorkflowArtifactRecord,
    WorkflowDefinition, WorkflowPlanPreview, WorkflowRun, WorkflowRunConfirmAction,
    WorkflowRunConfirmPayload, WorkflowRunStepProgress, WorkflowRunWaitView, WorkflowStep,
};
use crate::workflows::nl_patch::{
    normalize_workflow_recovery_policy, validate_and_apply_workflow_patch,
    ApplyWorkflowNlPatchInput, ApplyWorkflowNlPatchResult, ProviderWorkflowPatchGenerator,
    WorkflowPatchGenerator,
};
use crate::workflows::store::{self, WorkflowRunMetaRow};
use crate::workflows::subworkflow_executor::{
    validate_workflow_invocation_restriction, wake_parent_for_child_source,
};
use crate::workflows::template_bundle::{
    self, ExportWorkflowTemplateInput, ImportTemplateBundleInput, ImportTemplateBundleResult,
    PreviewTemplateImportInput, TemplateImportPreview, WorkflowTemplateBundle,
};

/// Maximum cross-event / workflow-to-workflow recursion depth (finalized P0/P3 engineering default).
pub const MAX_EVENT_HOPS: u32 = 8;

#[derive(Clone)]
pub struct WorkflowService {
    db: Database,
    engine: Arc<ExecutionEngine>,
    patch_generator: Arc<dyn WorkflowPatchGenerator>,
    mcp_server: Weak<OnePlatformMcpServer>,
    plugins: Option<Arc<PluginService>>,
}

impl WorkflowService {
    pub fn new(db: Database, engine: Arc<ExecutionEngine>) -> Self {
        let patch_generator = Arc::new(ProviderWorkflowPatchGenerator::new(db.clone(), None, None));
        Self {
            db,
            engine,
            patch_generator,
            mcp_server: Weak::new(),
            plugins: None,
        }
    }

    pub fn with_mcp_server(mut self, mcp: Weak<OnePlatformMcpServer>) -> Self {
        self.mcp_server = mcp;
        self
    }

    pub fn with_plugins(mut self, plugins: PluginService) -> Self {
        self.plugins = Some(Arc::new(plugins));
        self
    }

    pub(crate) fn notify_tools_changed(&self) {
        self.notify_mcp_tools_changed();
    }

    fn notify_mcp_tools_changed(&self) {
        if let Some(mcp) = self.mcp_server.upgrade() {
            mcp.notify_tools_list_changed();
        }
    }

    /// Clone a workflow within the same space (`A100`, `A102`) or across spaces (`A275`).
    pub fn clone_workflow(&self, input: CloneWorkflowInput) -> AppResult<CloneWorkflowResult> {
        clone::clone_workflow_definition(self, &self.db, input)
    }

    /// D25 export a sanitized `.one-workflow.json` template bundle (`A59`).
    pub fn export_template_bundle(
        &self,
        input: ExportWorkflowTemplateInput,
    ) -> AppResult<WorkflowTemplateBundle> {
        template_bundle::export_workflow_template_bundle(self, &self.db, input)
    }

    /// D25/D26 read-only preview of importing a `.one-workflow.json` bundle (`A12`, `A60`–`A62`, `A65`).
    pub fn preview_template_bundle_import(
        &self,
        input: PreviewTemplateImportInput,
    ) -> AppResult<TemplateImportPreview> {
        template_bundle::preview_template_bundle_import(&self.db, input)
    }

    /// D25/D26 import a `.one-workflow.json` bundle with dependency resolution & 0 external executions (`A12`, `A58`, `A60`–`A63`).
    pub fn import_template_bundle(
        &self,
        input: ImportTemplateBundleInput,
    ) -> AppResult<ImportTemplateBundleResult> {
        template_bundle::import_template_bundle(self, &self.db, input)
    }

    /// Extract a reusable workflow draft from delivered/verified work orders (`A180`, `A184`).
    pub fn extract_workflow_draft_from_orders(
        &self,
        input: ExtractWorkflowFromTasksInput,
    ) -> AppResult<WorkflowEvolutionDraft> {
        evolution::extract_workflow_draft_from_orders(self, &self.db, input)
    }

    /// Propose an upgrade draft for an existing workflow (`A185`, `A188`–`A190`).
    pub fn propose_workflow_upgrade(
        &self,
        input: ProposeWorkflowUpgradeInput,
    ) -> AppResult<WorkflowEvolutionDraft> {
        evolution::propose_workflow_upgrade(self, &self.db, input)
    }

    /// Update steps inside a pending draft with `expected_draft_revision` CAS (`A184`).
    pub fn update_workflow_draft_steps(
        &self,
        input: UpdateWorkflowDraftStepsInput,
    ) -> AppResult<UpdateWorkflowDraftStepsResult> {
        evolution::update_workflow_draft_steps(self, &self.db, input)
    }

    /// Adopt a pending workflow draft (create new or atomically upgrade existing; `A180`–`A190`).
    pub fn adopt_workflow_draft(
        &self,
        input: AdoptWorkflowDraftInput,
    ) -> AppResult<AdoptWorkflowDraftResult> {
        evolution::adopt_workflow_draft(self, &self.db, input)
    }

    /// Dismiss a pending workflow draft without mutating any active workflow (`A188`).
    pub fn dismiss_workflow_draft(
        &self,
        space_id: Option<&str>,
        draft_id: &str,
    ) -> AppResult<WorkflowEvolutionDraft> {
        evolution::dismiss_workflow_draft(self, &self.db, space_id, draft_id)
    }

    pub fn list_workflow_drafts(
        &self,
        space_id: Option<&str>,
        status_filter: Option<&str>,
    ) -> AppResult<Vec<WorkflowEvolutionDraft>> {
        evolution::list_workflow_drafts(self, &self.db, space_id, status_filter)
    }

    /// Returns `true` when `workflow_id` is NOT restricted by a `workflow_only` / disabled plugin grant (`A43`).
    pub fn is_workflow_directly_callable(
        &self,
        space_id: &str,
        agent_id: &str,
        workflow_id: &str,
    ) -> bool {
        let Some(ref plugins) = self.plugins else {
            return true;
        };
        plugins
            .check_plugin_workflow_access(space_id, agent_id, workflow_id, false)
            .is_ok()
    }

    /// Execute a D53 post-delivery on-demand follow-up action (`A145`–`A148`, `A156`).
    pub fn execute_followup(&self, input: WorkflowFollowUpInput) -> AppResult<WorkflowFollowUpResult> {
        followup::execute_post_delivery_followup(self, &self.db, input)
    }

    /// Wake any parent workflow/task run waiting on `child_source_id` (`A27`, `A123`).
    pub fn wake_parent_waiters(&self, space_id: Option<&str>, child_source_id: &str) -> AppResult<usize> {
        let space = self.resolve_space_id(space_id)?;
        wake_parent_for_child_source(&self.db, &self.engine, &space, child_source_id)
    }

    pub fn with_sidecar(
        mut self,
        sidecar: BuiltinSidecarManager,
        runtime_dir: PathBuf,
    ) -> Self {
        self.patch_generator = Arc::new(ProviderWorkflowPatchGenerator::new(
            self.db.clone(),
            Some(sidecar),
            Some(runtime_dir),
        ));
        self
    }

    pub fn with_patch_generator(mut self, generator: Arc<dyn WorkflowPatchGenerator>) -> Self {
        self.patch_generator = generator;
        self
    }

    pub fn resolve_space_id(&self, explicit: Option<&str>) -> AppResult<String> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(raw.to_string());
        }
        self.db
            .read_snapshot(|conn| Ok(Database::active_space_id_in_tx(conn)))
    }

    pub fn list_workflows(&self, space_id: Option<&str>) -> AppResult<Vec<WorkflowDefinition>> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::list_workflows_in_tx(conn, &space))
    }

    pub fn save_workflow(&self, wf: WorkflowDefinition) -> AppResult<WorkflowDefinition> {
        self.save_workflow_checked(wf, None)
    }

    /// Conditional version-checked workflow save (`04#automation-audit #5` / `P2-1`):
    /// - Rejects stale `expected_definition_version` (`workflow.version_conflict`) without silent overwrite.
    /// - Validates `recovery_policy` and compiles `ready` workflows before commit.
    pub fn save_workflow_checked(
        &self,
        mut wf: WorkflowDefinition,
        expected_definition_version: Option<i64>,
    ) -> AppResult<WorkflowDefinition> {
        if wf.id.trim().is_empty() {
            wf.id = uid("wf");
        }
        if wf.space_id.trim().is_empty() {
            wf.space_id = self.resolve_space_id(None)?;
        }
        if wf.name.trim().is_empty() {
            wf.name = "未命名工作流".to_string();
        }
        if let Some(ref rp) = wf.recovery_policy {
            let norm = normalize_workflow_recovery_policy(rp)?;
            wf.recovery_policy = Some(norm.to_string());
        }
        if wf.version <= 0 {
            wf.version = 1;
        }
        if wf.updated_at <= 0 {
            wf.updated_at = now_ms();
        }
        // Published/ready workflows must compile cleanly (incl. strict FixedRule AST checks) before save
        if wf.lifecycle.as_deref() == Some("ready") {
            let _ = compile_workflow(&wf, None, None)?;
        }
        self.db.write_tx(|tx| {
            if let Some(existing) = store::get_workflow_in_tx(tx, &wf.space_id, &wf.id)? {
                if let Some(exp_ver) = expected_definition_version {
                    if existing.version != exp_ver {
                        return Err(AppError::conflict(format!(
                            "workflow.version_conflict:expected={},current={}",
                            exp_ver, existing.version
                        )));
                    }
                    if wf.version <= existing.version {
                        wf.version = existing.version + 1;
                    }
                }
            }
            store::upsert_workflow_in_tx(tx, &wf)
        })?;
        self.notify_mcp_tools_changed();
        Ok(wf)
    }

    /// Generate, host-validate, and optionally persist a structured natural-language `WorkflowPatch`
    /// (`Slice 2C-3`: real backend NL canvas editing replacing frontend keyword templates).
    pub async fn apply_nl_patch(
        &self,
        input: ApplyWorkflowNlPatchInput,
    ) -> AppResult<ApplyWorkflowNlPatchResult> {
        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let wf = self
            .db
            .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space, &input.workflow_id))?
            .ok_or_else(|| {
                AppError::not_found(format!("Workflow `{}` not found", input.workflow_id))
            })?;

        if let Some(exp) = input.expected_definition_version {
            if wf.version != exp {
                return Err(AppError::conflict(format!(
                    "workflow.version_conflict:expected={},current={}",
                    exp, wf.version
                )));
            }
        }

        let (patch, used_llm) = self
            .patch_generator
            .generate_patch(&wf, &input.prompt)
            .await?;
        let (updated, selected_step_id, applied_op_count) =
            validate_and_apply_workflow_patch(&wf, &patch)?;

        let final_wf = if !input.preview_only && applied_op_count > 0 {
            self.save_workflow_checked(updated, Some(wf.version))?
        } else {
            updated
        };

        Ok(ApplyWorkflowNlPatchResult {
            workflow: final_wf,
            patch,
            applied_op_count,
            preview_only: input.preview_only,
            selected_step_id,
            used_llm,
        })
    }

    /// Pure dry-run execution plan preview (`A23`): reads the saved workflow definition, compiles
    /// & validates the DAG (v1/v2), and returns node prerequisites / input sources / routes with
    /// ZERO DB writes, ZERO execution runs, and ZERO tool or Harness invocations.
    pub fn preview_workflow_plan(
        &self,
        space_id: Option<&str>,
        workflow_id: &str,
        partial: Option<&PartialRunSelection>,
        initial_input: Option<&str>,
    ) -> AppResult<WorkflowPlanPreview> {
        let space = self.resolve_space_id(space_id)?;
        let wf = self
            .db
            .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space, workflow_id))?
            .ok_or_else(|| AppError::not_found(format!("Workflow `{workflow_id}` not found")))?;
        preview_workflow_plan(&wf, partial, initial_input)
    }

    /// D90 / D49 / D50 deterministic binding & reorder analysis (ZERO LLM calls, ZERO side effects).
    pub fn analyze_workflow_bindings(
        &self,
        space_id: Option<&str>,
        workflow_id: &str,
    ) -> AppResult<WorkflowBindingReport> {
        let space = self.resolve_space_id(space_id)?;
        let wf = self
            .db
            .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space, workflow_id))?
            .ok_or_else(|| AppError::not_found(format!("Workflow `{workflow_id}` not found")))?;
        Ok(binding::analyze_workflow_bindings(
            &wf,
            &[],
            &BTreeMap::new(),
            None,
        ))
    }

    /// D46 hybrid recovery inspector classifying every node's exact recovery disposition.
    pub fn inspect_hybrid_recovery(
        &self,
        space_id: Option<&str>,
        run_id: &str,
    ) -> AppResult<HybridRecoveryReport> {
        let space = self.resolve_space_id(space_id)?;
        control::inspect_hybrid_recovery(&self.db, &space, run_id)
    }

    /// D52 list persisted artifacts & active lease counts for a workflow run.
    pub fn list_run_artifacts(
        &self,
        space_id: Option<&str>,
        run_id: &str,
    ) -> AppResult<Vec<WorkflowArtifactRecord>> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::list_run_artifacts_in_tx(conn, &space, run_id))
    }

    /// D52 sweep expired unreferenced intermediate/shared_temp artifacts safely.
    pub fn sweep_expired_artifacts(
        &self,
        space_id: Option<&str>,
        now: Option<f64>,
        managed_root: Option<&std::path::Path>,
    ) -> AppResult<ArtifactSweepSummary> {
        let space = self.resolve_space_id(space_id)?;
        control::sweep_expired_artifacts(
            &self.db,
            &space,
            now.unwrap_or_else(now_epoch),
            managed_root,
        )
    }

    /// D31/D90 read root-run cross-node repair budget status.
    pub fn get_recovery_budget_status(
        &self,
        space_id: Option<&str>,
        root_run_id: &str,
    ) -> AppResult<RecoveryBudgetStatus> {
        let space = self.resolve_space_id(space_id)?;
        control::get_recovery_budget_status(&self.db, &space, root_run_id)
    }

    /// D31/D90 idempotent user grant of finite extra repair rounds on `root_run_id`.
    pub fn grant_extra_recovery_rounds(
        &self,
        space_id: Option<&str>,
        root_run_id: &str,
        request_id: &str,
        extra_rounds: u32,
    ) -> AppResult<RecoveryBudgetStatus> {
        let space = self.resolve_space_id(space_id)?;
        control::grant_extra_recovery_rounds(
            &self.db,
            &space,
            root_run_id,
            request_id,
            extra_rounds,
            "user",
        )
    }

    /// D32 record user-confirmed run-scoped temporary plugin replacement for `(run_id, node_id)`.
    pub fn approve_temp_plugin_override(&self, record: TempPluginOverrideRecord) -> AppResult<()> {
        control::approve_temp_plugin_override(&self.db, &record)
    }

    pub fn publish_workflow(
        &self,
        space_id: Option<&str>,
        workflow_id: &str,
    ) -> AppResult<WorkflowDefinition> {
        let space = self.resolve_space_id(space_id)?;
        let now = now_ms();
        let published = self.db.write_tx(|tx| {
            let mut wf = store::get_workflow_in_tx(tx, &space, workflow_id)?
                .ok_or_else(|| AppError::not_found(format!("Workflow `{workflow_id}` not found")))?;
            // Validate compilability before publishing!
            let _ = compile_workflow(&wf, None, None)?;
            wf.lifecycle = Some("ready".to_string());
            if wf.tag == "草稿" || wf.tag.eq_ignore_ascii_case("draft") || wf.tag.is_empty() {
                wf.tag = "手动 / 对话".to_string();
            }
            wf.version += 1;
            wf.updated_at = now;
            store::upsert_workflow_in_tx(tx, &wf)?;
            Ok(wf)
        })?;
        self.notify_mcp_tools_changed();
        Ok(published)
    }

    pub fn delete_workflow(&self, space_id: Option<&str>, workflow_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        let deleted = self
            .db
            .write_tx(|tx| store::delete_workflow_in_tx(tx, &space, workflow_id))?;
        if deleted {
            self.notify_mcp_tools_changed();
        }
        Ok(deleted)
    }

    /// Compile and submit a workflow run onto the shared `ExecutionEngine` (`D41`),
    /// enforcing recursion hop limits (`MAX_EVENT_HOPS`) and recording a 1:1 run projection.
    pub fn start_workflow_run(
        &self,
        input: StartWorkflowRunInput,
        hop_depth: u32,
    ) -> AppResult<WorkflowRun> {
        if hop_depth > MAX_EVENT_HOPS {
            return Err(AppError::with_detail(
                "workflow.max_hops_exceeded",
                format!(
                    "Workflow invocation depth {} exceeded safety cap ({})",
                    hop_depth, MAX_EVENT_HOPS
                ),
            ));
        }

        let space = self.resolve_space_id(input.space_id.as_deref())?;
        let wf = self
            .db
            .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space, &input.workflow_id))?
            .ok_or_else(|| {
                AppError::not_found(format!("Workflow `{}` not found", input.workflow_id))
            })?;

        // A147 idempotency: duplicate submission with the same `(space, workflow, request_id)`
        // returns the exact existing run without launching a second run!
        let clean_request_id = input
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(ref req_id) = clean_request_id {
            if let Some(existing_run_id) = self.db.read_snapshot(|conn| {
                exec_store::find_run_by_request_in_tx(conn, &space, "workflow", &wf.id, req_id)
            })? {
                if let Some(existing_run) = self.get_workflow_run(Some(&space), &existing_run_id)? {
                    return Ok(existing_run);
                }
            }
        }

        // A41 restricted sub-workflow enforcement (direct/copied/unconfirmed calls rejected!)
        validate_workflow_invocation_restriction(
            &self.db,
            &space,
            &wf,
            input.parent_context.as_ref(),
        )?;

        // A43 composite plugin `workflow_only` enforcement for plugin-contributed sub-workflows!
        if let Some(ref plugins) = self.plugins {
            let caller_agent = if input.parent_context.is_some() {
                "workflow_engine"
            } else {
                "chat"
            };
            plugins.check_plugin_workflow_access(
                &space,
                caller_agent,
                &wf.id,
                input.parent_context.is_some(),
            )?;
        }

        // D84 / A274: Verify every referenced sub-workflow and project belongs strictly to `space`!
        self.validate_space_references(&space, &wf.steps)?;

        let mut compiled =
            compile_workflow(&wf, input.partial.as_ref(), input.initial_input.as_deref())?;
        // D53 / A156: If reusing a delivered artifact, pin its exact ID in initial values
        if let Some(ref reuse_id) = input.reuse_artifact_id {
            let clean = reuse_id.trim();
            if !clean.is_empty() {
                compiled.inputs.values.insert(
                    "reused_artifact".to_string(),
                    MaterialVersion {
                        resource_kind: "workflow_artifact".to_string(),
                        resource_id: clean.to_string(),
                        version: "delivered".to_string(),
                        unit_id: None,
                        origin: None,
                        verification_ids: vec![format!("artifact:{clean}")],
                    },
                );
            }
        }
        let run_id = uid("wfrun");
        let now = now_ms();
        let is_partial = input.partial.as_ref().and_then(|p| p.start_step_id.as_ref()).is_some();

        let trigger_label = input
            .trigger_label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if is_partial {
                    "局部范围试跑".to_string()
                } else {
                    "手动运行".to_string()
                }
            });

        // D83 / A268 & D36 / A91-A93: Resolve & freeze effective recovery mode + harness at run start!
        let settings = SettingsRepo::new(self.db.clone())
            .get(&default_workspace_dir())
            .ok();
        let (recovery_source, recovery_mode) = match wf
            .recovery_policy
            .as_deref()
            .map(str::trim)
            .unwrap_or("inherit")
            .to_ascii_lowercase()
            .as_str()
        {
            "smart_auto" => (ConfigSource::Workflow, RecoveryMode::SmartAuto),
            "manual" => (ConfigSource::Workflow, RecoveryMode::Manual),
            _ => {
                let global_mode = settings
                    .as_ref()
                    .map(|s| parse_recovery_mode(&s.interruption_recovery_mode))
                    .unwrap_or(RecoveryMode::Manual);
                (ConfigSource::Global, global_mode)
            }
        };

        let (harness_source, resolved_harness, resolved_model, resolved_effort) =
            resolve_effective_workflow_harness(&wf, settings.as_ref());
        let harness_label = if resolved_harness.is_empty() {
            "One Core（跟随全局底座）".to_string()
        } else if harness_source == ConfigSource::Global {
            format!("{}（跟随全局）", resolved_harness)
        } else {
            resolved_harness.clone()
        };

        let decision = PlanDecision {
            v: V1,
            actor_id: "user".to_string(),
            source_ref: format!("workflow:{}:v{}", wf.id, wf.version),
            reason: format!("Start workflow `{}`", wf.name),
            changed_nodes: Vec::new(),
            invalidated_nodes: Vec::new(),
            retained_attempts: BTreeMap::new(),
            approval_ref: None,
        };

        let config = RunConfig {
            v: V1,
            recovery: Recovery {
                source: recovery_source,
                mode: recovery_mode,
            },
            workflow: Some(WorkflowSettings {
                definition_version: wf.version,
                source: harness_source,
                harness: resolved_harness,
                model: resolved_model,
                reasoning_effort: resolved_effort,
            }),
            max_total_reopens: Some(6),
            max_repairs_per_run: Some(3),
        };

        // 1. Submit compiled DAG to the shared business-agnostic `ExecutionEngine`
        self.engine.execute_command(EngineCommand {
            request_id: clean_request_id.unwrap_or_else(|| uid("req")),
            space_id: space.clone(),
            actor_id: "user".to_string(),
            run_id: run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: wf.id.clone(),
                plan: compiled.plan,
                decision,
                scope: compiled.scope,
                inputs: compiled.inputs,
                config,
            },
        })?;

        // 2. Record 1:1 thin business metadata row referencing `execution_runs(run_id)` + optional parent link
        let parent_run_id = input
            .parent_context
            .as_ref()
            .map(|p| p.parent_run_id.clone());
        let now_secs = now_epoch();
        let meta = self.db.write_tx(|tx| {
            if let Some(ref prid) = parent_run_id {
                exec_store::set_parent_run_in_tx(tx, &space, &run_id, prid, now_secs)?;
            }
            let run_number = store::next_run_number_in_tx(tx, &space)?;
            let row = WorkflowRunMetaRow {
                run_id: run_id.clone(),
                space_id: space.clone(),
                workflow_id: wf.id.clone(),
                workflow_name: wf.name.clone(),
                run_number,
                trigger_label: trigger_label.clone(),
                harness_label: harness_label.clone(),
                is_partial_test: is_partial,
                partial_range_label: compiled.partial_range_label.clone(),
                draft_override: None,
                started_at: now,
                updated_at: now,
            };
            store::insert_workflow_run_in_tx(tx, &row)?;
            Ok(row)
        })?;

        // 3. Kick ExecutionEngine asynchronously if inside a Tokio runtime
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let eng = self.engine.clone();
            let sp = space.clone();
            let rid = run_id.clone();
            handle.spawn(async move {
                let _ = eng.run_until_idle(&sp, &rid).await;
            });
        }

        self.project_run(&meta, Some(&wf))
    }

    pub fn list_workflow_runs(&self, space_id: Option<&str>) -> AppResult<Vec<WorkflowRun>> {
        let space = self.resolve_space_id(space_id)?;
        let rows = self
            .db
            .read_snapshot(|conn| store::list_workflow_runs_in_tx(conn, &space))?;
        let wfs = self
            .db
            .read_snapshot(|conn| store::list_workflows_in_tx(conn, &space))?;
        let wf_map: BTreeMap<String, WorkflowDefinition> =
            wfs.into_iter().map(|w| (w.id.clone(), w)).collect();

        let mut out = Vec::with_capacity(rows.len());
        for meta in rows {
            if let Ok(run) = self.project_run(&meta, wf_map.get(&meta.workflow_id)) {
                out.push(run);
            }
        }
        Ok(out)
    }

    pub fn get_workflow_run(
        &self,
        space_id: Option<&str>,
        run_id: &str,
    ) -> AppResult<Option<WorkflowRun>> {
        let space = self.resolve_space_id(space_id)?;
        let Some(meta) = self
            .db
            .read_snapshot(|conn| store::get_workflow_run_in_tx(conn, &space, run_id))?
        else {
            return Ok(None);
        };
        let wf = self
            .db
            .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space, &meta.workflow_id))?;
        Ok(Some(self.project_run(&meta, wf.as_ref())?))
    }

    /// Answer an open `WaitScope::Approval` human confirmation gate with strict D34 guardrails
    /// (`waitId + materialSetId + expectedRevision`, rejecting unknown/duplicate/unauthorized actions,
    /// authorizing ONLY user-checked actions, and supporting targeted rework via `ReopenNodes`).
    pub fn submit_run_confirmation(
        &self,
        space_id: Option<&str>,
        run_id: &str,
        payload: SubmitWorkflowConfirmInput,
    ) -> AppResult<WorkflowRun> {
        let space = self.resolve_space_id(space_id)?;
        let snap = self
            .engine
            .snapshot(&space, run_id)?
            .ok_or_else(|| AppError::not_found(format!("Workflow run `{run_id}` not found")))?;

        let meta_opt = self
            .db
            .read_snapshot(|conn| store::get_workflow_run_in_tx(conn, &space, run_id))?;
        let is_partial_test = meta_opt.as_ref().is_some_and(|m| m.is_partial_test);
        let wf_opt = match meta_opt.as_ref() {
            Some(meta) => self
                .db
                .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space, &meta.workflow_id))?,
            None => None,
        };

        let target_wait_node_id = if let Some(ref req_wid) = payload.wait_id {
            snap.open_waits
                .iter()
                .find(|w| w.wait_id == *req_wid)
                .and_then(|w| w.node_id.as_deref())
        } else {
            snap.open_waits
                .iter()
                .find(|w| matches!(w.scope, WaitScope::Approval { .. }))
                .and_then(|w| w.node_id.as_deref())
        };
        let declared_step = wf_opt
            .as_ref()
            .and_then(|wf| target_wait_node_id.and_then(|nid| find_step_recursive(&wf.steps, nid)));

        let validated = control::validate_multi_action_confirmation(
            &snap,
            &payload,
            declared_step,
            is_partial_test,
        )?;

        let req_id = uid("req");
        if validated.is_rework {
            // D34 targeted rework: reopen ONLY the specified draft node(s) (+ downstream gate)
            // without disturbing completed sibling branches!
            self.engine.execute_command(EngineCommand {
                request_id: req_id,
                space_id: space.clone(),
                actor_id: "user".to_string(),
                run_id: run_id.to_string(),
                expected_revision: Some(snap.run.revision),
                action: EngineAction::ReopenNodes {
                    decision_id: format!("rework:{}", validated.wait_id),
                    nodes: validated.rework_target_node_ids,
                },
            })?;
        } else {
            let mut materials = BTreeMap::new();
            materials.insert(
                "result".to_string(),
                MaterialVersion {
                    resource_kind: "human_confirmation".to_string(),
                    resource_id: format!("confirm:{run_id}"),
                    version: format!("rev_{}", snap.run.revision + 1),
                    unit_id: validated.wait_node_id.clone(),
                    origin: None,
                    verification_ids: validated.approved_action_ids.clone(),
                },
            );
            materials.insert(
                "approved_actions".to_string(),
                MaterialVersion {
                    resource_kind: "approved_action_list".to_string(),
                    resource_id: validated.approved_action_ids.join(","),
                    version: format!("rev_{}", snap.run.revision + 1),
                    unit_id: validated.wait_node_id.clone(),
                    origin: None,
                    verification_ids: validated.approved_action_ids.clone(),
                },
            );
            if !validated.skipped_action_ids.is_empty() {
                materials.insert(
                    "skipped_actions".to_string(),
                    MaterialVersion {
                        resource_kind: "skipped_action_list".to_string(),
                        resource_id: validated.skipped_action_ids.join(","),
                        version: format!("rev_{}", snap.run.revision + 1),
                        unit_id: validated.wait_node_id.clone(),
                        origin: None,
                        verification_ids: validated.skipped_action_ids.clone(),
                    },
                );
            }

            let answer_action = if validated.is_reject {
                "reject".to_string()
            } else {
                "approve".to_string()
            };
            self.engine.execute_command(EngineCommand {
                request_id: req_id.clone(),
                space_id: space.clone(),
                actor_id: "user".to_string(),
                run_id: run_id.to_string(),
                expected_revision: Some(snap.run.revision),
                action: EngineAction::AnswerWait {
                    wait_id: validated.wait_id,
                    answer: Answer {
                        v: V1,
                        actor_id: "user".to_string(),
                        request_id: req_id,
                        action: answer_action,
                        revision: snap.run.revision,
                        materials,
                        feedback: Some(payload.draft_body.clone()),
                        decision_id: None,
                        material_set_id: validated.material_set_id,
                    },
                },
            })?;
        }

        let now = now_ms();
        self.db.write_tx(|tx| {
            store::update_workflow_run_override_in_tx(tx, &space, run_id, &payload, now)
        })?;

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let eng = self.engine.clone();
            let db = self.db.clone();
            let sp = space.clone();
            let rid = run_id.to_string();
            handle.spawn(async move {
                let _ = eng.run_until_idle(&sp, &rid).await;
                let _ = wake_parent_for_child_source(&db, &eng, &sp, &rid);
            });
        }

        self.get_workflow_run(Some(&space), run_id)?
            .ok_or_else(|| AppError::internal("Workflow run disappeared after confirmation"))
    }

    /// One-click resume of an interrupted workflow run (`continue_run` on `WaitScope::Interrupted`),
    /// preserving all completed upstream step checkpoints!
    pub fn resume_interrupted_run(
        &self,
        space_id: Option<&str>,
        run_id: &str,
    ) -> AppResult<WorkflowRun> {
        let space = self.resolve_space_id(space_id)?;
        let snap = self
            .engine
            .snapshot(&space, run_id)?
            .ok_or_else(|| AppError::not_found(format!("Workflow run `{run_id}` not found")))?;

        let wait = snap
            .open_waits
            .iter()
            .find(|w| matches!(w.scope, WaitScope::Interrupted { .. }))
            .ok_or_else(|| {
                AppError::with_detail(
                    "workflow.not_interrupted",
                    "No open interruption wait on this workflow run",
                )
            })?;

        let req_id = uid("req");
        self.engine.execute_command(EngineCommand {
            request_id: req_id.clone(),
            space_id: space.clone(),
            actor_id: "user".to_string(),
            run_id: run_id.to_string(),
            expected_revision: Some(snap.run.revision),
            action: EngineAction::AnswerWait {
                wait_id: wait.wait_id.clone(),
                answer: Answer {
                    v: V1,
                    actor_id: "user".to_string(),
                    request_id: req_id,
                    action: "continue_run".to_string(),
                    revision: snap.run.revision,
                    materials: BTreeMap::new(),
                    feedback: None,
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })?;

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let eng = self.engine.clone();
            let sp = space.clone();
            let rid = run_id.to_string();
            handle.spawn(async move {
                let _ = eng.run_until_idle(&sp, &rid).await;
            });
        }

        self.get_workflow_run(Some(&space), run_id)?
            .ok_or_else(|| AppError::internal("Workflow run disappeared after resume"))
    }

    pub fn cancel_workflow_run(
        &self,
        space_id: Option<&str>,
        run_id: &str,
    ) -> AppResult<WorkflowRun> {
        let space = self.resolve_space_id(space_id)?;
        let snap = self
            .engine
            .snapshot(&space, run_id)?
            .ok_or_else(|| AppError::not_found(format!("Workflow run `{run_id}` not found")))?;

        if !exec_store::is_terminal_run_status(snap.run.status) {
            self.engine.execute_command(EngineCommand {
                request_id: uid("req"),
                space_id: space.clone(),
                actor_id: "user".to_string(),
                run_id: run_id.to_string(),
                expected_revision: Some(snap.run.revision),
                action: EngineAction::Cancel {
                    cause_ref: "user_cancel".to_string(),
                },
            })?;
            let _ = wake_parent_for_child_source(&self.db, &self.engine, &space, run_id);
        }

        self.get_workflow_run(Some(&space), run_id)?
            .ok_or_else(|| AppError::internal("Workflow run disappeared after cancel"))
    }

    /// Discard an interrupted run by submitting `Cancel` to `ExecutionEngine` and preserving
    /// the cancelled run record + artifact history (`04#automation-audit #4`: never wipe evidence).
    pub fn discard_workflow_run(&self, space_id: Option<&str>, run_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        let _ = self.cancel_workflow_run(Some(&space), run_id)?;
        Ok(true)
    }

    fn validate_space_references(&self, space_id: &str, steps: &[WorkflowStep]) -> AppResult<()> {
        for step in steps {
            if step.kind == "workflow" {
                if let Some(target_id) = step
                    .target_workflow_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let owner_space: Option<String> = self.db.read_snapshot(|conn| {
                        use rusqlite::OptionalExtension;
                        conn.query_row(
                            "SELECT space_id FROM one_workflows WHERE workflow_id = ?1",
                            rusqlite::params![target_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(AppError::from)
                    })?;
                    match owner_space {
                        Some(ref owner) if owner != space_id => {
                            return Err(AppError::forbidden(format!(
                                "workflow.cross_space_reference_forbidden:subworkflow={target_id}"
                            )));
                        }
                        None => {
                            return Err(AppError::not_found(format!(
                                "workflow.subworkflow_not_found:{target_id}"
                            )));
                        }
                        _ => {}
                    }
                }
            }
            if step.kind == "task" {
                if let Some(proj_id) = step
                    .delegate_project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let owner_space: Option<String> = self.db.read_snapshot(|conn| {
                        use rusqlite::OptionalExtension;
                        conn.query_row(
                            "SELECT space_id FROM workspaces WHERE id = ?1",
                            rusqlite::params![proj_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(AppError::from)
                    })?;
                    if let Some(ref owner) = owner_space {
                        if !owner.is_empty() && owner != space_id {
                            return Err(AppError::forbidden(format!(
                                "workflow.cross_space_reference_forbidden:project={proj_id}"
                            )));
                        }
                    }
                }
            }
            if let Some(ref routes) = step.routes {
                for r in routes {
                    self.validate_space_references(space_id, &r.steps)?;
                }
            }
            if let Some(ref branches) = step.parallel_branches {
                for b in branches {
                    self.validate_space_references(space_id, &b.steps)?;
                }
            }
        }
        Ok(())
    }

    fn project_run(
        &self,
        meta: &WorkflowRunMetaRow,
        wf: Option<&WorkflowDefinition>,
    ) -> AppResult<WorkflowRun> {
        let snap = self
            .engine
            .snapshot(&meta.space_id, &meta.run_id)?
            .ok_or_else(|| {
                AppError::not_found(format!("Execution run `{}` missing", meta.run_id))
            })?;

        Ok(project_snapshot_to_workflow_run(meta, &snap, wf))
    }
}

pub fn project_snapshot_to_workflow_run(
    meta: &WorkflowRunMetaRow,
    snap: &RunSnapshot,
    wf: Option<&WorkflowDefinition>,
) -> WorkflowRun {
    let interrupted_wait = snap
        .open_waits
        .iter()
        .find(|w| matches!(w.scope, WaitScope::Interrupted { .. }));
    let approval_waits: Vec<_> = snap
        .open_waits
        .iter()
        .filter(|w| matches!(w.scope, WaitScope::Approval { .. }))
        .collect();

    // 04#automation-fields & Audit #2 & A129: full 7-state engine projection + wait-derived display status.
    // While sibling branches are still actively running (or the run is paused), preserve `running` / `paused`
    // and only project `awaiting_confirm` once the engine run itself settles into `Waiting`!
    let status = if interrupted_wait.is_some() {
        "interrupted"
    } else if !approval_waits.is_empty() && snap.run.status == ExecutionStatus::Waiting {
        "awaiting_confirm"
    } else {
        match snap.run.status {
            ExecutionStatus::Queued => "queued",
            ExecutionStatus::Running => "running",
            ExecutionStatus::Waiting => "waiting",
            ExecutionStatus::Paused => "paused",
            ExecutionStatus::Completed => "completed",
            ExecutionStatus::Failed => "failed",
            ExecutionStatus::Cancelled => "cancelled",
        }
    };

    let interrupted_node_ids: Vec<String> = interrupted_wait
        .map(|w| match &w.scope {
            WaitScope::Interrupted { sources, .. } => {
                sources.iter().map(|s| s.node_id.clone()).collect()
            }
            _ => Vec::new(),
        })
        .unwrap_or_default();

    let mut latest_summary_by_node: BTreeMap<String, String> = BTreeMap::new();
    let mut latest_error_by_node: BTreeMap<String, String> = BTreeMap::new();
    let mut selected_route_by_node: BTreeMap<String, crate::execution::wire::RouteSelection> =
        BTreeMap::new();
    for att in &snap.attempts {
        if let Some(ref res) = att.result {
            if !res.summary.trim().is_empty() {
                latest_summary_by_node.insert(att.node_id.clone(), res.summary.clone());
            }
            if let Some(ref sel) = res.route_selection {
                let is_effective = snap
                    .nodes
                    .get(&att.node_id)
                    .and_then(|n| n.effective_attempt_id.as_deref())
                    == Some(att.attempt_id.as_str());
                if is_effective || !selected_route_by_node.contains_key(&att.node_id) {
                    selected_route_by_node.insert(att.node_id.clone(), sel.clone());
                }
            }
        }
        if let Some(ref err) = att.error {
            let msg = err
                .detail
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(err.code.as_str());
            latest_error_by_node.insert(att.node_id.clone(), msg.to_string());
        }
    }

    let approval_wait_node_ids: std::collections::BTreeSet<&str> = approval_waits
        .iter()
        .filter_map(|w| w.node_id.as_deref())
        .collect();

    let mut steps = Vec::with_capacity(snap.plan.nodes.len());
    let mut interrupted_at_step_title = None;
    let mut branch_notes: Vec<String> = Vec::new();

    for plan_node in &snap.plan.nodes {
        let nr = snap.nodes.get(&plan_node.node_id);
        let raw_status = nr.map(|n| n.status.as_str()).unwrap_or("unready");
        let node_kind = NodeKind::from_spec(&plan_node.spec).as_str().to_string();
        let is_cond = matches!(&plan_node.spec, NodeSpec::Condition(_))
            || matches!(
                &plan_node.spec,
                NodeSpec::Tool(t) if t.capability_id == "builtin:condition_eval"
            );

        let selected_route_label = selected_route_by_node
            .get(&plan_node.node_id)
            .map(|sel| sel.label.clone());
        let failure_reason = match nr.and_then(|n| n.reason.as_ref()) {
            Some(NodeReason::DependencyFailed { root_node_id, .. }) => {
                Some(format!("上游步骤 `{root_node_id}` 失败导致阻塞"))
            }
            Some(NodeReason::Blocked { code, .. }) => Some(format!("步骤受阻：{code}")),
            _ => latest_error_by_node.get(&plan_node.node_id).cloned(),
        };

        let (step_status, step_meta) = if interrupted_node_ids.contains(&plan_node.node_id)
            || raw_status == "failed"
        {
            if interrupted_at_step_title.is_none() {
                interrupted_at_step_title = Some(plan_node.title.clone());
            }
            (
                if raw_status == "failed" && !interrupted_node_ids.contains(&plan_node.node_id) {
                    "failed".to_string()
                } else {
                    "interrupted".to_string()
                },
                if raw_status == "failed" && !interrupted_node_ids.contains(&plan_node.node_id) {
                    Some("失败".to_string())
                } else {
                    Some("已中断".to_string())
                },
            )
        } else if approval_wait_node_ids.contains(plan_node.node_id.as_str()) {
            ("awaiting_confirm".to_string(), Some("等待中".to_string()))
        } else if raw_status == "completed" {
            if is_cond {
                if let Some(sel) = selected_route_by_node.get(&plan_node.node_id) {
                    branch_notes.push(format!("已命中分支：{}", sel.label));
                    (
                        "branch_matched".to_string(),
                        Some(format!("命中：{}", sel.label)),
                    )
                } else if let NodeSpec::Tool(t) = &plan_node.spec {
                    branch_notes.push(format!("已命中分支：{}", t.operation));
                    ("branch_matched".to_string(), Some("已命中".to_string()))
                } else {
                    ("branch_matched".to_string(), Some("已命中".to_string()))
                }
            } else {
                ("done".to_string(), Some("已完成".to_string()))
            }
        } else if raw_status == "skipped" {
            ("skipped".to_string(), Some("已跳过".to_string()))
        } else if raw_status == "running" {
            ("running".to_string(), Some("执行中".to_string()))
        } else {
            ("pending".to_string(), None)
        };

        steps.push(WorkflowRunStepProgress {
            step_id: plan_node.node_id.clone(),
            title: plan_node.title.clone(),
            status: step_status,
            meta: step_meta,
            node_kind: Some(node_kind),
            generation: nr.map(|n| n.generation),
            selected_route_label,
            failure_reason,
        });
    }
    let skipped_branch_note = if branch_notes.is_empty() {
        None
    } else {
        Some(branch_notes.join(" · "))
    };

    let build_confirm_payload_for_node = |wait_id: &str, node_id: &str| -> WorkflowRunConfirmPayload {
        let node_title = snap
            .plan
            .nodes
            .iter()
            .find(|n| n.node_id == node_id)
            .map(|n| n.title.as_str())
            .unwrap_or("人工确认");

        let upstream_digest: Vec<String> = snap
            .plan
            .nodes
            .iter()
            .filter_map(|n| {
                latest_summary_by_node
                    .get(&n.node_id)
                    .map(|s| format!("• {}：{}", n.title, s))
            })
            .collect();

        let default_body = if upstream_digest.is_empty() {
            "已完成上游步骤处理，请核对草稿并决定是否放行后续步骤。".to_string()
        } else {
            format!(
                "一、上游执行产出摘要\n{}\n\n二、待你确认事项\n请直接修改正文并勾选本次允许放行的后续动作。",
                upstream_digest.join("\n")
            )
        };

        let def_actions = wf
            .and_then(|w| find_step_recursive(&w.steps, node_id))
            .and_then(|s| s.confirm_actions.as_ref())
            .map(|acts| {
                acts.iter()
                    .map(|a| WorkflowRunConfirmAction {
                        id: a.id.clone(),
                        label: a.label.clone(),
                        hint: a.hint.clone(),
                        checked: if meta.is_partial_test {
                            false
                        } else {
                            a.default_checked
                        },
                        external: a.external,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                vec![WorkflowRunConfirmAction {
                    id: "act_continue".to_string(),
                    label: "确认无误并放行后续步骤".to_string(),
                    hint: "One 本机持久化放行凭证".to_string(),
                    checked: true,
                    external: Some(false),
                }]
            });

        let matching_override = meta
            .draft_override
            .as_ref()
            .filter(|ov| ov.wait_id.as_deref() == Some(wait_id));
        let (draft_title, draft_body, actions) = if let Some(ov) = matching_override {
            (ov.draft_title.clone(), ov.draft_body.clone(), ov.actions.clone())
        } else if approval_waits.len() == 1 {
            (
                format!("{} · 运行 #{} 草稿", meta.workflow_name, meta.run_number),
                default_body,
                def_actions,
            )
        } else {
            (
                format!("{} · {} 草稿", meta.workflow_name, node_title),
                default_body,
                def_actions,
            )
        };

        WorkflowRunConfirmPayload {
            eyebrow: format!("{} · 待你确认", node_title),
            source_note: "由 One 共用执行引擎持久化检查点 · 确认后继续推进下游步骤".to_string(),
            draft_title,
            draft_body,
            actions,
        }
    };

    // Build full `waits[]` array supporting concurrent multi-card approvals from parallel branches (`A85`/`A86`)!
    let waits: Vec<WorkflowRunWaitView> = snap
        .open_waits
        .iter()
        .map(|w| {
            let (purpose, material_set_id, actions, payload) = match &w.scope {
                WaitScope::Approval {
                    purpose,
                    actions,
                    material_set_id,
                    ..
                } => {
                    let nid = w.node_id.as_deref().unwrap_or("");
                    let cp = build_confirm_payload_for_node(&w.wait_id, nid);
                    (
                        Some(format!("{purpose:?}").to_lowercase()),
                        material_set_id.clone(),
                        actions.clone(),
                        Some(cp),
                    )
                }
                WaitScope::Interrupted { actions, .. } => {
                    (Some("interrupted".to_string()), None, actions.clone(), None)
                }
                WaitScope::OutcomeUnknown { .. } => {
                    (Some("outcome_unknown".to_string()), None, Vec::new(), None)
                }
                _ => (None, None, Vec::new(), None),
            };
            WorkflowRunWaitView {
                wait_id: w.wait_id.clone(),
                node_id: w.node_id.clone(),
                generation: w.generation,
                reason: w.reason.clone(),
                purpose,
                material_set_id,
                actions,
                confirm_payload: payload,
            }
        })
        .collect();

    let confirm_payload = if !approval_waits.is_empty() {
        waits.iter().find_map(|w| w.confirm_payload.clone())
    } else {
        meta.draft_override.as_ref().map(|ov| WorkflowRunConfirmPayload {
            eyebrow: "已确认".to_string(),
            source_note: "已确认并放行".to_string(),
            draft_title: ov.draft_title.clone(),
            draft_body: ov.draft_body.clone(),
            actions: ov.actions.clone(),
        })
    };

    let interrupted_summary = if status == "interrupted" {
        Some("已完成步骤的检查点已安全保存在 One 本机，点击一键恢复将从断点续跑。".to_string())
    } else {
        None
    };

    let definition_version = snap
        .run
        .config
        .workflow
        .as_ref()
        .map(|w| w.definition_version)
        .unwrap_or(1);

    WorkflowRun {
        id: meta.run_id.clone(),
        run_number: meta.run_number,
        space_id: meta.space_id.clone(),
        workflow_id: meta.workflow_id.clone(),
        workflow_name: meta.workflow_name.clone(),
        status: status.to_string(),
        definition_version,
        plan_version: snap.run.plan_version,
        revision: snap.run.revision,
        snapshot_revision: snap.space_revision,
        pause_sources: snap
            .run
            .pause_sources
            .iter()
            .map(|p| format!("{:?}:{}", p.target, p.pause_id))
            .collect(),
        waits,
        trigger_label: meta.trigger_label.clone(),
        harness_label: meta.harness_label.clone(),
        is_partial_test: if meta.is_partial_test {
            Some(true)
        } else {
            None
        },
        partial_range_label: meta.partial_range_label.clone(),
        started_at: meta.started_at,
        updated_at: (snap.run.updated_at * 1000.0) as i64,
        interrupted_at_step_title,
        interrupted_summary,
        skipped_branch_note,
        steps,
        confirm_payload,
    }
}

fn resolve_effective_workflow_harness(
    wf: &WorkflowDefinition,
    settings: Option<&crate::domain::settings::AppSettings>,
) -> (ConfigSource, String, String, Option<String>) {
    if let Some(ref hc) = wf.harness_config {
        if hc.mode.eq_ignore_ascii_case("fixed") {
            let h = hc
                .harness
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let m = hc
                .model
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let e = hc
                .reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if !h.is_empty() {
                return (ConfigSource::Workflow, h, m, e);
            }
        }
    }
    let legacy = wf.harness_policy.trim();
    if !legacy.is_empty()
        && !legacy.eq_ignore_ascii_case("follow_global")
        && !legacy.eq_ignore_ascii_case("inherit")
    {
        return (ConfigSource::Workflow, legacy.to_string(), String::new(), None);
    }

    if let Some(s) = settings {
        let h = if !s.workflow_execution_defaults.harness.trim().is_empty() {
            s.workflow_execution_defaults.harness.trim().to_string()
        } else {
            s.default_admin_provider.trim().to_string()
        };
        let m = if !s.workflow_execution_defaults.model.trim().is_empty() {
            s.workflow_execution_defaults.model.trim().to_string()
        } else {
            s.default_admin_model.trim().to_string()
        };
        let e = if !s.workflow_execution_defaults.reasoning_effort.trim().is_empty() {
            Some(s.workflow_execution_defaults.reasoning_effort.trim().to_string())
        } else if !s.default_admin_effort.trim().is_empty() {
            Some(s.default_admin_effort.trim().to_string())
        } else {
            None
        };
        return (ConfigSource::Global, h, m, e);
    }

    (ConfigSource::Global, String::new(), String::new(), None)
}

fn find_step_recursive<'a>(steps: &'a [WorkflowStep], target_id: &str) -> Option<&'a WorkflowStep> {
    for step in steps {
        if step.id == target_id {
            return Some(step);
        }
        if let Some(ref routes) = step.routes {
            for r in routes {
                if let Some(found) = find_step_recursive(&r.steps, target_id) {
                    return Some(found);
                }
            }
        }
        if let Some(ref branches) = step.parallel_branches {
            for b in branches {
                if let Some(found) = find_step_recursive(&b.steps, target_id) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn now_ms() -> i64 {
    (now_epoch() * 1000.0) as i64
}
