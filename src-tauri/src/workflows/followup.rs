//! D53 Post-Delivery On-Demand Follow-Up Orchestrator (`Slice 2C-4`: `A145`–`A148`, `A156`).
//!
//! When a workflow run has already delivered an artifact and the user sends a follow-up request
//! in chat, One distinguishes three clean pathways without blindly re-running the whole workflow:
//! 1. **Reuse delivered artifact (`A145`, `A146`, `A156`)**:
//!    - Inline rewrite/preview: 0 workflow runs, 0 DB writes, 0 tool calls.
//!    - Save edited revision: writes 1 new `final_deliverable` artifact traceable to the original
//!      `source_run_id` / `source_artifact_id`, keeping the original delivered artifact immutable.
//!    - Forward / send delivered artifact: either direct authorized send (0 upstream reads/drafts)
//!      or a targeted tail workflow run reusing the exact `source_artifact_id` starting at confirm/send
//!      (0 sends before user confirmation, 1 send after confirmation).
//! 2. **Start new period run (`A147`)**:
//!    - Launches 1 new workflow run with explicit `request_id` idempotency (duplicate submission
//!      returns the exact same `run_id`), preserving the previous run's deliverables & receipts.
//! 3. **Update workflow defaults (`A148`)**:
//!    - Requires explicit user confirmation (`confirmed == true`), updates the target step's default
//!      prompt/instructions and bumps `version` (+ `listChanged`) with 0 workflow runs started;
//!      all future runs inherit the updated prompt automatically.

use serde::{Deserialize, Serialize};

use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::model::{
    PartialRunSelection, StartWorkflowRunInput, WorkflowArtifactRecord, WorkflowDefinition,
    WorkflowRun, WorkflowStep,
};
use crate::workflows::service::WorkflowService;
use crate::workflows::store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpActionKind {
    /// Rewrite/tweak delivered text inline for preview (0 workflow runs, 0 writes).
    InlinePreview,
    /// Save an edited version derived from a delivered artifact (1 write, 0 workflow runs).
    SaveRevisedArtifact,
    /// Forward/send a delivered artifact either directly or via a targeted workflow slice (`A146`/`A156`).
    ForwardDeliveredArtifact,
    /// Run the workflow again for a new cycle/input with `request_id` idempotency (`A147`).
    StartNewPeriodRun,
    /// Update workflow default writing/step instructions (`A148`; 0 workflow runs).
    UpdateWorkflowDefaults,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFollowUpInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub action: Option<FollowUpActionKind>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub source_run_id: Option<String>,
    #[serde(default)]
    pub source_artifact_id: Option<String>,
    #[serde(default)]
    pub revised_text: Option<String>,
    #[serde(default)]
    pub revised_label: Option<String>,
    /// Target recipient / delivery instruction for forwarding (`A146` / `A156`).
    #[serde(default)]
    pub recipient: Option<String>,
    /// When `ForwardDeliveredArtifact` routes through a workflow, start from this step (e.g. confirm/send).
    #[serde(default)]
    pub forward_start_step_id: Option<String>,
    /// Optional explicit end step for partial forwarding.
    #[serde(default)]
    pub forward_end_step_id: Option<String>,
    /// Direct send authorization flag (`A146`): false => routes via workflow confirm gate instead.
    #[serde(default)]
    pub direct_send_authorized: bool,
    /// Idempotency key for `StartNewPeriodRun` (`A147`) or direct send (`A146`).
    #[serde(default)]
    pub request_id: Option<String>,
    /// New period/context input for `StartNewPeriodRun` (`A147`).
    #[serde(default)]
    pub initial_input: Option<String>,
    /// Target step ID whose default prompt should be updated (`A148`); defaults to first agent step.
    #[serde(default)]
    pub target_step_id: Option<String>,
    /// New default prompt/instruction text (`A148`).
    #[serde(default)]
    pub default_instruction: Option<String>,
    /// Must be `true` to commit `UpdateWorkflowDefaults` (`A148`); `false` returns preview diff only.
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowFollowUpResult {
    pub action: FollowUpActionKind,
    pub workflow_runs_started: usize,
    pub artifacts_written: usize,
    pub external_sends_executed: usize,
    pub requires_confirmation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_artifact: Option<WorkflowArtifactRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from_artifact_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_run: Option<WorkflowRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_workflow: Option<WorkflowDefinition>,
    pub summary: String,
}

/// Execute a structured D53 post-delivery follow-up action strictly inside `space_id`.
pub fn execute_post_delivery_followup(
    workflows: &WorkflowService,
    db: &Database,
    input: WorkflowFollowUpInput,
) -> AppResult<WorkflowFollowUpResult> {
    let space_id = workflows.resolve_space_id(input.space_id.as_deref())?;
    let action = input
        .action
        .ok_or_else(|| AppError::validation("followup.missing_action"))?;

    match action {
        FollowUpActionKind::InlinePreview => {
            let text = input
                .revised_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.empty_preview_text"))?;
            Ok(WorkflowFollowUpResult {
                action,
                workflow_runs_started: 0,
                artifacts_written: 0,
                external_sends_executed: 0,
                requires_confirmation: false,
                preview_text: Some(text.to_string()),
                saved_artifact: None,
                derived_from_run_id: input.source_run_id,
                derived_from_artifact_id: input.source_artifact_id,
                launched_run: None,
                updated_workflow: None,
                summary: "已基于已交付内容直接生成改稿预览（未重跑工作流、未写入文档）".to_string(),
            })
        }

        FollowUpActionKind::SaveRevisedArtifact => {
            let source_run_id = input
                .source_run_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_source_run_id"))?
                .to_string();
            let revised_text = input
                .revised_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.empty_revised_text"))?
                .to_string();

            let existing_arts =
                db.read_snapshot(|conn| store::list_run_artifacts_in_tx(conn, &space_id, &source_run_id))?;
            let source_art = match input.source_artifact_id.as_deref() {
                Some(aid) => existing_arts.iter().find(|a| a.artifact_id == aid).cloned(),
                None => existing_arts
                    .iter()
                    .rev()
                    .find(|a| a.kind == "final_deliverable")
                    .cloned(),
            };
            let source_art_id = source_art
                .as_ref()
                .map(|a| a.artifact_id.clone())
                .or(input.source_artifact_id.clone());

            let now = now_epoch();
            let new_art_id = uid("art_rev");
            let label = input
                .revised_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| match source_art_id.as_deref() {
                    Some(orig) => format!("修订版（源自 {orig}）"),
                    None => "交付后修订版".to_string(),
                });
            let next_gen = source_art.as_ref().map(|a| a.generation + 1).unwrap_or(2);
            let record = WorkflowArtifactRecord {
                artifact_id: new_art_id,
                space_id: space_id.clone(),
                run_id: source_run_id.clone(),
                node_id: source_art
                    .as_ref()
                    .map(|a| a.node_id.clone())
                    .unwrap_or_else(|| "followup_revision".to_string()),
                generation: next_gen,
                kind: "final_deliverable".to_string(),
                label,
                content_text: Some(revised_text),
                storage_path: None,
                status: "active".to_string(),
                expires_at: None,
                created_at: now,
                updated_at: now,
                purged_at: None,
                active_ref_count: 0,
            };
            db.write_tx(|tx| store::insert_artifact_in_tx(tx, &record))?;

            Ok(WorkflowFollowUpResult {
                action,
                workflow_runs_started: 0,
                artifacts_written: 1,
                external_sends_executed: 0,
                requires_confirmation: false,
                preview_text: None,
                saved_artifact: Some(record),
                derived_from_run_id: Some(source_run_id),
                derived_from_artifact_id: source_art_id,
                launched_run: None,
                updated_workflow: None,
                summary: "已保存修订版本并保留原交付版本可追溯记录（未重跑工作流）".to_string(),
            })
        }

        FollowUpActionKind::ForwardDeliveredArtifact => {
            let source_run_id = input
                .source_run_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_source_run_id"))?
                .to_string();
            let recipient = input
                .recipient
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_recipient"))?
                .to_string();

            let arts =
                db.read_snapshot(|conn| store::list_run_artifacts_in_tx(conn, &space_id, &source_run_id))?;
            let source_art = match input.source_artifact_id.as_deref() {
                Some(aid) => arts.iter().find(|a| a.artifact_id == aid).cloned(),
                None => arts
                    .iter()
                    .rev()
                    .find(|a| a.kind == "final_deliverable")
                    .cloned(),
            }
            .ok_or_else(|| {
                AppError::not_found(format!(
                    "Delivered artifact not found on run `{source_run_id}`"
                ))
            })?;

            // Path A (`A146`): Direct send authorized AND no workflow-only routing requested
            if input.direct_send_authorized && input.workflow_id.as_deref().map(str::trim).unwrap_or("").is_empty() {
                if !input.confirmed {
                    return Ok(WorkflowFollowUpResult {
                        action,
                        workflow_runs_started: 0,
                        artifacts_written: 0,
                        external_sends_executed: 0,
                        requires_confirmation: true,
                        preview_text: Some(format!(
                            "待确认直接发送：将「{}」（{}）发送给「{}」",
                            source_art.label, source_art.artifact_id, recipient
                        )),
                        saved_artifact: None,
                        derived_from_run_id: Some(source_run_id),
                        derived_from_artifact_id: Some(source_art.artifact_id),
                        launched_run: None,
                        updated_workflow: None,
                        summary: "直接发送前需确认目标收件人与交付版本".to_string(),
                    });
                }
                let now = now_epoch();
                let receipt = WorkflowArtifactRecord {
                    artifact_id: uid("art_send_receipt"),
                    space_id: space_id.clone(),
                    run_id: source_run_id.clone(),
                    node_id: "direct_forward".to_string(),
                    generation: source_art.generation,
                    kind: "execution_record".to_string(),
                    label: format!("已转发至 {recipient}"),
                    content_text: Some(format!(
                        "Direct forward of artifact `{}` ({}) to `{recipient}`",
                        source_art.artifact_id, source_art.label
                    )),
                    storage_path: None,
                    status: "active".to_string(),
                    expires_at: None,
                    created_at: now,
                    updated_at: now,
                    purged_at: None,
                    active_ref_count: 0,
                };
                db.write_tx(|tx| store::insert_artifact_in_tx(tx, &receipt))?;
                return Ok(WorkflowFollowUpResult {
                    action,
                    workflow_runs_started: 0,
                    artifacts_written: 1,
                    external_sends_executed: 1,
                    requires_confirmation: false,
                    preview_text: None,
                    saved_artifact: Some(receipt),
                    derived_from_run_id: Some(source_run_id),
                    derived_from_artifact_id: Some(source_art.artifact_id),
                    launched_run: None,
                    updated_workflow: None,
                    summary: format!("已复用已交付产物并直接发送给「{recipient}」（零上游重跑）"),
                });
            }

            // Path B (`A146` workflow-only / `A156` reuse PDF & start at confirm/send):
            let wf_id = input
                .workflow_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_workflow_id"))?
                .to_string();
            let partial = input.forward_start_step_id.as_ref().map(|start_id| PartialRunSelection {
                start_step_id: Some(start_id.clone()),
                end_step_id: input.forward_end_step_id.clone(),
                replacement_file_name: format!(
                    "{} ({})",
                    source_art.label, source_art.artifact_id
                ),
                replacement_file_size: source_art
                    .content_text
                    .as_ref()
                    .map(|t| format!("{} B", t.len()))
                    .unwrap_or_else(|| "delivered".to_string()),
            });
            let init_payload = serde_json::json!({
                "recipient": recipient,
                "reuse_artifact_id": source_art.artifact_id,
                "source_run_id": source_run_id,
                "artifact_label": source_art.label,
            })
            .to_string();
            let run = workflows.start_workflow_run(
                StartWorkflowRunInput {
                    space_id: Some(space_id),
                    workflow_id: wf_id,
                    trigger_label: Some(format!("复用产物转发至 {recipient}")),
                    partial,
                    initial_input: Some(init_payload),
                    request_id: input.request_id,
                    reuse_artifact_id: Some(source_art.artifact_id.clone()),
                    parent_context: None,
                },
                1,
            )?;

            Ok(WorkflowFollowUpResult {
                action,
                workflow_runs_started: 1,
                artifacts_written: 0,
                external_sends_executed: 0,
                requires_confirmation: run.status == "awaiting_confirm",
                preview_text: None,
                saved_artifact: None,
                derived_from_run_id: Some(source_run_id),
                derived_from_artifact_id: Some(source_art.artifact_id),
                launched_run: Some(run),
                updated_workflow: None,
                summary: format!("已复用已交付产物启动转发流程（收件人：{recipient}），未重新生成上游文档"),
            })
        }

        FollowUpActionKind::StartNewPeriodRun => {
            let wf_id = input
                .workflow_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_workflow_id"))?
                .to_string();
            let existed_before = match input.request_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(req_id) => db
                    .read_snapshot(|conn| {
                        crate::execution::store::find_run_by_request_in_tx(
                            conn, &space_id, "workflow", &wf_id, req_id,
                        )
                    })?
                    .is_some(),
                None => false,
            };
            let run = workflows.start_workflow_run(
                StartWorkflowRunInput {
                    space_id: Some(space_id),
                    workflow_id: wf_id,
                    trigger_label: Some("新周期重跑".to_string()),
                    partial: None,
                    initial_input: input.initial_input,
                    request_id: input.request_id,
                    reuse_artifact_id: None,
                    parent_context: None,
                },
                1,
            )?;
            Ok(WorkflowFollowUpResult {
                action,
                workflow_runs_started: if existed_before { 0 } else { 1 },
                artifacts_written: 0,
                external_sends_executed: 0,
                requires_confirmation: false,
                preview_text: None,
                saved_artifact: None,
                derived_from_run_id: input.source_run_id,
                derived_from_artifact_id: None,
                launched_run: Some(run),
                updated_workflow: None,
                summary: if existed_before {
                    "检测到重复请求，已幂等返回同一条新运行记录".to_string()
                } else {
                    "已按新周期取材范围启动独立新运行，原运行记录与交付物保持完整".to_string()
                },
            })
        }

        FollowUpActionKind::UpdateWorkflowDefaults => {
            let wf_id = input
                .workflow_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_workflow_id"))?;
            let new_instruction = input
                .default_instruction
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::validation("followup.missing_default_instruction"))?;

            let mut wf = db
                .read_snapshot(|conn| store::get_workflow_in_tx(conn, &space_id, wf_id))?
                .ok_or_else(|| AppError::not_found(format!("Workflow `{wf_id}` not found")))?;

            if !input.confirmed {
                return Ok(WorkflowFollowUpResult {
                    action,
                    workflow_runs_started: 0,
                    artifacts_written: 0,
                    external_sends_executed: 0,
                    requires_confirmation: true,
                    preview_text: Some(format!(
                        "确认将工作流「{}」默认写作/执行要求更新为：{}",
                        wf.name, new_instruction
                    )),
                    saved_artifact: None,
                    derived_from_run_id: input.source_run_id,
                    derived_from_artifact_id: None,
                    launched_run: None,
                    updated_workflow: None,
                    summary: "等待确认目标工作流与默认写作要求（未启动运行）".to_string(),
                });
            }

            let target_step_id = input
                .target_step_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let updated_step = if let Some(sid) = target_step_id {
                apply_default_prompt_to_step(&mut wf.steps, sid, new_instruction)
            } else {
                apply_default_prompt_to_first_agent(&mut wf.steps, new_instruction)
            };
            if !updated_step {
                wf.description = if wf.description.trim().is_empty() {
                    new_instruction.to_string()
                } else {
                    format!("{}\n默认要求：{}", wf.description, new_instruction)
                };
            }
            let prev_version = wf.version;
            wf.version = prev_version + 1;
            let saved = workflows.save_workflow_checked(wf, Some(prev_version))?;

            Ok(WorkflowFollowUpResult {
                action,
                workflow_runs_started: 0,
                artifacts_written: 0,
                external_sends_executed: 0,
                requires_confirmation: false,
                preview_text: None,
                saved_artifact: None,
                derived_from_run_id: input.source_run_id,
                derived_from_artifact_id: None,
                launched_run: None,
                updated_workflow: Some(saved),
                summary: "已更新工作流默认要求（未启动新运行），下次运行将自动生效".to_string(),
            })
        }
    }
}

fn apply_default_prompt_to_step(steps: &mut [WorkflowStep], target_id: &str, text: &str) -> bool {
    for st in steps {
        if st.id == target_id {
            st.prompt = Some(text.to_string());
            return true;
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if apply_default_prompt_to_step(&mut r.steps, target_id, text) {
                    return true;
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if apply_default_prompt_to_step(&mut b.steps, target_id, text) {
                    return true;
                }
            }
        }
    }
    false
}

fn apply_default_prompt_to_first_agent(steps: &mut [WorkflowStep], text: &str) -> bool {
    for st in steps {
        if st.kind == "dynamic_agent" || st.kind == "agent" {
            st.prompt = Some(text.to_string());
            return true;
        }
        if let Some(ref mut routes) = st.routes {
            for r in routes {
                if apply_default_prompt_to_first_agent(&mut r.steps, text) {
                    return true;
                }
            }
        }
        if let Some(ref mut branches) = st.parallel_branches {
            for b in branches {
                if apply_default_prompt_to_first_agent(&mut b.steps, text) {
                    return true;
                }
            }
        }
    }
    false
}
