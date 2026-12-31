use crate::application::work::prompt_builder::{
    build_chat_sandbox_review_context, build_chat_sandbox_rework_context,
};
use crate::domain::agent::normalize_role_key;
use crate::domain::orchestration::directives::{
    sanitize_work_brief, ReadyWorkDirective, WorkOrderDirective,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::launch_planner::{
    build_scoped_stage_with_access_mode, default_driver_for_role, derive_stages_from_room,
    extract_auto_title, is_non_pipeline_role, room_has_chat_reviewer,
};
use crate::domain::work::{
    ApprovalPolicy, CreateWorkOrderInput, EffectLevel, IsolationMode, QuickLaunchWorkOrderInput,
    WorkOrder, WorkOrderStatus, WorkStageKind, WorkStageStatus, WritePermissionRequest,
};
use crate::infra::work::registry::detect_best_driver;
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::default_workspace_dir;

use super::{AgentWorkRequestOutcome, ChatReviewVerdictOutcome, WorkService};

impl WorkService {
    /// One-click / natural-language launch of a role-driven multi-stage WorkOrder directly from a
    /// chat room, applying the user's configured global `work_autonomy_policy`.
    pub fn quick_launch_from_room(
        &self,
        input: &QuickLaunchWorkOrderInput,
        explicit_mentions: &[String],
    ) -> AppResult<WorkOrder> {
        let room = self
            .room_repo
            .get(input.room_id.trim())?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }

        // Idempotency guard: if this exact plan message already launched a non-cancelled WorkOrder
        // (e.g. rapid double-click or button + Admin race), return the existing WorkOrder instead of duplicating.
        if let Some(mid) = input.source_msg_id {
            if let Some(existing_id) = self
                .work_repo
                .find_existing_order_id_for_source_msg(&room.id, mid)?
            {
                if let Ok(existing) = self.get_order(&existing_id) {
                    return Ok(existing);
                }
            }
        }
        let fallback_ws = default_workspace_dir();
        let settings = self
            .settings_repo
            .get(&fallback_ws)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));
        let locale = PromptLocale::from_code(&settings.locale);

        let policy = input
            .policy_override
            .clone()
            .unwrap_or_else(|| ApprovalPolicy::from_str_lossy(&settings.work_autonomy_policy));

        let effective_cwd = if !room.cwd.trim().is_empty() {
            room.cwd.trim().to_string()
        } else if !room.workspace_id.trim().is_empty() {
            self.ws_repo.resolve_effective_cwd(&room.workspace_id)?
        } else {
            String::new()
        };
        let ws_name = if !room.workspace_id.trim().is_empty() {
            self.ws_repo
                .get(&room.workspace_id)?
                .map(|w| w.name)
                .unwrap_or_default()
        } else {
            String::new()
        };

        let mut brief = input.brief.trim().to_string();
        if brief.is_empty() {
            if let Some(mid) = input.source_msg_id {
                if let Ok(recent) = self.msg_repo.list(&room.id, 0, 40) {
                    if let Some(m) = recent.into_iter().find(|m| m.id == mid) {
                        brief = m.content.trim().to_string();
                    }
                }
            }
        }
        brief = sanitize_work_brief(&brief);
        let title = if input.title.trim().is_empty() {
            extract_auto_title(&brief, &room.name)
        } else {
            input.title.trim().to_string()
        };

        let applicant_id = input.applicant_agent_id.trim();
        if !applicant_id.is_empty() {
            let req_effect = input.effect_level.clone().unwrap_or(EffectLevel::Mutating);
            let needs_local_dir = matches!(req_effect, EffectLevel::Additive | EffectLevel::Mutating);
            if needs_local_dir
                && (effective_cwd.trim().is_empty()
                    || !std::path::Path::new(effective_cwd.trim()).is_dir())
            {
                return Err(AppError::with_detail(
                    "work.local_dir_required",
                    "Cannot start local file execution: this group/project has no valid local folder bound on disk.",
                ));
            }
            let requested_role = input
                .suggested_roles
                .first()
                .map(|s| s.as_str())
                .unwrap_or("");
            let stage = build_scoped_stage_with_access_mode(
                &room,
                applicant_id,
                requested_role,
                req_effect.as_str(),
                &input.subtasks,
                &room.workspace_id,
                &ws_name,
                &effective_cwd,
                locale,
            )
            .ok_or_else(|| {
                AppError::with_detail(
                    "work.stages_required",
                    "Applicant agent is not a member of this room",
                )
            })?;

            let verified_doc_ids = self.verify_room_doc_ids(&room.workspace_id, &input.doc_ids);
            let next_role = if !input.next_role.trim().is_empty() {
                input.next_role.trim().to_string()
            } else if req_effect == EffectLevel::Mutating
                && room_has_chat_reviewer(&room, applicant_id)
            {
                "review".to_string()
            } else {
                String::new()
            };

            let isolation_mode = if req_effect.is_direct_execution() {
                IsolationMode::InPlace
            } else {
                IsolationMode::Sandbox
            };

            let create_input = CreateWorkOrderInput {
                title,
                brief,
                root_workspace_id: room.workspace_id.clone(),
                source_room_id: room.id.clone(),
                source_msg_id: input.source_msg_id,
                source_doc_ids: verified_doc_ids,
                isolation_mode,
                approval_policy: policy,
                effect_level: Some(req_effect),
                max_rework_rounds: Some(2),
                parent_agent_id: applicant_id.to_string(),
                next_role,
                target_order_id: String::new(),
                stages: vec![stage],
                ..Default::default()
            };
            return self.create_order_with_subdir_hint_in_space(
                &room.space_id,
                &create_input,
                true,
                input.target_subdir.trim(),
            );
        }

        let from_chat_proposal = input.source_msg_id.is_some();
        let stages = derive_stages_from_room(
            &room,
            &room.workspace_id,
            &ws_name,
            &effective_cwd,
            from_chat_proposal,
            &input.suggested_roles,
            explicit_mentions,
            locale,
        );
        if stages.is_empty() {
            return Err(AppError::with_detail(
                "work.stages_required",
                "No eligible members available in room to launch collaboration stages",
            ));
        }

        let create_input = CreateWorkOrderInput {
            title,
            brief,
            root_workspace_id: room.workspace_id.clone(),
            source_room_id: room.id.clone(),
            source_msg_id: input.source_msg_id,
            source_doc_ids: Vec::new(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: policy,
            effect_level: None,
            max_rework_rounds: Some(2),
            parent_agent_id: String::new(),
            next_role: String::new(),
            target_order_id: String::new(),
            stages,
            ..Default::default()
        };
        self.create_order_with_subdir_hint_in_space(
            &room.space_id,
            &create_input,
            true,
            input.target_subdir.trim(),
        )
    }

    fn verify_room_doc_ids(&self, workspace_id: &str, raw_doc_ids: &[i64]) -> Vec<i64> {
        let root_ws_id = self
            .ws_repo
            .resolve_root_workspace(workspace_id)
            .ok()
            .flatten()
            .map(|(rid, _)| rid)
            .unwrap_or_else(|| workspace_id.to_string());
        let mut verified: Vec<i64> = Vec::new();
        if !root_ws_id.is_empty() {
            for &did in raw_doc_ids {
                if did > 0
                    && !verified.contains(&did)
                    && self
                        .doc_repo
                        .get_published_in_root(&root_ws_id, did)
                        .ok()
                        .flatten()
                        .is_some()
                {
                    verified.push(did);
                }
            }
        }
        verified
    }

    /// Unified backend capability & write-permission engineering gate for agent Workbench requests
    /// (called by both One Platform MCP `launch_work_order` and non-MCP fallback `[WORK_ORDER]`):
    /// - Read-only requests (`access_mode == "read"`, or role-inferred `knowledge_doc` when omitted):
    ///   strictly zero-copy `knowledge_doc`, starts immediately with no user sign-off button;
    /// - Write requests (`access_mode == "write"`, or role-inferred mutating work when omitted):
    ///   verifies active room and real bound local directory on disk (multiple independent sandbox
    ///   orders in the same room are allowed in parallel since each runs in its own isolated sandbox).
    ///   Under `FullAuto`/`SandboxAuto` launches immediately; otherwise signs a structured
    ///   `WritePermissionRequest` for explicit user approval in chat (zero zombie drafts).
    pub fn evaluate_agent_work_request(
        &self,
        room_id: &str,
        parent_agent_id: &str,
        source_msg_id: Option<i64>,
        directive: &WorkOrderDirective,
        fallback_brief: &str,
    ) -> AppResult<AgentWorkRequestOutcome> {
        let room = self
            .room_repo
            .get(room_id.trim())?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let parent_member = room
            .members
            .iter()
            .find(|m| m.agent.id == parent_agent_id)
            .ok_or_else(|| {
                AppError::with_detail(
                    "work.stages_required",
                    "Initiating parent agent is not a member of this room",
                )
            })?;

        let fallback_ws = default_workspace_dir();
        let settings = self
            .settings_repo
            .get(&fallback_ws)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));
        let policy = ApprovalPolicy::from_str_lossy(&settings.work_autonomy_policy);

        let effective_cwd = if !room.cwd.trim().is_empty() {
            room.cwd.trim().to_string()
        } else if !room.workspace_id.trim().is_empty() {
            self.ws_repo.resolve_effective_cwd(&room.workspace_id)?
        } else {
            String::new()
        };
        let has_real_local_dir =
            !effective_cwd.trim().is_empty() && std::path::Path::new(effective_cwd.trim()).is_dir();

        let parent_role = normalize_role_key(&parent_member.agent.title);
        let effective_role = if !directive.role.trim().is_empty()
            && !is_non_pipeline_role(normalize_role_key(&directive.role))
        {
            normalize_role_key(&directive.role)
        } else if !is_non_pipeline_role(parent_role) {
            parent_role
        } else {
            "general"
        };

        let effect_level = match EffectLevel::parse_opt(&directive.access_mode) {
            Some(lvl) => lvl,
            None => {
                if has_real_local_dir && default_driver_for_role(effective_role) != "knowledge_doc" {
                    EffectLevel::Mutating
                } else {
                    EffectLevel::ReadOnly
                }
            }
        };

        if effect_level == EffectLevel::ReadOnly {
            let mut read_dir = directive.clone();
            read_dir.access_mode = EffectLevel::ReadOnly.as_str().to_string();
            let order = self.launch_scoped_order_from_agent_inner(
                room_id,
                parent_agent_id,
                source_msg_id,
                &read_dir,
                fallback_brief,
                false,
            )?;
            return Ok(AgentWorkRequestOutcome::Launched(order));
        }

        // W1 (Additive) and W3 (Mutating) require a real local folder on disk;
        // W2 (Action) works both with a bound local folder AND without one (pure 3rd-party MCP).
        if matches!(effect_level, EffectLevel::Additive | EffectLevel::Mutating)
            && !has_real_local_dir
        {
            return Err(AppError::with_detail(
                "work.local_dir_required",
                "Write permission denied: this group/project has no valid local folder bound on disk. Share deliverables in chat or Project Space instead.",
            ));
        }

        let auto_launch_now = match effect_level {
            EffectLevel::ReadOnly => true,
            EffectLevel::Additive | EffectLevel::Action => matches!(
                policy,
                ApprovalPolicy::FullAuto
                    | ApprovalPolicy::SandboxAuto
                    | ApprovalPolicy::GateStartAndDeliver
            ),
            EffectLevel::Mutating => {
                matches!(policy, ApprovalPolicy::FullAuto | ApprovalPolicy::SandboxAuto)
            }
        };

        if auto_launch_now {
            let mut exec_dir = directive.clone();
            exec_dir.access_mode = effect_level.as_str().to_string();
            let order = self.launch_scoped_order_from_agent_inner(
                room_id,
                parent_agent_id,
                source_msg_id,
                &exec_dir,
                fallback_brief,
                true,
            )?;
            return Ok(AgentWorkRequestOutcome::Launched(order));
        }

        let brief = if !directive.brief.trim().is_empty() {
            sanitize_work_brief(directive.brief.trim())
        } else {
            sanitize_work_brief(fallback_brief.trim())
        };
        let title = if !directive.title.trim().is_empty() {
            directive.title.trim().to_string()
        } else {
            extract_auto_title(&brief, &room.name)
        };
        let verified_doc_ids = self.verify_room_doc_ids(&room.workspace_id, &directive.doc_ids);
        let next_role = if !directive.next_role.trim().is_empty() {
            directive.next_role.trim().to_string()
        } else if effect_level == EffectLevel::Mutating
            && room_has_chat_reviewer(&room, parent_agent_id)
        {
            "review".to_string()
        } else {
            String::new()
        };
        let driver_id = if effect_level.is_direct_execution() {
            "direct_action".to_string()
        } else {
            let detected = detect_best_driver(std::path::Path::new(&effective_cwd));
            if detected.driver_id.is_empty() {
                "file_asset".to_string()
            } else {
                detected.driver_id
            }
        };

        Ok(AgentWorkRequestOutcome::AwaitingUserPermission(
            WritePermissionRequest {
                title,
                brief,
                applicant_agent_id: parent_agent_id.to_string(),
                applicant_name: parent_member.effective_name().to_string(),
                role: effective_role.to_string(),
                next_role,
                target_cwd: effective_cwd,
                driver_id,
                effect_level,
                doc_ids: verified_doc_ids,
                subtasks: directive.subtasks.clone(),
                target_subdir: directive.target_subdir.trim().to_string(),
            },
        ))
    }

    /// Engineering gate for legacy non-MCP `[READY_WORK]` fallback directives: applies the same
    /// active-room, real-local-dir, non-conflicting-order, and write-target checks so even non-MCP
    /// harnesses emit the exact same backend-signed `WritePermissionRequest` contract.
    pub fn validate_fallback_write_ready(
        &self,
        room_id: &str,
        applicant_agent_id: &str,
        rw: &ReadyWorkDirective,
        fallback_brief: &str,
    ) -> Option<WritePermissionRequest> {
        let room = self.room_repo.get(room_id.trim()).ok().flatten()?;
        if room.is_dissolved() {
            return None;
        }
        let member = room.members.iter().find(|m| m.agent.id == applicant_agent_id)?;
        let effective_cwd = if !room.cwd.trim().is_empty() {
            room.cwd.trim().to_string()
        } else if !room.workspace_id.trim().is_empty() {
            self.ws_repo.resolve_effective_cwd(&room.workspace_id).ok()?
        } else {
            String::new()
        };
        if effective_cwd.trim().is_empty() || !std::path::Path::new(effective_cwd.trim()).is_dir() {
            return None;
        }
        if !rw.roles.is_empty()
            && rw
                .roles
                .iter()
                .all(|r| default_driver_for_role(normalize_role_key(r)) == "knowledge_doc")
        {
            return None;
        }

        let brief = sanitize_work_brief(fallback_brief.trim());
        let title = if !rw.title.trim().is_empty() {
            rw.title.trim().to_string()
        } else {
            extract_auto_title(&brief, &room.name)
        };
        let role = rw
            .roles
            .iter()
            .map(|r| normalize_role_key(r))
            .find(|&rk| default_driver_for_role(rk) != "knowledge_doc")
            .unwrap_or_else(|| normalize_role_key(&member.agent.title))
            .to_string();
        let next_role = if room_has_chat_reviewer(&room, applicant_agent_id) {
            "review".to_string()
        } else {
            String::new()
        };
        let detected = detect_best_driver(std::path::Path::new(&effective_cwd));
        let driver_id = if detected.driver_id.is_empty() {
            "file_asset".to_string()
        } else {
            detected.driver_id
        };

        Some(WritePermissionRequest {
            title,
            brief,
            applicant_agent_id: applicant_agent_id.to_string(),
            applicant_name: member.effective_name().to_string(),
            role,
            next_role,
            target_cwd: effective_cwd,
            driver_id,
            effect_level: EffectLevel::Mutating,
            doc_ids: Vec::new(),
            subtasks: Vec::new(),
            target_subdir: String::new(),
        })
    }

    /// Launch a single-stage scoped WorkOrder initiated by a strong-model Parent Agent via
    /// `[WORK_ORDER: {...}]`:
    /// - Strictly single stage (never pre-builds a monolithic multi-role pipeline);
    /// - Supports 0..6 parallel sub-agents that report strictly to `parent_agent_id`;
    /// - Honors the user's configured `work_autonomy_policy` (`explicit_launch = false` so
    ///   mutating file edits pause at `PendingApproval` when policy requires start confirmation,
    ///   while read-only research/review starts immediately).
    pub fn launch_scoped_order_from_agent(
        &self,
        room_id: &str,
        parent_agent_id: &str,
        source_msg_id: Option<i64>,
        directive: &WorkOrderDirective,
        fallback_brief: &str,
    ) -> AppResult<WorkOrder> {
        self.launch_scoped_order_from_agent_inner(
            room_id,
            parent_agent_id,
            source_msg_id,
            directive,
            fallback_brief,
            false,
        )
    }

    fn launch_scoped_order_from_agent_inner(
        &self,
        room_id: &str,
        parent_agent_id: &str,
        source_msg_id: Option<i64>,
        directive: &WorkOrderDirective,
        fallback_brief: &str,
        explicit_launch: bool,
    ) -> AppResult<WorkOrder> {
        let room = self
            .room_repo
            .get(room_id.trim())?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        if room.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }

        if let Some(mid) = source_msg_id {
            if let Some(existing_id) = self
                .work_repo
                .find_existing_order_id_for_source_msg(&room.id, mid)?
            {
                if let Ok(existing) = self.get_order(&existing_id) {
                    return Ok(existing);
                }
            }
        }

        let fallback_ws = default_workspace_dir();
        let settings = self
            .settings_repo
            .get(&fallback_ws)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback_ws));
        let locale = PromptLocale::from_code(&settings.locale);
        let policy = ApprovalPolicy::from_str_lossy(&settings.work_autonomy_policy);

        let effective_cwd = if !room.cwd.trim().is_empty() {
            room.cwd.trim().to_string()
        } else if !room.workspace_id.trim().is_empty() {
            self.ws_repo.resolve_effective_cwd(&room.workspace_id)?
        } else {
            String::new()
        };
        let ws_name = if !room.workspace_id.trim().is_empty() {
            self.ws_repo
                .get(&room.workspace_id)?
                .map(|w| w.name)
                .unwrap_or_default()
        } else {
            String::new()
        };

        let stage = build_scoped_stage_with_access_mode(
            &room,
            parent_agent_id,
            &directive.role,
            &directive.access_mode,
            &directive.subtasks,
            &room.workspace_id,
            &ws_name,
            &effective_cwd,
            locale,
        )
        .ok_or_else(|| {
            AppError::with_detail(
                "work.stages_required",
                "Initiating parent agent is not a member of this room",
            )
        })?;

        // Parent-owned context packaging: sub-agents never read raw group chat history.
        // Instead, bind only the Project Space documents explicitly chosen by the Parent Agent
        // (strictly scoped to the room's root Project Space) plus the parent's `brief` / subtasks.
        let verified_doc_ids = self.verify_room_doc_ids(&room.workspace_id, &directive.doc_ids);

        let mut brief = if !directive.brief.trim().is_empty() {
            sanitize_work_brief(directive.brief.trim())
        } else {
            sanitize_work_brief(fallback_brief.trim())
        };
        // When a Parent Reviewer explicitly hands a target sandbox WorkOrder (`target_order_id`)
        // to parallel sub-reviewers, attach only sandbox paths & compact artifact manifest (no diff stuffing).
        let target_oid = directive.target_order_id.trim().to_string();
        if !target_oid.is_empty() {
            if let Ok(target_order) = self.get_order(&target_oid) {
                let review_pkg = build_chat_sandbox_review_context(&target_order, locale);
                if brief.is_empty() {
                    brief = review_pkg;
                } else {
                    brief = format!("{brief}\n\n{review_pkg}");
                }
            }
        }
        let title = if !directive.title.trim().is_empty() {
            directive.title.trim().to_string()
        } else {
            extract_auto_title(&brief, &room.name)
        };

        let has_direct_unit = stage
            .units
            .iter()
            .any(|u| u.driver_id.eq_ignore_ascii_case("direct_action"));
        let is_likely_mutating = !effective_cwd.trim().is_empty()
            && stage.units.iter().any(|u| {
                !u.driver_id.eq_ignore_ascii_case("knowledge_doc")
                    && !u.driver_id.eq_ignore_ascii_case("direct_action")
            });
        let resolved_effect = match EffectLevel::parse_opt(&directive.access_mode) {
            Some(lvl) => lvl,
            None => {
                if is_likely_mutating {
                    EffectLevel::Mutating
                } else if has_direct_unit {
                    EffectLevel::Action
                } else {
                    EffectLevel::ReadOnly
                }
            }
        };
        let next_role = if !directive.next_role.trim().is_empty() {
            directive.next_role.trim().to_string()
        } else if resolved_effect == EffectLevel::Mutating
            && room_has_chat_reviewer(&room, parent_agent_id)
        {
            "review".to_string()
        } else {
            String::new()
        };
        let isolation_mode = if resolved_effect.is_direct_execution() {
            IsolationMode::InPlace
        } else {
            IsolationMode::Sandbox
        };

        let create_input = CreateWorkOrderInput {
            title,
            brief,
            root_workspace_id: room.workspace_id.clone(),
            source_room_id: room.id.clone(),
            source_msg_id,
            source_doc_ids: verified_doc_ids,
            isolation_mode,
            approval_policy: policy,
            effect_level: Some(resolved_effect),
            max_rework_rounds: Some(2),
            parent_agent_id: parent_agent_id.to_string(),
            next_role,
            target_order_id: target_oid,
            stages: vec![stage],
            ..Default::default()
        };
        self.create_order_with_subdir_hint_in_space(
            &room.space_id,
            &create_input,
            explicit_launch,
            directive.target_subdir.trim(),
        )
    }

    /// Build injected read-only sandbox review or rework context for an active room WorkOrder
    /// when Group Admin wakes a Reviewer (for `AwaitingReview`) or Developer (for `AwaitingRework`).
    pub fn build_active_room_work_context(
        &self,
        room_id: &str,
        agent_id: &str,
        role_key: &str,
        locale: PromptLocale,
    ) -> Option<(String, String)> {
        if matches!(role_key, "companion" | "coordination") {
            return None;
        }
        if let Ok(Some(order)) = self
            .work_repo
            .find_latest_order_by_statuses_in_room(room_id, &[WorkOrderStatus::AwaitingReview])
        {
            if agent_id != order.parent_agent_id {
                let room_has_dedicated_reviewer = self
                    .room_repo
                    .get(room_id)
                    .ok()
                    .flatten()
                    .map(|r| {
                        let admin_id = r.admin_agent_id.trim();
                        r.members.iter().any(|m| {
                            m.agent.id != order.parent_agent_id
                                && (admin_id.is_empty() || m.agent.id != admin_id)
                                && normalize_role_key(&m.agent.title) == "review"
                        })
                    })
                    .unwrap_or(false);
                if !room_has_dedicated_reviewer || role_key == "review" {
                    let block = build_chat_sandbox_review_context(&order, locale);
                    return Some((order.id, block));
                }
            }
        }
        if let Ok(Some(order)) = self.work_repo.find_latest_order_by_statuses_in_room(
            room_id,
            &[WorkOrderStatus::AwaitingRework, WorkOrderStatus::Paused],
        ) {
            if order.status == WorkOrderStatus::AwaitingRework
                || order.is_paused_by_upstream_blocker()
            {
                let is_order_producer = agent_id == order.parent_agent_id
                    || order.stages.iter().any(|st| {
                        st.stage_kind == WorkStageKind::Produce
                            && st.units.iter().any(|u| u.agent_id == agent_id)
                    });
                if is_order_producer || role_key == "execution" {
                    let block = build_chat_sandbox_rework_context(&order, locale);
                    return Some((order.id, block));
                }
            }
        }
        None
    }

    /// Record a review verdict (`approved` or `changes_requested`) issued in group chat against
    /// an `AwaitingReview` sandbox WorkOrder, advancing it to `ReadyToDeliver` / `AutoDeliver`
    /// or `AwaitingRework` (with `max_rework_rounds` guard).
    pub fn record_chat_review_verdict(
        &self,
        order_id: &str,
        reviewer_agent_id: &str,
        reviewer_name: &str,
        verdict: &str,
        summary: &str,
    ) -> AppResult<ChatReviewVerdictOutcome> {
        let order = self.get_order(order_id)?;
        self.ensure_order_room_active(&order)?;
        if order.status != WorkOrderStatus::AwaitingReview {
            return Err(AppError::with_detail(
                "work.invalid_transition",
                format!("Order '{}' is not awaiting review", order.id),
            ));
        }
        let stage_id = order
            .stages
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_default();
        let unit_ids: Vec<String> = order
            .stages
            .first()
            .map(|s| s.units.iter().map(|u| u.id.clone()).collect())
            .unwrap_or_default();
        if !stage_id.is_empty() {
            let _ = self.work_repo.record_review(
                &stage_id,
                &order.id,
                reviewer_agent_id,
                reviewer_name,
                verdict,
                summary.trim(),
                &unit_ids,
            );
        }

        if verdict == "approved" {
            self.work_repo.update_order_state(
                &order.id,
                &WorkOrderStatus::ReadyToDeliver,
                order.current_stage_index,
                order.rework_count,
                None,
            )?;
            let updated = self.get_order(&order.id)?;
            self.emit_order_update(&updated);
            self.emit_orders_list();
            if let Some(distiller) = self.experience_distiller.get() {
                distiller.spawn_distill_from_verified_rework(updated.clone());
                if updated.rework_count == 0 && !updated.parent_agent_id.trim().is_empty() {
                    distiller.record_role_lead_calibration_outcome(
                        &updated.source_room_id,
                        updated.parent_agent_id.trim(),
                        "solo_ok",
                        "work_approved",
                        0,
                        updated.source_msg_id,
                        &updated.id,
                        "",
                        (updated.created_at - 1800.0).max(0.0),
                        false,
                    );
                }
            }
            if updated.approval_policy == ApprovalPolicy::FullAuto {
                self.spawn_auto_deliver(updated.id.clone());
                return Ok(ChatReviewVerdictOutcome::AutoDelivering { order_id: updated.id });
            }
            return Ok(ChatReviewVerdictOutcome::ReadyToDeliver { order_id: updated.id });
        }

        // `changes_requested` (`BLOCK`)
        if order.rework_count >= order.max_rework_rounds {
            if !stage_id.is_empty() {
                let _ = self
                    .work_repo
                    .update_stage_state(&stage_id, &WorkStageStatus::AwaitingGate, None);
            }
            self.work_repo.update_order_state(
                &order.id,
                &WorkOrderStatus::AwaitingStageGate,
                order.current_stage_index,
                order.rework_count,
                None,
            )?;
            let updated = self.get_order(&order.id)?;
            self.emit_order_update(&updated);
            return Ok(ChatReviewVerdictOutcome::MaxReworkReached { order_id: updated.id });
        }

        self.work_repo.update_order_state(
            &order.id,
            &WorkOrderStatus::AwaitingRework,
            order.current_stage_index,
            order.rework_count,
            None,
        )?;
        let updated = self.get_order(&order.id)?;
        if let Some(distiller) = self.experience_distiller.get() {
            if !updated.parent_agent_id.trim().is_empty() {
                distiller.record_role_lead_calibration_outcome(
                    &updated.source_room_id,
                    updated.parent_agent_id.trim(),
                    "solo_miss",
                    "work_rework",
                    updated.rework_count + 1,
                    updated.source_msg_id,
                    &updated.id,
                    summary.trim(),
                    (updated.created_at - 1800.0).max(0.0),
                    false,
                );
            }
        }
        self.emit_order_update(&updated);
        let parent_name = self
            .agent_repo
            .get(&updated.parent_agent_id)
            .ok()
            .flatten()
            .map(|a| a.name)
            .unwrap_or_default();
        Ok(ChatReviewVerdictOutcome::NeedsRework {
            order_id: updated.id,
            parent_agent_id: updated.parent_agent_id,
            parent_name,
            round_next: updated.rework_count + 1,
        })
    }
}
