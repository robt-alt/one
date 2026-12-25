use serde_json::{Map, Value};

use crate::domain::activity::{
    count_diff_lines, now_epoch_ms, path_basename, strip_shell_wrapper, upsert_execution_step,
    ExecutionStep, StepKind, StepStatus, MAX_LIVE_EXECUTION_STEPS,
};
use crate::infra::providers::output_parser::extract_content_text;

use super::{classify_tool_name, format_clean_tool_title};

pub(super) fn decode_agy_tool_step(su: &Map<String, Value>) -> Option<ExecutionStep> {
    let state = su.get("state").and_then(|v| v.as_str()).unwrap_or("");
    let tname = su
        .get("tool_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tool");
    let step_idx = su.get("step_index").and_then(|v| v.as_i64());
    let id = match step_idx {
        Some(idx) => format!("agy_step_{idx}"),
        None => format!("agy_tool_{tname}"),
    };
    let err = su
        .get("error")
        .and_then(|v| v.as_str().or_else(|| v.get("message").and_then(|m| m.as_str())))
        .map(str::trim)
        .unwrap_or("");
    let status = if !err.is_empty() || state.eq_ignore_ascii_case("ERROR") || state.eq_ignore_ascii_case("FAILED") {
        StepStatus::Error
    } else if state.eq_ignore_ascii_case("DONE") {
        StepStatus::Done
    } else {
        StepStatus::Running
    };
    let kind = classify_tool_name(tname);
    let now = now_epoch_ms();
    Some(ExecutionStep {
        id,
        kind,
        status,
        title: format_clean_tool_title(tname),
        file_path: String::new(),
        line_range: String::new(),
        added_lines: None,
        removed_lines: None,
        exit_code: None,
        command: String::new(),
        detail: err.to_string(),
        started_at_ms: now,
        finished_at_ms: if status == StepStatus::Running {
            None
        } else {
            Some(now)
        },
    })
}


/// Normalize an ACP `session/update` (`tool_call` or `tool_call_update`) payload into an
/// [`ExecutionStep`] and upsert it into `steps` by `toolCallId`.
pub fn decode_acp_tool_update(
    update: &Value,
    steps: &mut Vec<ExecutionStep>,
) -> Option<ExecutionStep> {
    let raw_id = update
        .get("toolCallId")
        .or_else(|| update.get("id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("acp_tool");
    let raw_kind = update
        .get("kind")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let raw_title = update
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let raw_status = update
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");

    let is_mcp_title = raw_title
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("mcp tool "))
        || raw_title
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("mcp__"));
    let kind = match raw_kind.to_ascii_lowercase().as_str() {
        "read" => StepKind::Read,
        "search" => StepKind::Search,
        "edit" | "delete" | "move" => StepKind::Edit,
        "execute" if is_mcp_title => StepKind::Mcp,
        "execute" => StepKind::Command,
        "fetch" => StepKind::Web,
        "think" => StepKind::Thinking,
        _ => {
            if !raw_title.is_empty() {
                classify_tool_name(raw_title)
            } else {
                StepKind::Tool
            }
        }
    };
    let status = match raw_status.to_ascii_lowercase().as_str() {
        "completed" | "done" => StepStatus::Done,
        "failed" | "error" | "cancelled" => StepStatus::Error,
        _ => StepStatus::Running,
    };

    let mut file_path = String::new();
    let mut line_range = String::new();
    if let Some(loc) = update
        .get("locations")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        if let Some(p) = loc
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            file_path = p.to_string();
        }
        if let Some(line) = loc.get("line").and_then(|v| v.as_i64()).filter(|&n| n > 0) {
            line_range = format!("#L{line}");
        }
    }

    let mut added_lines: Option<i32> = None;
    let mut removed_lines: Option<i32> = None;
    let mut detail_parts: Vec<String> = Vec::new();
    if let Some(arr) = update.get("content").and_then(|v| v.as_array()) {
        for item in arr {
            let ctype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ctype == "diff" {
                if file_path.is_empty() {
                    if let Some(p) = item.get("path").and_then(|v| v.as_str()).map(str::trim) {
                        file_path = p.to_string();
                    }
                }
                let old_t = item.get("oldText").and_then(|v| v.as_str()).unwrap_or("");
                let new_t = item.get("newText").and_then(|v| v.as_str()).unwrap_or("");
                let (a, r) = count_diff_lines(old_t, new_t);
                added_lines = Some(added_lines.unwrap_or(0) + a);
                removed_lines = Some(removed_lines.unwrap_or(0) + r);
            } else {
                let txt = extract_content_text(item.get("content").unwrap_or(item));
                if !txt.is_empty() {
                    detail_parts.push(txt);
                }
            }
        }
    }

    let has_existing = steps.iter().any(|s| s.id == raw_id);
    let title = if !file_path.is_empty() && matches!(kind, StepKind::Read | StepKind::Edit) {
        path_basename(&file_path)
    } else if !raw_title.is_empty() {
        if kind == StepKind::Command {
            strip_shell_wrapper(raw_title)
        } else {
            format_clean_tool_title(raw_title)
        }
    } else if !raw_kind.is_empty() {
        raw_kind.to_string()
    } else if has_existing {
        String::new()
    } else {
        "tool".to_string()
    };

    let now = now_epoch_ms();
    let incoming = ExecutionStep {
        id: raw_id.to_string(),
        kind,
        status,
        title,
        file_path,
        line_range,
        added_lines,
        removed_lines,
        exit_code: None,
        command: if kind == StepKind::Command {
            raw_title.to_string()
        } else {
            String::new()
        },
        detail: detail_parts.join("\n"),
        started_at_ms: now,
        finished_at_ms: if status == StepStatus::Running {
            None
        } else {
            Some(now)
        },
    };
    Some(upsert_execution_step(steps, incoming, MAX_LIVE_EXECUTION_STEPS))
}
