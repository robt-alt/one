use serde_json::{json, Map, Value};

use crate::application::work::{AgentWorkRequestOutcome, WorkService};
use crate::domain::agent::{normalize_role_key, parse_role_enum};
use crate::domain::orchestration::directives::{
    parse_subtask_spawn_spec, WorkOrderDirective, WorkSubtaskSpec,
};
use crate::domain::work::planner::sanitize_relative_subdir;
use crate::domain::work::{EffectLevel, ReworkWorkOrderInput, WorkOrderStatus, WorkStageKind};
use crate::infra::mcp::{
    McpReviewVerdict, McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope,
    PlatformToolGroup,
};

/// Upper-layer Workbench orchestration tools (`launch_work_order`, `rework_work_order`)
/// exposed strictly on active group-chat turns (`scope.allow_workbench`).
pub struct WorkbenchToolGroup {
    work: WorkService,
}

impl WorkbenchToolGroup {
    pub fn new(work: WorkService) -> Self {
        Self { work }
    }

    fn handle_launch_work_order(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let brief = args
            .get("brief")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if title.is_empty() && brief.is_empty() {
            return Err("Provide at least `title` and `brief`.".to_string());
        }

        let role = args
            .get("role")
            .and_then(|v| v.as_str())
            .and_then(parse_role_enum)
            .unwrap_or("")
            .to_string();
        let access_mode = args
            .get("access_mode")
            .or_else(|| args.get("mode"))
            .and_then(|v| v.as_str())
            .and_then(EffectLevel::parse_opt)
            .map(|lvl| lvl.as_str().to_string())
            .unwrap_or_default();
        let next_role = args
            .get("next_role")
            .and_then(|v| v.as_str())
            .and_then(parse_role_enum)
            .unwrap_or("")
            .to_string();
        let mut target_order_id = args
            .get("target_order_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let target_subdir = args
            .get("target_subdir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let doc_ids: Vec<i64> = args
            .get("doc_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_i64())
                    .filter(|&id| id > 0)
                    .collect()
            })
            .unwrap_or_default();
        let subtasks: Vec<WorkSubtaskSpec> = args
            .get("subtasks")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let m = item.as_object()?;
                        let st_title = m.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
                        let st_brief = m.get("brief").and_then(|v| v.as_str()).unwrap_or("").trim();
                        if st_title.is_empty() && st_brief.is_empty() {
                            return None;
                        }
                        let st_assignee = m
                            .get("assignee_id")
                            .or_else(|| m.get("agent_id"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("")
                            .to_string();
                        let st_subdir = m
                            .get("target_subdir")
                            .and_then(|v| v.as_str())
                            .map(sanitize_relative_subdir)
                            .unwrap_or_default();
                        let st_spawn = m
                            .get("spawn_spec")
                            .and_then(parse_subtask_spawn_spec);
                        Some(WorkSubtaskSpec {
                            title: if st_title.is_empty() {
                                st_brief.chars().take(28).collect()
                            } else {
                                st_title.to_string()
                            },
                            brief: if st_brief.is_empty() {
                                st_title.to_string()
                            } else {
                                st_brief.to_string()
                            },
                            assignee_id: st_assignee,
                            target_subdir: st_subdir,
                            spawn_spec: st_spawn,
                        })
                    })
                    .take(8)
                    .collect()
            })
            .unwrap_or_default();

        // Auto-bind `target_order_id` if a reviewer spawns a parallel read-only review order while
        // an active `AwaitingReview` sandbox order exists in the room.
        if target_order_id.is_empty() && (access_mode.is_empty() || access_mode == "read") {
            let is_review_role = role == "review"
                || (role.is_empty()
                    && self
                        .work
                        .agent_repo
                        .get(&scope.agent_id)
                        .ok()
                        .flatten()
                        .map(|a| normalize_role_key(&a.title) == "review")
                        .unwrap_or(false));
            if is_review_role {
                if let Ok(orders) = self.work.work_repo.list_orders() {
                    if let Some(target) = orders.into_iter().find(|o| {
                        o.source_room_id == scope.room_id
                            && o.status == WorkOrderStatus::AwaitingReview
                    }) {
                        target_order_id = target.id;
                    }
                }
            }
        }

        let dir = WorkOrderDirective {
            title,
            role,
            access_mode,
            brief,
            next_role,
            target_order_id,
            target_subdir,
            doc_ids,
            subtasks,
        };

        let outcome = self
            .work
            .evaluate_agent_work_request(
                &scope.room_id,
                &scope.agent_id,
                None,
                &dir,
                &dir.brief,
            )
            .map_err(|e| format!("Failed to evaluate Workbench request ({}): {}", e.code, e.detail))?;

        match outcome {
            AgentWorkRequestOutcome::Launched(order) => {
                effects.launched_work_order_id = Some(order.id.clone());
                tracing::info!(
                    "[mcp:launch_work_order] launched room={} parent={} order={} status={} units={}",
                    scope.room_id,
                    scope.agent_id,
                    order.id,
                    order.status.as_str(),
                    order.stages.first().map(|s| s.units.len()).unwrap_or(0),
                );
                Ok(format!(
                    "WorkOrder `{}` started in One Workbench (status={}). Briefly inform the group and finish your turn without attempting local edits.",
                    order.id,
                    order.status.as_str()
                ))
            }
            AgentWorkRequestOutcome::AwaitingUserPermission(req) => {
                let target_cwd = req.target_cwd.clone();
                let driver_id = req.driver_id.clone();
                let eff = req.effect_level.clone();
                effects.write_permission_request = Some(req);
                tracing::info!(
                    "[mcp:launch_work_order] permission_requested room={} applicant={} effect={} cwd={} driver={}",
                    scope.room_id,
                    scope.agent_id,
                    eff.as_str(),
                    target_cwd,
                    driver_id,
                );
                if eff == EffectLevel::Action {
                    Ok(
                        "Direct action request verified and queued for one-click user approval (no sandbox merge required). Summarize the concrete action briefly and end your turn so the user can approve and run."
                            .to_string(),
                    )
                } else {
                    Ok(format!(
                        "Write permission request verified and queued for user authorization (sandbox_dir=`{target_cwd}`, driver=`{driver_id}`). Do NOT edit local files in this read-only chat; summarize your confirmed implementation plan briefly so the user can click to authorize and launch the sandbox."
                    ))
                }
            }
        }
    }

    fn handle_rework_work_order(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let order_id = args
            .get("order_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let feedback = args
            .get("feedback")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let target_unit_ids: Vec<String> = args
            .get("target_unit_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let target_oid = if !order_id.is_empty() {
            order_id
        } else {
            self.work
                .work_repo
                .list_orders()
                .ok()
                .and_then(|orders| {
                    let room_orders: Vec<_> = orders
                        .into_iter()
                        .filter(|o| o.source_room_id == scope.room_id)
                        .collect();
                    room_orders
                        .iter()
                        .find(|o| {
                            o.status == WorkOrderStatus::AwaitingRework
                                && (o.parent_agent_id.is_empty()
                                    || o.parent_agent_id == scope.agent_id
                                    || o.stages.iter().any(|st| {
                                        st.stage_kind == WorkStageKind::Produce
                                            && st.units.iter().any(|u| u.agent_id == scope.agent_id)
                                    }))
                        })
                        .or_else(|| {
                            room_orders
                                .iter()
                                .find(|o| o.is_paused_by_upstream_blocker())
                        })
                        .map(|o| o.id.clone())
                })
                .ok_or_else(|| {
                    "No active AwaitingRework or upstream-blocked Paused WorkOrder found in this room"
                        .to_string()
                })?
        };

        let order = self
            .work
            .request_rework(
                &target_oid,
                &ReworkWorkOrderInput {
                    feedback,
                    target_unit_ids,
                },
            )
            .map_err(|e| format!("Failed to start rework ({}): {}", e.code, e.detail))?;

        effects.launched_work_order_id = Some(order.id.clone());

        tracing::info!(
            "[mcp:rework_work_order] room={} parent={} order={} round={}",
            scope.room_id,
            scope.agent_id,
            order.id,
            order.rework_count,
        );

        Ok(format!(
            "WorkOrder `{}` rework started in the existing Workbench sandbox (round={}). Briefly inform the group and end your turn.",
            order.id, order.rework_count
        ))
    }

    fn handle_submit_review_verdict(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let verdict = match args
            .get("verdict")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("approved") => "approved".to_string(),
            Some("changes_requested") => "changes_requested".to_string(),
            Some("blocked_upstream") => "blocked_upstream".to_string(),
            _ => {
                return Err(
                    "Invalid `verdict`: must be strictly \"approved\", \"changes_requested\", or \"blocked_upstream\"."
                        .to_string(),
                )
            }
        };
        let summary = args
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if summary.is_empty() {
            return Err(
                "Provide a non-empty `summary` describing checks run and review findings."
                    .to_string(),
            );
        }

        let raw_targets: Vec<String> = args
            .get("target_unit_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let target_unit_ids: Vec<String> = if scope.review_valid_unit_ids.is_empty() {
            raw_targets
        } else {
            let mut filtered = Vec::new();
            for tid in raw_targets {
                if scope.review_valid_unit_ids.contains(&tid) && !filtered.contains(&tid) {
                    filtered.push(tid);
                }
            }
            filtered
        };

        let checks_run: Vec<String> = args
            .get("checks_run")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .take(12)
                    .collect()
            })
            .unwrap_or_default();

        let blocker_role = args
            .get("blocker_role")
            .and_then(|v| v.as_str())
            .and_then(parse_role_enum)
            .unwrap_or("")
            .to_string();

        effects.review_verdict = Some(McpReviewVerdict {
            verdict: verdict.clone(),
            summary,
            target_unit_ids: target_unit_ids.clone(),
            checks_run,
            blocker_role: blocker_role.clone(),
        });

        tracing::info!(
            "[mcp:submit_review_verdict] agent={} verdict={} targets={} blocker_role={}",
            scope.agent_id,
            verdict,
            target_unit_ids.len(),
            blocker_role,
        );

        Ok(format!(
            "Review verdict `{verdict}` recorded cleanly by One Workbench. Finish your turn with a concise summary."
        ))
    }
}

impl PlatformToolGroup for WorkbenchToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        let mut tools = Vec::new();
        if scope.allow_workbench {
            tools.push(McpToolSpec {
                name: "launch_work_order".into(),
                description: "Request One execution through the platform's 4-level side-effect control plane (group chat itself stays read-only; NEVER dump host-runnable shell commands onto the user when you can run `action` here): (1) `read` (R0): pure file/doc/web read-only research or analysis (NO terminal/shell access) — starts immediately; (2) `additive` (W1): pure new output files/folder (new report, doc, spreadsheet, or standalone new project subdir; never edits existing files) — starts immediately without git worktree or merge delivery; (3) `action` (W2): ANY local shell/CLI command (including read-only environment probes, local service/daemon ops, or external MCP tool calls) that does NOT modify existing project source files — starts immediately under standard policy with zero worktree/merge overhead (runtime still gates destructive/irreversible ops) and hands off `next_role` automatically; (4) `mutate` (W3): modifying or overwriting existing project files/code — runs in an isolated sandbox (`git_worktree` / `file_asset`) with diff review and delivery confirmation.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "access_mode": {
                            "type": "string",
                            "enum": ["read", "additive", "action", "mutate"],
                            "description": "Physical side-effect level: `read` (file/doc/web read-only ONLY, zero shell access, immediate), `additive` (new files/folder only, never modifies existing assets, direct output, immediate), `action` (ANY local shell/probe/service command or external MCP tool action without editing existing source files, direct execution, immediate under standard policy, no worktree/merge), or `mutate` (modifies existing local files/code in an isolated sandbox with start & delivery confirmation)."
                        },
                        "title": {
                            "type": "string",
                            "description": "Concise task title (<= 48 chars)."
                        },
                        "role": {
                            "type": "string",
                            "enum": ["execution", "planning", "review", "research", "creative", "general"],
                            "description": "Optional workflow role hint for this step (defaults to caller role)."
                        },
                        "brief": {
                            "type": "string",
                            "description": "Complete self-contained goal, design constraints, file layout, and acceptance criteria. Sub-agents do NOT read group chat history."
                        },
                        "doc_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "Optional Project Space document IDs to attach as authoritative input."
                        },
                        "next_role": {
                            "type": "string",
                            "enum": ["", "planning", "execution", "review", "research", "creative"],
                            "description": "Optional single next role after this step finishes (e.g. 'review'). Never hardcode a concrete person."
                        },
                        "target_order_id": {
                            "type": "string",
                            "description": "Optional existing WorkOrder ID when spawning a parallel review order for an active sandbox."
                        },
                        "target_subdir": {
                            "type": "string",
                            "description": "Optional new ASCII subdirectory name under the workspace root when creating an independent new project/module/script without modifying existing sibling folders (e.g. 'library-sync'). Provisions an instant zero-copy blank isolated sandbox."
                        },
                        "subtasks": {
                            "type": "array",
                            "description": "Optional parallel sub-agent slices (dynamically provide 2-4 complementary facets for complex multi-angle research/analysis/review; omit for simple single-agent execution).",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "title": { "type": "string" },
                                    "brief": { "type": "string" },
                                    "assignee_id": {
                                        "type": "string",
                                        "description": "Optional explicit room member agent ID (e.g. 'ag_2') to bind this subtask deterministically."
                                    },
                                    "target_subdir": {
                                        "type": "string",
                                        "description": "Optional relative subdirectory scope inside the workspace (e.g. 'services/order')."
                                    },
                                    "spawn_spec": {
                                        "type": "object",
                                        "description": "Optional on-demand ephemeral specialist spec when no existing member fits.",
                                        "properties": {
                                            "name": { "type": "string" },
                                            "role_key": { "type": "string" },
                                            "specialty": { "type": "string" },
                                            "template_id": { "type": "string" },
                                            "extra_prompt": { "type": "string" },
                                            "skills": { "type": "array", "items": { "type": "string" } }
                                        },
                                        "required": ["name"]
                                    }
                                },
                                "required": ["title", "brief"]
                            }
                        }
                    },
                    "required": ["title", "brief"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
            tools.push(McpToolSpec {
                name: "rework_work_order".into(),
                description: "Continue fixing an existing blocked or upstream-paused Workbench sandbox WorkOrder in place without creating a duplicate order.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "order_id": {
                            "type": "string",
                            "description": "Existing WorkOrder ID (e.g. 'wo_...'). Optional if there is a single active rework order in this room."
                        },
                        "feedback": {
                            "type": "string",
                            "description": "Concrete review issues and fixes to apply inside the existing sandbox."
                        },
                        "target_unit_ids": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional specific unit IDs to rework."
                        }
                    },
                    "required": ["feedback"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        if scope.allow_review_verdict {
            tools.push(McpToolSpec {
                name: "submit_review_verdict".into(),
                description: "Submit your structured sandbox Review/QA verdict directly to One Workbench after inspecting files and running real tests inside the sandbox.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "verdict": {
                            "type": "string",
                            "enum": ["approved", "changes_requested", "blocked_upstream"],
                            "description": "`approved` when deliverables meet acceptance criteria for delivery; `changes_requested` when defects in this unit's own deliverables require rework; `blocked_upstream` when the unit stopped cleanly due to a broken upstream deliverable or external environment prerequisite (not a defect in this unit — preserves sandbox without penalizing the unit and routes recovery to `blocker_role`)."
                        },
                        "summary": {
                            "type": "string",
                            "description": "Concise executive markdown summary (3-6 bullets: verdict, key checks passed/failed, concrete blocking defects or upstream prerequisite; no step-by-step troubleshooting narration)."
                        },
                        "target_unit_ids": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional specific prior-stage `unit_id` values requiring rework when verdict is `changes_requested`."
                        },
                        "blocker_role": {
                            "type": "string",
                            "enum": ["", "execution", "planning", "research", "creative", "review", "general"],
                            "description": "Optional canonical upstream role responsible for fixing the prerequisite when verdict is `blocked_upstream` (e.g. `execution` for local service/runtime setup)."
                        },
                        "checks_run": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional list of concrete test, build, or probe commands you executed inside the sandbox."
                        }
                    },
                    "required": ["verdict", "summary"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        tools
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "launch_work_order" => Some(self.handle_launch_work_order(args, scope, effects)),
            "rework_work_order" => Some(self.handle_rework_work_order(args, scope, effects)),
            "submit_review_verdict" => {
                Some(self.handle_submit_review_verdict(args, scope, effects))
            }
            _ => None,
        }
    }
}
