use std::borrow::Cow;

use serde_json::{json, Map, Value};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::triggers::{SaveScheduleRuleInput, TriggerService};
use crate::workflows::{
    StartWorkflowRunInput, WorkflowFollowUpInput, WorkflowService,
};

pub const DYNAMIC_WORKFLOW_TOOL_PREFIX: &str = "one_wf_";

/// Derive a deterministic MCP-safe tool name (`one_wf_<sanitized_id>`) for a published,
/// chat-callable, unrestricted workflow (`D11` dynamic workflow toolization).
pub fn dynamic_workflow_tool_name(workflow_id: &str) -> String {
    let mut slug = String::with_capacity(workflow_id.len());
    for ch in workflow_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
        } else {
            slug.push('_');
        }
    }
    let clean = slug.trim_matches('_');
    if clean.is_empty() {
        format!("{DYNAMIC_WORKFLOW_TOOL_PREFIX}unnamed")
    } else {
        format!("{DYNAMIC_WORKFLOW_TOOL_PREFIX}{clean}")
    }
}

/// Harness-agnostic One Platform MCP tools enabling any chat Agent (Claude, Codex, Agy, Qoder, ...)
/// to discover published workflows, dynamically call each published chat-callable workflow as its
/// own MCP tool (`D11` + `listChanged`), inspect run status/artifacts across CLI switches (`A174`),
/// handle D53 post-delivery follow-ups (`A145`–`A148`, `A156`), and create local cron schedules.
pub struct WorkflowPlatformToolGroup {
    workflows: WorkflowService,
    triggers: TriggerService,
}

impl WorkflowPlatformToolGroup {
    pub fn new(workflows: WorkflowService, triggers: TriggerService) -> Self {
        Self {
            workflows,
            triggers,
        }
    }

    fn effective_space_id<'a>(&self, scope: &'a McpTurnScope) -> &'a str {
        let trimmed = scope.space_id.trim();
        if trimmed.is_empty() {
            DEFAULT_SPACE_ID
        } else {
            trimmed
        }
    }

    /// A51: Schedule mutations are forbidden when explicitly denied (`allow_schedule_mutations == Some(false)`)
    /// OR during read-only doc-query turns (scheduled agent with `allow_project_docs` only, no room/workbench).
    fn allows_schedule_mutations(scope: &McpTurnScope) -> bool {
        match scope.allow_schedule_mutations {
            Some(explicit) => explicit,
            None => {
                let is_readonly_doc_turn = scope.allow_project_docs
                    && scope.room_id.trim().is_empty()
                    && !scope.allow_workbench;
                !is_readonly_doc_turn
            }
        }
    }
}

impl PlatformToolGroup for WorkflowPlatformToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        // Preserve strict zero-bloat isolation for standalone review-verdict-only sandbox turns
        if scope.allow_review_verdict
            && scope.room_id.trim().is_empty()
            && scope.run_id.trim().is_empty()
            && !scope.allow_workbench
            && !scope.allow_project_docs
        {
            return Vec::new();
        }

        let space_id = self.effective_space_id(scope);
        let mut tools = vec![
            McpToolSpec {
                name: Cow::Borrowed("one_list_workflows"),
                description: Cow::Borrowed(
                    "List published workflows in the current One space that are callable from chat.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
            McpToolSpec {
                name: Cow::Borrowed("one_run_workflow"),
                description: Cow::Borrowed(
                    "Launch a published chat-callable One workflow on the unified ExecutionEngine with hop-depth loop protection and optional request_id idempotency.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "workflow_id": {
                            "type": "string",
                            "description": "ID of a published workflow returned by one_list_workflows."
                        },
                        "initial_input": {
                            "type": "string",
                            "description": "Optional natural-language input or JSON context passed to the workflow."
                        },
                        "request_id": {
                            "type": "string",
                            "description": "Optional idempotency key so duplicate requests return the same run_id."
                        },
                        "reuse_artifact_id": {
                            "type": "string",
                            "description": "Optional delivered artifact ID to reuse without regenerating upstream outputs."
                        },
                        "hop_depth": {
                            "type": "integer",
                            "description": "Optional recursion depth counter (internal guard, max 8)."
                        }
                    },
                    "required": ["workflow_id"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
            McpToolSpec {
                name: Cow::Borrowed("one_get_workflow_run"),
                description: Cow::Borrowed(
                    "Inspect a One workflow run snapshot, step progress, and delivered artifacts by run_id (works seamlessly across CLI/Harness switches).",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "run_id": {
                            "type": "string",
                            "description": "Workflow run ID returned by one_run_workflow or one_wf_*."
                        }
                    },
                    "required": ["run_id"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
            McpToolSpec {
                name: Cow::Borrowed("one_followup_workflow_delivery"),
                description: Cow::Borrowed(
                    "D53 post-delivery on-demand follow-up: inline preview, save revised artifact, forward delivered artifact, start new period run, or update workflow default instructions.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": [
                                "inline_preview",
                                "save_revised_artifact",
                                "forward_delivered_artifact",
                                "start_new_period_run",
                                "update_workflow_defaults"
                            ]
                        },
                        "workflowId": { "type": "string" },
                        "sourceRunId": { "type": "string" },
                        "sourceArtifactId": { "type": "string" },
                        "revisedText": { "type": "string" },
                        "revisedLabel": { "type": "string" },
                        "recipient": { "type": "string" },
                        "forwardStartStepId": { "type": "string" },
                        "forwardEndStepId": { "type": "string" },
                        "directSendAuthorized": { "type": "boolean" },
                        "requestId": { "type": "string" },
                        "initialInput": { "type": "string" },
                        "targetStepId": { "type": "string" },
                        "defaultInstruction": { "type": "string" },
                        "confirmed": { "type": "boolean" }
                    },
                    "required": ["action"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
            McpToolSpec {
                name: Cow::Borrowed("one_list_schedules"),
                description: Cow::Borrowed(
                    "List local recurring schedules in the current One space with timezone, target, and recent status.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
        ];

        if Self::allows_schedule_mutations(scope) {
            tools.push(McpToolSpec {
                name: Cow::Borrowed("one_create_schedule"),
                description: Cow::Borrowed(
                    "Create a local recurring schedule in One (daily, weekdays, weekly, monthly) for workflow, agent_instruction, or create_task with D22 confirmation/clarification guardrails and request_id idempotency.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "cycle": {
                            "type": "string",
                            "enum": ["daily", "weekdays", "weekly", "monthly"]
                        },
                        "time": {
                            "type": "string",
                            "description": "24-hour local HH:mm time (e.g. '09:00', '17:30')."
                        },
                        "timezone": {
                            "type": "string",
                            "description": "IANA timezone (e.g. 'Asia/Shanghai') or 'local'."
                        },
                        "weekdays": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "1=Mon..7=Sun when cycle is weekly."
                        },
                        "day_of_month": {
                            "type": "integer",
                            "description": "1..28 when cycle is monthly."
                        },
                        "action_kind": {
                            "type": "string",
                            "enum": ["workflow", "agent_instruction", "chief_instruction", "create_task"]
                        },
                        "workflow_id": { "type": "string" },
                        "agent_id": { "type": "string" },
                        "instruction_text": { "type": "string" },
                        "task_title": { "type": "string" },
                        "task_project_id": { "type": "string" },
                        "task_project_name": { "type": "string" },
                        "task_assignee_id": { "type": "string" },
                        "initial_input_template": { "type": "string" },
                        "delivery_note": { "type": "string" },
                        "miss_policy": {
                            "type": "string",
                            "enum": ["skip_and_notify", "catch_up_once"]
                        },
                        "request_id": {
                            "type": "string",
                            "description": "Optional idempotency key so retries create at most one rule."
                        },
                        "intent_source": {
                            "type": "string",
                            "enum": ["explicit_user_request", "ai_suggestion"]
                        },
                        "user_confirmed": {
                            "type": "boolean",
                            "description": "Must be true when intent_source is ai_suggestion."
                        }
                    },
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
            tools.push(McpToolSpec {
                name: Cow::Borrowed("one_toggle_schedule"),
                description: Cow::Borrowed(
                    "Enable or pause an existing local schedule rule in the current One space.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "schedule_id": { "type": "string" },
                        "enabled": { "type": "boolean" }
                    },
                    "required": ["schedule_id", "enabled"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }

        // D11: Dynamically register every published, unrestricted, chat-callable workflow in `space_id`
        // as an independent MCP tool using `Cow::Owned`!
        if let Ok(list) = self.workflows.list_workflows(Some(space_id)) {
            for wf in list {
                let is_ready = wf.lifecycle.as_deref() == Some("ready");
                if !is_ready
                    || !wf.chat_callable
                    || wf.invocation_restriction.is_some()
                    || !self
                        .workflows
                        .is_workflow_directly_callable(space_id, &scope.agent_id, &wf.id)
                {
                    continue;
                }
                let tool_name = dynamic_workflow_tool_name(&wf.id);
                let desc = if wf.description.trim().is_empty() {
                    format!(
                        "Run One workflow \"{}\" (id={}, v{}, {} steps) and return run_id for live tracking.",
                        wf.name,
                        wf.id,
                        wf.version,
                        wf.steps.len()
                    )
                } else {
                    format!(
                        "Run One workflow \"{}\" (v{}): {}",
                        wf.name,
                        wf.version,
                        wf.description.trim()
                    )
                };
                tools.push(McpToolSpec {
                    name: Cow::Owned(tool_name),
                    description: Cow::Owned(desc),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "initial_input": {
                                "type": "string",
                                "description": "Optional natural-language or JSON input passed to this workflow run."
                            },
                            "request_id": {
                                "type": "string",
                                "description": "Optional idempotency key so duplicate calls return the same run_id."
                            },
                            "reuse_artifact_id": {
                                "type": "string",
                                "description": "Optional delivered artifact ID to reuse."
                            }
                        },
                        "additionalProperties": false
                    }),
                    annotations: McpToolAnnotations::PLATFORM_ACTION,
                });
            }
        }

        tools
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        _effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        let space_id = self.effective_space_id(scope);
        match tool_name {
            "one_list_workflows" => {
                let res = self
                    .workflows
                    .list_workflows(Some(space_id))
                    .map(|list| {
                        let callable: Vec<_> = list
                            .into_iter()
                            .filter(|w| {
                                w.chat_callable
                                    && w.invocation_restriction.is_none()
                                    && self.workflows.is_workflow_directly_callable(
                                        space_id,
                                        &scope.agent_id,
                                        &w.id,
                                    )
                            })
                            .map(|w| {
                                json!({
                                    "id": w.id,
                                    "tool_name": dynamic_workflow_tool_name(&w.id),
                                    "name": w.name,
                                    "description": w.description,
                                    "lifecycle": w.lifecycle.unwrap_or_else(|| "ready".to_string()),
                                    "version": w.version,
                                    "step_count": w.steps.len(),
                                })
                            })
                            .collect();
                        serde_json::to_string_pretty(&json!({
                            "space_id": space_id,
                            "workflows": callable,
                        }))
                        .unwrap_or_else(|_| "[]".to_string())
                    })
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_run_workflow" => {
                let workflow_id = args
                    .get("workflow_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let initial_input = args
                    .get("initial_input")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let request_id = args
                    .get("request_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let reuse_artifact_id = args
                    .get("reuse_artifact_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let hop_depth = args
                    .get("hop_depth")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1) as u32;
                let res = self
                    .workflows
                    .start_workflow_run(
                        StartWorkflowRunInput {
                            space_id: Some(space_id.to_string()),
                            workflow_id,
                            trigger_label: Some("对话触发".to_string()),
                            partial: None,
                            initial_input,
                            request_id,
                            reuse_artifact_id,
                            parent_context: None,
                        },
                        hop_depth,
                    )
                    .map(|run| {
                        serde_json::to_string_pretty(&json!({
                            "run_id": run.id,
                            "run_number": run.run_number,
                            "workflow_id": run.workflow_id,
                            "workflow_name": run.workflow_name,
                            "definition_version": run.definition_version,
                            "status": run.status,
                        }))
                        .unwrap_or_default()
                    })
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_get_workflow_run" => {
                let run_id = args
                    .get("run_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let res = (|| -> Result<String, String> {
                    let run = self
                        .workflows
                        .get_workflow_run(Some(space_id), run_id)
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| format!("Workflow run `{run_id}` not found in space `{space_id}`"))?;
                    let artifacts = self
                        .workflows
                        .list_run_artifacts(Some(space_id), run_id)
                        .map_err(|e| e.to_string())?;
                    Ok(serde_json::to_string_pretty(&json!({
                        "run": run,
                        "artifacts": artifacts,
                    }))
                    .unwrap_or_default())
                })();
                Some(res)
            }
            "one_followup_workflow_delivery" => {
                let res = (|| -> Result<String, String> {
                    let mut input: WorkflowFollowUpInput =
                        serde_json::from_value(Value::Object(args.clone()))
                            .map_err(|e| format!("Invalid follow-up input: {e}"))?;
                    input.space_id = Some(space_id.to_string());
                    let out = self
                        .workflows
                        .execute_followup(input)
                        .map_err(|e| e.to_string())?;
                    Ok(serde_json::to_string_pretty(&out).unwrap_or_default())
                })();
                Some(res)
            }
            "one_list_schedules" => {
                let res = self
                    .triggers
                    .list_schedules(Some(space_id))
                    .map(|list| serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".to_string()))
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_toggle_schedule" => {
                if !Self::allows_schedule_mutations(scope) {
                    return Some(Err(
                        "schedule.mutation_forbidden:This turn is not authorized to modify schedules".to_string(),
                    ));
                }
                let schedule_id = args
                    .get("schedule_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let enabled = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let res = self
                    .triggers
                    .toggle_schedule(Some(space_id), schedule_id, enabled)
                    .map(|rule| serde_json::to_string_pretty(&rule).unwrap_or_default())
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_create_schedule" => {
                if !Self::allows_schedule_mutations(scope) {
                    return Some(Err(
                        "schedule.mutation_forbidden:This turn is not authorized to create schedules".to_string(),
                    ));
                }
                // A53 / D22: AI suggestions MUST NOT create a schedule before explicit user confirmation!
                let intent_source = args
                    .get("intent_source")
                    .and_then(|v| v.as_str())
                    .unwrap_or("explicit_user_request");
                let user_confirmed = args
                    .get("user_confirmed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if intent_source == "ai_suggestion" && !user_confirmed {
                    return Some(Ok(serde_json::to_string_pretty(&json!({
                        "status": "requires_user_confirmation",
                        "created": false,
                        "message": "AI 主动建议的定时规则需先经用户明确确认后才可创建"
                    }))
                    .unwrap_or_default()));
                }

                // A53: Missing required frequency (`cycle`), time (`time`), or target asks ONLY for missing fields!
                let cycle_opt = args
                    .get("cycle")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let time_opt = args
                    .get("time")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let action_kind_opt = args
                    .get("action_kind")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut missing_fields = Vec::new();
                if cycle_opt.is_none() {
                    missing_fields.push("cycle");
                }
                if time_opt.is_none() {
                    missing_fields.push("time");
                }
                if action_kind_opt.is_none() {
                    missing_fields.push("action_kind");
                }
                if !missing_fields.is_empty() {
                    return Some(Ok(serde_json::to_string_pretty(&json!({
                        "status": "needs_clarification",
                        "created": false,
                        "missing_fields": missing_fields,
                        "message": format!("请补充缺失项后立即创建：{}", missing_fields.join("、"))
                    }))
                    .unwrap_or_default()));
                }

                let cycle = cycle_opt.unwrap_or("daily").to_string();
                let time = time_opt.unwrap_or("09:00").to_string();
                let action_kind = action_kind_opt.unwrap_or("agent_instruction").to_string();
                let weekdays = args
                    .get("weekdays")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_u64().map(|n| n as u32))
                            .collect()
                    })
                    .unwrap_or_default();
                let day_of_month = args
                    .get("day_of_month")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1) as u32;
                let miss_policy = args
                    .get("miss_policy")
                    .and_then(|v| v.as_str())
                    .unwrap_or("skip_and_notify")
                    .to_string();
                let delivery_note = args
                    .get("delivery_note")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        if !scope.room_id.trim().is_empty() {
                            format!("回传对话 {}", scope.room_id)
                        } else {
                            "由对话创建 · 到点自动执行".to_string()
                        }
                    });
                let input = SaveScheduleRuleInput {
                    id: None,
                    space_id: Some(space_id.to_string()),
                    enabled: Some(true),
                    cycle,
                    weekdays,
                    day_of_month,
                    time,
                    timezone: args
                        .get("timezone")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    action_kind,
                    workflow_id: args
                        .get("workflow_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    workflow_name: None,
                    agent_id: args
                        .get("agent_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    agent_name: None,
                    instruction_text: args
                        .get("instruction_text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    task_title: args
                        .get("task_title")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    task_project_id: args
                        .get("task_project_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    task_project_name: args
                        .get("task_project_name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    task_assignee_id: args
                        .get("task_assignee_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    initial_input_template: args
                        .get("initial_input_template")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    delivery_note,
                    miss_policy,
                    created_by: Some("chat".to_string()),
                    request_id: args
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                };
                let res = self
                    .triggers
                    .save_schedule(input)
                    .map(|rule| {
                        serde_json::to_string_pretty(&json!({
                            "status": "created",
                            "created": true,
                            "schedule": rule,
                        }))
                        .unwrap_or_default()
                    })
                    .map_err(|e| e.to_string());
                Some(res)
            }
            name if name.starts_with(DYNAMIC_WORKFLOW_TOOL_PREFIX) => {
                // D11: Dynamic per-workflow MCP tool call (`one_wf_<sanitized_id>`)
                let matched = self
                    .workflows
                    .list_workflows(Some(space_id))
                    .ok()
                    .and_then(|list| {
                        list.into_iter().find(|w| {
                            w.lifecycle.as_deref() == Some("ready")
                                && w.chat_callable
                                && w.invocation_restriction.is_none()
                                && dynamic_workflow_tool_name(&w.id) == name
                        })
                    });
                let Some(wf) = matched else {
                    return Some(Err(format!(
                        "Workflow tool `{name}` is not published or callable in space `{space_id}`"
                    )));
                };
                let initial_input = args
                    .get("initial_input")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let request_id = args
                    .get("request_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let reuse_artifact_id = args
                    .get("reuse_artifact_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let res = self
                    .workflows
                    .start_workflow_run(
                        StartWorkflowRunInput {
                            space_id: Some(space_id.to_string()),
                            workflow_id: wf.id.clone(),
                            trigger_label: Some(format!("MCP 工具调用 ({name})")),
                            partial: None,
                            initial_input,
                            request_id,
                            reuse_artifact_id,
                            parent_context: None,
                        },
                        1,
                    )
                    .map(|run| {
                        serde_json::to_string_pretty(&json!({
                            "run_id": run.id,
                            "run_number": run.run_number,
                            "workflow_id": run.workflow_id,
                            "workflow_name": run.workflow_name,
                            "definition_version": run.definition_version,
                            "status": run.status,
                        }))
                        .unwrap_or_default()
                    })
                    .map_err(|e| e.to_string());
                Some(res)
            }
            _ => None,
        }
    }
}
