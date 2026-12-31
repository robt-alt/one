//! Task-to-Workflow Extraction & Continuous Workflow Evolution (`D61`–`D63`: `A180`, `A184`–`A185`, `A188`–`A190`).
//!
//! Provides:
//! 1. **Zero-side-effect extraction from verified tasks (`A180`, `A184`)**: distills reusable steps
//!    plus verification & human acceptance gates while stripping historical run-specific data/approvals.
//! 2. **Optimistic CAS draft editing (`A184`)**: user step reordering recalculates ONLY affected
//!    bindings and rejects stale late-arriving analysis payloads.
//! 3. **Safe upgrade proposals with live rebase, compatibility gate, and atomic switchover (`A185`, `A188`–`A190`)**:
//!    - Ignoring/dismissing an upgrade keeps the active workflow unchanged across chat, task, and schedule.
//!    - Adopting an upgrade rebases onto concurrent user edits, checks binding/compile compatibility
//!      BEFORE mutating the active workflow, is strictly idempotent by `adoption_request_id`,
//!      preserves existing schedule rules & in-flight runs, and commits atomically in SQLite.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::execution::store as exec_store;
use crate::execution::wire::NodeSpec;
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::binding::{analyze_workflow_bindings, WorkflowBindingReport};
use crate::workflows::compiler::compile_workflow;
use crate::workflows::model::{WorkflowConfirmAction, WorkflowDefinition, WorkflowStep};
use crate::workflows::service::WorkflowService;
use crate::workflows::store as wf_store;

const STEP_P4_WORKFLOW_EVOLUTION: &str = "p4_workflow_evolution_v1";

pub fn apply_p4_workflow_evolution_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P4_WORKFLOW_EVOLUTION],
        |row| row.get(0),
    )?;
    if done > 0 {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_workflow_drafts (
            draft_id TEXT PRIMARY KEY NOT NULL,
            space_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            source_order_ids_json TEXT NOT NULL DEFAULT '[]',
            target_workflow_id TEXT,
            base_version INTEGER NOT NULL DEFAULT 0,
            draft_revision INTEGER NOT NULL DEFAULT 1,
            name TEXT NOT NULL,
            source_summary TEXT NOT NULL DEFAULT '',
            description TEXT NOT NULL DEFAULT '',
            proposed_definition_json TEXT NOT NULL,
            added_steps_json TEXT NOT NULL DEFAULT '[]',
            diff_summary TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending',
            adopted_workflow_id TEXT,
            adopted_version INTEGER,
            adoption_request_id TEXT,
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_one_wf_drafts_space_status
            ON one_workflow_drafts(space_id, status, updated_at DESC);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_one_wf_drafts_adopt_req
            ON one_workflow_drafts(space_id, adoption_request_id)
            WHERE adoption_request_id IS NOT NULL;
        "#,
    )?;

    conn.execute(
        "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
         VALUES (?1, ?2, ?3)",
        params![
            STEP_P4_WORKFLOW_EVOLUTION,
            now_epoch(),
            r#"{"v":1,"tables":["one_workflow_drafts"]}"#
        ],
    )?;
    Ok(())
}

/// Optional step insertion delta recorded on an `"upgrade_existing"` draft so adopting onto a
/// concurrently modified workflow cleanly rebases without overwriting user edits (`A185`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowUpgradeStepDelta {
    /// Insert immediately before this step ID (or after `insert_after_step_id`, or append if both None).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert_before_step_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert_after_step_id: Option<String>,
    pub step: WorkflowStep,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowEvolutionDraft {
    pub id: String,
    pub space_id: String,
    /// `"extract_from_task"` | `"pattern_suggestion"` | `"upgrade_existing"`
    pub kind: String,
    pub source_order_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_workflow_id: Option<String>,
    pub base_version: i64,
    pub draft_revision: i64,
    pub name: String,
    pub source_summary: String,
    pub description: String,
    pub step_count: usize,
    pub steps: Vec<WorkflowStep>,
    pub proposed_definition: WorkflowDefinition,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_steps: Vec<WorkflowUpgradeStepDelta>,
    pub diff_summary: String,
    /// `"pending"` | `"adopted"` | `"dismissed"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_version: Option<i64>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractWorkflowFromTasksInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub order_ids: Vec<String>,
    #[serde(default)]
    pub draft_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    /// When true (default), requires every source order to be `"delivered"` / accepted (`A180`).
    #[serde(default = "default_true")]
    pub require_delivered: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposeWorkflowUpgradeInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub target_workflow_id: String,
    pub diff_summary: String,
    #[serde(default)]
    pub source_order_ids: Vec<String>,
    /// Full proposed definition (used when `added_steps` is empty or as baseline).
    #[serde(default)]
    pub proposed_definition: Option<WorkflowDefinition>,
    /// Declarative step additions enabling lossless rebase over concurrent user edits (`A185`).
    #[serde(default)]
    pub added_steps: Vec<WorkflowUpgradeStepDelta>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorkflowDraftStepsInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub draft_id: String,
    pub expected_draft_revision: i64,
    pub steps: Vec<WorkflowStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWorkflowDraftStepsResult {
    pub draft: WorkflowEvolutionDraft,
    pub binding_report: WorkflowBindingReport,
    pub affected_step_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptWorkflowDraftInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub draft_id: String,
    /// Optional idempotency key so duplicate adopt clicks bump version AT MOST ONCE (`A185`, `A189`).
    #[serde(default)]
    pub adoption_request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptWorkflowDraftResult {
    pub draft: WorkflowEvolutionDraft,
    pub workflow: WorkflowDefinition,
    pub newly_adopted: bool,
    pub rebased_over_user_edits: bool,
    pub workflow_runs_started: usize,
    pub schedules_created: usize,
}

/// Extract a reusable, editable workflow draft from one or more delivered/verified tasks (`A180`, `A184`).
/// Strictly read-only with respect to business systems (0 business operations executed).
pub fn extract_workflow_draft_from_orders(
    workflows: &WorkflowService,
    db: &Database,
    input: ExtractWorkflowFromTasksInput,
) -> AppResult<WorkflowEvolutionDraft> {
    let space_id = workflows.resolve_space_id(input.space_id.as_deref())?;
    let order_ids: Vec<String> = input
        .order_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if order_ids.is_empty() {
        return Err(AppError::validation("evolution.missing_source_orders"));
    }

    let (title_hint, distilled_steps) = db.read_snapshot(|conn| {
        let mut first_title = String::new();
        let mut steps: Vec<WorkflowStep> = Vec::new();
        let mut seen_titles: BTreeSet<String> = BTreeSet::new();

        for oid in &order_ids {
            let row: Option<(String, String, String, Option<String>)> = conn
                .query_row(
                    "SELECT title, brief, status, current_run_id
                     FROM work_orders
                     WHERE space_id = ?1 AND id = ?2",
                    params![space_id, oid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((title, brief, status, run_id_opt)) = row else {
                return Err(AppError::not_found(format!(
                    "Source work order `{oid}` not found in space `{space_id}`"
                )));
            };
            if input.require_delivered && status != "delivered" {
                return Err(AppError::validation(format!(
                    "evolution.source_order_not_delivered:Order `{oid}` has status `{status}`, expected `delivered`"
                )));
            }
            if first_title.is_empty() {
                first_title = title.clone();
            }

            if let Some(ref rid) = run_id_opt {
                if let Some(snap) = exec_store::load_run_snapshot_in_tx(conn, &space_id, rid)? {
                    for node in &snap.plan.nodes {
                        // Deduplicate repeated stable steps across multiple source orders (`A184`)
                        // and strip historical run dates/quarter markers (`A180`).
                        let norm_title = strip_historical_run_tokens(node.title.trim());
                        if norm_title.is_empty() || !seen_titles.insert(norm_title.clone()) {
                            continue;
                        }
                        let step_id = format!("step_{}", steps.len() + 1);
                        let step = match &node.spec {
                            NodeSpec::Tool(ts) => WorkflowStep {
                                id: step_id,
                                kind: "tool".to_string(),
                                title: norm_title.clone(),
                                subtitle: "复用提炼工具步骤（运行前重新绑定当次输入）".to_string(),
                                prompt: Some(format!("按最新输入执行：{norm_title}")),
                                tool_source: Some(ts.capability_id.clone()),
                                agent_role: None,
                                attached_skills: None,
                                input_hint: Some("自动衔接当次新材料".to_string()),
                                condition_mode: None,
                                routes: None,
                                parallel_branches: None,
                                confirm_actions: None,
                                target_workflow_id: None,
                                delegate_agent_id: None,
                                delegate_project_id: None,
                                delegate_creation_mode: None,
                            },
                            NodeSpec::Agent(ag) => WorkflowStep {
                                id: step_id,
                                kind: "dynamic_agent".to_string(),
                                title: norm_title,
                                subtitle: "复用验收通过的方法与核验口径".to_string(),
                                prompt: Some(format!(
                                    "按沉淀方法处理最新材料并核对关键口径：{}",
                                    strip_historical_run_tokens(&ag.brief)
                                )),
                                tool_source: None,
                                agent_role: Some(ag.responsibility.clone()),
                                attached_skills: if ag.capabilities.is_empty() {
                                    None
                                } else {
                                    Some(ag.capabilities.clone())
                                },
                                input_hint: Some("自动衔接上游新产出".to_string()),
                                condition_mode: None,
                                routes: None,
                                parallel_branches: None,
                                confirm_actions: None,
                                target_workflow_id: None,
                                delegate_agent_id: None,
                                delegate_project_id: None,
                                delegate_creation_mode: None,
                            },
                            NodeSpec::Human(_) => WorkflowStep {
                                id: step_id,
                                kind: "human_confirm".to_string(),
                                title: norm_title,
                                subtitle: "每次运行重新由你验收放行".to_string(),
                                prompt: Some("核验本次最新数据与交付草稿，确认后放行".to_string()),
                                tool_source: None,
                                agent_role: None,
                                attached_skills: None,
                                input_hint: Some("仅传入当次确认版本".to_string()),
                                condition_mode: None,
                                routes: None,
                                parallel_branches: None,
                                confirm_actions: Some(vec![WorkflowConfirmAction {
                                    id: "act_accept_deliver".to_string(),
                                    label: "验收并交付".to_string(),
                                    hint: "确认本次产出有效".to_string(),
                                    default_checked: true,
                                    external: Some(false),
                                }]),
                                target_workflow_id: None,
                                delegate_agent_id: None,
                                delegate_project_id: None,
                                delegate_creation_mode: None,
                            },
                            NodeSpec::Workflow(ws) => WorkflowStep {
                                id: step_id,
                                kind: "workflow".to_string(),
                                title: norm_title,
                                subtitle: "调用子工作流".to_string(),
                                prompt: None,
                                tool_source: None,
                                agent_role: None,
                                attached_skills: None,
                                input_hint: None,
                                condition_mode: None,
                                routes: None,
                                parallel_branches: None,
                                confirm_actions: None,
                                target_workflow_id: Some(ws.workflow_id.clone()),
                                delegate_agent_id: None,
                                delegate_project_id: None,
                                delegate_creation_mode: None,
                            },
                            _ => continue,
                        };
                        steps.push(step);
                    }
                }
            }

            // Fallback synthesis when source order has no persisted ExecutionPlan nodes
            if steps.is_empty() {
                steps.push(WorkflowStep {
                    id: "step_1".to_string(),
                    kind: "tool".to_string(),
                    title: "采集当期输入材料与口径核验".to_string(),
                    subtitle: "按当次新输入执行（不沿用历史结果）".to_string(),
                    prompt: Some(format!("读取最新材料并核验统计口径：{}", brief)),
                    tool_source: Some("builtin:local_tool".to_string()),
                    agent_role: None,
                    attached_skills: None,
                    input_hint: Some("自动衔接当期输入".to_string()),
                    condition_mode: None,
                    routes: None,
                    parallel_branches: None,
                    confirm_actions: None,
                    target_workflow_id: None,
                    delegate_agent_id: None,
                    delegate_project_id: None,
                    delegate_creation_mode: None,
                });
                steps.push(WorkflowStep {
                    id: "step_2".to_string(),
                    kind: "dynamic_agent".to_string(),
                    title: format!("按已验证方法生成「{title}」"),
                    subtitle: "沉淀做法跨底座复用".to_string(),
                    prompt: Some(format!("基于最新输入按既定口径整理产出：{brief}")),
                    tool_source: None,
                    agent_role: Some("流程复盘专员".to_string()),
                    attached_skills: None,
                    input_hint: Some("自动衔接上游产出".to_string()),
                    condition_mode: None,
                    routes: None,
                    parallel_branches: None,
                    confirm_actions: None,
                    target_workflow_id: None,
                    delegate_agent_id: None,
                    delegate_project_id: None,
                    delegate_creation_mode: None,
                });
            }
        }

        // Guarantee an explicit human acceptance gate in extracted workflow drafts (`A180`, `A184`)!
        if !steps.iter().any(|s| s.kind == "human_confirm") {
            let sid = format!("step_{}", steps.len() + 1);
            steps.push(WorkflowStep {
                id: sid,
                kind: "human_confirm".to_string(),
                title: "用户验收与确认".to_string(),
                subtitle: "每次新周期运行重新由你验收确认".to_string(),
                prompt: Some("核验本次统计口径与草稿，确认后归档交付".to_string()),
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: Some("仅传入当次确认版本".to_string()),
                condition_mode: None,
                routes: None,
                parallel_branches: None,
                confirm_actions: Some(vec![WorkflowConfirmAction {
                    id: "act_accept_deliver".to_string(),
                    label: "验收并输出汇报".to_string(),
                    hint: "确认本次结果并留痕".to_string(),
                    default_checked: true,
                    external: Some(false),
                }]),
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            });
        }

        Ok((first_title, steps))
    })?;

    let now = now_epoch();
    let now_ms = (now * 1000.0) as i64;
    let draft_id = uid("wfdraft");
    let wf_name = input
        .draft_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{title_hint}流程"));
    let desc = input
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "从 {} 项已验收任务提炼的可复用流程（保留核验与人工验收，新运行重新绑定输入）",
                order_ids.len()
            )
        });
    let proposed_def = WorkflowDefinition {
        id: uid("wf"),
        space_id: space_id.clone(),
        name: wf_name.clone(),
        description: desc.clone(),
        icon: "spark".to_string(),
        tag: "AI 提炼".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: Some("inherit".to_string()),
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps: distilled_steps.clone(),
        last_run_summary: None,
        last_run_tone: None,
        updated_at: now_ms,
    };

    let draft = WorkflowEvolutionDraft {
        id: draft_id,
        space_id: space_id.clone(),
        kind: input
            .kind
            .unwrap_or_else(|| {
                if order_ids.len() > 1 {
                    "pattern_suggestion".to_string()
                } else {
                    "extract_from_task".to_string()
                }
            }),
        source_order_ids: order_ids.clone(),
        target_workflow_id: None,
        base_version: 0,
        draft_revision: 1,
        name: wf_name,
        source_summary: format!("提炼自 {} 项验收通过的历史任务", order_ids.len()),
        description: desc,
        step_count: distilled_steps.len(),
        steps: distilled_steps,
        proposed_definition: proposed_def,
        added_steps: Vec::new(),
        diff_summary: "新建可复用工作流草稿（含核验与人工验收节点）".to_string(),
        status: "pending".to_string(),
        adopted_workflow_id: None,
        adopted_version: None,
        created_at: now,
        updated_at: now,
    };

    db.write_tx(|tx| insert_draft_in_tx(tx, &draft))?;
    Ok(draft)
}

/// Propose an upgrade draft for an existing workflow (`A185`, `A188`–`A190`).
/// Does NOT modify the active workflow until explicitly adopted by the user!
pub fn propose_workflow_upgrade(
    workflows: &WorkflowService,
    db: &Database,
    input: ProposeWorkflowUpgradeInput,
) -> AppResult<WorkflowEvolutionDraft> {
    let space_id = workflows.resolve_space_id(input.space_id.as_deref())?;
    let current = db
        .read_snapshot(|conn| {
            wf_store::get_workflow_in_tx(conn, &space_id, input.target_workflow_id.trim())
        })?
        .ok_or_else(|| {
            AppError::not_found(format!(
                "Target workflow `{}` not found in space `{space_id}`",
                input.target_workflow_id
            ))
        })?;

    let mut proposed = input.proposed_definition.unwrap_or_else(|| current.clone());
    if !input.added_steps.is_empty() {
        apply_upgrade_step_deltas(&mut proposed.steps, &input.added_steps);
    }

    let now = now_epoch();
    let draft = WorkflowEvolutionDraft {
        id: uid("wfupg"),
        space_id: space_id.clone(),
        kind: "upgrade_existing".to_string(),
        source_order_ids: input.source_order_ids,
        target_workflow_id: Some(current.id.clone()),
        base_version: current.version,
        draft_revision: 1,
        name: format!("{}（建议升级）", current.name),
        source_summary: format!("基于工作流「{}」v{} 提出的持续改进建议", current.name, current.version),
        description: input.diff_summary.clone(),
        step_count: proposed.steps.len(),
        steps: proposed.steps.clone(),
        proposed_definition: proposed,
        added_steps: input.added_steps,
        diff_summary: input.diff_summary,
        status: "pending".to_string(),
        adopted_workflow_id: None,
        adopted_version: None,
        created_at: now,
        updated_at: now,
    };

    db.write_tx(|tx| insert_draft_in_tx(tx, &draft))?;
    Ok(draft)
}

/// Reorder or edit steps inside a pending draft with optimistic `expected_draft_revision` CAS (`A184`).
/// Recalculates ONLY affected step bindings and rejects late-arriving stale analysis payloads!
pub fn update_workflow_draft_steps(
    workflows: &WorkflowService,
    db: &Database,
    input: UpdateWorkflowDraftStepsInput,
) -> AppResult<UpdateWorkflowDraftStepsResult> {
    let space_id = workflows.resolve_space_id(input.space_id.as_deref())?;
    let now = now_epoch();
    let (updated_draft, old_steps, affected_ids) = db.write_tx(|tx| {
        let mut draft = get_draft_in_tx(tx, &space_id, input.draft_id.trim())?.ok_or_else(|| {
            AppError::not_found(format!("Workflow draft `{}` not found", input.draft_id))
        })?;
        if draft.status != "pending" {
            return Err(AppError::conflict(format!(
                "workflow.draft_not_pending:Draft `{}` is already `{}`",
                draft.id, draft.status
            )));
        }
        if draft.draft_revision != input.expected_draft_revision {
            return Err(AppError::conflict(format!(
                "workflow.draft_revision_conflict:expected={},actual={}",
                input.expected_draft_revision, draft.draft_revision
            )));
        }

        let old_steps = draft.steps.clone();
        let old_ids: Vec<String> = draft.steps.iter().map(|s| s.id.clone()).collect();
        let new_ids: Vec<String> = input.steps.iter().map(|s| s.id.clone()).collect();
        let mut affected = Vec::new();
        for (idx, sid) in new_ids.iter().enumerate() {
            let old_pred = old_ids
                .iter()
                .position(|x| x == sid)
                .and_then(|p| if p > 0 { old_ids.get(p - 1) } else { None });
            let new_pred = if idx > 0 { new_ids.get(idx - 1) } else { None };
            if old_pred != new_pred {
                affected.push(sid.clone());
            }
        }

        draft.steps = input.steps.clone();
        draft.step_count = input.steps.len();
        draft.proposed_definition.steps = input.steps.clone();
        draft.draft_revision += 1;
        draft.updated_at = now;

        let def_json = serde_json::to_string(&draft.proposed_definition)
            .map_err(|e| AppError::internal(format!("Failed to serialize draft def: {e}")))?;
        tx.execute(
            "UPDATE one_workflow_drafts
             SET proposed_definition_json = ?3, draft_revision = ?4, updated_at = ?5
             WHERE space_id = ?1 AND draft_id = ?2",
            params![space_id, draft.id, def_json, draft.draft_revision, now],
        )?;
        Ok((draft, old_steps, affected))
    })?;

    let binding_report = analyze_workflow_bindings(
        &updated_draft.proposed_definition,
        &[],
        &BTreeMap::new(),
        Some(&old_steps),
    );
    Ok(UpdateWorkflowDraftStepsResult {
        draft: updated_draft,
        binding_report,
        affected_step_ids: affected_ids,
    })
}

/// Dismiss/ignore a pending draft without modifying any active workflow (`A188`).
pub fn dismiss_workflow_draft(
    workflows: &WorkflowService,
    db: &Database,
    space_id: Option<&str>,
    draft_id: &str,
) -> AppResult<WorkflowEvolutionDraft> {
    let space = workflows.resolve_space_id(space_id)?;
    let now = now_epoch();
    db.write_tx(|tx| {
        let mut draft = get_draft_in_tx(tx, &space, draft_id.trim())?.ok_or_else(|| {
            AppError::not_found(format!("Workflow draft `{draft_id}` not found"))
        })?;
        draft.status = "dismissed".to_string();
        draft.updated_at = now;
        tx.execute(
            "UPDATE one_workflow_drafts SET status = 'dismissed', updated_at = ?3
             WHERE space_id = ?1 AND draft_id = ?2",
            params![space, draft.id, now],
        )?;
        Ok(draft)
    })
}

pub fn list_workflow_drafts(
    workflows: &WorkflowService,
    db: &Database,
    space_id: Option<&str>,
    status_filter: Option<&str>,
) -> AppResult<Vec<WorkflowEvolutionDraft>> {
    let space = workflows.resolve_space_id(space_id)?;
    db.read_snapshot(|conn| list_drafts_in_tx(conn, &space, status_filter))
}

/// Adopt a pending workflow draft (either creating a new published workflow or upgrading an existing
/// workflow with live rebase, pre-switch binding compatibility checks, idempotency, and atomic commit).
/// Covers `A180`, `A184`, `A185`, `A189`, `A190`.
pub fn adopt_workflow_draft(
    workflows: &WorkflowService,
    db: &Database,
    input: AdoptWorkflowDraftInput,
) -> AppResult<AdoptWorkflowDraftResult> {
    let space_id = workflows.resolve_space_id(input.space_id.as_deref())?;
    let req_id_clean = input
        .adoption_request_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    // 1. Check idempotency by `adoption_request_id` OR already-adopted draft (`A185`, `A189`)!
    if let Some(ref rid) = req_id_clean {
        if let Some(prev) =
            db.read_snapshot(|conn| find_draft_by_adopt_req_in_tx(conn, &space_id, rid))?
        {
            if let Some(ref wf_id) = prev.adopted_workflow_id {
                if let Some(wf) =
                    db.read_snapshot(|conn| wf_store::get_workflow_in_tx(conn, &space_id, wf_id))?
                {
                    return Ok(AdoptWorkflowDraftResult {
                        draft: prev,
                        workflow: wf,
                        newly_adopted: false,
                        rebased_over_user_edits: false,
                        workflow_runs_started: 0,
                        schedules_created: 0,
                    });
                }
            }
        }
    }

    let now = now_epoch();
    let now_ms = (now * 1000.0) as i64;

    let result = db.write_tx(|tx| {
        let mut draft = get_draft_in_tx(tx, &space_id, input.draft_id.trim())?.ok_or_else(|| {
            AppError::not_found(format!("Workflow draft `{}` not found", input.draft_id))
        })?;

        if draft.status == "adopted" {
            if let Some(ref wf_id) = draft.adopted_workflow_id {
                if let Some(wf) = wf_store::get_workflow_in_tx(tx, &space_id, wf_id)? {
                    return Ok(AdoptWorkflowDraftResult {
                        draft,
                        workflow: wf,
                        newly_adopted: false,
                        rebased_over_user_edits: false,
                        workflow_runs_started: 0,
                        schedules_created: 0,
                    });
                }
            }
        }
        if draft.status == "dismissed" {
            return Err(AppError::conflict("workflow.draft_already_dismissed"));
        }

        let (mut candidate_wf, rebased) = if let Some(ref target_id) = draft.target_workflow_id {
            let current = wf_store::get_workflow_in_tx(tx, &space_id, target_id)?.ok_or_else(|| {
                AppError::not_found(format!("Target workflow `{target_id}` not found"))
            })?;
            let mut next = if current.version > draft.base_version && !draft.added_steps.is_empty() {
                // A185: Rebase delta steps onto latest workflow so user edits are NEVER overwritten!
                let mut merged = current.clone();
                apply_upgrade_step_deltas(&mut merged.steps, &draft.added_steps);
                merged
            } else if current.version > draft.base_version {
                // Preserve user's latest top-level metadata & edits while merging any genuinely new steps
                let mut merged = current.clone();
                let cur_ids: BTreeSet<String> =
                    merged.steps.iter().map(|s| s.id.clone()).collect();
                for prop_step in &draft.proposed_definition.steps {
                    if !cur_ids.contains(&prop_step.id) {
                        merged.steps.push(prop_step.clone());
                    }
                }
                merged
            } else {
                let mut prop = draft.proposed_definition.clone();
                prop.id = current.id.clone();
                prop.space_id = space_id.clone();
                // Preserve existing schedule flags & account bindings (`A189`)
                prop.schedule_enabled = current.schedule_enabled;
                prop.schedule_summary = current.schedule_summary.clone();
                prop.account_bindings = current.account_bindings.clone();
                prop
            };
            next.version = current.version + 1;
            next.updated_at = now_ms;
            (next, current.version > draft.base_version)
        } else {
            let mut created = draft.proposed_definition.clone();
            created.space_id = space_id.clone();
            created.lifecycle = Some("ready".to_string());
            created.chat_callable = true;
            created.schedule_enabled = false;
            created.schedule_summary = None;
            created.version = 1;
            created.updated_at = now_ms;
            (created, false)
        };

        // Pre-Switch Compatibility & Binding Gate (`A190`):
        // Validate both DAG compilation AND upstream-to-downstream input mapping compatibility
        // BEFORE touching `one_workflows`, leaving the previous version 100% intact on error!
        validate_upgrade_step_compatibility(&candidate_wf)?;
        let _ = compile_workflow(&candidate_wf, None, None)?;
        let _ = analyze_workflow_bindings(&candidate_wf, &[], &BTreeMap::new(), None);

        // Atomic commit of workflow definition + draft adoption record (`A190`)!
        candidate_wf.updated_at = now_ms;
        wf_store::upsert_workflow_in_tx(tx, &candidate_wf)?;

        draft.status = "adopted".to_string();
        draft.adopted_workflow_id = Some(candidate_wf.id.clone());
        draft.adopted_version = Some(candidate_wf.version);
        draft.updated_at = now;
        tx.execute(
            "UPDATE one_workflow_drafts
             SET status = 'adopted',
                 adopted_workflow_id = ?3,
                 adopted_version = ?4,
                 adoption_request_id = COALESCE(?5, adoption_request_id),
                 updated_at = ?6
             WHERE space_id = ?1 AND draft_id = ?2",
            params![
                space_id,
                draft.id,
                candidate_wf.id,
                candidate_wf.version,
                req_id_clean,
                now
            ],
        )?;

        Ok(AdoptWorkflowDraftResult {
            draft,
            workflow: candidate_wf,
            newly_adopted: true,
            rebased_over_user_edits: rebased,
            workflow_runs_started: 0,
            schedules_created: 0,
        })
    })?;

    if result.newly_adopted {
        workflows.notify_tools_changed();
    }
    Ok(result)
}

/// Validate that every step's declared upstream mapping requirements (`requires:<step_id>` or
/// `expects:<output_key>`) are satisfied by an active upstream step in `wf` (`A190`).
fn validate_upgrade_step_compatibility(wf: &WorkflowDefinition) -> AppResult<()> {
    let mut seen_upstream_ids = BTreeSet::new();
    for step in &wf.steps {
        if let Some(ref hint) = step.input_hint {
            let trimmed = hint.trim();
            if let Some(req_target) = trimmed.strip_prefix("requires:") {
                let req_id = req_target.trim();
                if !req_id.is_empty() && !seen_upstream_ids.contains(req_id) {
                    return Err(AppError::with_detail(
                        "workflow.upgrade_incompatible_binding",
                        format!(
                            "Step `{}` requires upstream output `{}` which is not mapped before it",
                            step.id, req_id
                        ),
                    ));
                }
            }
            if trimmed.contains("unmapped:") || trimmed.contains("broken_binding:") {
                return Err(AppError::with_detail(
                    "workflow.upgrade_incompatible_binding",
                    format!("Step `{}` has incompatible upstream mapping: {}", step.id, trimmed),
                ));
            }
        }
        seen_upstream_ids.insert(step.id.clone());
    }
    Ok(())
}

fn apply_upgrade_step_deltas(
    steps: &mut Vec<WorkflowStep>,
    deltas: &[WorkflowUpgradeStepDelta],
) {
    for delta in deltas {
        if steps.iter().any(|s| s.id == delta.step.id) {
            continue;
        }
        if let Some(ref before_id) = delta.insert_before_step_id {
            if let Some(pos) = steps.iter().position(|s| &s.id == before_id) {
                steps.insert(pos, delta.step.clone());
                continue;
            }
        }
        if let Some(ref after_id) = delta.insert_after_step_id {
            if let Some(pos) = steps.iter().position(|s| &s.id == after_id) {
                steps.insert(pos + 1, delta.step.clone());
                continue;
            }
        }
        steps.push(delta.step.clone());
    }
}

fn insert_draft_in_tx(conn: &Connection, draft: &WorkflowEvolutionDraft) -> AppResult<()> {
    let orders_json = serde_json::to_string(&draft.source_order_ids)
        .map_err(|e| AppError::internal(format!("Failed to serialize source_order_ids: {e}")))?;
    let def_json = serde_json::to_string(&draft.proposed_definition)
        .map_err(|e| AppError::internal(format!("Failed to serialize proposed_definition: {e}")))?;
    let deltas_json = serde_json::to_string(&draft.added_steps)
        .map_err(|e| AppError::internal(format!("Failed to serialize added_steps: {e}")))?;
    conn.execute(
        "INSERT INTO one_workflow_drafts (
            draft_id, space_id, kind, source_order_ids_json, target_workflow_id,
            base_version, draft_revision, name, source_summary, description,
            proposed_definition_json, added_steps_json, diff_summary, status,
            adopted_workflow_id, adopted_version, adoption_request_id, created_at, updated_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9, ?10,
            ?11, ?12, ?13, ?14,
            ?15, ?16, NULL, ?17, ?18
         )",
        params![
            draft.id,
            draft.space_id,
            draft.kind,
            orders_json,
            draft.target_workflow_id,
            draft.base_version,
            draft.draft_revision,
            draft.name,
            draft.source_summary,
            draft.description,
            def_json,
            deltas_json,
            draft.diff_summary,
            draft.status,
            draft.adopted_workflow_id,
            draft.adopted_version,
            draft.created_at,
            draft.updated_at,
        ],
    )?;
    Ok(())
}

fn get_draft_in_tx(
    conn: &Connection,
    space_id: &str,
    draft_id: &str,
) -> AppResult<Option<WorkflowEvolutionDraft>> {
    conn.query_row(
        "SELECT draft_id, space_id, kind, source_order_ids_json, target_workflow_id,
                base_version, draft_revision, name, source_summary, description,
                proposed_definition_json, added_steps_json, diff_summary, status,
                adopted_workflow_id, adopted_version, created_at, updated_at
         FROM one_workflow_drafts
         WHERE space_id = ?1 AND draft_id = ?2",
        params![space_id, draft_id],
        decode_draft_row,
    )
    .optional()
    .map_err(AppError::from)
}

fn find_draft_by_adopt_req_in_tx(
    conn: &Connection,
    space_id: &str,
    adoption_request_id: &str,
) -> AppResult<Option<WorkflowEvolutionDraft>> {
    conn.query_row(
        "SELECT draft_id, space_id, kind, source_order_ids_json, target_workflow_id,
                base_version, draft_revision, name, source_summary, description,
                proposed_definition_json, added_steps_json, diff_summary, status,
                adopted_workflow_id, adopted_version, created_at, updated_at
         FROM one_workflow_drafts
         WHERE space_id = ?1 AND adoption_request_id = ?2",
        params![space_id, adoption_request_id],
        decode_draft_row,
    )
    .optional()
    .map_err(AppError::from)
}

fn list_drafts_in_tx(
    conn: &Connection,
    space_id: &str,
    status_filter: Option<&str>,
) -> AppResult<Vec<WorkflowEvolutionDraft>> {
    let mut out = Vec::new();
    if let Some(st) = status_filter.map(str::trim).filter(|s| !s.is_empty()) {
        let mut stmt = conn.prepare(
            "SELECT draft_id, space_id, kind, source_order_ids_json, target_workflow_id,
                    base_version, draft_revision, name, source_summary, description,
                    proposed_definition_json, added_steps_json, diff_summary, status,
                    adopted_workflow_id, adopted_version, created_at, updated_at
             FROM one_workflow_drafts
             WHERE space_id = ?1 AND status = ?2
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id, st], decode_draft_row)?;
        for r in rows {
            out.push(r?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT draft_id, space_id, kind, source_order_ids_json, target_workflow_id,
                    base_version, draft_revision, name, source_summary, description,
                    proposed_definition_json, added_steps_json, diff_summary, status,
                    adopted_workflow_id, adopted_version, created_at, updated_at
             FROM one_workflow_drafts
             WHERE space_id = ?1
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id], decode_draft_row)?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

fn decode_draft_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowEvolutionDraft> {
    let orders_raw: String = row.get(3)?;
    let def_raw: String = row.get(10)?;
    let deltas_raw: String = row.get(11)?;
    let source_order_ids: Vec<String> = serde_json::from_str(&orders_raw).unwrap_or_default();
    let proposed_definition: WorkflowDefinition = serde_json::from_str(&def_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let added_steps: Vec<WorkflowUpgradeStepDelta> =
        serde_json::from_str(&deltas_raw).unwrap_or_default();
    let steps = proposed_definition.steps.clone();
    Ok(WorkflowEvolutionDraft {
        id: row.get(0)?,
        space_id: row.get(1)?,
        kind: row.get(2)?,
        source_order_ids,
        target_workflow_id: row.get(4)?,
        base_version: row.get(5)?,
        draft_revision: row.get(6)?,
        name: row.get(7)?,
        source_summary: row.get(8)?,
        description: row.get(9)?,
        step_count: steps.len(),
        steps,
        proposed_definition,
        added_steps,
        diff_summary: row.get(12)?,
        status: row.get(13)?,
        adopted_workflow_id: row.get(14)?,
        adopted_version: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

/// Strip concrete run-specific dates (`YYYY-MM-DD`, `YYYY/MM/DD`) and quarter tokens (`Q1`–`Q4`)
/// when distilling reusable workflow steps from historical delivered tasks (`A180`).
fn strip_historical_run_tokens(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Detect `YYYY-MM-DD` or `YYYY/MM/DD` (10 ASCII chars)
        if i + 10 <= chars.len()
            && chars[i..i + 4].iter().all(|c| c.is_ascii_digit())
            && (chars[i + 4] == '-' || chars[i + 4] == '/')
            && chars[i + 5..i + 7].iter().all(|c| c.is_ascii_digit())
            && chars[i + 7] == chars[i + 4]
            && chars[i + 8..i + 10].iter().all(|c| c.is_ascii_digit())
        {
            i += 10;
            continue;
        }
        // Detect standalone `Q1`..`Q4` marker (case-insensitive)
        if i + 2 <= chars.len()
            && matches!(chars[i], 'Q' | 'q')
            && matches!(chars[i + 1], '1' | '2' | '3' | '4')
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
            && (i + 2 == chars.len() || !chars[i + 2].is_ascii_alphanumeric())
        {
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = collapsed.trim();
    if cleaned.is_empty() {
        raw.trim().to_string()
    } else {
        cleaned.to_string()
    }
}
