use std::borrow::Cow;

use serde_json::{json, Map, Value};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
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
                            "description": "Optional keyword filter across plugin names, capability names, and descriptions."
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
                    "Invoke an authorized One plugin capability (e.g. a local stdio MCP tool) scoped to the active space and agent grant.",
                ),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "capability_id": {
                            "type": "string",
                            "description": "Exact capability_id returned by one_plugin_discover."
                        },
                        "arguments": {
                            "type": "object",
                            "description": "JSON arguments object forwarded to the capability."
                        }
                    },
                    "required": ["capability_id"],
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
                let res = self
                    .plugins
                    .discover_authorized_capabilities(space_id, agent_id, query)
                    .map(|caps| {
                        serde_json::to_string_pretty(&json!({
                            "space_id": space_id,
                            "agent_id": agent_id,
                            "count": caps.len(),
                            "capabilities": caps,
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
                let capability_id = args
                    .get("capability_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let arguments = args
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Map::new()));
                let res = self
                    .plugins
                    .invoke_capability(space_id, agent_id, capability_id, arguments)
                    .map_err(|e| e.to_string());
                Some(res)
            }
            _ => None,
        }
    }
}
