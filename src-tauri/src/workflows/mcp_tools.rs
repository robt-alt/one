use std::borrow::Cow;

use serde_json::{json, Map, Value};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::triggers::{SaveScheduleRuleInput, TriggerService};
use crate::workflows::{StartWorkflowRunInput, WorkflowService};

/// Harness-agnostic One Platform MCP tools enabling any chat Agent (Claude, Codex, Agy, Qoder, ...)
/// to discover published workflows, invoke workflows as tools (D06/D20/D21), and create local
/// scheduled automation rules directly from conversation!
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
        vec![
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
                    "Launch a published chat-callable One workflow on the unified ExecutionEngine with hop-depth loop protection.",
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
                            "description": "Optional natural-language input or context passed to the workflow."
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
                name: Cow::Borrowed("one_create_schedule"),
                description: Cow::Borrowed(
                    "Create a local recurring cron schedule in One (daily, weekdays, weekly, monthly) bound to a workflow or instruction.",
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
                            "enum": ["workflow", "chief_instruction", "create_task"]
                        },
                        "workflow_id": { "type": "string" },
                        "instruction_text": { "type": "string" },
                        "task_title": { "type": "string" },
                        "miss_policy": {
                            "type": "string",
                            "enum": ["skip_and_notify", "catch_up_once"]
                        }
                    },
                    "required": ["cycle", "time", "action_kind"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            },
        ]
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
                            .filter(|w| w.chat_callable)
                            .map(|w| {
                                json!({
                                    "id": w.id,
                                    "name": w.name,
                                    "description": w.description,
                                    "lifecycle": w.lifecycle.unwrap_or_else(|| "ready".to_string()),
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
                        },
                        hop_depth,
                    )
                    .map(|run| {
                        serde_json::to_string_pretty(&json!({
                            "run_id": run.id,
                            "run_number": run.run_number,
                            "workflow_name": run.workflow_name,
                            "status": run.status,
                        }))
                        .unwrap_or_default()
                    })
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_create_schedule" => {
                let cycle = args
                    .get("cycle")
                    .and_then(|v| v.as_str())
                    .unwrap_or("daily")
                    .to_string();
                let time = args
                    .get("time")
                    .and_then(|v| v.as_str())
                    .unwrap_or("09:00")
                    .to_string();
                let action_kind = args
                    .get("action_kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("chief_instruction")
                    .to_string();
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
                let input = SaveScheduleRuleInput {
                    id: None,
                    space_id: Some(space_id.to_string()),
                    enabled: true,
                    cycle,
                    weekdays,
                    day_of_month,
                    time,
                    action_kind,
                    workflow_id: args
                        .get("workflow_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    workflow_name: None,
                    instruction_text: args
                        .get("instruction_text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    task_title: args
                        .get("task_title")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    task_project_name: None,
                    delivery_note: "由对话创建 · 到点自动执行".to_string(),
                    miss_policy,
                    created_by: Some("chat".to_string()),
                };
                let res = self
                    .triggers
                    .save_schedule(input)
                    .map(|rule| serde_json::to_string_pretty(&rule).unwrap_or_default())
                    .map_err(|e| e.to_string());
                Some(res)
            }
            _ => None,
        }
    }
}
