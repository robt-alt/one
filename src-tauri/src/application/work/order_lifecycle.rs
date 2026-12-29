use serde_json::{json, Map, Value};

use crate::application::work::plan_materializer::has_unfinished_predecessors;
use crate::application::work::planner_service::should_run_chief_planning;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::{
    ApprovalPolicy, UpdateWorkOrderMetaInput, WorkOrder, WorkOrderStatus, WorkStageKind,
};
use crate::infra::sqlite::work_repo::WorkRepo;
use crate::shared::error::AppResult;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

/// Action to take when all predecessor orders of a queued downstream `WorkOrder` have settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeupAction {
    /// Downstream order already has materialized stages — transition to `Running` and spawn pipeline.
    LaunchPipeline,
    /// Downstream order is `chief_auto` / `squad` with empty stages — trigger async planning + materialization.
    PlanAndLaunch,
}

/// Distill a concise parent-rollup conclusion card from a delivered child `WorkOrder`.
pub fn build_child_rollup_entry(child: &WorkOrder) -> Value {
    let unit_summary = child
        .stages
        .iter()
        .rev()
        .flat_map(|st| st.units.iter().rev())
        .map(|u| u.summary.trim())
        .find(|s| !s.is_empty());
    let raw_summary = if !child.parent_summary.trim().is_empty() {
        child.parent_summary.trim()
    } else if let Some(s) = unit_summary {
        s
    } else if !child.delivery_summary.trim().is_empty() {
        child.delivery_summary.trim()
    } else {
        child.title.trim()
    };
    let summary = take_chars(raw_summary, 400);
    let artifact_count: usize = child
        .stages
        .iter()
        .filter(|st| st.stage_kind == WorkStageKind::Produce)
        .flat_map(|st| st.units.iter())
        .map(|u| u.latest_artifacts.len())
        .sum();

    json!({
        "childOrderId": child.id,
        "childTitle": child.title.trim(),
        "status": child.status.as_str(),
        "summary": summary,
        "artifactCount": artifact_count,
        "deliveredAt": now_epoch(),
    })
}

/// Idempotently record a delivered child's distilled conclusion into its parent order's
/// `task_meta_json["childRollups"]` without injecting raw execution logs into the parent context.
pub fn record_child_rollup_on_parent(
    work_repo: &WorkRepo,
    child: &WorkOrder,
) -> AppResult<Option<WorkOrder>> {
    let parent_id = child.parent_order_id.trim();
    if parent_id.is_empty() || parent_id == child.id {
        return Ok(None);
    }
    let Some(parent) = work_repo.get_order(parent_id)? else {
        return Ok(None);
    };

    let entry = build_child_rollup_entry(child);
    let mut rollups: Vec<Value> = parent
        .task_meta
        .get("childRollups")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if let Some(existing) = rollups.iter_mut().find(|item| {
        item.get("childOrderId")
            .and_then(|v| v.as_str())
            .map(|id| id == child.id)
            .unwrap_or(false)
    }) {
        *existing = entry;
    } else {
        rollups.push(entry);
    }

    let mut patch = Map::new();
    patch.insert("childRollups".to_string(), Value::Array(rollups));
    work_repo.update_order_meta(
        &parent.id,
        &UpdateWorkOrderMetaInput {
            task_meta_patch: Some(patch),
            ..Default::default()
        },
    )
}

/// When a fractal parent order (`stages.is_empty()` and `status == Running`) has at least one child
/// and ALL of its direct children have reached a terminal state (`Delivered` or `Cancelled`),
/// transition the parent to `ReadyToDeliver` with an aggregated summary from its child rollups.
/// Returns `Some((updated_parent, should_auto_deliver))`.
pub fn check_parent_all_children_settled(
    work_repo: &WorkRepo,
    parent_order_id: &str,
) -> AppResult<Option<(WorkOrder, bool)>> {
    let pid = parent_order_id.trim();
    if pid.is_empty() {
        return Ok(None);
    }
    let Some(parent) = work_repo.get_order(pid)? else {
        return Ok(None);
    };
    if !parent.stages.is_empty() || parent.status != WorkOrderStatus::Running {
        return Ok(None);
    }
    let all_orders = work_repo.list_orders()?;
    let children: Vec<&WorkOrder> = all_orders
        .iter()
        .filter(|o| o.parent_order_id.trim() == pid && o.id != pid)
        .collect();
    if children.is_empty() {
        return Ok(None);
    }
    let all_terminal = children.iter().all(|c| {
        matches!(
            c.status,
            WorkOrderStatus::Delivered | WorkOrderStatus::Cancelled
        )
    });
    if !all_terminal {
        return Ok(None);
    }

    let summary_lines: Vec<String> = children
        .iter()
        .map(|c| {
            let body = parent
                .task_meta
                .get("childRollups")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter().find(|item| {
                        item.get("childOrderId").and_then(|x| x.as_str()) == Some(c.id.as_str())
                    })
                })
                .and_then(|item| item.get("summary").and_then(|x| x.as_str()))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if !c.delivery_summary.trim().is_empty() {
                        c.delivery_summary.trim()
                    } else {
                        c.status.as_str()
                    }
                });
            format!("{}: {}", c.title.trim(), take_chars(body.trim(), 160))
        })
        .collect();
    let aggregated_summary = summary_lines.join(" · ");

    work_repo.update_order_state(
        pid,
        &WorkOrderStatus::ReadyToDeliver,
        parent.current_stage_index,
        parent.rework_count,
        Some(&aggregated_summary),
    )?;
    let should_auto_deliver = parent.approval_policy == ApprovalPolicy::FullAuto;
    let updated = work_repo.get_order(pid)?;
    Ok(updated.map(|o| (o, should_auto_deliver)))
}

/// Build a concise handoff summary from settled predecessor `WorkOrder`s (`depends_on_order_ids`)
/// so a dependent child order receives upstream conclusions & changed file paths cleanly on Stage 0.
pub fn build_predecessors_handoff_summary(
    work_repo: &WorkRepo,
    dep_ids: &[String],
    locale: PromptLocale,
) -> String {
    let mut blocks = Vec::new();
    for raw_id in dep_ids {
        let did = raw_id.trim();
        if did.is_empty() {
            continue;
        }
        let Ok(Some(dep)) = work_repo.get_order(did) else {
            continue;
        };
        let rollup = build_child_rollup_entry(&dep);
        let summary = rollup
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let files: Vec<String> = dep
            .stages
            .iter()
            .filter(|st| st.stage_kind == WorkStageKind::Produce)
            .flat_map(|st| st.units.iter())
            .flat_map(|u| u.latest_artifacts.iter())
            .map(|a| a.relative_path.clone())
            .take(12)
            .collect();
        let line = match locale {
            PromptLocale::ZhCn => {
                if files.is_empty() {
                    format!("- 前置子任务「{}」({})：{}", dep.title.trim(), dep.status.as_str(), summary)
                } else {
                    format!(
                        "- 前置子任务「{}」({})：{} | 已交付文件：{}",
                        dep.title.trim(),
                        dep.status.as_str(),
                        summary,
                        files.join(", ")
                    )
                }
            }
            PromptLocale::EnUs => {
                if files.is_empty() {
                    format!("- Predecessor \"{}\" ({}): {}", dep.title.trim(), dep.status.as_str(), summary)
                } else {
                    format!(
                        "- Predecessor \"{}\" ({}): {} | Delivered files: {}",
                        dep.title.trim(),
                        dep.status.as_str(),
                        summary,
                        files.join(", ")
                    )
                }
            }
        };
        blocks.push(line);
    }
    blocks.join("\n")
}

/// Find every queued (`PendingApproval`) downstream order that depended on `settled_order_id`
/// and now has ALL of its `depends_on_order_ids` settled (`Delivered` or `Cancelled`).
/// Pure human-only orders (`human_member`) are never auto-launched as local AI work.
pub fn find_ready_dependent_orders(
    work_repo: &WorkRepo,
    settled_order_id: &str,
) -> AppResult<Vec<(WorkOrder, WakeupAction)>> {
    let settled_id = settled_order_id.trim();
    if settled_id.is_empty() {
        return Ok(Vec::new());
    }
    let all_orders = work_repo.list_orders()?;
    let mut ready = Vec::new();
    for ord in all_orders {
        if ord.id == settled_id || ord.status != WorkOrderStatus::PendingApproval {
            continue;
        }
        if !ord
            .depends_on_order_ids
            .iter()
            .any(|dep| dep.trim() == settled_id)
        {
            continue;
        }
        if ord.execution_mode.eq_ignore_ascii_case("human_member") {
            continue;
        }
        if has_unfinished_predecessors(work_repo, &ord.depends_on_order_ids)? {
            continue;
        }
        if !ord.stages.is_empty() {
            ready.push((ord, WakeupAction::LaunchPipeline));
        } else if should_run_chief_planning(&ord.execution_mode) {
            ready.push((ord, WakeupAction::PlanAndLaunch));
        }
    }
    Ok(ready)
}
