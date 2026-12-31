//! Backend Natural-Language Structured `WorkflowPatch` Generator & Host Validator (`Slice 2C-3`).
//!
//! Replaces fragile frontend keyword-regex canvas mutation with:
//! 1. Strict typed `WorkflowPatch` + `WorkflowPatchOp` contract pinned to `base_version`.
//! 2. Controlled read-only LLM patch generation (`platform_mcp: None`) using an autoregressive
//!    fact-first JSON schema (`observed_intent_facts` -> `summary` -> `ops`), with pluggable
//!    `WorkflowPatchGenerator` trait for deterministic unit testing and offline fallback.
//! 3. Strict host validator & applier (`validate_and_apply_workflow_patch`) that:
//!    - Rejects stale `base_version != wf.version` (`workflow.patch_version_conflict`),
//!    - Validates all target step/route/lane IDs exist,
//!    - Rejects deleting the sole remaining step,
//!    - Validates `fixed_rule` syntax via `parse_fixed_rule_expression`,
//!    - Keeps `isDefault` routes unique (`<= 1`) and sorted at the end while preserving stable IDs,
//!    - Increments `wf.version` by EXACTLY 1 when actual changes occur (0 on no-op).

use std::collections::BTreeSet;
use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::agent::Agent;
use crate::domain::room::{HuddleContextScope, Room};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::process_runner::run_provider_turn_controlled;
use crate::infra::providers::registry::{adapter_capabilities, resolve_default_admin_provider};
use crate::infra::providers::LocalProviderContext;
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::paths::default_workspace_dir;
use crate::workflows::condition_executor::parse_fixed_rule_expression;
use crate::workflows::model::{
    WorkflowBranchRoute, WorkflowConfirmAction, WorkflowDefinition, WorkflowParallelBranch,
    WorkflowStep,
};

/// Single structured canvas mutation operation emitted by AI or local patch planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkflowPatchOp {
    /// Insert a new step on trunk (or inside a named condition route / parallel lane).
    AddStep {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_step_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        condition_step_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parallel_step_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch_id: Option<String>,
        step: WorkflowStep,
    },
    /// Update fields of an existing step (identified by stable `step_id`).
    UpdateStep {
        step_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtitle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_role: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        condition_mode: Option<String>,
    },
    /// Remove an existing step by stable `step_id` (cannot remove the sole remaining step).
    RemoveStep { step_id: String },
    /// Move a top-level trunk step `step_id` to `target_index`.
    ReorderTrunk {
        step_id: String,
        target_index: usize,
    },
    /// Append a new conditional route to an existing `condition` step (keeps `isDefault` last).
    AddConditionRoute {
        condition_step_id: String,
        route: WorkflowBranchRoute,
    },
    /// Append a new parallel lane to an existing `parallel` step.
    AddParallelLane {
        parallel_step_id: String,
        branch: WorkflowParallelBranch,
    },
    /// Update workflow-level title / description / recoveryPolicy.
    UpdateWorkflowMeta {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery_policy: Option<String>,
    },
}

/// Strict version-pinned patch generated from a user's natural-language authoring request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPatch {
    pub base_version: i64,
    #[serde(default)]
    pub observed_intent_facts: Vec<String>,
    pub summary: String,
    pub ops: Vec<WorkflowPatchOp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyWorkflowNlPatchInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub workflow_id: String,
    pub prompt: String,
    #[serde(default)]
    pub expected_definition_version: Option<i64>,
    #[serde(default)]
    pub preview_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyWorkflowNlPatchResult {
    pub workflow: WorkflowDefinition,
    pub patch: WorkflowPatch,
    pub applied_op_count: usize,
    pub preview_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_step_id: Option<String>,
    pub used_llm: bool,
}

/// Pluggable patch generator (controlled LLM in production, injectable stub in tests).
pub trait WorkflowPatchGenerator: Send + Sync {
    fn generate_patch<'a>(
        &'a self,
        wf: &'a WorkflowDefinition,
        prompt: &'a str,
    ) -> BoxFuture<'a, AppResult<(WorkflowPatch, bool)>>;
}

/// Production read-only LLM patch generator (`platform_mcp: None`, fact-first JSON schema),
/// falling back cleanly to structured deterministic parsing when no provider binary is reachable.
pub struct ProviderWorkflowPatchGenerator {
    db: Database,
    sidecar: Option<BuiltinSidecarManager>,
    runtime_dir: Option<PathBuf>,
}

impl ProviderWorkflowPatchGenerator {
    pub fn new(
        db: Database,
        sidecar: Option<BuiltinSidecarManager>,
        runtime_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            db,
            sidecar,
            runtime_dir,
        }
    }
}

impl WorkflowPatchGenerator for ProviderWorkflowPatchGenerator {
    fn generate_patch<'a>(
        &'a self,
        wf: &'a WorkflowDefinition,
        prompt: &'a str,
    ) -> BoxFuture<'a, AppResult<(WorkflowPatch, bool)>> {
        Box::pin(async move {
            let trimmed = prompt.trim();
            if trimmed.is_empty() {
                return Err(AppError::validation("Natural-language edit prompt cannot be empty"));
            }

            let fallback_ws = default_workspace_dir();
            let settings = SettingsRepo::new(self.db.clone())
                .get(&fallback_ws)
                .ok();
            let preferred = settings
                .as_ref()
                .map(|s| {
                    if !s.workflow_execution_defaults.harness.trim().is_empty() {
                        s.workflow_execution_defaults.harness.as_str()
                    } else {
                        s.default_admin_provider.as_str()
                    }
                })
                .unwrap_or("");
            let provider = resolve_default_admin_provider(preferred);

            if !provider.trim().is_empty() && self.sidecar.is_some() {
                let schema = build_nl_patch_schema();
                let full_prompt = build_nl_patch_prompt(wf, trimmed);
                let caps = adapter_capabilities(&provider);
                let supports_schema = caps.as_ref().is_some_and(|c| c.supports_json_schema);
                let local_ctx = self.sidecar.as_ref().map(|sidecar| LocalProviderContext {
                    sidecar: sidecar.clone(),
                    runtime_dir: self.runtime_dir.clone(),
                    ollama_base_url: settings
                        .as_ref()
                        .map(|s| s.ollama_base_url.clone())
                        .unwrap_or_default(),
                    builtin_default_model: settings
                        .as_ref()
                        .map(|s| s.builtin_model_id.clone())
                        .unwrap_or_default(),
                    acp_agents: settings
                        .as_ref()
                        .map(|s| s.acp_agents.clone())
                        .unwrap_or_default(),
                    provider_configs: settings
                        .as_ref()
                        .map(|s| s.provider_configs.clone())
                        .unwrap_or_default(),
                    json_schema: supports_schema.then(|| schema.clone()),
                    platform_mcp: None,
                    interaction_handler: None,
                    interaction_ctx: None,
                    runtime_pool: None,
                    persistent_slot_key: None,
                });

                let synth_agent = Agent {
                    id: format!("wf_nl_patch:{}", wf.id),
                    name: "Workflow Patch Author".to_string(),
                    title: "author".to_string(),
                    personality: String::new(),
                    avatar_emoji: "✨".to_string(),
                    avatar_color: "#2563eb".to_string(),
                    provider: provider.clone(),
                    model: settings
                        .as_ref()
                        .map(|s| {
                            if !s.workflow_execution_defaults.model.trim().is_empty() {
                                s.workflow_execution_defaults.model.clone()
                            } else {
                                s.default_admin_model.clone()
                            }
                        })
                        .unwrap_or_default(),
                    reasoning_effort: settings
                        .as_ref()
                        .map(|s| s.workflow_execution_defaults.reasoning_effort.clone())
                        .unwrap_or_default(),
                    role_prompt: "You convert natural-language workflow edit requests into a strict JSON WorkflowPatch. Never execute tools; return ONLY valid JSON.".to_string(),
                    default_cwd: fallback_ws.clone(),
                    sandbox_mode: "readonly".to_string(),
                    enabled_skills: Vec::new(),
                    node_id: String::new(),
                    ephemeral_order_id: String::new(),
                    max_parallel_tasks: None,
                    created_at: 0.0,
                    updated_at: 0.0,
                };
                let synth_room = Room {
                    id: format!("wf_patch:{}", wf.id),
                    name: wf.name.clone(),
                    kind: "dm".to_string(),
                    chat_mode: "chief".to_string(),
                    cwd: fallback_ws,
                    auto_relay: false,
                    max_hops: 1,
                    blackboard: String::new(),
                    active_goal: String::new(),
                    active_goal_since_msg_id: 0,
                    user_nickname: String::new(),
                    avatar_emoji: "✨".to_string(),
                    avatar_color: "#2563eb".to_string(),
                    avatar_url: String::new(),
                    admin_enabled: false,
                    admin_agent_id: String::new(),
                    admin_agent: None,
                    admin_provider: String::new(),
                    admin_model: String::new(),
                    admin_effort: String::new(),
                    source_kind: "workflow_nl_patch".to_string(),
                    source_session_id: String::new(),
                    space_id: wf.space_id.clone(),
                    workspace_id: String::new(),
                    pinned: false,
                    paused: false,
                    last_read_msg_id: 0,
                    unread_count: 0,
                    dissolved_at: None,
                    parent_room_id: String::new(),
                    parent_msg_id: None,
                    huddle_role_key: String::new(),
                    huddle_lead_agent_id: String::new(),
                    huddle_status: String::new(),
                    huddle_context_scope: HuddleContextScope::default(),
                    created_at: 0.0,
                    updated_at: 0.0,
                    members: Vec::new(),
                    message_count: 0,
                    last_message: None,
                };

                let turn_id = uid("nlpatch");
                let ctrl = TurnControl::standalone(turn_id, wf.space_id.clone());
                let res = run_provider_turn_controlled(
                    &provider,
                    &synth_agent,
                    &synth_room,
                    &full_prompt,
                    "",
                    "",
                    &[],
                    45,
                    local_ctx.as_ref(),
                    None,
                    &ctrl,
                )
                .await;

                if !res.text.trim().is_empty() {
                    if let Ok(parsed) = parse_workflow_patch_json(&res.text, wf.version) {
                        if !parsed.ops.is_empty() {
                            return Ok((parsed, true));
                        }
                    }
                }
            }

            // Deterministic structured fallback when no provider is configured or reachable offline
            let fallback_patch = build_deterministic_fallback_patch(wf, trimmed);
            Ok((fallback_patch, false))
        })
    }
}

/// Strict host validator & applier for `WorkflowPatch` (`Slice 2C-3`):
/// - Verifies `patch.base_version == wf.version` (`workflow.patch_version_conflict`).
/// - Validates all target IDs, step kinds, non-empty remaining steps, and `fixed_rule` syntax.
/// - Normalizes `isDefault` routes to the end while keeping stable IDs (`T-P2-03`).
/// - Increments `wf.version` by EXACTLY 1 when `applied_op_count > 0` (0 on no-op).
pub fn validate_and_apply_workflow_patch(
    wf: &WorkflowDefinition,
    patch: &WorkflowPatch,
) -> AppResult<(WorkflowDefinition, Option<String>, usize)> {
    if patch.base_version != wf.version {
        return Err(AppError::conflict(format!(
            "workflow.patch_version_conflict:expected={},current={}",
            patch.base_version, wf.version
        )));
    }
    if patch.ops.is_empty() {
        return Ok((wf.clone(), None, 0));
    }

    let mut next = wf.clone();
    let mut selected_step_id: Option<String> = None;
    let mut applied = 0usize;

    for op in &patch.ops {
        match op {
            WorkflowPatchOp::AddStep {
                after_step_id,
                condition_step_id,
                route_id,
                parallel_step_id,
                branch_id,
                step,
            } => {
                let mut clean_step = sanitize_incoming_step(step)?;
                if step_exists_recursive(&next.steps, &clean_step.id) {
                    clean_step.id = uid("step");
                }
                let created_id = clean_step.id.clone();

                if let (Some(cid), Some(rid)) = (condition_step_id.as_deref(), route_id.as_deref())
                {
                    if !insert_step_into_route(&mut next.steps, cid, rid, clean_step) {
                        return Err(AppError::not_found(format!(
                            "workflow.patch_route_not_found:{cid}:{rid}"
                        )));
                    }
                } else if let (Some(pid), Some(bid)) =
                    (parallel_step_id.as_deref(), branch_id.as_deref())
                {
                    if !insert_step_into_parallel(&mut next.steps, pid, bid, clean_step) {
                        return Err(AppError::not_found(format!(
                            "workflow.patch_lane_not_found:{pid}:{bid}"
                        )));
                    }
                } else if let Some(after_id) = after_step_id.as_deref() {
                    let Some(pos) = next.steps.iter().position(|s| s.id == after_id) else {
                        return Err(AppError::not_found(format!(
                            "workflow.patch_step_not_found:{after_id}"
                        )));
                    };
                    next.steps.insert(pos + 1, clean_step);
                } else {
                    next.steps.push(clean_step);
                }
                selected_step_id = Some(created_id);
                applied += 1;
            }
            WorkflowPatchOp::UpdateStep {
                step_id,
                title,
                subtitle,
                prompt,
                tool_source,
                agent_role,
                condition_mode,
            } => {
                let updated = update_step_recursive(&mut next.steps, step_id, |st| {
                    if let Some(t) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        st.title = t.to_string();
                    }
                    if let Some(sub) = subtitle {
                        st.subtitle = sub.trim().to_string();
                    }
                    if let Some(p) = prompt {
                        st.prompt = Some(p.trim().to_string());
                    }
                    if let Some(ts) = tool_source {
                        st.tool_source = Some(ts.trim().to_string());
                    }
                    if let Some(role) = agent_role {
                        st.agent_role = Some(role.trim().to_string());
                    }
                    if let Some(cm) = condition_mode {
                        st.condition_mode = Some(cm.trim().to_string());
                    }
                });
                if !updated {
                    return Err(AppError::not_found(format!(
                        "workflow.patch_step_not_found:{step_id}"
                    )));
                }
                selected_step_id = Some(step_id.clone());
                applied += 1;
            }
            WorkflowPatchOp::RemoveStep { step_id } => {
                if !step_exists_recursive(&next.steps, step_id) {
                    return Err(AppError::not_found(format!(
                        "workflow.patch_step_not_found:{step_id}"
                    )));
                }
                let is_sole_trunk = next.steps.len() == 1 && next.steps[0].id == *step_id;
                if is_sole_trunk {
                    return Err(AppError::with_detail(
                        "workflow.patch_cannot_delete_last_step",
                        "Cannot remove the sole remaining trunk step of a workflow",
                    ));
                }
                remove_step_recursive(&mut next.steps, step_id);
                applied += 1;
            }
            WorkflowPatchOp::ReorderTrunk {
                step_id,
                target_index,
            } => {
                let Some(from_idx) = next.steps.iter().position(|s| s.id == *step_id) else {
                    return Err(AppError::not_found(format!(
                        "workflow.patch_step_not_found:{step_id}"
                    )));
                };
                let clamped = (*target_index).min(next.steps.len().saturating_sub(1));
                if from_idx != clamped {
                    let moved = next.steps.remove(from_idx);
                    next.steps.insert(clamped, moved);
                    selected_step_id = Some(step_id.clone());
                    applied += 1;
                }
            }
            WorkflowPatchOp::AddConditionRoute {
                condition_step_id,
                route,
            } => {
                let mut clean_route = route.clone();
                if clean_route.id.trim().is_empty() {
                    clean_route.id = uid("route");
                }
                for st in &mut clean_route.steps {
                    *st = sanitize_incoming_step(st)?;
                }
                let inserted =
                    add_route_to_condition_recursive(&mut next.steps, condition_step_id, clean_route)?;
                if !inserted {
                    return Err(AppError::not_found(format!(
                        "workflow.patch_condition_not_found:{condition_step_id}"
                    )));
                }
                selected_step_id = Some(condition_step_id.clone());
                applied += 1;
            }
            WorkflowPatchOp::AddParallelLane {
                parallel_step_id,
                branch,
            } => {
                let mut clean_branch = branch.clone();
                if clean_branch.id.trim().is_empty() {
                    clean_branch.id = uid("par");
                }
                for st in &mut clean_branch.steps {
                    *st = sanitize_incoming_step(st)?;
                }
                let inserted = add_lane_to_parallel_recursive(
                    &mut next.steps,
                    parallel_step_id,
                    clean_branch,
                );
                if !inserted {
                    return Err(AppError::not_found(format!(
                        "workflow.patch_parallel_not_found:{parallel_step_id}"
                    )));
                }
                selected_step_id = Some(parallel_step_id.clone());
                applied += 1;
            }
            WorkflowPatchOp::UpdateWorkflowMeta {
                name,
                description,
                recovery_policy,
            } => {
                if let Some(n) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    next.name = n.to_string();
                }
                if let Some(d) = description {
                    next.description = d.trim().to_string();
                }
                if let Some(rp) = recovery_policy {
                    let norm = normalize_workflow_recovery_policy(rp)?;
                    next.recovery_policy = Some(norm.to_string());
                }
                applied += 1;
            }
        }
    }

    // Normalize every condition node so `isDefault` routes appear last without changing stable IDs (`T-P2-03`)
    normalize_default_routes_recursive(&mut next.steps)?;

    if applied > 0 {
        next.version += 1;
        next.updated_at = (crate::shared::time::now_epoch() * 1000.0) as i64;
    }

    Ok((next, selected_step_id, applied))
}

pub fn normalize_workflow_recovery_policy(raw: &str) -> AppResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "inherit" | "follow_global" => Ok("inherit"),
        "smart_auto" | "auto" => Ok("smart_auto"),
        "manual" => Ok("manual"),
        other => Err(AppError::with_detail(
            "workflow.invalid_recovery_policy",
            format!("Unsupported recoveryPolicy `{other}` (expected inherit | smart_auto | manual)"),
        )),
    }
}

fn sanitize_incoming_step(step: &WorkflowStep) -> AppResult<WorkflowStep> {
    let allowed_kinds = [
        "tool",
        "dynamic_agent",
        "condition",
        "parallel",
        "human_confirm",
        "task",
        "workflow",
    ];
    let kind = step.kind.trim();
    if !allowed_kinds.contains(&kind) {
        return Err(AppError::with_detail(
            "workflow.patch_unsupported_step_kind",
            format!("Unsupported step kind `{kind}` in WorkflowPatch"),
        ));
    }
    let mut clean = step.clone();
    if clean.id.trim().is_empty() {
        clean.id = uid("step");
    }
    if clean.title.trim().is_empty() {
        clean.title = "新增步骤".to_string();
    }
    if kind == "condition" {
        if let Some(ref mut routes) = clean.routes {
            for r in routes.iter_mut() {
                if r.id.trim().is_empty() {
                    r.id = uid("route");
                }
                for child in &mut r.steps {
                    *child = sanitize_incoming_step(child)?;
                }
            }
        }
        if clean.condition_mode.as_deref() == Some("fixed_rule") {
            if let Some(ref routes) = clean.routes {
                for r in routes {
                    if !r.is_default.unwrap_or(false) {
                        let _ = parse_fixed_rule_expression(&r.condition_text)?;
                    }
                }
            }
        }
    }
    if kind == "parallel" {
        if let Some(ref mut branches) = clean.parallel_branches {
            for b in branches.iter_mut() {
                if b.id.trim().is_empty() {
                    b.id = uid("par");
                }
                for child in &mut b.steps {
                    *child = sanitize_incoming_step(child)?;
                }
            }
        }
    }
    Ok(clean)
}

fn normalize_default_routes_recursive(steps: &mut [WorkflowStep]) -> AppResult<()> {
    for step in steps {
        if let Some(ref mut routes) = step.routes {
            let mut default_count = 0usize;
            let mut seen = BTreeSet::new();
            for r in routes.iter() {
                if !seen.insert(r.id.clone()) {
                    return Err(AppError::with_detail(
                        "workflow.duplicate_condition_route",
                        format!("Duplicate route ID `{}` on condition `{}`", r.id, step.id),
                    ));
                }
                if r.is_default.unwrap_or(false) {
                    default_count += 1;
                }
            }
            if default_count > 1 {
                return Err(AppError::with_detail(
                    "workflow.multiple_default_routes",
                    format!("Condition `{}` may declare at most one default route", step.id),
                ));
            }
            // Stable partition: keep non-default order intact, place isDefault route at end
            let mut non_default = Vec::new();
            let mut defaults = Vec::new();
            for r in routes.drain(..) {
                if r.is_default.unwrap_or(false) {
                    defaults.push(r);
                } else {
                    non_default.push(r);
                }
            }
            non_default.extend(defaults);
            *routes = non_default;

            if step.condition_mode.as_deref() == Some("fixed_rule") {
                for r in routes.iter() {
                    if !r.is_default.unwrap_or(false) {
                        let _ = parse_fixed_rule_expression(&r.condition_text)?;
                    }
                }
            }
            for r in routes.iter_mut() {
                normalize_default_routes_recursive(&mut r.steps)?;
            }
        }
        if let Some(ref mut branches) = step.parallel_branches {
            for b in branches.iter_mut() {
                normalize_default_routes_recursive(&mut b.steps)?;
            }
        }
    }
    Ok(())
}

fn step_exists_recursive(steps: &[WorkflowStep], target_id: &str) -> bool {
    for st in steps {
        if st.id == target_id {
            return true;
        }
        if let Some(ref routes) = st.routes {
            if routes.iter().any(|r| step_exists_recursive(&r.steps, target_id)) {
                return true;
            }
        }
        if let Some(ref branches) = st.parallel_branches {
            if branches
                .iter()
                .any(|b| step_exists_recursive(&b.steps, target_id))
            {
                return true;
            }
        }
    }
    false
}

fn update_step_recursive(
    steps: &mut [WorkflowStep],
    target_id: &str,
    f: impl Fn(&mut WorkflowStep) + Copy,
) -> bool {
    for st in steps {
        if st.id == target_id {
            f(st);
            return true;
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if update_step_recursive(&mut r.steps, target_id, f) {
                    return true;
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if update_step_recursive(&mut b.steps, target_id, f) {
                    return true;
                }
            }
        }
    }
    false
}

fn remove_step_recursive(steps: &mut Vec<WorkflowStep>, target_id: &str) {
    steps.retain(|s| s.id != target_id);
    for st in steps.iter_mut() {
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                remove_step_recursive(&mut r.steps, target_id);
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                remove_step_recursive(&mut b.steps, target_id);
            }
        }
    }
}

fn insert_step_into_route(
    steps: &mut [WorkflowStep],
    cond_id: &str,
    route_id: &str,
    new_step: WorkflowStep,
) -> bool {
    for st in steps {
        if st.id == cond_id && st.kind == "condition" {
            if let Some(ref mut routes) = st.routes {
                if let Some(route) = routes.iter_mut().find(|r| r.id == route_id) {
                    route.steps.push(new_step);
                    return true;
                }
            }
            return false;
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if insert_step_into_route(&mut r.steps, cond_id, route_id, new_step.clone()) {
                    return true;
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if insert_step_into_route(&mut b.steps, cond_id, route_id, new_step.clone()) {
                    return true;
                }
            }
        }
    }
    false
}

fn insert_step_into_parallel(
    steps: &mut [WorkflowStep],
    par_id: &str,
    branch_id: &str,
    new_step: WorkflowStep,
) -> bool {
    for st in steps {
        if st.id == par_id && st.kind == "parallel" {
            if let Some(ref mut branches) = st.parallel_branches {
                if let Some(lane) = branches.iter_mut().find(|b| b.id == branch_id) {
                    lane.steps.push(new_step);
                    return true;
                }
            }
            return false;
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if insert_step_into_parallel(&mut r.steps, par_id, branch_id, new_step.clone()) {
                    return true;
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if insert_step_into_parallel(&mut b.steps, par_id, branch_id, new_step.clone()) {
                    return true;
                }
            }
        }
    }
    false
}

fn add_route_to_condition_recursive(
    steps: &mut [WorkflowStep],
    cond_id: &str,
    route: WorkflowBranchRoute,
) -> AppResult<bool> {
    for st in steps {
        if st.id == cond_id && st.kind == "condition" {
            if st.condition_mode.as_deref() == Some("fixed_rule") && !route.is_default.unwrap_or(false)
            {
                let _ = parse_fixed_rule_expression(&route.condition_text)?;
            }
            let routes = st.routes.get_or_insert_with(Vec::new);
            routes.push(route);
            st.subtitle = format!("AI 按内容自动分流 · {} 条路线", routes.len());
            return Ok(true);
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if add_route_to_condition_recursive(&mut r.steps, cond_id, route.clone())? {
                    return Ok(true);
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if add_route_to_condition_recursive(&mut b.steps, cond_id, route.clone())? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn add_lane_to_parallel_recursive(
    steps: &mut [WorkflowStep],
    par_id: &str,
    branch: WorkflowParallelBranch,
) -> bool {
    for st in steps {
        if st.id == par_id && st.kind == "parallel" {
            let lanes = st.parallel_branches.get_or_insert_with(Vec::new);
            lanes.push(branch);
            st.subtitle = format!("同时执行 {} 条路线，完成后自动汇总", lanes.len());
            return true;
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if add_lane_to_parallel_recursive(&mut r.steps, par_id, branch.clone()) {
                    return true;
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if add_lane_to_parallel_recursive(&mut b.steps, par_id, branch.clone()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Autoregressive fact-first JSON schema (`observed_intent_facts` -> `summary` -> `ops`).
fn build_nl_patch_schema() -> String {
    json!({
        "type": "object",
        "properties": {
            "observed_intent_facts": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Concrete user intent facts extracted verbatim from the prompt."
            },
            "summary": { "type": "string" },
            "ops": {
                "type": "array",
                "items": { "type": "object" }
            }
        },
        "required": ["observed_intent_facts", "summary", "ops"],
        "additionalProperties": false
    })
    .to_string()
}

fn build_nl_patch_prompt(wf: &WorkflowDefinition, user_prompt: &str) -> String {
    let wf_json = serde_json::to_string_pretty(wf).unwrap_or_else(|_| "{}".to_string());
    format!(
        "Current WorkflowDefinition (version {}):\n{}\n\nUser edit request:\n{}\n\n\
         Return a strict JSON object with:\n\
         - `observed_intent_facts`: array of short quoted facts from the request\n\
         - `summary`: brief summary of edits\n\
         - `ops`: array of WorkflowPatchOp items (op in: add_step, update_step, remove_step, reorder_trunk, add_condition_route, add_parallel_lane, update_workflow_meta).\n\
         Allowed step kinds: tool, dynamic_agent, condition, parallel, human_confirm, task, workflow.\n\
         Preserve all existing stable IDs.",
        wf.version, wf_json, user_prompt
    )
}

pub fn parse_workflow_patch_json(raw: &str, base_version: i64) -> AppResult<WorkflowPatch> {
    let trimmed = raw.trim();
    let json_slice = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(s), Some(e)) if e >= s => &trimmed[s..=e],
        _ => trimmed,
    };
    let val: Value = serde_json::from_str(json_slice)
        .map_err(|e| AppError::validation(format!("Invalid WorkflowPatch JSON: {e}")))?;

    let observed_intent_facts = val
        .get("observed_intent_facts")
        .or_else(|| val.get("observedIntentFacts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let summary = val
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("Applied AI workflow edit")
        .to_string();
    let ops_val = val
        .get("ops")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let ops: Vec<WorkflowPatchOp> = serde_json::from_value(ops_val)
        .map_err(|e| AppError::validation(format!("Invalid WorkflowPatchOp list: {e}")))?;

    Ok(WorkflowPatch {
        base_version,
        observed_intent_facts,
        summary,
        ops,
    })
}

/// Deterministic offline structured fallback when no LLM provider is configured/reachable.
fn build_deterministic_fallback_patch(wf: &WorkflowDefinition, prompt: &str) -> WorkflowPatch {
    let p = prompt.trim();
    let wants_confirm = p.contains("确认") || p.contains("审阅") || p.to_ascii_lowercase().contains("approve");
    let wants_branch = p.contains("如果") || p.contains("条件") || p.contains("分支") || p.to_ascii_lowercase().contains("branch");
    let wants_parallel = p.contains("并行") || p.contains("同时") || p.to_ascii_lowercase().contains("parallel");
    let wants_task = p.contains("委派") || p.contains("任务") || p.to_ascii_lowercase().contains("delegate");

    let mut ops = Vec::new();

    if wants_branch {
        if let Some(cond) = wf.steps.iter().find(|s| s.kind == "condition") {
            let mut route_steps = Vec::new();
            if wants_confirm {
                route_steps.push(WorkflowStep {
                    id: uid("step"),
                    kind: "human_confirm".to_string(),
                    title: "我来确认".to_string(),
                    subtitle: "审阅后放行".to_string(),
                    prompt: Some(p.to_string()),
                    tool_source: None,
                    agent_role: None,
                    attached_skills: None,
                    input_hint: Some("仅传入确认后的版本".to_string()),
                    condition_mode: None,
                    routes: None,
                    parallel_branches: None,
                    confirm_actions: Some(vec![WorkflowConfirmAction {
                        id: uid("act"),
                        label: "保存结果".to_string(),
                        hint: "本地留存".to_string(),
                        default_checked: true,
                        external: Some(false),
                    }]),
                    target_workflow_id: None,
                    delegate_agent_id: None,
                    delegate_project_id: None,
                    delegate_creation_mode: None,
                });
            }
            ops.push(WorkflowPatchOp::AddConditionRoute {
                condition_step_id: cond.id.clone(),
                route: WorkflowBranchRoute {
                    id: uid("route"),
                    label: "新增条件路线".to_string(),
                    condition_text: p.to_string(),
                    is_default: Some(false),
                    tone: Some("amber".to_string()),
                    steps: route_steps,
                },
            });
        } else {
            ops.push(WorkflowPatchOp::AddStep {
                after_step_id: None,
                condition_step_id: None,
                route_id: None,
                parallel_step_id: None,
                branch_id: None,
                step: WorkflowStep {
                    id: uid("step"),
                    kind: "condition".to_string(),
                    title: "条件判断分流".to_string(),
                    subtitle: "AI 按内容自动分流 · 2 条路线".to_string(),
                    prompt: Some(p.to_string()),
                    tool_source: None,
                    agent_role: None,
                    attached_skills: None,
                    input_hint: None,
                    condition_mode: Some("ai_semantic".to_string()),
                    routes: Some(vec![
                        WorkflowBranchRoute {
                            id: uid("route"),
                            label: "命中条件".to_string(),
                            condition_text: p.to_string(),
                            is_default: Some(false),
                            tone: Some("amber".to_string()),
                            steps: Vec::new(),
                        },
                        WorkflowBranchRoute {
                            id: uid("route"),
                            label: "其他情况（默认）".to_string(),
                            condition_text: String::new(),
                            is_default: Some(true),
                            tone: Some("neutral".to_string()),
                            steps: Vec::new(),
                        },
                    ]),
                    parallel_branches: None,
                    confirm_actions: None,
                    target_workflow_id: None,
                    delegate_agent_id: None,
                    delegate_project_id: None,
                    delegate_creation_mode: None,
                },
            });
        }
    } else if wants_parallel {
        ops.push(WorkflowPatchOp::AddStep {
            after_step_id: None,
            condition_step_id: None,
            route_id: None,
            parallel_step_id: None,
            branch_id: None,
            step: WorkflowStep {
                id: uid("step"),
                kind: "parallel".to_string(),
                title: "并行推进多路任务".to_string(),
                subtitle: "同时执行 2 条路线，完成后自动汇总".to_string(),
                prompt: Some(p.to_string()),
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: None,
                routes: None,
                parallel_branches: Some(vec![
                    WorkflowParallelBranch {
                        id: uid("par"),
                        label: "路线 A".to_string(),
                        steps: Vec::new(),
                    },
                    WorkflowParallelBranch {
                        id: uid("par"),
                        label: "路线 B".to_string(),
                        steps: Vec::new(),
                    },
                ]),
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
        });
    } else if wants_confirm {
        ops.push(WorkflowPatchOp::AddStep {
            after_step_id: None,
            condition_step_id: None,
            route_id: None,
            parallel_step_id: None,
            branch_id: None,
            step: WorkflowStep {
                id: uid("step"),
                kind: "human_confirm".to_string(),
                title: "我来确认".to_string(),
                subtitle: "暂停等你编辑并放行".to_string(),
                prompt: Some(p.to_string()),
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: Some("仅传入你确认后的版本".to_string()),
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: Some(vec![WorkflowConfirmAction {
                    id: uid("act"),
                    label: "确认并继续".to_string(),
                    hint: "放行后续步骤".to_string(),
                    default_checked: true,
                    external: Some(false),
                }]),
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
        });
    } else if wants_task {
        ops.push(WorkflowPatchOp::AddStep {
            after_step_id: None,
            condition_step_id: None,
            route_id: None,
            parallel_step_id: None,
            branch_id: None,
            step: WorkflowStep {
                id: uid("step"),
                kind: "task".to_string(),
                title: "委派协同任务".to_string(),
                subtitle: p.chars().take(36).collect(),
                prompt: Some(p.to_string()),
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
        });
    } else {
        ops.push(WorkflowPatchOp::AddStep {
            after_step_id: None,
            condition_step_id: None,
            route_id: None,
            parallel_step_id: None,
            branch_id: None,
            step: WorkflowStep {
                id: uid("step"),
                kind: "dynamic_agent".to_string(),
                title: p.chars().take(18).collect(),
                subtitle: "AI 按自然语言目标处理".to_string(),
                prompt: Some(p.to_string()),
                tool_source: None,
                agent_role: Some("流程协作专家".to_string()),
                attached_skills: Some(Vec::new()),
                input_hint: Some("AI 自动衔接上游产出".to_string()),
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
        });
    }

    WorkflowPatch {
        base_version: wf.version,
        observed_intent_facts: vec![p.to_string()],
        summary: format!("根据指令生成 {} 项结构化画布变更", ops.len()),
        ops,
    }
}
