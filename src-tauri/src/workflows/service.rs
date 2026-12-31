use std::collections::BTreeMap;
use std::sync::Arc;

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{EngineAction, EngineCommand};
use crate::execution::store::{self as exec_store, RunSnapshot};
use crate::execution::wire::{
    Answer, ConfigSource, ExecutionStatus, MaterialVersion, NodeSpec, PlanDecision, Recovery,
    RecoveryMode, RunConfig, WaitScope, WorkflowSettings, V1,
};
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::workflows::compiler::compile_workflow;
use crate::workflows::model::{
    StartWorkflowRunInput, SubmitWorkflowConfirmInput, WorkflowDefinition, WorkflowRun,
    WorkflowRunConfirmAction, WorkflowRunConfirmPayload, WorkflowRunStepProgress, WorkflowStep,
};
use crate::workflows::store::{self, WorkflowRunMetaRow};

/// Maximum cross-event / workflow-to-workflow recursion depth (finalized P0/P3 engineering default).
pub const MAX_EVENT_HOPS: u32 = 8;

#[derive(Clone)]
pub struct WorkflowService {
    db: Database,
    engine: Arc<ExecutionEngine>,
}

impl WorkflowService {
    pub fn new(db: Database, engine: Arc<ExecutionEngine>) -> Self {
        Self { db, engine }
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

    pub fn save_workflow(&self, mut wf: WorkflowDefinition) -> AppResult<WorkflowDefinition> {
        if wf.id.trim().is_empty() {
            wf.id = uid("wf");
        }
        if wf.space_id.trim().is_empty() {
            wf.space_id = self.resolve_space_id(None)?;
        }
        if wf.name.trim().is_empty() {
            wf.name = "未命名工作流".to_string();
        }
        if wf.updated_at <= 0 {
            wf.updated_at = now_ms();
        }
        self.db.write_tx(|tx| store::upsert_workflow_in_tx(tx, &wf))?;
        Ok(wf)
    }

    pub fn publish_workflow(
        &self,
        space_id: Option<&str>,
        workflow_id: &str,
    ) -> AppResult<WorkflowDefinition> {
        let space = self.resolve_space_id(space_id)?;
        let now = now_ms();
        self.db.write_tx(|tx| {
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
        })
    }

    pub fn delete_workflow(&self, space_id: Option<&str>, workflow_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        self.db
            .write_tx(|tx| store::delete_workflow_in_tx(tx, &space, workflow_id))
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

        let compiled = compile_workflow(&wf, input.partial.as_ref(), input.initial_input.as_deref())?;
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

        let harness_label = if wf.harness_policy == "follow_global" || wf.harness_policy.trim().is_empty() {
            "One Core（跟随全局底座）".to_string()
        } else {
            wf.harness_policy.clone()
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
                source: ConfigSource::Workflow,
                mode: RecoveryMode::Manual,
            },
            workflow: Some(WorkflowSettings {
                definition_version: wf.version,
                source: ConfigSource::Workflow,
                harness: wf.harness_policy.clone(),
                model: String::new(),
                reasoning_effort: None,
            }),
            max_total_reopens: Some(6),
            max_repairs_per_run: Some(3),
        };

        // 1. Submit compiled DAG to the shared business-agnostic `ExecutionEngine`
        self.engine.execute_command(EngineCommand {
            request_id: uid("req"),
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

        // 2. Record 1:1 thin business metadata row referencing `execution_runs(run_id)`
        let meta = self.db.write_tx(|tx| {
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

    /// Answer an open `WaitScope::Approval` human confirmation gate and resume downstream steps.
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

        let wait = snap
            .open_waits
            .iter()
            .find(|w| matches!(w.scope, WaitScope::Approval { .. }))
            .ok_or_else(|| {
                AppError::with_detail(
                    "workflow.no_pending_approval",
                    "No open human confirmation gate on this workflow run",
                )
            })?;

        let material_set_id = match &wait.scope {
            WaitScope::Approval {
                material_set_id, ..
            } => material_set_id.clone(),
            _ => None,
        };

        let mut materials = BTreeMap::new();
        materials.insert(
            "result".to_string(),
            MaterialVersion {
                resource_kind: "human_confirmation".to_string(),
                resource_id: format!("confirm:{run_id}"),
                version: format!("rev_{}", snap.run.revision + 1),
                unit_id: wait.node_id.clone(),
                origin: None,
                verification_ids: Vec::new(),
            },
        );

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
                    action: "approve".to_string(),
                    revision: snap.run.revision,
                    materials,
                    feedback: Some(payload.draft_body.clone()),
                    decision_id: None,
                    material_set_id,
                },
            },
        })?;

        let now = now_ms();
        self.db.write_tx(|tx| {
            store::update_workflow_run_override_in_tx(tx, &space, run_id, &payload, now)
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
        }

        self.get_workflow_run(Some(&space), run_id)?
            .ok_or_else(|| AppError::internal("Workflow run disappeared after cancel"))
    }

    pub fn discard_workflow_run(&self, space_id: Option<&str>, run_id: &str) -> AppResult<bool> {
        let space = self.resolve_space_id(space_id)?;
        let _ = self.cancel_workflow_run(Some(&space), run_id);
        self.db
            .write_tx(|tx| store::delete_workflow_run_in_tx(tx, &space, run_id))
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
    let approval_wait = snap
        .open_waits
        .iter()
        .find(|w| matches!(w.scope, WaitScope::Approval { .. }));

    let status = if interrupted_wait.is_some() {
        "interrupted"
    } else if approval_wait.is_some() {
        "awaiting_confirm"
    } else {
        match snap.run.status {
            ExecutionStatus::Completed => "completed",
            ExecutionStatus::Cancelled => "cancelled",
            ExecutionStatus::Failed => "interrupted",
            ExecutionStatus::Queued
            | ExecutionStatus::Running
            | ExecutionStatus::Waiting
            | ExecutionStatus::Paused => "running",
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
    for att in &snap.attempts {
        if let Some(ref res) = att.result {
            if !res.summary.trim().is_empty() {
                latest_summary_by_node.insert(att.node_id.clone(), res.summary.clone());
            }
        }
    }

    let mut steps = Vec::with_capacity(snap.plan.nodes.len());
    let mut interrupted_at_step_title = None;
    let mut skipped_branch_note = None;

    for plan_node in &snap.plan.nodes {
        let nr = snap.nodes.get(&plan_node.node_id);
        let raw_status = nr.map(|n| n.status.as_str()).unwrap_or("unready");
        let is_cond = matches!(
            &plan_node.spec,
            NodeSpec::Tool(t) if t.capability_id == "builtin:condition_eval"
        );

        let (step_status, step_meta) = if interrupted_node_ids.contains(&plan_node.node_id)
            || raw_status == "failed"
        {
            if interrupted_at_step_title.is_none() {
                interrupted_at_step_title = Some(plan_node.title.clone());
            }
            ("interrupted".to_string(), Some("已中断".to_string()))
        } else if approval_wait
            .and_then(|w| w.node_id.as_deref())
            == Some(plan_node.node_id.as_str())
        {
            ("awaiting_confirm".to_string(), Some("等待中".to_string()))
        } else if raw_status == "completed" {
            if is_cond {
                if let NodeSpec::Tool(t) = &plan_node.spec {
                    skipped_branch_note = Some(format!("已命中分支：{}", t.operation));
                }
                ("branch_matched".to_string(), Some("已命中".to_string()))
            } else {
                ("done".to_string(), Some("已完成".to_string()))
            }
        } else if raw_status == "skipped" {
            ("skipped".to_string(), Some("已跳过".to_string()))
        } else if raw_status == "running" {
            ("pending".to_string(), Some("执行中".to_string()))
        } else {
            ("pending".to_string(), None)
        };

        steps.push(WorkflowRunStepProgress {
            step_id: plan_node.node_id.clone(),
            title: plan_node.title.clone(),
            status: step_status,
            meta: step_meta,
        });
    }

    let confirm_payload = if let Some(wait) = approval_wait {
        let node_id = wait.node_id.as_deref().unwrap_or("");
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

        let (draft_title, draft_body, actions) = if let Some(ref ov) = meta.draft_override {
            (ov.draft_title.clone(), ov.draft_body.clone(), ov.actions.clone())
        } else {
            (
                format!("{} · 运行 #{} 草稿", meta.workflow_name, meta.run_number),
                default_body,
                def_actions,
            )
        };

        Some(WorkflowRunConfirmPayload {
            eyebrow: format!("{} · 待你确认", node_title),
            source_note: "由 One 共用执行引擎持久化检查点 · 确认后继续推进下游步骤".to_string(),
            draft_title,
            draft_body,
            actions,
        })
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

    WorkflowRun {
        id: meta.run_id.clone(),
        run_number: meta.run_number,
        space_id: meta.space_id.clone(),
        workflow_id: meta.workflow_id.clone(),
        workflow_name: meta.workflow_name.clone(),
        status: status.to_string(),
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
