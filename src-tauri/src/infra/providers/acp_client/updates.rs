use serde_json::Value;

use crate::domain::activity::{summarize_step_for_activity, ExecutionStep, StepStatus};
use crate::infra::providers::output_parser::{
    extract_disallowed_readonly_tool_name, split_think_tags,
};
use crate::infra::providers::stream_decoder::decode_acp_tool_update;

/// Accumulated streaming state for a single ACP `session/prompt` turn.
#[derive(Debug, Default)]
pub struct AcpTurnBuffer {
    pub raw_text: String,
    pub explicit_thinking: String,
    pub activity: String,
    pub steps: Vec<ExecutionStep>,
    pub pending_step_update: Option<ExecutionStep>,
    pub denied_actions: Vec<String>,
    /// Tracks whether a `tool_call` occurred after `raw_text` was written so the next
    /// post-tool `agent_message_chunk` starts a clean segment instead of concatenating
    /// every pre-tool narration line onto the final answer (parity with Codex & Claude).
    saw_tool_since_text: bool,
    /// Safety fallback preserving the most recent non-empty pre-tool text if the agent
    /// ends its turn immediately after a tool call without emitting trailing text.
    prev_segment_text: String,
}

impl AcpTurnBuffer {
    pub fn merged_thinking_and_text(&self) -> (String, String) {
        let active_raw = if !self.raw_text.trim().is_empty() {
            self.raw_text.as_str()
        } else {
            self.prev_segment_text.as_str()
        };
        let (tag_th, visible) = split_think_tags(active_raw);
        let merged_th = if !self.explicit_thinking.is_empty() && !tag_th.is_empty() {
            format!("{}\n\n{}", self.explicit_thinking.trim(), tag_th.trim())
        } else if !self.explicit_thinking.is_empty() {
            self.explicit_thinking.trim().to_string()
        } else {
            tag_th.trim().to_string()
        };
        (merged_th, visible)
    }
}

fn extract_chunk_text(node: &Value) -> &str {
    node.get("content")
        .and_then(|c| c.get("text").and_then(|t| t.as_str()).or_else(|| c.as_str()))
        .or_else(|| node.get("text").and_then(|t| t.as_str()))
        .unwrap_or("")
}

/// Apply one ACP `session/update` notification payload into the live turn buffer.
/// Returns `true` if visible text, thinking trace, or tool activity changed.
pub fn apply_acp_session_update(params: &Value, buf: &mut AcpTurnBuffer) -> bool {
    let update = params.get("update").unwrap_or(params);
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match kind {
        "agent_message_chunk" => {
            let chunk = extract_chunk_text(update);
            if chunk.is_empty() {
                return false;
            }
            if buf.saw_tool_since_text {
                buf.raw_text.clear();
                buf.saw_tool_since_text = false;
            }
            buf.raw_text.push_str(chunk);
            buf.activity.clear();
            true
        }
        "agent_thought_chunk" => {
            let chunk = extract_chunk_text(update);
            if chunk.is_empty() {
                return false;
            }
            buf.explicit_thinking.push_str(chunk);
            if buf.raw_text.trim().is_empty() {
                buf.activity = "thinking".to_string();
            }
            true
        }
        "tool_call" | "tool_call_update" => {
            if !buf.raw_text.trim().is_empty() {
                buf.prev_segment_text = buf.raw_text.clone();
                buf.saw_tool_since_text = true;
            }
            if let Some(step) = decode_acp_tool_update(update, &mut buf.steps) {
                if step.status == StepStatus::Error {
                    if let Some(disallowed) = extract_disallowed_readonly_tool_name(&step.detail) {
                        let tag = disallowed.to_string();
                        if !buf.denied_actions.contains(&tag) {
                            buf.denied_actions.push(tag);
                        }
                    }
                }
                let raw_title = update
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let label = raw_title
                    .map(str::to_string)
                    .unwrap_or_else(|| summarize_step_for_activity(&step));
                let next_act = if step.status == StepStatus::Running {
                    label
                } else if let Some(active_running) = buf
                    .steps
                    .iter()
                    .rev()
                    .find(|s| s.status == StepStatus::Running)
                {
                    summarize_step_for_activity(active_running)
                } else {
                    String::new()
                };
                buf.activity = next_act;
                buf.pending_step_update = Some(step);
                true
            } else {
                false
            }
        }
        "plan" => {
            if buf.raw_text.trim().is_empty() && buf.activity != "planning" {
                buf.activity = "planning".to_string();
                return true;
            }
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::providers::output_parser::has_explicit_write_denial;
    use serde_json::json;

    #[test]
    fn acp_failed_disallowed_write_and_bash_tools_record_denied_actions() {
        let mut buf = AcpTurnBuffer::default();
        apply_acp_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c1",
                    "kind": "read",
                    "title": "Read missing.rs",
                    "status": "failed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "Error: file not found: missing.rs" } }]
                }
            }),
            &mut buf,
        );
        assert!(buf.denied_actions.is_empty(), "unrelated file-not-found must not record denial");

        apply_acp_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c2",
                    "kind": "execute",
                    "title": "Bash",
                    "status": "failed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "Error: Tool \"Bash\" not found" } }]
                }
            }),
            &mut buf,
        );
        assert_eq!(buf.denied_actions, vec!["Bash".to_string()]);
        assert!(!has_explicit_write_denial(&buf.denied_actions));

        apply_acp_session_update(
            &json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "c3",
                    "kind": "edit",
                    "title": "Write",
                    "status": "failed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "Error: Tool \"Write\" not found" } }]
                }
            }),
            &mut buf,
        );
        assert!(buf.denied_actions.contains(&"Write".to_string()));
        assert!(has_explicit_write_denial(&buf.denied_actions));
    }
}
