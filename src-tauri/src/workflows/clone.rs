//! Same-Space & Cross-Space Workflow Cloning (`D39` / `A100`–`A102`, `A275`).
//!
//! - **Same-space clone (`A100`, `A102`, `A275`)**:
//!   Preserves usable step configs and applies explicit user overrides (name, folder/group/prompt
//!   edits, per-workflow account bindings), while ALWAYS resetting `version = 1`, `schedule_enabled = false`,
//!   `schedule_summary = None`, `last_run_summary = None` (0 schedules copied, 0 history copied),
//!   and stripping `invocation_restriction` so restricted sub-workflows obey `A41`.
//! - **Cross-space clone (`A275`)**:
//!   Creates a fully independent workflow instance in `target_space_id`, stripping ALL source-space
//!   account bindings, project IDs, agent IDs, schedules, and run history, and reporting every
//!   plugin capability whose target-space account must be bound before execution.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::model::{WorkflowDefinition, WorkflowStep};
use crate::workflows::service::WorkflowService;
use crate::workflows::store;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepCloneOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_project_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneWorkflowInput {
    #[serde(default)]
    pub source_space_id: Option<String>,
    pub source_workflow_id: String,
    #[serde(default)]
    pub target_space_id: Option<String>,
    #[serde(default)]
    pub new_workflow_id: Option<String>,
    #[serde(default)]
    pub new_name: Option<String>,
    #[serde(default)]
    pub new_description: Option<String>,
    /// Optional per-step overrides (`step_id -> override`) applied cleanly during clone (`A100`).
    #[serde(default)]
    pub step_overrides: BTreeMap<String, StepCloneOverride>,
    /// Optional explicit plugin account bindings for the cloned instance (`A101`, `A275`).
    #[serde(default)]
    pub account_bindings: BTreeMap<String, String>,
    /// Optional lifecycle for cloned workflow (defaults to source lifecycle or `"ready"`).
    #[serde(default)]
    pub lifecycle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneWorkflowResult {
    pub workflow: WorkflowDefinition,
    pub is_cross_space: bool,
    pub copied_schedule_count: usize,
    pub copied_history_count: usize,
    /// Plugin IDs referenced by steps in the cloned workflow that require target-space account
    /// binding before execution (`A275`).
    pub unbound_account_plugins: Vec<String>,
}

/// Clone an existing workflow within the same space (`A100`/`A102`) or across spaces (`A275`)
/// without copying schedules, execution history, confirmation cards, or cross-space credentials.
pub fn clone_workflow_definition(
    workflows: &WorkflowService,
    db: &Database,
    input: CloneWorkflowInput,
) -> AppResult<CloneWorkflowResult> {
    let source_space = workflows.resolve_space_id(input.source_space_id.as_deref())?;
    let target_space = match input
        .target_space_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ts) => ts.to_string(),
        None => source_space.clone(),
    };
    let is_cross_space = source_space != target_space;

    let src = db
        .read_snapshot(|conn| {
            store::get_workflow_in_tx(conn, &source_space, input.source_workflow_id.trim())
        })?
        .ok_or_else(|| {
            AppError::not_found(format!(
                "Source workflow `{}` not found in space `{source_space}`",
                input.source_workflow_id
            ))
        })?;

    let new_id = input
        .new_workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| uid("wf"));
    if new_id == src.id && !is_cross_space {
        return Err(AppError::validation("workflow.clone_id_collision"));
    }

    let new_name = input
        .new_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}（副本）", src.name));

    let mut cloned_steps = src.steps.clone();
    if is_cross_space {
        strip_cross_space_step_bindings(&mut cloned_steps);
    }
    if !input.step_overrides.is_empty() {
        apply_step_overrides(&mut cloned_steps, &input.step_overrides);
    }

    // Account bindings: cross-space ALWAYS strips source accounts (`A275`); same-space preserves
    // source bindings and merges caller overrides (`A101`).
    let mut account_bindings = if is_cross_space {
        BTreeMap::new()
    } else {
        src.account_bindings.clone()
    };
    for (plugin_id, acct) in input.account_bindings {
        let p = plugin_id.trim().to_string();
        let a = acct.trim().to_string();
        if !p.is_empty() && !a.is_empty() {
            account_bindings.insert(p, a);
        }
    }

    let referenced_plugins = collect_referenced_plugin_ids(&cloned_steps);
    let unbound_account_plugins: Vec<String> = referenced_plugins
        .into_iter()
        .filter(|pid| !account_bindings.contains_key(pid))
        .collect();

    let now_ms = (now_epoch() * 1000.0) as i64;
    let cloned = WorkflowDefinition {
        id: new_id,
        space_id: target_space,
        name: new_name,
        description: input
            .new_description
            .unwrap_or_else(|| src.description.clone()),
        icon: src.icon.clone(),
        tag: if src.schedule_enabled {
            "手动 / 对话".to_string()
        } else {
            src.tag.clone()
        },
        lifecycle: input.lifecycle.or_else(|| src.lifecycle.clone()),
        version: 1,
        // A102 / A275: Cloned workflow NEVER copies existing schedules or historical runs!
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: src.chat_callable,
        harness_policy: src.harness_policy.clone(),
        harness_config: src.harness_config.clone(),
        recovery_policy: src.recovery_policy.clone(),
        // A41 / A102: Cloned workflow does NOT inherit parent-bound restricted sub-workflow identity
        invocation_restriction: None,
        account_bindings,
        source_template_id: Some(format!("{}:{}", src.space_id, src.id)),
        steps: cloned_steps,
        last_run_summary: None,
        last_run_tone: None,
        updated_at: now_ms,
    };

    let saved = workflows.save_workflow(cloned)?;
    Ok(CloneWorkflowResult {
        workflow: saved,
        is_cross_space,
        copied_schedule_count: 0,
        copied_history_count: 0,
        unbound_account_plugins,
    })
}

fn strip_cross_space_step_bindings(steps: &mut [WorkflowStep]) {
    for step in steps {
        step.delegate_project_id = None;
        step.delegate_agent_id = None;
        // Clear cross-space sub-workflow target references to prevent space leakage (`D84`/`A275`)
        if step.kind == "workflow" {
            step.target_workflow_id = None;
        }
        if let Some(ref mut routes) = step.routes {
            for r in routes {
                strip_cross_space_step_bindings(&mut r.steps);
            }
        }
        if let Some(ref mut lanes) = step.parallel_branches {
            for lane in lanes {
                strip_cross_space_step_bindings(&mut lane.steps);
            }
        }
    }
}

fn apply_step_overrides(
    steps: &mut [WorkflowStep],
    overrides: &BTreeMap<String, StepCloneOverride>,
) {
    for step in steps {
        if let Some(ovr) = overrides.get(&step.id) {
            if let Some(ref t) = ovr.title {
                step.title = t.clone();
            }
            if let Some(ref s) = ovr.subtitle {
                step.subtitle = s.clone();
            }
            if let Some(ref p) = ovr.prompt {
                step.prompt = Some(p.clone());
            }
            if let Some(ref ts) = ovr.tool_source {
                step.tool_source = Some(ts.clone());
            }
            if let Some(ref da) = ovr.delegate_agent_id {
                step.delegate_agent_id = Some(da.clone());
            }
            if let Some(ref dp) = ovr.delegate_project_id {
                step.delegate_project_id = Some(dp.clone());
            }
        }
        if let Some(ref mut routes) = step.routes {
            for r in routes {
                apply_step_overrides(&mut r.steps, overrides);
            }
        }
        if let Some(ref mut lanes) = step.parallel_branches {
            for lane in lanes {
                apply_step_overrides(&mut lane.steps, overrides);
            }
        }
    }
}

fn collect_referenced_plugin_ids(steps: &[WorkflowStep]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for step in steps {
        if step.kind == "tool" {
            if let Some(ref src) = step.tool_source {
                if let Some((pid, _)) = src.trim().split_once(':') {
                    let clean = pid.trim();
                    if !clean.is_empty() && clean != "builtin" {
                        out.insert(clean.to_string());
                    }
                }
            }
        }
        if let Some(ref routes) = step.routes {
            for r in routes {
                out.extend(collect_referenced_plugin_ids(&r.steps));
            }
        }
        if let Some(ref lanes) = step.parallel_branches {
            for lane in lanes {
                out.extend(collect_referenced_plugin_ids(&lane.steps));
            }
        }
    }
    out
}
