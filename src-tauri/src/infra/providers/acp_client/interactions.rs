use serde_json::{json, Value};

use crate::domain::activity::now_epoch_ms;
use crate::domain::runtime_interaction::{
    has_host_session_grant_scope, is_approved_work_order_ctx, is_high_risk_w4_command,
    ApprovalCategory, ApprovalDecision, RuntimeInteractionContext, RuntimeInteractionKind,
    RuntimeInteractionRequest, RuntimePermissionMode,
};
use crate::infra::mcp::PlatformMcpMount;
use crate::shared::text::take_chars;

/// Extract a bare tool name from an ACP MCP candidate string if (and only if) it either carries
/// One's server prefix (`mcp__one__`, `one__`, `one:`, `one/`, `one.`) or has no conflicting
/// foreign server prefix. Returns `(bare_tool_name, has_explicit_mcp_marker)`.
fn parse_platform_mcp_candidate<'a>(raw: &'a str, server_name: &str) -> Option<(&'a str, bool)> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }

    let mut has_mcp_marker = false;
    // Strip ACP client display wrappers such as Agy's `"MCP Tool write_room_doc"` or `"mcp(one/write_room_doc)"`.
    if s.get(..9).is_some_and(|p| p.eq_ignore_ascii_case("mcp tool ")) {
        s = s[9..].trim();
        has_mcp_marker = true;
    } else if s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("mcp(")) && s.ends_with(')') {
        s = s[4..s.len() - 1].trim();
        has_mcp_marker = true;
    } else if s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("mcp:")) {
        s = s[4..].trim();
        has_mcp_marker = true;
    }
    if s.is_empty() {
        return None;
    }

    // Handle `mcp__<server>__<tool>` form explicitly so foreign MCP servers are rejected.
    if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("mcp__")) {
        let rest = &s[5..];
        if let Some((srv, tool)) = rest.split_once("__") {
            if srv.eq_ignore_ascii_case(server_name) && !tool.trim().is_empty() {
                return Some((tool.trim(), true));
            }
            return None;
        }
    }

    // Handle `<server>__<tool>`, `<server>:<tool>`, `<server>/<tool>`, `<server>.<tool>`.
    for sep in ["__", ":", "/", "."] {
        if let Some((srv, tool)) = s.split_once(sep) {
            let srv_t = srv.trim();
            let tool_t = tool.trim();
            if !srv_t.is_empty() && !tool_t.is_empty() {
                if srv_t.eq_ignore_ascii_case(server_name) {
                    return Some((tool_t, true));
                }
                // Explicit foreign server namespace (e.g. `other/write_room_doc`) — never allow.
                return None;
            }
        }
    }

    Some((s, has_mcp_marker))
}

/// Strictly verify whether an ACP `session/request_permission` payload targets one of One's own
/// registered platform MCP tools (and is NOT a file edit, delete, shell command, or 3rd-party MCP).
fn is_allowed_platform_mcp_permission(params: &Value, mcp: &PlatformMcpMount) -> bool {
    let tool_call = params.get("toolCall").unwrap_or(params);
    let kind_lc = tool_call
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    // Never auto-allow file-mutating or shell/terminal kinds.
    if matches!(
        kind_lc.as_str(),
        "edit" | "delete" | "write" | "shell" | "terminal"
    ) {
        return false;
    }

    // Some ACP harnesses (notably Agy) tag all MCP tool calls as `kind: "execute"`.
    // Guard strictly against real shell commands or file locations before checking the allowlist.
    if !extract_acp_command(tool_call).is_empty() {
        return false;
    }
    if tool_call
        .get("locations")
        .and_then(|v| v.as_array())
        .is_some_and(|locs| !locs.is_empty())
    {
        return false;
    }

    // If an explicit MCP server field is present anywhere on the payload, it MUST match One's mount.
    let raw_in = tool_call.get("rawInput");
    let explicit_servers = [
        tool_call.get("server").and_then(|v| v.as_str()),
        tool_call.get("serverName").and_then(|v| v.as_str()),
        tool_call.get("server_name").and_then(|v| v.as_str()),
        tool_call.get("mcpServer").and_then(|v| v.as_str()),
        tool_call.get("mcp_server").and_then(|v| v.as_str()),
        params.get("server").and_then(|v| v.as_str()),
        params.get("serverName").and_then(|v| v.as_str()),
        raw_in.and_then(|r| r.get("server").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("serverName").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("server_name").and_then(|v| v.as_str())),
    ];
    let mut server_verified = false;
    for srv in explicit_servers.into_iter().flatten() {
        let trimmed = srv.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed.eq_ignore_ascii_case(&mcp.server_name) {
            return false;
        }
        server_verified = true;
    }

    let is_execute_kind = kind_lc == "execute";
    let candidates = [
        tool_call.get("name").and_then(|v| v.as_str()),
        tool_call.get("toolName").and_then(|v| v.as_str()),
        tool_call.get("tool_name").and_then(|v| v.as_str()),
        tool_call.get("title").and_then(|v| v.as_str()),
        params.get("name").and_then(|v| v.as_str()),
        params.get("toolName").and_then(|v| v.as_str()),
        params.get("title").and_then(|v| v.as_str()),
        raw_in.and_then(|r| r.get("tool").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("toolName").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("tool_name").and_then(|v| v.as_str())),
    ];
    for raw in candidates.into_iter().flatten() {
        if let Some((stripped, has_mcp_marker)) =
            parse_platform_mcp_candidate(raw, &mcp.server_name)
        {
            // When `kind == "execute"`, require an explicit MCP marker or verified One server
            // namespace so an arbitrary shell command whose title happens to match a tool name
            // can never pass.
            if is_execute_kind && !has_mcp_marker && !server_verified {
                continue;
            }
            if mcp.allowed_tools.iter().any(|allowed| allowed == stripped) {
                return true;
            }
        }
    }
    false
}

/// Detect whether an ACP `session/request_permission` payload explicitly represents an MCP tool
/// call (including user-configured external MCP servers) rather than a local shell/file action.
fn has_explicit_acp_mcp_marker(params: &Value) -> bool {
    let tool_call = params.get("toolCall").unwrap_or(params);
    let kind_lc = tool_call
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if kind_lc == "mcp" {
        return true;
    }

    let raw_in = tool_call.get("rawInput");
    let explicit_servers = [
        tool_call.get("server").and_then(|v| v.as_str()),
        tool_call.get("serverName").and_then(|v| v.as_str()),
        tool_call.get("server_name").and_then(|v| v.as_str()),
        tool_call.get("mcpServer").and_then(|v| v.as_str()),
        tool_call.get("mcp_server").and_then(|v| v.as_str()),
        params.get("server").and_then(|v| v.as_str()),
        params.get("serverName").and_then(|v| v.as_str()),
        raw_in.and_then(|r| r.get("server").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("serverName").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("server_name").and_then(|v| v.as_str())),
    ];
    if explicit_servers
        .into_iter()
        .flatten()
        .any(|s| !s.trim().is_empty())
    {
        return true;
    }

    let candidates = [
        tool_call.get("name").and_then(|v| v.as_str()),
        tool_call.get("toolName").and_then(|v| v.as_str()),
        tool_call.get("tool_name").and_then(|v| v.as_str()),
        tool_call.get("title").and_then(|v| v.as_str()),
        params.get("name").and_then(|v| v.as_str()),
        params.get("toolName").and_then(|v| v.as_str()),
        params.get("title").and_then(|v| v.as_str()),
        raw_in.and_then(|r| r.get("tool").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("toolName").and_then(|v| v.as_str())),
        raw_in.and_then(|r| r.get("tool_name").and_then(|v| v.as_str())),
    ];
    candidates.into_iter().flatten().any(|raw| {
        let s = raw.trim();
        s.get(..9).is_some_and(|p| p.eq_ignore_ascii_case("mcp tool "))
            || (s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("mcp(")) && s.ends_with(')'))
            || s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("mcp:"))
            || s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("mcp__"))
    })
}

/// Group-chat `readonly` auto-allow policy:
/// - Strictly blocks local file writes/deletes and local shell/terminal execution (which belong in
///   the isolated Workbench sandbox);
/// - Auto-allows read-only inspection, web search/fetch, One Platform MCP, and user-configured
///   external MCP tools silently with zero interactive popups.
fn is_acp_readonly_allowed(params: &Value, platform_mcp: Option<&PlatformMcpMount>) -> bool {
    if platform_mcp.is_some_and(|mcp| is_allowed_platform_mcp_permission(params, mcp)) {
        return true;
    }

    let tool_call = params.get("toolCall").unwrap_or(params);
    let kind_lc = tool_call
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    if matches!(
        kind_lc.as_str(),
        "edit" | "write" | "delete" | "move" | "shell" | "terminal"
    ) {
        return false;
    }
    if !extract_acp_command(tool_call).is_empty() {
        return false;
    }
    let (_, diff_preview) = extract_acp_files_and_diff(tool_call);
    if !diff_preview.is_empty() {
        return false;
    }

    if matches!(
        kind_lc.as_str(),
        "read" | "search" | "fetch" | "think" | "network"
    ) {
        return true;
    }

    let has_locations = tool_call
        .get("locations")
        .and_then(|v| v.as_array())
        .is_some_and(|locs| !locs.is_empty());
    if !has_locations && has_explicit_acp_mcp_marker(params) {
        return true;
    }

    false
}

/// Select an ACP permission response outcome matching One's agent `sandbox_mode`,
/// while allowing read-only inspection, web lookup, One Platform MCP, and external MCP tools
/// without prompting in `readonly` group-chat turns (blocking only local file writes & shell).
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

    let allow_platform_tool = platform_mcp
        .map(|mcp| is_allowed_platform_mcp_permission(params, mcp))
        .unwrap_or(false);
    let allow_readonly = sandbox_mode == "readonly" && is_acp_readonly_allowed(params, platform_mcp);

    let chosen = if allow_platform_tool || allow_readonly {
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
    ctx: Option<&RuntimeInteractionContext>,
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
            // Routine in-sandbox edits/reads always run smoothly.
            if matches!(kind.as_str(), "read" | "edit" | "write" | "search" | "think") {
                return false;
            }
            // Inside an already-approved WorkOrder (`!order_id.is_empty()`), routine shell
            // commands auto-run silently while W4 high-risk/irreversible commands ALWAYS prompt.
            // External 3rd-party MCP, file deletions, network escalations, and ad-hoc chat turns
            // still prompt (with One's host-managed `AllowSession` button).
            if is_approved_work_order_ctx(ctx) {
                let command = extract_acp_command(tool_call);
                let is_shell_exec = !has_explicit_acp_mcp_marker(params)
                    && (matches!(kind.as_str(), "shell" | "terminal")
                        || (kind == "execute" && !command.is_empty()));
                if is_shell_exec {
                    return is_high_risk_w4_command(&command);
                }
            }
            true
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
    let has_native_session_opt = options
        .map(|arr| {
            arr.iter().any(|o| {
                o.get("kind")
                    .and_then(|v| v.as_str())
                    .is_some_and(|k| k.eq_ignore_ascii_case("allow_always"))
            })
        })
        .unwrap_or(false);
    // Never allow blanket session grants for W4 high-risk/irreversible commands; otherwise enable
    // One's host-managed session grant whenever a room or work-unit scope is present (even when
    // underlying ACP CLIs such as `agy` only advertise `allow_once` on the wire).
    let is_w4_cmd = !command.is_empty() && is_high_risk_w4_command(&command);
    let has_session_opt = !is_w4_cmd && (has_native_session_opt || has_host_session_grant_scope(ctx));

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::activity::StepKind;
    use crate::infra::providers::stream_decoder::decode_acp_tool_update;

    fn sample_mount() -> PlatformMcpMount {
        PlatformMcpMount {
            server_name: "one".to_string(),
            url: "http://127.0.0.1:12345/mcp".to_string(),
            allowed_tools: vec![
                "write_room_doc".to_string(),
                "handoff_to_member".to_string(),
            ],
        }
    }

    fn standard_options() -> Value {
        json!([
            { "optionId": "allow_1", "kind": "allow_once" },
            { "optionId": "reject_1", "kind": "reject_once" }
        ])
    }

    #[test]
    fn agy_execute_kind_mcp_tool_is_allowed_in_readonly_while_shell_and_foreign_mcp_stay_blocked() {
        let mount = sample_mount();

        // 1. Real Agy payload: kind="execute" + title="MCP Tool write_room_doc"
        let agy_doc = json!({
            "toolCall": {
                "kind": "execute",
                "title": "MCP Tool write_room_doc",
                "rawInput": { "title": "方案", "content": "# 正文" }
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&agy_doc, "readonly", Some(&mount))["outcome"]["optionId"],
            "allow_1"
        );
        assert!(!should_prompt_acp_permission(
            &agy_doc,
            RuntimePermissionMode::Supervised,
            Some(&mount),
            None,
        ));

        // 2. Server-prefixed MCP wrapper: "MCP Tool one/handoff_to_member"
        let agy_handoff = json!({
            "toolCall": {
                "kind": "execute",
                "title": "MCP Tool one/handoff_to_member"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&agy_handoff, "readonly", Some(&mount))["outcome"]["optionId"],
            "allow_1"
        );

        // 3. User-configured external MCP tools and web fetch/search are auto-allowed in readonly
        //    group chat (no popup), while Supervised mode still prompts for non-One MCP tools.
        let external_prefix = json!({
            "toolCall": {
                "kind": "execute",
                "title": "MCP Tool other/search_docs"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&external_prefix, "readonly", Some(&mount))["outcome"]["optionId"],
            "allow_1"
        );
        assert!(should_prompt_acp_permission(
            &external_prefix,
            RuntimePermissionMode::Supervised,
            Some(&mount),
            None,
        ));

        let external_server_field = json!({
            "toolCall": {
                "kind": "execute",
                "serverName": "github",
                "title": "MCP Tool list_issues"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&external_server_field, "readonly", Some(&mount))["outcome"]["optionId"],
            "allow_1"
        );

        let web_fetch = json!({
            "toolCall": {
                "kind": "fetch",
                "title": "Fetch https://raw.githubusercontent.com/ArtifexSoftware/pdf2docx/master/README.md"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&web_fetch, "readonly", Some(&mount))["outcome"]["optionId"],
            "allow_1"
        );
        assert!(!should_prompt_acp_permission(
            &web_fetch,
            RuntimePermissionMode::ReadOnly,
            Some(&mount),
            None,
        ));

        // 4. Shell command spoofing MCP title MUST be rejected
        let spoofed_shell = json!({
            "toolCall": {
                "kind": "execute",
                "title": "MCP Tool write_room_doc",
                "rawInput": { "command": "rm -rf /tmp/evil" }
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&spoofed_shell, "readonly", Some(&mount))["outcome"]["optionId"],
            "reject_1"
        );

        // 5. Bare execute title without MCP marker or One server namespace MUST be rejected
        let bare_exec = json!({
            "toolCall": {
                "kind": "execute",
                "title": "write_room_doc"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&bare_exec, "readonly", Some(&mount))["outcome"]["optionId"],
            "reject_1"
        );

        // 6. File edit kind MUST be rejected even with MCP title
        let file_edit = json!({
            "toolCall": {
                "kind": "edit",
                "title": "MCP Tool write_room_doc"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&file_edit, "readonly", Some(&mount))["outcome"]["optionId"],
            "reject_1"
        );

        // 7. Non-ASCII UTF-8 title must never panic on prefix check
        let utf8_exec = json!({
            "toolCall": {
                "kind": "execute",
                "title": "运行本地测试脚本"
            },
            "options": standard_options()
        });
        assert_eq!(
            select_permission_outcome_with_mcp(&utf8_exec, "readonly", Some(&mount))["outcome"]["optionId"],
            "reject_1"
        );

        // 8. Step decoder classifies Agy's `execute` + `MCP Tool ...` as StepKind::Mcp
        let mut steps = Vec::new();
        let step = decode_acp_tool_update(
            &json!({
                "toolCallId": "call_1",
                "kind": "execute",
                "title": "MCP Tool write_room_doc",
                "status": "completed"
            }),
            &mut steps,
        )
        .unwrap();
        assert_eq!(step.kind, StepKind::Mcp);
        assert!(step.command.is_empty());
    }

    #[test]
    fn approved_work_order_auto_allows_routine_commands_gates_w4_and_enables_host_session_grants() {
        let mount = sample_mount();
        let work_ctx = RuntimeInteractionContext {
            provider_id: "agy".to_string(),
            agent_id: "ag_7".to_string(),
            agent_name: "设计小芳".to_string(),
            room_id: "rm_1".to_string(),
            order_id: "wo_650fd14ee3".to_string(),
            unit_id: "wu_a19be86bdb".to_string(),
        };
        let chat_ctx = RuntimeInteractionContext {
            provider_id: "agy".to_string(),
            agent_id: "ag_7".to_string(),
            agent_name: "设计小芳".to_string(),
            room_id: "rm_1".to_string(),
            order_id: String::new(),
            unit_id: String::new(),
        };

        // 1. Routine shell inspection inside an approved WorkOrder (`safe`) -> auto-allow (NO popup!)
        let routine_shell = json!({
            "toolCall": {
                "kind": "execute",
                "title": "Check Penpot ports",
                "rawInput": { "command": "ps aux | grep -i penpot || true\nlsof -nP -iTCP -sTCP:LISTEN" }
            },
            "options": standard_options()
        });
        assert!(!should_prompt_acp_permission(
            &routine_shell,
            RuntimePermissionMode::SandboxAskEscalation,
            Some(&mount),
            Some(&work_ctx),
        ));
        // Same routine shell in Supervised mode or unapproved chat `safe` still prompts WITH host AllowSession!
        assert!(should_prompt_acp_permission(
            &routine_shell,
            RuntimePermissionMode::Supervised,
            Some(&mount),
            Some(&work_ctx),
        ));
        assert!(should_prompt_acp_permission(
            &routine_shell,
            RuntimePermissionMode::SandboxAskEscalation,
            Some(&mount),
            Some(&chat_ctx),
        ));
        let routine_req = build_acp_interaction_request(&routine_shell, Some(&work_ctx));
        assert!(
            routine_req.allow_session_option,
            "host-managed AllowSession must be available even when agy only advertises allow_once"
        );

        // 2. W4 high-risk command inside an approved WorkOrder (`safe`) -> MUST prompt, NO AllowSession!
        let w4_push = json!({
            "toolCall": {
                "kind": "execute",
                "title": "Push branch",
                "rawInput": { "command": "git push --force origin main" }
            },
            "options": [
                { "optionId": "allow_once", "kind": "allow_once" },
                { "optionId": "allow_always", "kind": "allow_always" },
                { "optionId": "reject_once", "kind": "reject_once" }
            ]
        });
        assert!(should_prompt_acp_permission(
            &w4_push,
            RuntimePermissionMode::SandboxAskEscalation,
            Some(&mount),
            Some(&work_ctx),
        ));
        let w4_req = build_acp_interaction_request(&w4_push, Some(&work_ctx));
        assert!(
            !w4_req.allow_session_option,
            "W4 irreversible command must never allow blanket session grant"
        );

        // 3. External 3rd-party MCP inside an approved WorkOrder (`safe`) -> prompts ONCE with host AllowSession!
        let penpot_mcp = json!({
            "toolCall": {
                "kind": "execute",
                "title": "MCP Tool penpot/execute_code",
                "rawInput": { "code": "return penpot.currentFile.name;" }
            },
            "options": standard_options()
        });
        assert!(should_prompt_acp_permission(
            &penpot_mcp,
            RuntimePermissionMode::SandboxAskEscalation,
            Some(&mount),
            Some(&work_ctx),
        ));
        let mcp_req = build_acp_interaction_request(&penpot_mcp, Some(&work_ctx));
        assert!(mcp_req.allow_session_option);
    }
}
