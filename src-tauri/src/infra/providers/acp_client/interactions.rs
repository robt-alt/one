use serde_json::{json, Value};

use crate::domain::activity::now_epoch_ms;
use crate::domain::runtime_interaction::{
    ApprovalCategory, ApprovalDecision, RuntimeInteractionContext, RuntimeInteractionKind,
    RuntimeInteractionRequest, RuntimePermissionMode,
};
use crate::infra::mcp::PlatformMcpMount;
use crate::shared::text::take_chars;

/// Strictly verify whether an ACP `session/request_permission` payload targets one of One's own
/// registered platform MCP tools (and is NOT a file edit, delete, or shell execution request).
fn is_allowed_platform_mcp_permission(params: &Value, mcp: &PlatformMcpMount) -> bool {
    let tool_call = params.get("toolCall").unwrap_or(params);
    if let Some(kind) = tool_call.get("kind").and_then(|v| v.as_str()) {
        if matches!(
            kind.trim().to_ascii_lowercase().as_str(),
            "edit" | "delete" | "execute" | "write" | "shell" | "terminal"
        ) {
            return false;
        }
    }
    let prefix_mcp = format!("mcp__{}__", mcp.server_name);
    let prefix_dunder = format!("{}__", mcp.server_name);
    let prefix_colon = format!("{}:", mcp.server_name);
    let prefix_slash = format!("{}/", mcp.server_name);
    let prefix_dot = format!("{}.", mcp.server_name);

    let candidates = [
        tool_call.get("name").and_then(|v| v.as_str()),
        tool_call.get("toolName").and_then(|v| v.as_str()),
        tool_call.get("title").and_then(|v| v.as_str()),
        params.get("name").and_then(|v| v.as_str()),
        params.get("title").and_then(|v| v.as_str()),
    ];
    for raw in candidates.into_iter().flatten() {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix(&prefix_mcp)
            .or_else(|| trimmed.strip_prefix(&prefix_dunder))
            .or_else(|| trimmed.strip_prefix(&prefix_colon))
            .or_else(|| trimmed.strip_prefix(&prefix_slash))
            .or_else(|| trimmed.strip_prefix(&prefix_dot))
            .unwrap_or(trimmed);
        if mcp.allowed_tools.iter().any(|allowed| allowed == stripped) {
            return true;
        }
    }
    false
}

/// Select an ACP permission response outcome matching One's agent `sandbox_mode`,
/// while allowing One's own turn-scoped platform MCP tools even in `readonly` chat turns.
pub fn select_permission_outcome_with_mcp(
    params: &Value,
    sandbox_mode: &str,
    platform_mcp: Option<&PlatformMcpMount>,
) -> Value {
    let options = params
        .get("options")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let find_by_kind = |wanted: &[&str]| -> Option<String> {
        for kind in wanted {
            for opt in &options {
                let opt_kind = opt.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if opt_kind.eq_ignore_ascii_case(kind) {
                    if let Some(id) = opt
                        .get("optionId")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        return Some(id.to_string());
                    }
                }
            }
        }
        None
    };

    let tool_kind_lc = params
        .get("toolCall")
        .unwrap_or(params)
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let allow_readonly_inspection = sandbox_mode == "readonly"
        && matches!(tool_kind_lc.as_str(), "read" | "search" | "think");
    let allow_platform_tool = platform_mcp
        .map(|mcp| is_allowed_platform_mcp_permission(params, mcp))
        .unwrap_or(false);

    let chosen = if allow_platform_tool || allow_readonly_inspection {
        find_by_kind(&["allow_once", "allow_always"])
    } else {
        match sandbox_mode {
            "readonly" => find_by_kind(&["reject_once", "reject_always"]),
            "auto" => find_by_kind(&["allow_always", "allow_once"]).or_else(|| {
                options
                    .first()
                    .and_then(|o| o.get("optionId"))
                    .and_then(|v| v.as_str())
                    .map(String::from)
            }),
            _ => find_by_kind(&["allow_once", "allow_always"]).or_else(|| {
                options
                    .first()
                    .and_then(|o| o.get("optionId"))
                    .and_then(|v| v.as_str())
                    .map(String::from)
            }),
        }
    };

    match chosen {
        Some(option_id) => json!({
            "outcome": {
                "outcome": "selected",
                "optionId": option_id
            }
        }),
        None => json!({
            "outcome": {
                "outcome": "cancelled"
            }
        }),
    }
}

/// Select an ACP permission response outcome matching One's agent `sandbox_mode`.
pub fn select_permission_outcome(params: &Value, sandbox_mode: &str) -> Value {
    select_permission_outcome_with_mcp(params, sandbox_mode, None)
}

pub(super) fn should_prompt_acp_permission(
    params: &Value,
    mode: RuntimePermissionMode,
    platform_mcp: Option<&PlatformMcpMount>,
) -> bool {
    if platform_mcp
        .map(|mcp| is_allowed_platform_mcp_permission(params, mcp))
        .unwrap_or(false)
    {
        return false;
    }
    match mode {
        RuntimePermissionMode::ReadOnly | RuntimePermissionMode::FullAuto => false,
        RuntimePermissionMode::Supervised => true,
        RuntimePermissionMode::SandboxAskEscalation => {
            let tool_call = params.get("toolCall").unwrap_or(params);
            let kind = tool_call
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            // Routine in-sandbox edits/reads run smoothly; commands, deletions, network,
            // 3rd-party MCP, or unclassified requests prompt the user.
            !matches!(kind.as_str(), "read" | "edit" | "write" | "search" | "think")
        }
    }
}

fn extract_acp_command(tool_call: &Value) -> String {
    let Some(raw_in) = tool_call.get("rawInput") else {
        return String::new();
    };
    let field = raw_in
        .get("command")
        .or_else(|| raw_in.get("cmd"))
        .or_else(|| raw_in.get("CommandLine"));
    match field {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn extract_acp_files_and_diff(tool_call: &Value) -> (Vec<String>, String) {
    let mut paths: Vec<String> = Vec::new();
    let mut push_path = |raw: &str| {
        let p = raw.trim();
        if !p.is_empty() && !paths.iter().any(|x| x == p) {
            paths.push(p.to_string());
        }
    };

    if let Some(locs) = tool_call.get("locations").and_then(|v| v.as_array()) {
        for loc in locs {
            if let Some(p) = loc.get("path").and_then(|v| v.as_str()) {
                push_path(p);
            }
        }
    }

    let mut diff_blocks: Vec<String> = Vec::new();
    if let Some(contents) = tool_call.get("content").and_then(|v| v.as_array()) {
        for item in contents {
            if item.get("type").and_then(|v| v.as_str()) == Some("diff") {
                if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                    push_path(p);
                }
                let old_t = item.get("oldText").and_then(|v| v.as_str()).unwrap_or("");
                let new_t = item.get("newText").and_then(|v| v.as_str()).unwrap_or("");
                let mut lines = Vec::new();
                for l in old_t.lines().take(20) {
                    lines.push(format!("- {l}"));
                }
                for l in new_t.lines().take(20) {
                    lines.push(format!("+ {l}"));
                }
                if !lines.is_empty() {
                    diff_blocks.push(lines.join("\n"));
                }
            }
        }
    }

    if let Some(raw_in) = tool_call.get("rawInput") {
        for key in ["file_path", "path", "filePath", "target_file", "notebook_path"] {
            if let Some(p) = raw_in.get(key).and_then(|v| v.as_str()) {
                push_path(p);
            }
        }
        if diff_blocks.is_empty() {
            if let Some(d) = raw_in
                .get("diff")
                .or_else(|| raw_in.get("patch"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                diff_blocks.push(d.to_string());
            } else {
                let old_s = raw_in
                    .get("old_string")
                    .or_else(|| raw_in.get("oldText"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let new_s = raw_in
                    .get("new_string")
                    .or_else(|| raw_in.get("newText"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !old_s.is_empty() || !new_s.is_empty() {
                    let mut lines = Vec::new();
                    for l in old_s.lines().take(20) {
                        lines.push(format!("- {l}"));
                    }
                    for l in new_s.lines().take(20) {
                        lines.push(format!("+ {l}"));
                    }
                    diff_blocks.push(lines.join("\n"));
                } else if let Some(content) = raw_in
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    diff_blocks.push(take_chars(content, 1200));
                }
            }
        }
    }

    let diff_preview = if diff_blocks.is_empty() {
        String::new()
    } else {
        take_chars(&diff_blocks.join("\n---\n"), 1800)
    };
    (paths, diff_preview)
}

pub(super) fn build_acp_interaction_request(
    params: &Value,
    ctx: Option<&RuntimeInteractionContext>,
) -> RuntimeInteractionRequest {
    let tool_call = params.get("toolCall").unwrap_or(params);
    let kind_raw = tool_call
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let raw_name = tool_call
        .get("name")
        .or_else(|| tool_call.get("toolName"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let command = extract_acp_command(tool_call);
    let (file_paths, diff_preview) = extract_acp_files_and_diff(tool_call);

    let category = match kind_raw.as_str() {
        "execute" | "shell" | "terminal" => ApprovalCategory::Command,
        "edit" | "write" | "delete" | "move" => ApprovalCategory::FileChange,
        "mcp" => ApprovalCategory::Mcp,
        "fetch" | "network" => ApprovalCategory::Permissions,
        _ if raw_name.starts_with("mcp__") => ApprovalCategory::Mcp,
        _ if !command.is_empty() => ApprovalCategory::Command,
        _ if !file_paths.is_empty() || !diff_preview.is_empty() => ApprovalCategory::FileChange,
        _ => ApprovalCategory::Permissions,
    };
    let raw_title = tool_call
        .get("title")
        .or_else(|| tool_call.get("name"))
        .or_else(|| params.get("title"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ACP permission request");
    let title = take_chars(raw_title, 200);
    let mut summary = params
        .get("reason")
        .or_else(|| tool_call.get("description"))
        .or_else(|| {
            tool_call
                .get("rawInput")
                .and_then(|i| i.get("description"))
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if summary.is_empty() && command.is_empty() && file_paths.is_empty() && diff_preview.is_empty() {
        if let Some(raw_in) = tool_call.get("rawInput").filter(|v| v.is_object()) {
            if let Ok(compact) = serde_json::to_string(raw_in) {
                if compact != "{}" {
                    summary = take_chars(&compact, 240);
                }
            }
        }
    }
    let options = params.get("options").and_then(|v| v.as_array());
    let has_session_opt = options
        .map(|arr| {
            arr.iter().any(|o| {
                o.get("kind")
                    .and_then(|v| v.as_str())
                    .is_some_and(|k| k.eq_ignore_ascii_case("allow_always"))
            })
        })
        .unwrap_or(false);

    RuntimeInteractionRequest {
        request_id: format!("ri_{}", uuid::Uuid::new_v4().simple()),
        provider_id: ctx
            .map(|c| c.provider_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "acp".to_string()),
        agent_id: ctx.map(|c| c.agent_id.clone()).unwrap_or_default(),
        agent_name: ctx
            .map(|c| c.agent_name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ACP".to_string()),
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
        allow_session_option: has_session_opt,
        questions: Vec::new(),
        created_at_ms: now_epoch_ms(),
    }
}

pub(super) fn select_acp_outcome_for_decision(params: &Value, decision: ApprovalDecision) -> Value {
    let options = params
        .get("options")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let wanted: &[&str] = match decision {
        ApprovalDecision::AllowOnce => &["allow_once", "allow_always"],
        ApprovalDecision::AllowSession => &["allow_always", "allow_once"],
        ApprovalDecision::Deny => &["reject_once", "reject_always"],
    };
    for kind in wanted {
        for opt in &options {
            let opt_kind = opt.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if opt_kind.eq_ignore_ascii_case(kind) {
                if let Some(id) = opt
                    .get("optionId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    return json!({
                        "outcome": {
                            "outcome": "selected",
                            "optionId": id
                        }
                    });
                }
            }
        }
    }
    json!({
        "outcome": {
            "outcome": "cancelled"
        }
    })
}
