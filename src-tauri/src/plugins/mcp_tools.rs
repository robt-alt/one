use std::borrow::Cow;

use serde_json::{json, Map, Value};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::plugins::gateway::GatewayInvocationResponse;
use crate::plugins::service::PluginService;

/// Universal Harness-agnostic One Platform MCP tools for plugin discovery, skill loading,
/// and authorized local MCP tool invocation (D15 / D23 / D84).
/// Any underlying CLI/ACP Harness (Claude, Codex, Agy, Qoder, etc.) calls these same tools
/// to inherit One-hosted Skills and local MCP plugins seamlessly.
pub struct PluginPlatformToolGroup {
    plugins: PluginService,
}

impl PluginPlatformToolGroup {
    pub fn new(plugins: PluginService) -> Self {
        Self { plugins }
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

impl PlatformToolGroup for PluginPlatformToolGroup {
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
                name: Cow::Borrowed("one_plugin_discover"),
                description: Cow::Borrowed(
                    "Discover authorized One plugins, Skills, and local MCP capabilities available in the current space for this agent.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Optional keyword filter across plugin names, capability names, categories, and descriptions. Omit to list the full authorized catalog (Harness fallback)."
                        },
                        "category": {
                            "type": "string",
                            "description": "Optional normalized category filter (e.g. 'data_analysis', 'messaging', 'skills')."
                        },
                        "include_schemas": {
                            "type": "boolean",
                            "description": "When true, includes full MCP tool input_schema objects; defaults to false to keep context lightweight."
                        }
                    },
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
            McpToolSpec {
                name: Cow::Borrowed("one_plugin_load_skill"),
                description: Cow::Borrowed(
                    "Load the full instructions of an authorized One-managed Skill (independent of the underlying AI harness).",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "skill_ref": {
                            "type": "string",
                            "description": "Capability ID, skill ID, or exact skill name returned by one_plugin_discover."
                        }
                    },
                    "required": ["skill_ref"],
                    "additionalProperties": false
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            },
            McpToolSpec {
                name: Cow::Borrowed("one_plugin_invoke"),
                description: Cow::Borrowed(
                    "Invoke an authorized One plugin capability through the decoupled PluginGateway (supports fast sync return, slow-call async operation_id tracking/cancel, and write-class reconciliation).",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "capability_id": {
                            "type": "string",
                            "description": "Exact capability_id returned by one_plugin_discover (required for new calls)."
                        },
                        "arguments": {
                            "type": "object",
                            "description": "JSON arguments object forwarded to the capability."
                        },
                        "idempotency_key": {
                            "type": "string",
                            "description": "Optional stable business idempotency key for write-class capabilities to prevent duplicate writes."
                        },
                        "operation_id": {
                            "type": "string",
                            "description": "Existing async operation_id to inspect, cancel, or reconcile."
                        },
                        "operation_action": {
                            "type": "string",
                            "enum": ["status", "cancel", "reconcile"],
                            "description": "Action to perform on `operation_id` (defaults to `status`)."
                        }
                    },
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
        let agent_id = if scope.agent_id.trim().is_empty() {
            "anonymous"
        } else {
            scope.agent_id.trim()
        };

        match tool_name {
            "one_plugin_discover" => {
                let query = args.get("query").and_then(|v| v.as_str());
                let category = args
                    .get("category")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                let include_schemas = args
                    .get("include_schemas")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let grant_rev = self
                    .plugins
                    .get_space_grant_revision(Some(space_id))
                    .unwrap_or(0);
                let res = self
                    .plugins
                    .discover_authorized_capabilities(space_id, agent_id, query)
                    .map(|caps| {
                        let filtered: Vec<_> = caps
                            .into_iter()
                            .filter(|c| match &category {
                                Some(want) => c.categories.iter().any(|cat| cat == want),
                                None => true,
                            })
                            .map(|c| {
                                if include_schemas {
                                    json!(c)
                                } else {
                                    json!({
                                        "capability_id": c.capability_id,
                                        "plugin_id": c.plugin_id,
                                        "plugin_name": c.plugin_name,
                                        "name": c.name,
                                        "kind": c.kind,
                                        "categories": c.categories,
                                        "description": c.description,
                                        "risk_level": c.risk_level,
                                        "source": c.source,
                                    })
                                }
                            })
                            .collect();
                        serde_json::to_string_pretty(&json!({
                            "space_id": space_id,
                            "agent_id": agent_id,
                            "grant_revision": grant_rev,
                            "count": filtered.len(),
                            "capabilities": filtered,
                        }))
                        .unwrap_or_else(|_| "[]".to_string())
                    })
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_plugin_load_skill" => {
                let skill_ref = args
                    .get("skill_ref")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let res = self
                    .plugins
                    .load_skill_instructions(space_id, agent_id, skill_ref)
                    .map_err(|e| e.to_string());
                Some(res)
            }
            "one_plugin_invoke" => {
                // Async operation tracking / cancel / write reconciliation via `operation_id`
                if let Some(op_id) = args
                    .get("operation_id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let action = args
                        .get("operation_action")
                        .and_then(|v| v.as_str())
                        .unwrap_or("status")
                        .trim()
                        .to_ascii_lowercase();
                    let res = match action.as_str() {
                        "cancel" => self
                            .plugins
                            .cancel_plugin_operation(Some(space_id), op_id)
                            .map(|rec| serde_json::to_string_pretty(&rec).unwrap_or_default())
                            .map_err(|e| e.to_string()),
                        "reconcile" => self
                            .plugins
                            .reconcile_plugin_operation_blocking(Some(space_id), op_id)
                            .map(|rec| serde_json::to_string_pretty(&rec).unwrap_or_default())
                            .map_err(|e| e.to_string()),
                        _ => self
                            .plugins
                            .get_plugin_operation(Some(space_id), op_id)
                            .map(|opt| match opt {
                                Some(rec) => serde_json::to_string_pretty(&rec).unwrap_or_default(),
                                None => json!({"error": "plugin.operation_not_found", "operation_id": op_id}).to_string(),
                            })
                            .map_err(|e| e.to_string()),
                    };
                    return Some(res);
                }

                let capability_id = args
                    .get("capability_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let arguments = args
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                let idempotency_key = args
                    .get("idempotency_key")
                    .and_then(|v| v.as_str());

                let res = self
                    .plugins
                    .invoke_via_gateway_blocking(
                        Some(space_id),
                        agent_id,
                        capability_id,
                        arguments,
                        idempotency_key,
                        None,
                    )
                    .map_err(|e| e.to_string())
                    .and_then(|resp| match resp {
                        GatewayInvocationResponse::Completed { result_text, .. } => Ok(result_text),
                        GatewayInvocationResponse::Accepted { .. }
                        | GatewayInvocationResponse::OutcomeUnknown { .. } => {
                            Ok(serde_json::to_string_pretty(&resp).unwrap_or_default())
                        }
                        GatewayInvocationResponse::Offline { diagnostic, .. } => {
                            Err(serde_json::to_string_pretty(&json!({
                                "error": "plugin.offline",
                                "diagnostic": diagnostic,
                            }))
                            .unwrap_or_else(|_| diagnostic.summary))
                        }
                        GatewayInvocationResponse::Failed {
                            error_code,
                            error_detail,
                            ..
                        } => Err(format!("{error_code}: {error_detail}")),
                        GatewayInvocationResponse::Cancelled { operation_id, .. } => {
                            Err(format!("plugin.mcp_cancelled: operation `{operation_id}` cancelled"))
                        }
                    });
                Some(res)
            }
            _ => None,
        }
    }
}
