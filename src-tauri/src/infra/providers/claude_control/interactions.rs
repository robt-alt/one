use serde_json::{json, Map, Value};

use crate::domain::activity::{path_basename, strip_shell_wrapper};
use crate::domain::runtime_interaction::{
    is_approved_work_order_ctx, is_high_risk_w4_command, ApprovalCategory, ApprovalDecision,
    RuntimeInteractionContext, RuntimeInteractionKind, RuntimeInteractionOption,
    RuntimeInteractionQuestion, RuntimeInteractionRequest, RuntimeInteractionResponse,
    RuntimePermissionMode,
};
use crate::infra::mcp::PlatformMcpMount;
use crate::shared::text::take_chars;

pub(super) fn is_one_platform_mcp_tool(tool_name: &str, platform_mcp: Option<&PlatformMcpMount>) -> bool {
    let Some(mcp) = platform_mcp else {
        return false;
    };
    let prefix = format!("mcp__{}__", mcp.server_name);
    let Some(stripped) = tool_name.strip_prefix(&prefix) else {
        return false;
    };
    mcp.allowed_tools.iter().any(|allowed| allowed == stripped)
}

/// Returns true for local file-mutating or shell execution tools that must stay blocked in
/// `readonly` group-chat turns (so code edits / command execution always route through Workbench
/// isolated sandboxes), while non-mutating inspection, web lookup, and external MCP tools pass.
pub(super) fn is_claude_mutating_or_shell_tool(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "bash"
            | "killshell"
            | "file_edit"
            | "file_write"
    )
}

fn build_edit_diff_preview(tool_name: &str, input: &Value) -> String {
    if tool_name == "Edit" {
        let old_s = input.get("old_string").and_then(|v| v.as_str()).unwrap_or("");
        let new_s = input.get("new_string").and_then(|v| v.as_str()).unwrap_or("");
        if old_s.is_empty() && new_s.is_empty() {
            return String::new();
        }
        let mut lines = Vec::new();
        for l in old_s.lines().take(24) {
            lines.push(format!("- {l}"));
        }
        for l in new_s.lines().take(24) {
            lines.push(format!("+ {l}"));
        }
        return take_chars(&lines.join("\n"), 1800);
    }
    if tool_name == "MultiEdit" {
        if let Some(edits) = input.get("edits").and_then(|v| v.as_array()) {
            let mut blocks = Vec::new();
            for ed in edits.iter().take(4) {
                let old_s = ed.get("old_string").and_then(|v| v.as_str()).unwrap_or("");
                let new_s = ed.get("new_string").and_then(|v| v.as_str()).unwrap_or("");
                let mut part = Vec::new();
                for l in old_s.lines().take(10) {
                    part.push(format!("- {l}"));
                }
                for l in new_s.lines().take(10) {
                    part.push(format!("+ {l}"));
                }
                if !part.is_empty() {
                    blocks.push(part.join("\n"));
                }
            }
            return take_chars(&blocks.join("\n---\n"), 1800);
        }
    }
    if tool_name == "Write" {
        if let Some(content) = input.get("content").and_then(|v| v.as_str()) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return take_chars(trimmed, 1200);
            }
        }
    }
    String::new()
}

fn build_session_permissions(tool_name: &str, request: &Value) -> Vec<Value> {
    // Prefer Claude's own `permission_suggestions`, forcing `destination: "session"` so
    // "Allow for Session" stays strictly in-memory and never pollutes `.claude/settings.local.json`.
    if let Some(arr) = request
        .get("permission_suggestions")
        .and_then(|v| v.as_array())
        .filter(|a| !a.is_empty())
    {
        return arr
            .iter()
            .cloned()
            .map(|mut item| {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("destination".to_string(), json!("session"));
                }
                item
            })
            .collect();
    }
    vec![json!({
        "type": "addRules",
        "rules": [{ "toolName": tool_name }],
        "behavior": "allow",
        "destination": "session"
    })]
}

pub(super) fn build_ask_user_question_request(
    tool_input: &Value,
    ctx: Option<&RuntimeInteractionContext>,
) -> Option<RuntimeInteractionRequest> {
    let raw_qs = tool_input
        .get("questions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut questions = Vec::new();
    for q in raw_qs {
        let q_text = q
            .get("question")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if q_text.is_empty() {
            continue;
        }
        let header = q
            .get("header")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let multi_select = q
            .get("multiSelect")
            .or_else(|| q.get("multi_select"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let options: Vec<RuntimeInteractionOption> = q
            .get("options")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|o| {
                        let label = o.get("label").and_then(|v| v.as_str())?.trim();
                        if label.is_empty() {
                            return None;
                        }
                        let description = o
                            .get("description")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("")
                            .to_string();
                        Some(RuntimeInteractionOption {
                            label: label.to_string(),
                            description,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Key `id` directly by `q_text` because Claude's `AskUserQuestion` `updatedInput.answers`
        // maps exact question text -> user's selected answer string.
        questions.push(RuntimeInteractionQuestion {
            id: q_text.clone(),
            header,
            question: q_text,
            options,
            allow_other: true,
            is_secret: false,
            required: true,
            multi_select,
        });
    }

    if questions.is_empty() {
        return None;
    }

    let title = questions
        .first()
        .map(|q| {
            if !q.header.is_empty() {
                q.header.clone()
            } else {
                take_chars(&q.question, 100)
            }
        })
        .unwrap_or_else(|| "Question from Claude".to_string());

    Some(RuntimeInteractionRequest {
        request_id: format!("ri_{}", uuid::Uuid::new_v4().simple()),
        provider_id: ctx
            .map(|c| c.provider_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "claude".to_string()),
        agent_id: ctx.map(|c| c.agent_id.clone()).unwrap_or_default(),
        agent_name: ctx
            .map(|c| c.agent_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Claude Code".to_string()),
        room_id: ctx.map(|c| c.room_id.clone()).unwrap_or_default(),
        order_id: ctx.map(|c| c.order_id.clone()).unwrap_or_default(),
        unit_id: ctx.map(|c| c.unit_id.clone()).unwrap_or_default(),
        kind: RuntimeInteractionKind::UserInput,
        category: ApprovalCategory::Other,
        title,
        summary: String::new(),
        command: String::new(),
        file_paths: Vec::new(),
        diff_preview: String::new(),
        allow_session_option: false,
        questions,
        created_at_ms: crate::domain::activity::now_epoch_ms(),
    })
}

/// Returns true when a Claude `can_use_tool` request inside an already-approved WorkOrder
/// (`SandboxAskEscalation` / `safe`) can auto-run silently without interrupting the user:
/// routine non-W4 shell commands and in-sandbox file/read tools pass silently, while W4 high-risk
/// commands and external 3rd-party MCP tools still prompt the user.
pub(super) fn should_auto_allow_claude_work_tool(
    tool_name: &str,
    tool_input: &Value,
    mode: RuntimePermissionMode,
    ctx: Option<&RuntimeInteractionContext>,
) -> bool {
    if mode != RuntimePermissionMode::SandboxAskEscalation || !is_approved_work_order_ctx(ctx) {
        return false;
    }
    if matches!(tool_name, "Bash" | "Shell") {
        let cmd = tool_input
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return !cmd.trim().is_empty() && !is_high_risk_w4_command(cmd);
    }
    matches!(
        tool_name,
        "Read"
            | "Glob"
            | "Grep"
            | "Edit"
            | "Write"
            | "MultiEdit"
            | "NotebookEdit"
            | "WebSearch"
            | "WebFetch"
    )
}

pub(super) fn build_claude_approval_request(
    tool_name: &str,
    tool_input: &Value,
    request: &Value,
    ctx: Option<&RuntimeInteractionContext>,
) -> RuntimeInteractionRequest {
    let reason = request
        .get("decision_reason")
        .or_else(|| request.get("reason"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let blocked_path = request
        .get("blocked_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut command = String::new();
    let mut file_paths: Vec<String> = Vec::new();
    let mut diff_preview = String::new();
    let mut summary = reason.to_string();

    let (category, title) = if matches!(tool_name, "Bash" | "Shell") {
        command = tool_input
            .get("command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let desc = tool_input
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if summary.is_empty() && !desc.is_empty() {
            summary = desc.to_string();
        }
        let title = if !command.is_empty() {
            take_chars(&strip_shell_wrapper(&command), 140)
        } else {
            "Bash command".to_string()
        };
        (ApprovalCategory::Command, title)
    } else if matches!(tool_name, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
        let fp = tool_input
            .get("file_path")
            .or_else(|| tool_input.get("notebook_path"))
            .or_else(|| tool_input.get("path"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(blocked_path);
        if let Some(p) = fp {
            file_paths.push(p.to_string());
        }
        diff_preview = build_edit_diff_preview(tool_name, tool_input);
        let title = fp
            .map(path_basename)
            .unwrap_or_else(|| format!("{tool_name} file"));
        (ApprovalCategory::FileChange, title)
    } else if let Some(rest) = tool_name.strip_prefix("mcp__") {
        let pretty = rest.replacen("__", " · ", 1);
        if summary.is_empty() && tool_input.is_object() {
            if let Ok(compact) = serde_json::to_string(tool_input) {
                if compact != "{}" {
                    summary = take_chars(&compact, 240);
                }
            }
        }
        (ApprovalCategory::Mcp, format!("MCP: {pretty}"))
    } else if matches!(tool_name, "WebFetch" | "WebSearch") {
        let target = tool_input
            .get("url")
            .or_else(|| tool_input.get("query"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if summary.is_empty() && !target.is_empty() {
            summary = target.to_string();
        }
        (
            ApprovalCategory::Permissions,
            if target.is_empty() {
                tool_name.to_string()
            } else {
                format!("{tool_name}: {}", take_chars(target, 110))
            },
        )
    } else if tool_name == "ExitPlanMode" {
        if let Some(plan) = tool_input
            .get("plan")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            diff_preview = take_chars(plan, 1800);
        }
        (ApprovalCategory::Other, "Exit plan mode".to_string())
    } else {
        if let Some(p) = blocked_path {
            file_paths.push(p.to_string());
        }
        if summary.is_empty() && tool_input.is_object() {
            if let Ok(compact) = serde_json::to_string(tool_input) {
                if compact != "{}" {
                    summary = take_chars(&compact, 240);
                }
            }
        }
        (
            ApprovalCategory::Other,
            if tool_name.trim().is_empty() {
                "Tool approval".to_string()
            } else {
                tool_name.to_string()
            },
        )
    };

    let is_w4_cmd = !command.is_empty() && is_high_risk_w4_command(&command);
    RuntimeInteractionRequest {
        request_id: format!("ri_{}", uuid::Uuid::new_v4().simple()),
        provider_id: ctx
            .map(|c| c.provider_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "claude".to_string()),
        agent_id: ctx.map(|c| c.agent_id.clone()).unwrap_or_default(),
        agent_name: ctx
            .map(|c| c.agent_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Claude Code".to_string()),
        room_id: ctx.map(|c| c.room_id.clone()).unwrap_or_default(),
        order_id: ctx.map(|c| c.order_id.clone()).unwrap_or_default(),
        unit_id: ctx.map(|c| c.unit_id.clone()).unwrap_or_default(),
        kind: RuntimeInteractionKind::Approval,
        category,
        title,
        summary,
        command,
        file_paths,
        diff_preview,
        allow_session_option: tool_name != "ExitPlanMode" && !is_w4_cmd,
        questions: Vec::new(),
        created_at_ms: crate::domain::activity::now_epoch_ms(),
    }
}

pub(super) fn build_control_success_reply(req_id: &str, payload: Value) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": req_id,
            "response": payload
        }
    })
}

pub(super) fn build_control_error_reply(req_id: &str, err_msg: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": req_id,
            "error": err_msg
        }
    })
}

pub(super) fn translate_claude_interaction_response(
    req_id: &str,
    tool_name: &str,
    tool_input: &Value,
    request: &Value,
    resp: &RuntimeInteractionResponse,
) -> Value {
    if tool_name == "AskUserQuestion" {
        if resp.decision == ApprovalDecision::Deny {
            return build_control_success_reply(
                req_id,
                json!({
                    "behavior": "deny",
                    "message": if resp.note.trim().is_empty() {
                        "User skipped the question"
                    } else {
                        resp.note.trim()
                    }
                }),
            );
        }
        let orig_questions = tool_input
            .get("questions")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let mut answers_map = Map::new();
        for (q_key, vals) in &resp.answers {
            let joined: Vec<&str> = vals
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if !joined.is_empty() {
                answers_map.insert(q_key.clone(), Value::String(joined.join(", ")));
            }
        }
        return build_control_success_reply(
            req_id,
            json!({
                "behavior": "allow",
                "updatedInput": {
                    "questions": orig_questions,
                    "answers": Value::Object(answers_map)
                }
            }),
        );
    }

    match resp.decision {
        ApprovalDecision::AllowOnce => build_control_success_reply(
            req_id,
            json!({
                "behavior": "allow",
                "updatedInput": tool_input
            }),
        ),
        ApprovalDecision::AllowSession => {
            let perms = build_session_permissions(tool_name, request);
            build_control_success_reply(
                req_id,
                json!({
                    "behavior": "allow",
                    "updatedInput": tool_input,
                    "updatedPermissions": perms
                }),
            )
        }
        ApprovalDecision::Deny => build_control_success_reply(
            req_id,
            json!({
                "behavior": "deny",
                "message": if resp.note.trim().is_empty() {
                    "User declined tool execution"
                } else {
                    resp.note.trim()
                }
            }),
        ),
    }
}
