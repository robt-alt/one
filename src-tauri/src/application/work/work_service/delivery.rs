use std::collections::HashSet;
use std::path::PathBuf;

use crate::application::work::unit_runner::sandbox_handle_from_unit;
use crate::domain::agent::role_label;
use crate::domain::orchestration::directives::extract_handoff_status;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::decider::can_deliver;
use crate::domain::work::{
    ArtifactPreview, DeliverWorkOrderInput, WorkDeliveryResult, WorkOrder, WorkOrderStatus,
    WorkStageKind, WorkUnitStatus,
};
use crate::infra::desktop::opener::open_path_externally;
use crate::infra::providers::session_cleanup::cleanup_ephemeral_provider_session;
use crate::infra::work::driver::{sanitize_relative_path, DeliveryOptions};
use crate::infra::work::drivers::file_asset::suggest_one_output_subdir;
use crate::infra::work::registry::find_driver;
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::default_workspace_dir;

use super::WorkService;

impl WorkService {
    pub(super) async fn run_auto_deliver_async(&self, order_id: &str) {
        let svc = self.clone();
        let oid = order_id.to_string();
        let res = tokio::task::spawn_blocking(move || {
            let mode = svc
                .get_order(&oid)
                .ok()
                .map(|o| {
                    let has_git = o.stages.iter().any(|s| {
                        s.stage_kind == WorkStageKind::Produce
                            && s.units.iter().any(|u| u.driver_id == "git_worktree")
                    });
                    if has_git {
                        "squash".to_string()
                    } else {
                        "one_outputs".to_string()
                    }
                })
                .unwrap_or_else(|| "squash".to_string());
            svc.deliver_order(
                &oid,
                &DeliverWorkOrderInput {
                    mode,
                    commit_message: String::new(),
                    apply_deletes: false,
                    cleanup_sandboxes: true,
                    target_subdir: String::new(),
                },
            )
        })
        .await;
        match res {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                // If another manual/auto delivery is already in progress or already delivered, exit cleanly.
                if e.code == "work.busy" || e.code == "work.invalid_transition" {
                    return;
                }
                let detail = if !e.detail.is_empty() { e.detail } else { e.code };
                if let Ok(o) = self.get_order(order_id) {
                    self.emit_order_update(&o);
                    self.post_room_milestone(&o, "ready_to_deliver", &detail);
                }
            }
            Err(e) => {
                if let Ok(o) = self.get_order(order_id) {
                    self.emit_order_update(&o);
                    self.post_room_milestone(&o, "ready_to_deliver", &e.to_string());
                }
            }
        }
    }

    pub(super) fn spawn_auto_deliver(&self, order_id: String) {
        let svc = self.clone();
        let fut = async move {
            svc.run_auto_deliver_async(&order_id).await;
        };
        crate::shared::runtime::spawn_bg(fut);
    }

    pub fn read_artifact_preview(
        &self,
        order_id: &str,
        unit_id: &str,
        relative_path: &str,
        checkpoint_id: Option<&str>,
    ) -> AppResult<ArtifactPreview> {
        let order = self.get_order(order_id)?;
        let unit = order
            .stages
            .iter()
            .flat_map(|s| s.units.iter())
            .find(|u| u.id == unit_id)
            .ok_or_else(|| AppError::not_found("work.unit_not_found"))?;
        if unit.driver_id.eq_ignore_ascii_case("knowledge_doc") {
            return Err(AppError::invalid("work.checkpoint_unsupported"));
        }
        let driver = find_driver(&unit.driver_id)
            .ok_or_else(|| AppError::invalid("work.driver_not_found"))?;
        let handle = sandbox_handle_from_unit(unit, &order);
        let to_ref = checkpoint_id
            .and_then(|cid| unit.checkpoints.iter().find(|c| c.id == cid))
            .or_else(|| unit.checkpoints.last())
            .map(|c| c.ref_token.as_str())
            .unwrap_or("");
        driver.read_artifact_preview(&handle, relative_path, "", to_ref)
    }

    pub fn list_checkpoint_artifacts(
        &self,
        checkpoint_id: &str,
    ) -> AppResult<Vec<crate::domain::work::WorkArtifact>> {
        self.work_repo.list_checkpoint_artifacts(checkpoint_id)
    }

    pub fn restore_checkpoint(
        &self,
        order_id: &str,
        unit_id: &str,
        checkpoint_id: &str,
    ) -> AppResult<WorkOrder> {
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if order.status == WorkOrderStatus::Running {
            return Err(AppError::invalid("work.busy"));
        }
        let unit = order
            .stages
            .iter()
            .flat_map(|s| s.units.iter())
            .find(|u| u.id == unit_id)
            .ok_or_else(|| AppError::not_found("work.unit_not_found"))?;
        if unit.driver_id.eq_ignore_ascii_case("knowledge_doc") {
            return Err(AppError::invalid("work.checkpoint_unsupported"));
        }
        let cp = unit
            .checkpoints
            .iter()
            .find(|c| c.id == checkpoint_id)
            .ok_or_else(|| AppError::not_found("work.checkpoint_missing"))?;
        let driver = find_driver(&unit.driver_id)
            .ok_or_else(|| AppError::invalid("work.driver_not_found"))?;
        let handle = sandbox_handle_from_unit(unit, &order);

        driver.restore_checkpoint(&handle, &cp.ref_token)?;
        let next_round = unit.current_round + 1;
        let cap = driver.capture_checkpoint(&handle, next_round)?;
        self.work_repo.record_checkpoint(
            &unit.id,
            next_round,
            &cap.ref_token,
            &format!("Restored to Round {}", cp.round),
            &cap.artifacts,
        )?;
        self.work_repo.update_unit_state(
            &unit.id,
            &unit.status,
            Some(next_round),
            None,
            None,
            None,
            None,
        )?;

        let updated = self.get_order(order_id)?;
        self.emit_order_update(&updated);
        Ok(updated)
    }

    pub fn deliver_order(
        &self,
        order_id: &str,
        input: &DeliverWorkOrderInput,
    ) -> AppResult<WorkDeliveryResult> {
        let _delivery_guard = self.acquire_order_mutation_guard(order_id)?;

        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        let is_human_only_delivery = order.execution_mode.eq_ignore_ascii_case("human_member")
            && order.stages.is_empty()
            && order.status == WorkOrderStatus::PendingApproval;
        if !can_deliver(&order.status) && !is_human_only_delivery {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!("Order status '{}' is not ready for delivery", order.status.as_str()),
            ));
        }

        let commit_msg = if input.commit_message.trim().is_empty() {
            format!("feat(work): {}", order.title.trim())
        } else {
            input.commit_message.trim().to_string()
        };
        let opts = DeliveryOptions {
            mode: input.mode.clone(),
            commit_message: commit_msg,
            apply_deletes: input.apply_deletes,
            cleanup_sandbox: input.cleanup_sandboxes,
            target_subdir: input.target_subdir.clone(),
        };

        let total_disk_artifacts: usize = order
            .stages
            .iter()
            .filter(|st| st.stage_kind == WorkStageKind::Produce)
            .flat_map(|st| st.units.iter())
            .map(|u| u.latest_artifacts.len())
            .sum();
        let is_knowledge_delivery =
            order.is_knowledge_only() || order.is_direct_action_only() || total_disk_artifacts == 0;

        let mut summaries = Vec::new();
        let mut delivered_file_units = 0usize;
        for st in &order.stages {
            if st.stage_kind != WorkStageKind::Produce {
                continue;
            }
            for u in &st.units {
                // Skip units already delivered in an earlier partial attempt so retrying delivery
                // (e.g. switching to `keep_branch` after a sibling conflict) never fails with ENOENT.
                if u.status == WorkUnitStatus::Delivered {
                    continue;
                }
                if u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                    || u.driver_id.eq_ignore_ascii_case("direct_action")
                {
                    self.work_repo.update_unit_state(
                        &u.id,
                        &WorkUnitStatus::Delivered,
                        None,
                        None,
                        None,
                        None,
                        Some(""),
                    )?;
                    summaries.push(format!(
                        "{}: {}",
                        u.title,
                        if u.driver_id.eq_ignore_ascii_case("direct_action") {
                            "direct action completed"
                        } else {
                            "knowledge report ready"
                        }
                    ));
                    continue;
                }
                if u.sandbox_path.trim().is_empty() {
                    continue;
                }
                let driver = find_driver(&u.driver_id)
                    .ok_or_else(|| AppError::invalid("work.driver_not_found"))?;
                let handle = sandbox_handle_from_unit(u, &order);

                let mut unit_opts = opts.clone();
                if u.driver_id.eq_ignore_ascii_case("file_asset")
                    && order.isolation_mode != crate::domain::work::IsolationMode::InPlace
                {
                    let is_blank = u
                        .sandbox_meta
                        .get("blank_sandbox")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if unit_opts.target_subdir.trim().is_empty()
                        && (is_blank || unit_opts.mode.eq_ignore_ascii_case("one_outputs"))
                    {
                        let suggested_hint = u
                            .sandbox_meta
                            .get("suggested_target_subdir")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        if !suggested_hint.is_empty() {
                            unit_opts.target_subdir = suggested_hint.to_string();
                        } else {
                            let art_paths: Vec<&str> = u
                                .latest_artifacts
                                .iter()
                                .map(|a| a.relative_path.as_str())
                                .collect();
                            unit_opts.target_subdir = suggest_one_output_subdir(
                                &order.title,
                                &order.id,
                                order.created_at,
                                &art_paths,
                            );
                        }
                    }
                    if !unit_opts.target_subdir.trim().is_empty() && delivered_file_units > 0 {
                        unit_opts.target_subdir = format!(
                            "{}-{}",
                            unit_opts.target_subdir.trim_end_matches(['/', '\\']),
                            delivered_file_units + 1
                        );
                    }
                    delivered_file_units += 1;
                }

                // Upstream analysis/research/planning units may produce rich text handoffs with 0 disk edits:
                // skip empty merge/commit so multi-produce pipelines never fail on an empty diff.
                let msg = if u.latest_artifacts.is_empty() && !u.checkpoints.is_empty() {
                    if unit_opts.cleanup_sandbox {
                        let _ = driver.cleanup_sandbox(&handle);
                    }
                    "no file changes (skipped merge)".to_string()
                } else {
                    match driver.deliver(&handle, &unit_opts) {
                        Ok(m) => m,
                        Err(e) => {
                            if !summaries.is_empty() {
                                if let Ok(partial) = self.get_order(order_id) {
                                    self.emit_order_update(&partial);
                                }
                            }
                            return Err(e);
                        }
                    }
                };
                if opts.cleanup_sandbox || opts.mode.eq_ignore_ascii_case("keep_branch") {
                    let _ = self.work_repo.clear_unit_sandbox_path(&u.id);
                }
                self.work_repo.update_unit_state(
                    &u.id,
                    &WorkUnitStatus::Delivered,
                    None,
                    None,
                    None,
                    None,
                    Some(""),
                )?;
                summaries.push(format!("{}: {}", u.title, msg));
            }
        }

        let joined = if summaries.is_empty() && !order.delivery_summary.trim().is_empty() {
            order.delivery_summary.clone()
        } else {
            summaries.join(" · ")
        };
        self.work_repo.update_order_state(
            order_id,
            &WorkOrderStatus::Delivered,
            order.current_stage_index,
            order.rework_count,
            Some(&joined),
        )?;
        let updated = self.get_order(order_id)?;
        if let Some(hub) = self.interactions.get() {
            hub.clear_order_grants(order_id);
        }
        self.emit_order_update(&updated);
        self.emit_orders_list();
        let delivered_msg_id = if is_knowledge_delivery {
            if updated.parent_summary.trim().is_empty() {
                let conclusion_md = self.build_order_conclusion_markdown(&updated);
                self.post_scoped_parent_conclusion(&updated, &conclusion_md, "", false)
                    .map(|(mid, _)| mid)
            } else {
                self.post_room_milestone(&updated, "delivered", &joined)
            }
        } else {
            self.post_room_milestone(&updated, "delivered", &joined)
        };
        // Reap ephemeral forked WorkUnit CLI sessions now that the order is terminally delivered
        // and its distilled memory digest has been posted back to the originating room.
        self.reap_order_sessions(&updated);
        // Complete the post-delivery handoff loop for W3 sandbox orders too: once the user
        // confirms delivery, hand off cleanly to `next_role` (unless it was `review` or the
        // parent summary explicitly requested human intervention).
        let next_role = updated.next_role.trim().to_string();
        if !updated.source_room_id.trim().is_empty()
            && !next_role.is_empty()
            && next_role != "review"
            && extract_handoff_status(&updated.parent_summary) != "NEED_HUMAN"
        {
            if let (Some(anchor_msg_id), Some(sink)) =
                (delivered_msg_id.or(updated.source_msg_id), self.handoff_sink.get())
            {
                let fallback_ws = default_workspace_dir();
                let locale = self
                    .settings_repo
                    .get(&fallback_ws)
                    .map(|s| PromptLocale::from_code(&s.locale))
                    .unwrap_or(PromptLocale::ZhCn);
                let speaker_name = self
                    .room_repo
                    .get(&updated.source_room_id)
                    .ok()
                    .flatten()
                    .and_then(|r| {
                        r.members
                            .iter()
                            .find(|m| m.agent.id == updated.parent_agent_id)
                            .map(|m| m.effective_name().to_string())
                    })
                    .or_else(|| {
                        self.agent_repo
                            .get(&updated.parent_agent_id)
                            .ok()
                            .flatten()
                            .map(|a| a.name)
                    })
                    .unwrap_or_else(|| "One".to_string());
                let rl = role_label(&next_role, locale);
                let handoff_hint = match locale {
                    PromptLocale::ZhCn => {
                        format!("协作工单已完成交付，请交由「{rl}」职责承接下一步")
                    }
                    PromptLocale::EnUs => {
                        format!("WorkOrder delivered; hand off next step to \"{rl}\" role")
                    }
                };
                sink.on_work_returned_to_chat(
                    updated.source_room_id.clone(),
                    anchor_msg_id,
                    speaker_name,
                    next_role,
                    handoff_hint,
                );
            }
        }
        if let Some(distiller) = self.experience_distiller.get() {
            distiller.spawn_distill_from_verified_rework(updated.clone());
        }
        self.on_order_terminal_settled(&updated);

        Ok(WorkDeliveryResult {
            order: updated,
            unit_summaries: summaries,
        })
    }

    pub fn open_unit_externally(
        &self,
        order_id: &str,
        unit_id: &str,
        relative_path: Option<&str>,
        app_target: &str,
    ) -> AppResult<()> {
        let order = self.get_order(order_id)?;
        let unit = order
            .stages
            .iter()
            .flat_map(|s| s.units.iter())
            .find(|u| u.id == unit_id)
            .ok_or_else(|| AppError::not_found("work.unit_not_found"))?;
        if unit.driver_id.eq_ignore_ascii_case("knowledge_doc") {
            return Err(AppError::invalid("work.checkpoint_unsupported"));
        }
        let base = if !unit.sandbox_path.trim().is_empty() && PathBuf::from(&unit.sandbox_path).exists() {
            PathBuf::from(&unit.sandbox_path)
        } else {
            PathBuf::from(&unit.target_cwd)
        };
        let target = match relative_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(rel) => {
                let clean_rel = sanitize_relative_path(rel)?;
                base.join(clean_rel)
            }
            None => base,
        };
        open_path_externally(&target, app_target)
    }

    pub(super) fn cleanup_order_sandboxes(&self, order: &WorkOrder) {
        for st in &order.stages {
            for u in &st.units {
                if u.sandbox_path.trim().is_empty() {
                    continue;
                }
                if let Some(driver) = find_driver(&u.driver_id) {
                    let handle = sandbox_handle_from_unit(u, order);
                    let _ = driver.cleanup_sandbox(&handle);
                    let _ = self.work_repo.clear_unit_sandbox_path(&u.id);
                }
            }
        }
    }

    /// Collect ephemeral provider sessions held by units of `order`, clear their DB pointers
    /// immediately, and return `(provider, session_id)` pairs safe to delete externally
    /// (never touching any live room session or active sibling WorkOrder session).
    pub(super) fn detach_reapable_order_sessions(
        &self,
        order: &WorkOrder,
    ) -> (Vec<(String, String)>, HashSet<String>) {
        let mut protected = self
            .room_repo
            .list_known_provider_session_ids()
            .unwrap_or_default();
        if let Ok(active_other) = self
            .work_repo
            .list_active_unit_provider_session_ids(&order.id)
        {
            protected.extend(active_other);
        }

        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut targets: Vec<(String, String)> = Vec::new();
        for st in &order.stages {
            for u in &st.units {
                let sid = u.provider_session_id.trim();
                if sid.is_empty() {
                    continue;
                }
                let _ = self.work_repo.clear_unit_provider_session_id(&u.id);
                if protected.contains(sid) {
                    continue;
                }
                let provider = self
                    .agent_repo
                    .get(&u.agent_id)
                    .ok()
                    .flatten()
                    .map(|a| a.provider)
                    .unwrap_or_default();
                if provider.trim().is_empty() {
                    continue;
                }
                let key = (provider.clone(), sid.to_string());
                if seen.insert(key.clone()) {
                    targets.push(key);
                }
            }
        }
        (targets, protected)
    }

    /// Reap all ephemeral provider sessions of a terminally finished/cancelled/deleted WorkOrder:
    /// clears DB pointers immediately and dispatches provider-agnostic `delete_session` cleanup
    /// asynchronously so UI operations never stall on external CLI commands.
    pub(super) fn reap_order_sessions(&self, order: &WorkOrder) {
        let (targets, protected) = self.detach_reapable_order_sessions(order);
        if targets.is_empty() {
            return;
        }
        let fallback_ws = default_workspace_dir();
        let settings = self
            .settings_repo
            .get(&fallback_ws)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));
        let runtime_dir = self.paths.runtime_dir.clone();
        crate::shared::runtime::spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                for (provider, sid) in targets {
                    if cleanup_ephemeral_provider_session(
                        &provider,
                        &sid,
                        &protected,
                        &settings,
                        Some(runtime_dir.as_path()),
                    ) {
                        tracing::debug!(
                            "[work:cleanup] reaped ephemeral `{}` work session `{}`",
                            provider,
                            sid
                        );
                    }
                }
            })
            .await;
        });
    }
}
