use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::task::JoinSet;

use crate::application::work::unit_runner::{
    execute_work_unit, run_parent_synthesis, sandbox_handle_from_unit,
};
use crate::domain::agent::{normalize_role_key, role_label};
use crate::domain::orchestration::directives::{
    extract_handoff_status, render_member_key_mentions, strip_self_directives,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::project_doc::ProjectDoc;
use crate::domain::room::{Room, RoomMember};
use crate::domain::work::decider::{
    decide_after_review_with_blocker, decide_after_stage_complete, decide_scoped_order_completion,
    find_preceding_produce_stage_index, resolve_post_scoped_handoff, ReviewAdvanceDecision,
    ScopedOrderCompletion, StageAdvanceDecision,
};
use crate::domain::work::launch_planner::find_room_review_members;
use crate::domain::work::verdict_parser::{
    aggregate_review_verdicts, parse_review_verdict, ParsedReviewVerdict,
};
use crate::domain::work::{
    IsolationMode, WorkOrder, WorkOrderStatus, WorkStage, WorkStageKind, WorkStageStatus, WorkUnit,
    WorkUnitStatus,
};
use crate::infra::sqlite::work_repo::{NewWorkStageRecord, NewWorkUnitRecord};
use crate::infra::work::registry::find_driver;
use crate::shared::error::AppResult;
use crate::shared::paths::default_workspace_dir;

use super::{ChatReviewVerdictOutcome, RunningPipelineHandle, WorkService};

impl WorkService {
    /// Sandbox Purity Guard: after a `Review` stage runs real tests inside the isolated sandbox,
    /// silently restore each preceding mutating `Produce` unit back to its latest immutable
    /// checkpoint so temporary test logs/caches never leak into final deliverables.
    async fn restore_preceding_sandboxes_to_latest_checkpoint(
        &self,
        order: &WorkOrder,
        prior_stage: &WorkStage,
    ) {
        if order.isolation_mode != IsolationMode::Sandbox {
            return;
        }
        for u in &prior_stage.units {
            if u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                || u.sandbox_path.trim().is_empty()
            {
                continue;
            }
            let Some(latest_cp) = u.checkpoints.last() else {
                continue;
            };
            if latest_cp.ref_token.trim().is_empty() {
                continue;
            }
            let sb_path = PathBuf::from(u.sandbox_path.trim());
            if !sb_path.is_dir() {
                continue;
            }
            let handle = sandbox_handle_from_unit(u, order);
            let ref_token = latest_cp.ref_token.clone();
            let driver_id = u.driver_id.clone();
            let unit_id = u.id.clone();
            let res = tokio::task::spawn_blocking(move || {
                let Some(driver) = find_driver(&driver_id) else {
                    return Ok(());
                };
                driver.restore_checkpoint(&handle, &ref_token)
            })
            .await;
            if let Ok(Err(e)) = res {
                tracing::warn!(
                    "[work:sandbox_purity] failed to restore sandbox for unit={} err={} {}",
                    unit_id,
                    e.code,
                    e.detail
                );
            }
        }
    }

    /// Append a `WorkStageKind::Review` stage for the given room reviewer members to an existing
    /// WorkOrder, pointing at the latest Produce stage's workspace/target directory.
    fn append_auto_review_stage(
        &self,
        order_id: &str,
        order: &WorkOrder,
        reviewers: &[&RoomMember],
        locale: PromptLocale,
    ) -> AppResult<i32> {
        let prod_stage = order
            .stages
            .iter()
            .rev()
            .find(|s| s.stage_kind == WorkStageKind::Produce);
        let (ws_id, target_cwd) = prod_stage
            .and_then(|ps| {
                ps.units
                    .iter()
                    .find(|u| !u.driver_id.eq_ignore_ascii_case("knowledge_doc"))
                    .or_else(|| ps.units.first())
            })
            .map(|u| (u.workspace_id.clone(), u.target_cwd.clone()))
            .unwrap_or_else(|| (order.root_workspace_id.clone(), String::new()));

        let stage_title = match locale {
            PromptLocale::ZhCn => "审查与测试".to_string(),
            PromptLocale::EnUs => "Review & QA".to_string(),
        };
        let units: Vec<NewWorkUnitRecord> = reviewers
            .iter()
            .map(|m| {
                let name = m.effective_name().trim();
                NewWorkUnitRecord {
                    title: if name.is_empty() {
                        m.agent.name.clone()
                    } else {
                        name.to_string()
                    },
                    brief_override: String::new(),
                    workspace_id: ws_id.clone(),
                    target_cwd: target_cwd.clone(),
                    driver_id: String::new(),
                    agent_id: m.agent.id.clone(),
                }
            })
            .collect();
        let stage_rec = NewWorkStageRecord {
            title: stage_title,
            role_key: "review".to_string(),
            stage_kind: WorkStageKind::Review,
            units,
        };
        self.work_repo.append_stage(order_id, &stage_rec)
    }

    /// Resolve the active (non-dissolved) room and dedicated `review`-role members distinct from
    /// the given Produce stage's implementers.
    fn resolve_auto_reviewers_for_stage(
        &self,
        order: &WorkOrder,
        produce_stage: &WorkStage,
    ) -> (Option<Room>, Vec<String>) {
        if order.source_room_id.trim().is_empty() {
            return (None, Vec::new());
        }
        let Ok(Some(room)) = self.room_repo.get(order.source_room_id.trim()) else {
            return (None, Vec::new());
        };
        if room.is_dissolved() {
            return (None, Vec::new());
        }
        let mut excluded: HashSet<String> = produce_stage
            .units
            .iter()
            .map(|u| u.agent_id.clone())
            .collect();
        if !order.parent_agent_id.trim().is_empty() {
            excluded.insert(order.parent_agent_id.trim().to_string());
        }
        let reviewer_ids: Vec<String> = find_room_review_members(&room, &excluded)
            .into_iter()
            .map(|m| m.agent.id.clone())
            .collect();
        (Some(room), reviewer_ids)
    }

    pub(super) fn spawn_pipeline(&self, order_id: String, initial_feedback: Option<String>) {
        // Hold the lock across check -> spawn -> insert so a fast-finishing task can never
        // execute `remove` before `insert` and leave a dead handle blocking future resumes.
        let mut guard = self.running_orders.lock().unwrap_or_else(|e| e.into_inner());
        if guard.contains_key(&order_id) {
            return;
        }

        let svc = self.clone();
        let oid_for_task = order_id.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_for_task = cancel_flag.clone();
        let fut = async move {
            svc.drive_pipeline(&oid_for_task, initial_feedback, cancel_for_task)
                .await;
            svc.running_orders
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&oid_for_task);
        };

        let abort_handle = crate::shared::runtime::spawn_abortable(fut);
        guard.insert(
            order_id,
            RunningPipelineHandle {
                abort: abort_handle,
                cancel: cancel_flag,
            },
        );
    }

    pub(super) fn abort_running_pipeline(&self, order_id: &str) {
        if let Some(entry) = self
            .running_orders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(order_id)
        {
            entry.cancel.store(true, Ordering::Relaxed);
            entry.abort.abort();
        }
        if let Some(hub) = self.interactions.get() {
            hub.cancel_for_order(order_id);
        }
    }

    /// Abort all active in-flight work pipelines cleanly (invoked on app shutdown).
    pub fn abort_all_running(&self) {
        let entries: Vec<RunningPipelineHandle> = self
            .running_orders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        for entry in entries {
            entry.cancel.store(true, Ordering::Relaxed);
            entry.abort.abort();
        }
    }

    async fn drive_pipeline(
        &self,
        order_id: &str,
        mut pending_feedback: Option<String>,
        cancel_flag: Arc<AtomicBool>,
    ) {
        let linked_docs: Vec<ProjectDoc> = match self.work_repo.get_order(order_id) {
            Ok(Some(o)) => {
                let mut docs = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for id in &o.source_doc_ids {
                    if let Ok(Some(doc)) = self.doc_repo.get(*id) {
                        if !doc.is_folder()
                            && doc.is_published()
                            && !doc.is_excluded_from_agent()
                            && seen.insert(doc.id)
                        {
                            docs.push(doc);
                        }
                    }
                }
                if !o.root_workspace_id.trim().is_empty() {
                    if let Ok(core_docs) = self.doc_repo.list_core_by_root(&o.root_workspace_id, 4)
                    {
                        for doc in core_docs {
                            if seen.insert(doc.id) {
                                docs.push(doc);
                            }
                        }
                    }
                }
                docs
            }
            _ => return,
        };

        loop {
            let Ok(Some(order)) = self.work_repo.get_order(order_id) else {
                return;
            };
            if order.status != WorkOrderStatus::Running {
                return;
            }

            let stage_idx = order.current_stage_index.max(0) as usize;
            let Some(stage) = order.stages.get(stage_idx).cloned() else {
                let _ = self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::ReadyToDeliver,
                    stage_idx as i32,
                    order.rework_count,
                    None,
                );
                if let Ok(done_o) = self.get_order(order_id) {
                    self.emit_order_update(&done_o);
                    self.post_room_milestone(&done_o, "ready_to_deliver", "");
                }
                return;
            };

            let _ = self
                .work_repo
                .update_stage_state(&stage.id, &WorkStageStatus::Running, None);
            if let Ok(o) = self.get_order(order_id) {
                self.emit_order_update(&o);
            }

            let prior_stage = if stage.stage_kind == WorkStageKind::Review {
                find_preceding_produce_stage_index(&order.stages, stage_idx)
                    .and_then(|idx| order.stages.get(idx).cloned())
            } else if stage_idx > 0 {
                order.stages.get(stage_idx - 1).cloned()
            } else {
                None
            };

            // Select only units that need execution in this stage (skip already completed sibling
            // units during targeted rework!).
            let units_to_run: Vec<WorkUnit> = stage
                .units
                .iter()
                .filter(|u| {
                    matches!(
                        u.status,
                        WorkUnitStatus::Pending
                            | WorkUnitStatus::ChangesRequested
                            | WorkUnitStatus::Failed
                    )
                })
                .cloned()
                .collect();

            // Parallel Fan-Out across same-role units via tokio::task::JoinSet!
            let mut join_set = JoinSet::new();
            let feedback_for_stage = pending_feedback.take();
            for u in units_to_run {
                let paths = self.paths.clone();
                let db = self.db.clone();
                let events = self.events.clone();
                let sidecar = self.sidecar.clone();
                let mcp_srv = self.platform_mcp.get().cloned();
                let interaction_hub = self.interactions.get().cloned();
                let activity_hub = self.provider_activity.get().cloned();
                let unit_provider = self
                    .agent_repo
                    .get(&u.agent_id)
                    .ok()
                    .flatten()
                    .map(|a| a.provider)
                    .unwrap_or_default();
                let source_room_id = order.source_room_id.clone();
                let unit_agent_id = u.agent_id.clone();
                let ord = order.clone();
                let st = stage.clone();
                let docs = linked_docs.clone();
                let prev = prior_stage.clone();
                let fb = feedback_for_stage.clone();
                let unit_cancel = cancel_flag.clone();
                join_set.spawn(async move {
                    let _fg_guard = activity_hub.as_ref().map(|h| {
                        h.acquire_foreground(&unit_provider, &source_room_id, &unit_agent_id)
                    });
                    let db_for_touch = db.clone();
                    let out = execute_work_unit(
                        paths,
                        db,
                        events,
                        sidecar,
                        mcp_srv,
                        interaction_hub,
                        ord,
                        st,
                        u,
                        docs,
                        prev,
                        fb,
                        unit_cancel,
                    )
                    .await;
                    if !source_room_id.trim().is_empty() && !unit_agent_id.trim().is_empty() {
                        let _ = crate::infra::sqlite::room_repo::RoomRepo::new(db_for_touch)
                            .touch_member_activity(
                                &source_room_id,
                                &unit_agent_id,
                                crate::shared::time::now_epoch(),
                            );
                    }
                    out
                });
            }

            // Barrier Join: await all parallel units in this stage.
            let mut outcomes = Vec::new();
            let mut any_failed = false;
            while let Some(res) = join_set.join_next().await {
                match res {
                    Ok(out) => {
                        if !out.succeeded {
                            any_failed = true;
                        }
                        outcomes.push(out);
                    }
                    Err(_) => {
                        any_failed = true;
                    }
                }
            }

            // Sandbox Purity Guard: after any Review stage finishes (even on failure/error),
            // restore preceding Produce sandboxes back to their latest immutable checkpoint so
            // temporary test logs/caches never pollute final deliverables.
            if stage.stage_kind == WorkStageKind::Review {
                if let Some(ref ps) = prior_stage {
                    self.restore_preceding_sandboxes_to_latest_checkpoint(&order, ps)
                        .await;
                }
            }

            // Check if cancelled or paused mid-flight.
            if let Ok(Some(cur_o)) = self.work_repo.get_order(order_id) {
                if matches!(cur_o.status, WorkOrderStatus::Cancelled | WorkOrderStatus::Paused) {
                    return;
                }
            }

            if any_failed {
                let _ = self
                    .work_repo
                    .update_stage_state(&stage.id, &WorkStageStatus::Failed, None);
                let _ = self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::Failed,
                    stage_idx as i32,
                    order.rework_count,
                    None,
                );
                if let Ok(failed_o) = self.get_order(order_id) {
                    self.emit_order_update(&failed_o);
                    self.post_room_milestone(&failed_o, "failed", "");
                }
                return;
            }

            // Refresh hydrated order after all units wrote checkpoints & summaries.
            let Ok(refreshed) = self.get_order(order_id) else {
                return;
            };
            let refreshed_stage = &refreshed.stages[stage_idx];
            let join_summary = refreshed_stage
                .units
                .iter()
                .map(|u| {
                    if u.driver_id.eq_ignore_ascii_case("knowledge_doc") {
                        return format!(
                            "### {} (read-only report)\n{}",
                            u.title,
                            if u.summary.trim().is_empty() {
                                "(no report output)"
                            } else {
                                u.summary.trim()
                            }
                        );
                    }
                    let mut block = format!(
                        "### {} ({} artifacts)\n{}",
                        u.title,
                        u.latest_artifacts.len(),
                        if u.summary.trim().is_empty() { "done" } else { u.summary.trim() }
                    );
                    if !u.latest_artifacts.is_empty() {
                        let paths: Vec<String> = u
                            .latest_artifacts
                            .iter()
                            .take(12)
                            .map(|a| format!("[{}] {}", a.change_kind, a.relative_path))
                            .collect();
                        block.push_str(&format!("\nArtifacts: {}", paths.join(", ")));
                    }
                    if !u.sandbox_path.trim().is_empty() {
                        block.push_str(&format!("\nSandbox: `{}`", u.sandbox_path.trim()));
                    }
                    block
                })
                .collect::<Vec<_>>()
                .join("\n\n");

            if stage.stage_kind == WorkStageKind::Review {
                let fallback_ws = default_workspace_dir();
                let locale = self
                    .settings_repo
                    .get(&fallback_ws)
                    .map(|s| PromptLocale::from_code(&s.locale))
                    .unwrap_or(PromptLocale::ZhCn);

                let valid_ids: Vec<String> = prior_stage
                    .as_ref()
                    .map(|ps| ps.units.iter().map(|u| u.id.clone()).collect())
                    .unwrap_or_default();

                let unit_by_id: HashMap<&str, &WorkUnit> = refreshed_stage
                    .units
                    .iter()
                    .map(|u| (u.id.as_str(), u))
                    .collect();

                let mut per_reviewer_with_id: Vec<(String, String, ParsedReviewVerdict)> = Vec::new();
                for out in &outcomes {
                    let reviewer_id = unit_by_id
                        .get(out.unit_id.as_str())
                        .map(|u| u.agent_id.clone())
                        .unwrap_or_default();
                    let reviewer_name = self
                        .agent_repo
                        .get(&reviewer_id)
                        .ok()
                        .flatten()
                        .map(|a| a.name)
                        .unwrap_or_else(|| "Reviewer".to_string());
                    let one_parsed = if let Some(ref mv) = out.review_verdict {
                        let mut full_summary = mv.summary.trim().to_string();
                        if !mv.checks_run.is_empty() {
                            let checks_line = mv
                                .checks_run
                                .iter()
                                .map(|c| format!("`{c}`"))
                                .collect::<Vec<_>>()
                                .join(" · ");
                            let prefix = match locale {
                                PromptLocale::ZhCn => "实测命令：",
                                PromptLocale::EnUs => "Checks run: ",
                            };
                            if !full_summary.contains(prefix) {
                                if !full_summary.is_empty() {
                                    full_summary.push_str("\n\n");
                                }
                                full_summary.push_str(&format!("{prefix}{checks_line}"));
                            }
                        }
                        ParsedReviewVerdict {
                            verdict: Some(mv.verdict.clone()),
                            target_unit_ids: mv
                                .target_unit_ids
                                .iter()
                                .filter(|id| valid_ids.is_empty() || valid_ids.contains(*id))
                                .cloned()
                                .collect(),
                            blocker_role: mv.blocker_role.clone(),
                            summary: full_summary,
                        }
                    } else {
                        parse_review_verdict(&out.reply_text, &valid_ids)
                    };
                    let verdict_str = one_parsed.verdict.as_deref().unwrap_or("uncertain");
                    let _ = self.work_repo.record_review(
                        &stage.id,
                        order_id,
                        &reviewer_id,
                        &reviewer_name,
                        verdict_str,
                        &one_parsed.summary,
                        &one_parsed.target_unit_ids,
                    );
                    per_reviewer_with_id.push((reviewer_id, reviewer_name, one_parsed));
                }

                let per_reviewer_pairs: Vec<(String, ParsedReviewVerdict)> = per_reviewer_with_id
                    .iter()
                    .map(|(_, nm, p)| (nm.clone(), p.clone()))
                    .collect();
                let parsed = aggregate_review_verdicts(&per_reviewer_pairs);
                let feedback_header = per_reviewer_with_id
                    .iter()
                    .map(|(_, nm, _)| nm.as_str())
                    .collect::<Vec<_>>()
                    .join("、");

                match decide_after_review_with_blocker(
                    &refreshed,
                    stage_idx,
                    parsed.verdict.as_deref(),
                    &parsed.target_unit_ids,
                    &parsed.blocker_role,
                ) {
                    ReviewAdvanceDecision::Advance(adv) => {
                        let _ = self.work_repo.update_stage_state(
                            &stage.id,
                            &WorkStageStatus::Completed,
                            Some(&join_summary),
                        );
                        let _ = self.post_review_stage_conclusion(
                            &refreshed,
                            &per_reviewer_with_id,
                            Some("approved"),
                            "",
                            locale,
                        );
                        if let Some(distiller) = self.experience_distiller.get() {
                            distiller.spawn_distill_from_verified_rework(refreshed.clone());
                            if refreshed.rework_count == 0
                                && !refreshed.parent_agent_id.trim().is_empty()
                            {
                                distiller.record_role_lead_calibration_outcome(
                                    &refreshed.source_room_id,
                                    refreshed.parent_agent_id.trim(),
                                    "solo_ok",
                                    "work_approved",
                                    0,
                                    refreshed.source_msg_id,
                                    &refreshed.id,
                                    "",
                                    (refreshed.created_at - 1800.0).max(0.0),
                                    false,
                                );
                            }
                        }
                        let is_auto_deliver = adv == StageAdvanceDecision::AutoDeliver;
                        if !self.apply_stage_advance(order_id, &refreshed, adv) {
                            if is_auto_deliver {
                                self.run_auto_deliver_async(order_id).await;
                            }
                            return;
                        }
                    }
                    ReviewAdvanceDecision::ReworkProduceStage {
                        stage_idx: prod_idx,
                        target_unit_ids,
                    } => {
                        // When this WorkOrder belongs to an active group chat with handoff routing,
                        // return findings to the chat so the responsible agent(s) discuss & align
                        // before reworking in the exact same sandbox (user-confirmed workflow).
                        if self.is_source_room_writable(&refreshed.source_room_id)
                            && self.handoff_sink.get().is_some()
                        {
                            let _ = self.work_repo.update_stage_state(
                                &stage.id,
                                &WorkStageStatus::ChangesRequested,
                                Some(&join_summary),
                            );
                            let _ = self.work_repo.update_order_state(
                                order_id,
                                &WorkOrderStatus::AwaitingRework,
                                stage_idx as i32,
                                refreshed.rework_count,
                                None,
                            );

                            let responsible_agent_id = if !refreshed.parent_agent_id.trim().is_empty()
                            {
                                refreshed.parent_agent_id.trim().to_string()
                            } else {
                                refreshed
                                    .stages
                                    .get(prod_idx)
                                    .and_then(|ps| {
                                        ps.units
                                            .iter()
                                            .find(|u| target_unit_ids.contains(&u.id))
                                            .or_else(|| ps.units.first())
                                    })
                                    .map(|u| u.agent_id.clone())
                                    .unwrap_or_default()
                            };
                            let (responsible_name, responsible_role) = self
                                .agent_repo
                                .get(&responsible_agent_id)
                                .ok()
                                .flatten()
                                .map(|ag| {
                                    let display = self
                                        .room_repo
                                        .get(&refreshed.source_room_id)
                                        .ok()
                                        .flatten()
                                        .and_then(|r| {
                                            r.members
                                                .iter()
                                                .find(|m| m.agent.id == ag.id)
                                                .map(|m| m.effective_name().to_string())
                                        })
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(ag.name);
                                    let rk = normalize_role_key(&ag.title).to_string();
                                    (display, if rk == "general" { "execution".to_string() } else { rk })
                                })
                                .unwrap_or_else(|| (String::new(), "execution".to_string()));

                            let round_next = refreshed.rework_count + 1;
                            if let Some(distiller) = self.experience_distiller.get() {
                                if !responsible_agent_id.is_empty() {
                                    distiller.record_role_lead_calibration_outcome(
                                        &refreshed.source_room_id,
                                        &responsible_agent_id,
                                        "solo_miss",
                                        "work_rework",
                                        round_next,
                                        refreshed.source_msg_id,
                                        &refreshed.id,
                                        &join_summary,
                                        (refreshed.created_at - 1800.0).max(0.0),
                                        false,
                                    );
                                }
                            }
                            let handoff_hint = match locale {
                                PromptLocale::ZhCn => {
                                    if responsible_name.is_empty() {
                                        format!("沙箱审查/测试发现问题（第 {round_next} 轮返工），请原负责人在群内确认并讨论对齐后在原沙箱继续修复")
                                    } else {
                                        format!("沙箱审查/测试发现问题（第 {round_next} 轮返工），请 {responsible_name} 查看问题并讨论对齐，确认后在原沙箱继续修复")
                                    }
                                }
                                PromptLocale::EnUs => {
                                    if responsible_name.is_empty() {
                                        format!("Sandbox review/QA found defects (rework round {round_next}); please align with the implementer and rework in the existing sandbox")
                                    } else {
                                        format!("Sandbox review/QA found defects (rework round {round_next}); please align with {responsible_name} and rework in the existing sandbox")
                                    }
                                }
                            };

                            if let Ok(rw_o) = self.get_order(order_id) {
                                self.emit_order_update(&rw_o);
                                self.emit_orders_list();
                                let posted = self.post_review_stage_conclusion(
                                    &rw_o,
                                    &per_reviewer_with_id,
                                    Some("changes_requested"),
                                    &handoff_hint,
                                    locale,
                                );
                                if let (Some((mid, sname)), Some(sink)) =
                                    (posted, self.handoff_sink.get())
                                {
                                    sink.on_work_returned_to_chat(
                                        rw_o.source_room_id.clone(),
                                        mid,
                                        sname,
                                        responsible_role,
                                        handoff_hint,
                                    );
                                }
                            }
                            return;
                        }

                        // Standalone WorkHub task (no active group chat): run automatic in-pipeline rework.
                        let _ = self.work_repo.update_stage_state(
                            &stage.id,
                            &WorkStageStatus::ChangesRequested,
                            Some(&join_summary),
                        );
                        for uid in &target_unit_ids {
                            let _ = self.work_repo.update_unit_state(
                                uid,
                                &WorkUnitStatus::ChangesRequested,
                                None,
                                Some(0),
                                None,
                                None,
                                Some(""),
                            );
                        }
                        // Reset all intermediate stages (e.g. earlier passed Review stages in
                        // `Produce -> Review A -> Review B`) plus this Review stage's units
                        // back to Pending so every review gate re-evaluates the revised artifacts.
                        for (idx_reset, st_reset) in refreshed
                            .stages
                            .iter()
                            .enumerate()
                            .take(stage_idx + 1)
                            .skip(prod_idx + 1)
                        {
                            if idx_reset < stage_idx {
                                let _ = self.work_repo.update_stage_state(
                                    &st_reset.id,
                                    &WorkStageStatus::Pending,
                                    None,
                                );
                            }
                            for u in &st_reset.units {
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
                        let _ = self.work_repo.update_order_state(
                            order_id,
                            &WorkOrderStatus::Running,
                            prod_idx as i32,
                            refreshed.rework_count + 1,
                            None,
                        );
                        pending_feedback = if per_reviewer_with_id.len() > 1 {
                            Some(parsed.summary.clone())
                        } else {
                            Some(format!("[{feedback_header}]\n{}", parsed.summary))
                        };
                        if let Ok(o) = self.get_order(order_id) {
                            self.emit_order_update(&o);
                        }
                    }
                    ReviewAdvanceDecision::BlockedUpstream { blocker_role } => {
                        // Upstream deliverable / external environment prerequisite is broken (not a
                        // defect in the current Produce unit): preserve sandbox state in `Paused`
                        // without consuming rework budget or penalizing the implementer, and route
                        // recovery directly to the responsible upstream role in group chat.
                        let _ = self.work_repo.update_stage_state(
                            &stage.id,
                            &WorkStageStatus::AwaitingGate,
                            Some(&join_summary),
                        );
                        let _ = self.work_repo.update_order_state(
                            order_id,
                            &WorkOrderStatus::Paused,
                            stage_idx as i32,
                            refreshed.rework_count,
                            None,
                        );
                        let clean_role = blocker_role.trim().to_string();
                        let handoff_hint = match locale {
                            PromptLocale::ZhCn => {
                                if clean_role.is_empty() {
                                    "沙箱审查确认当前任务受上游环境或前置交付阻塞（非本单元缺陷），工单已保留现场暂停；请负责上游环境的成员修复阻塞项后恢复续跑".to_string()
                                } else {
                                    let rl = role_label(&clean_role, locale);
                                    format!("沙箱审查确认当前任务受上游环境或前置交付阻塞（非本单元缺陷），工单已保留现场暂停；请「{rl}」职责修复阻塞项后恢复续跑")
                                }
                            }
                            PromptLocale::EnUs => {
                                if clean_role.is_empty() {
                                    "Review confirmed an upstream/environment blocker (not a defect in this unit); WorkOrder paused preserving state — please resolve the upstream prerequisite and resume".to_string()
                                } else {
                                    let rl = role_label(&clean_role, locale);
                                    format!("Review confirmed an upstream/environment blocker (not a defect in this unit); WorkOrder paused preserving state — please have the \"{rl}\" role resolve the blocker and resume")
                                }
                            }
                        };
                        if let Ok(paused_o) = self.get_order(order_id) {
                            self.emit_order_update(&paused_o);
                            self.emit_orders_list();
                            let posted = self.post_review_stage_conclusion(
                                &paused_o,
                                &per_reviewer_with_id,
                                Some("blocked_upstream"),
                                &handoff_hint,
                                locale,
                            );
                            if self.is_source_room_writable(&paused_o.source_room_id) {
                                if let (Some((mid, sname)), Some(sink)) =
                                    (posted, self.handoff_sink.get())
                                {
                                    sink.on_work_returned_to_chat(
                                        paused_o.source_room_id.clone(),
                                        mid,
                                        sname,
                                        clean_role,
                                        handoff_hint,
                                    );
                                }
                            }
                        }
                        return;
                    }
                    ReviewAdvanceDecision::PauseForHumanDecision => {
                        let _ = self.work_repo.update_stage_state(
                            &stage.id,
                            &WorkStageStatus::AwaitingGate,
                            Some(&join_summary),
                        );
                        let _ = self.work_repo.update_order_state(
                            order_id,
                            &WorkOrderStatus::AwaitingStageGate,
                            stage_idx as i32,
                            refreshed.rework_count,
                            None,
                        );
                        if let Ok(o) = self.get_order(order_id) {
                            self.emit_order_update(&o);
                            let _ = self.post_review_stage_conclusion(
                                &o,
                                &per_reviewer_with_id,
                                None,
                                "",
                                locale,
                            );
                            self.post_room_milestone(&o, "review_gate", "");
                        }
                        return;
                    }
                }
            } else {
                // Scoped Parent-Agent single-step WorkOrder:
                // - Sub-agents report strictly to the parent (never post directly to chat);
                // - When multiple sub-agents (or non-parent workers) ran, run read-only Parent
                //   Synthesis first so ONE crisp parent report returns to group chat;
                // - Hand control back to Group Admin (small model) via `ChatHandoffSink` so
                //   the small model dynamically picks the concrete next member in chat.
                if refreshed.is_scoped_parent_order() && refreshed.stages.len() == 1 {
                    let needs_parent_synthesis = refreshed_stage.units.len() > 1
                        || refreshed_stage
                            .units
                            .iter()
                            .any(|u| u.agent_id != refreshed.parent_agent_id);

                    let parent_report = if needs_parent_synthesis {
                        let _ = self.work_repo.update_stage_state(
                            &stage.id,
                            &WorkStageStatus::Synthesizing,
                            Some(&join_summary),
                        );
                        if let Ok(synth_o) = self.get_order(order_id) {
                            self.emit_order_update(&synth_o);
                        }
                        run_parent_synthesis(
                            self.paths.clone(),
                            self.db.clone(),
                            self.sidecar.clone(),
                            self.platform_mcp.get().cloned(),
                            &refreshed,
                            refreshed_stage,
                            &linked_docs,
                            &join_summary,
                        )
                        .await
                    } else {
                        outcomes
                            .first()
                            .map(|o| o.reply_text.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                refreshed_stage
                                    .units
                                    .first()
                                    .map(|u| u.summary.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            })
                            .unwrap_or_else(|| join_summary.clone())
                    };

                    // Re-check cancellation or pause in case the user stopped while Parent Synthesis was running.
                    if let Ok(Some(cur_o)) = self.work_repo.get_order(order_id) {
                        if matches!(
                            cur_o.status,
                            WorkOrderStatus::Cancelled | WorkOrderStatus::Paused
                        ) {
                            return;
                        }
                    }

                    let clean_parent_summary = strip_self_directives(&parent_report);
                    let _ = self
                        .work_repo
                        .update_parent_summary(order_id, &clean_parent_summary);
                    let _ = self.work_repo.update_stage_state(
                        &stage.id,
                        &WorkStageStatus::Completed,
                        Some(&join_summary),
                    );

                    let Ok(ready_order) = self.get_order(order_id) else {
                        return;
                    };
                    let (active_room, auto_reviewer_ids) =
                        self.resolve_auto_reviewers_for_stage(&ready_order, &ready_order.stages[0]);
                    let room_has_reviewer = !auto_reviewer_ids.is_empty();

                    let fallback_ws = default_workspace_dir();
                    let locale = self
                        .settings_repo
                        .get(&fallback_ws)
                        .map(|s| PromptLocale::from_code(&s.locale))
                        .unwrap_or(PromptLocale::ZhCn);

                    match decide_scoped_order_completion(&ready_order, room_has_reviewer) {
                        ScopedOrderCompletion::DeliverKnowledgeAndHandoff { next_role } => {
                            for u in &ready_order.stages[0].units {
                                let _ = self.work_repo.update_unit_state(
                                    &u.id,
                                    &WorkUnitStatus::Delivered,
                                    None,
                                    None,
                                    None,
                                    None,
                                    Some(""),
                                );
                            }
                            let _ = self.work_repo.update_order_state(
                                order_id,
                                &WorkOrderStatus::Delivered,
                                0,
                                ready_order.rework_count,
                                Some("knowledge_report_delivered"),
                            );
                            if let Ok(done_o) = self.get_order(order_id) {
                                self.emit_order_update(&done_o);
                                self.emit_orders_list();
                                let handoff_plan = resolve_post_scoped_handoff(
                                    &next_role,
                                    &parent_report,
                                    locale,
                                    false,
                                )
                                .map(|mut plan| {
                                    if let Some(ref room) = active_room {
                                        plan.next_hint = render_member_key_mentions(
                                            &plan.next_hint,
                                            &room.members,
                                        );
                                    }
                                    plan
                                });
                                let handoff_hint = handoff_plan
                                    .as_ref()
                                    .map(|p| p.next_hint.as_str())
                                    .unwrap_or("");
                                let posted = self.post_scoped_parent_conclusion(
                                    &done_o,
                                    &parent_report,
                                    handoff_hint,
                                    false,
                                );

                                // If this read-only parallel review sub-order targeted an active
                                // `AwaitingReview` sandbox order, apply its synthesized verdict now.
                                let target_oid = done_o.target_order_id.trim().to_string();
                                if !target_oid.is_empty() {
                                    let status_tag = extract_handoff_status(&parent_report);
                                    let reviewer_name = posted
                                        .as_ref()
                                        .map(|(_, nm)| nm.clone())
                                        .unwrap_or_else(|| "Reviewer".to_string());
                                    let clean_sum = strip_self_directives(&parent_report);
                                    let verdict = if status_tag == "APPROVED" {
                                        Some("approved")
                                    } else if status_tag == "BLOCK" {
                                        Some("changes_requested")
                                    } else {
                                        None
                                    };
                                    if let Some(v) = verdict {
                                        match self.record_chat_review_verdict(
                                            &target_oid,
                                            &done_o.parent_agent_id,
                                            &reviewer_name,
                                            v,
                                            &clean_sum,
                                        ) {
                                            Ok(ChatReviewVerdictOutcome::NeedsRework {
                                                parent_name,
                                                ..
                                            }) => {
                                                if let (Some((mid, sname)), Some(sink)) =
                                                    (posted, self.handoff_sink.get())
                                                {
                                                    let hint = if parent_name.is_empty() {
                                                        "审查未通过，请原负责人在原沙箱继续修复".to_string()
                                                    } else {
                                                        format!("审查未通过，请 {parent_name} 在原沙箱继续修复")
                                                    };
                                                    sink.on_work_returned_to_chat(
                                                        done_o.source_room_id.clone(),
                                                        mid,
                                                        sname,
                                                        "execution".to_string(),
                                                        hint,
                                                    );
                                                }
                                            }
                                            Ok(ChatReviewVerdictOutcome::MaxReworkReached {
                                                ..
                                            }) => {
                                                if let Ok(target_o) = self.get_order(&target_oid) {
                                                    self.post_room_milestone(
                                                        &target_o,
                                                        "review_gate",
                                                        "",
                                                    );
                                                }
                                            }
                                            _ => {}
                                        }
                                        return;
                                    }
                                }

                                if let Some(plan) = handoff_plan {
                                    if let (Some((mid, sname)), Some(sink)) =
                                        (posted, self.handoff_sink.get())
                                    {
                                        sink.on_work_returned_to_chat(
                                            done_o.source_room_id.clone(),
                                            mid,
                                            sname,
                                            plan.next_role,
                                            plan.next_hint,
                                        );
                                    }
                                }
                            }
                            return;
                        }
                        ScopedOrderCompletion::DeliverDirectAndHandoff { next_role } => {
                            for u in &ready_order.stages[0].units {
                                let _ = self.work_repo.update_unit_state(
                                    &u.id,
                                    &WorkUnitStatus::Delivered,
                                    None,
                                    None,
                                    None,
                                    None,
                                    Some(""),
                                );
                            }
                            let _ = self.work_repo.update_order_state(
                                order_id,
                                &WorkOrderStatus::Delivered,
                                0,
                                ready_order.rework_count,
                                Some("direct_action_delivered"),
                            );
                            if let Ok(done_o) = self.get_order(order_id) {
                                self.emit_order_update(&done_o);
                                self.emit_orders_list();
                                let handoff_plan = resolve_post_scoped_handoff(
                                    &next_role,
                                    &parent_report,
                                    locale,
                                    true,
                                )
                                .map(|mut plan| {
                                    if let Some(ref room) = active_room {
                                        plan.next_hint = render_member_key_mentions(
                                            &plan.next_hint,
                                            &room.members,
                                        );
                                    }
                                    plan
                                });
                                let handoff_hint = handoff_plan
                                    .as_ref()
                                    .map(|p| p.next_hint.as_str())
                                    .unwrap_or("");
                                let posted = self.post_scoped_parent_conclusion(
                                    &done_o,
                                    &parent_report,
                                    handoff_hint,
                                    false,
                                );
                                if let Some(plan) = handoff_plan {
                                    if let (Some((mid, sname)), Some(sink)) =
                                        (posted, self.handoff_sink.get())
                                    {
                                        sink.on_work_returned_to_chat(
                                            done_o.source_room_id.clone(),
                                            mid,
                                            sname,
                                            plan.next_role,
                                            plan.next_hint,
                                        );
                                    }
                                }
                            }
                            return;
                        }
                        ScopedOrderCompletion::RunSandboxReview => {
                            let _ = self.post_scoped_parent_conclusion(
                                &ready_order,
                                &parent_report,
                                "",
                                false,
                            );
                            if let Some(ref room) = active_room {
                                let reviewer_members: Vec<&RoomMember> = room
                                    .members
                                    .iter()
                                    .filter(|m| auto_reviewer_ids.contains(&m.agent.id))
                                    .collect();
                                if !reviewer_members.is_empty()
                                    && self
                                        .append_auto_review_stage(
                                            order_id,
                                            &ready_order,
                                            &reviewer_members,
                                            locale,
                                        )
                                        .is_ok()
                                {
                                    if let Ok(with_review) = self.get_order(order_id) {
                                        self.emit_orders_list();
                                        let adv = decide_after_stage_complete(&with_review, stage_idx);
                                        let is_auto_deliver =
                                            adv == StageAdvanceDecision::AutoDeliver;
                                        if !self.apply_stage_advance(order_id, &with_review, adv) {
                                            if is_auto_deliver {
                                                self.run_auto_deliver_async(order_id).await;
                                            }
                                            return;
                                        }
                                        continue;
                                    }
                                }
                            }
                            // Fallback if room vanished concurrently.
                            let _ = self.work_repo.update_order_state(
                                order_id,
                                &WorkOrderStatus::ReadyToDeliver,
                                0,
                                ready_order.rework_count,
                                None,
                            );
                            if let Ok(rd_o) = self.get_order(order_id) {
                                self.emit_order_update(&rd_o);
                                self.emit_orders_list();
                            }
                            return;
                        }
                        ScopedOrderCompletion::AutoDeliver => {
                            let _ = self.work_repo.update_order_state(
                                order_id,
                                &WorkOrderStatus::ReadyToDeliver,
                                0,
                                ready_order.rework_count,
                                None,
                            );
                            if let Ok(rd_o) = self.get_order(order_id) {
                                self.emit_order_update(&rd_o);
                                let _ = self.post_scoped_parent_conclusion(
                                    &rd_o,
                                    &parent_report,
                                    "",
                                    false,
                                );
                                if active_room.is_some() && !room_has_reviewer {
                                    self.post_room_milestone(&rd_o, "no_reviewer_notice", "");
                                }
                            }
                            self.run_auto_deliver_async(order_id).await;
                            return;
                        }
                        ScopedOrderCompletion::ReadyToDeliver => {
                            let _ = self.work_repo.update_order_state(
                                order_id,
                                &WorkOrderStatus::ReadyToDeliver,
                                0,
                                ready_order.rework_count,
                                None,
                            );
                            if let Ok(rd_o) = self.get_order(order_id) {
                                self.emit_order_update(&rd_o);
                                self.emit_orders_list();
                                let _ = self.post_scoped_parent_conclusion(
                                    &rd_o,
                                    &parent_report,
                                    "",
                                    false,
                                );
                                if active_room.is_some() && !room_has_reviewer {
                                    self.post_room_milestone(&rd_o, "no_reviewer_notice", "");
                                }
                            }
                            return;
                        }
                    }
                }

                let _ = self.work_repo.update_stage_state(
                    &stage.id,
                    &WorkStageStatus::Completed,
                    Some(&join_summary),
                );

                // Unified post-produce Review/QA gate for non-scoped (manual / quick-launch)
                // mutating WorkOrders that have no downstream stage yet:
                // - If the originating active room has dedicated `review`-role member(s), auto-append
                //   a real sandbox `Review` stage and advance into it;
                // - Otherwise notify the user in group chat with the exact no-reviewer guidance.
                let mut current_order = refreshed;
                let mut missing_room_reviewer = false;
                if stage_idx + 1 >= current_order.stages.len()
                    && !current_order.is_knowledge_only()
                    && !current_order.is_direct_action_only()
                {
                    let (active_room, auto_reviewer_ids) = self.resolve_auto_reviewers_for_stage(
                        &current_order,
                        &current_order.stages[stage_idx],
                    );
                    if let Some(ref room) = active_room {
                        if !auto_reviewer_ids.is_empty() {
                            let fallback_ws = default_workspace_dir();
                            let locale = self
                                .settings_repo
                                .get(&fallback_ws)
                                .map(|s| PromptLocale::from_code(&s.locale))
                                .unwrap_or(PromptLocale::ZhCn);
                            let reviewer_members: Vec<&RoomMember> = room
                                .members
                                .iter()
                                .filter(|m| auto_reviewer_ids.contains(&m.agent.id))
                                .collect();
                            if !reviewer_members.is_empty()
                                && self
                                    .append_auto_review_stage(
                                        order_id,
                                        &current_order,
                                        &reviewer_members,
                                        locale,
                                    )
                                    .is_ok()
                            {
                                if let Ok(reloaded) = self.get_order(order_id) {
                                    self.emit_orders_list();
                                    current_order = reloaded;
                                }
                            }
                        } else {
                            missing_room_reviewer = true;
                        }
                    }
                }

                let adv = decide_after_stage_complete(&current_order, stage_idx);
                if missing_room_reviewer && adv == StageAdvanceDecision::ReadyToDeliver {
                    let _ = self.work_repo.update_order_state(
                        order_id,
                        &WorkOrderStatus::ReadyToDeliver,
                        current_order.current_stage_index,
                        current_order.rework_count,
                        None,
                    );
                    if let Ok(o) = self.get_order(order_id) {
                        self.emit_order_update(&o);
                        self.emit_orders_list();
                        self.post_room_milestone(&o, "no_reviewer_notice", "");
                    }
                    return;
                }
                let is_auto_deliver = adv == StageAdvanceDecision::AutoDeliver;
                if !self.apply_stage_advance(order_id, &current_order, adv) {
                    if is_auto_deliver {
                        if missing_room_reviewer {
                            if let Ok(o) = self.get_order(order_id) {
                                self.post_room_milestone(&o, "no_reviewer_notice", "");
                            }
                        }
                        self.run_auto_deliver_async(order_id).await;
                    }
                    return;
                }
            }
        }
    }

    /// Apply pure `StageAdvanceDecision` and return `true` if pipeline loop should keep running.
    pub(super) fn apply_stage_advance(
        &self,
        order_id: &str,
        order: &WorkOrder,
        decision: StageAdvanceDecision,
    ) -> bool {
        match decision {
            StageAdvanceDecision::AdvanceToStage(next_idx) => {
                let _ = self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::Running,
                    next_idx as i32,
                    order.rework_count,
                    None,
                );
                if let Ok(o) = self.get_order(order_id) {
                    self.emit_order_update(&o);
                }
                true
            }
            StageAdvanceDecision::PauseForStageGate(next_idx) => {
                let _ = self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::AwaitingStageGate,
                    next_idx as i32,
                    order.rework_count,
                    None,
                );
                if let Ok(o) = self.get_order(order_id) {
                    self.emit_order_update(&o);
                    self.post_room_milestone(&o, "awaiting_gate", "");
                }
                false
            }
            StageAdvanceDecision::ReadyToDeliver => {
                let _ = self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::ReadyToDeliver,
                    order.current_stage_index,
                    order.rework_count,
                    None,
                );
                if let Ok(o) = self.get_order(order_id) {
                    self.emit_order_update(&o);
                    self.post_room_milestone(&o, "ready_to_deliver", "");
                }
                false
            }
            StageAdvanceDecision::AutoDeliver => {
                // First transition to `ReadyToDeliver` so `deliver_order` invariants hold and any
                // unexpected git conflict gracefully settles in `ReadyToDeliver` for manual resolution.
                let _ = self.work_repo.update_order_state(
                    order_id,
                    &WorkOrderStatus::ReadyToDeliver,
                    order.current_stage_index,
                    order.rework_count,
                    None,
                );
                false
            }
        }
    }
}
