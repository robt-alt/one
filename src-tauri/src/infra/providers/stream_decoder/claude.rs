use serde_json::{Map, Value};

use crate::domain::activity::{
    count_diff_lines, now_epoch_ms, path_basename, strip_shell_wrapper, upsert_execution_step,
    ExecutionStep, StepKind, StepStatus, MAX_LIVE_EXECUTION_STEPS,
};
use crate::infra::providers::output_parser::extract_content_text;
use crate::shared::text::take_chars;

use super::{classify_tool_name, format_clean_tool_title};

pub(super) fn decode_anthropic_tool_use(
    block: &Map<String, Value>,
    status: StepStatus,
    fallback_id: &str,
) -> Option<ExecutionStep> {
    let name = block
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tool");
    let id = block
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id)
        .to_string();
    let input = block.get("input").and_then(|v| v.as_object());
    let kind = classify_tool_name(name);
    let now = now_epoch_ms();

    let mut title = format_clean_tool_title(name);
    let mut file_path = String::new();
    let mut line_range = String::new();
    let mut added_lines: Option<i32> = None;
    let mut removed_lines: Option<i32> = None;
    let mut command = String::new();

    if let Some(inp) = input {
        match kind {
            StepKind::Read => {
                if let Some(fp) = inp
                    .get("file_path")
                    .or_else(|| inp.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    file_path = fp.to_string();
                    title = path_basename(fp);
                }
                let start = inp
                    .get("offset")
                    .or_else(|| inp.get("start_line"))
                    .or_else(|| inp.get("StartLine"))
                    .and_then(|v| v.as_i64())
                    .filter(|&n| n > 0);
                let limit = inp.get("limit").and_then(|v| v.as_i64()).filter(|&n| n > 0);
                let end = inp
                    .get("end_line")
                    .or_else(|| inp.get("EndLine"))
                    .and_then(|v| v.as_i64())
                    .filter(|&n| n > 0);
                if let (Some(s), Some(e)) = (start, end) {
                    line_range = format!("#L{s}-{e}");
                } else if let (Some(s), Some(l)) = (start, limit) {
                    line_range = format!("#L{s}-{}", s + l - 1);
                } else if let Some(s) = start {
                    line_range = format!("#L{s}");
                }
            }
            StepKind::Search => {
                if let Some(pat) = inp
                    .get("pattern")
                    .or_else(|| inp.get("query"))
                    .or_else(|| inp.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    title = take_chars(pat, 72);
                }
                if let Some(fp) = inp.get("path").and_then(|v| v.as_str()).map(str::trim) {
                    if !fp.is_empty() {
                        file_path = fp.to_string();
                    }
                }
            }
            StepKind::Edit => {
                if let Some(fp) = inp
                    .get("file_path")
                    .or_else(|| inp.get("path"))
                    .or_else(|| inp.get("notebook_path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    file_path = fp.to_string();
                    title = path_basename(fp);
                }
                if let (Some(old_s), Some(new_s)) = (
                    inp.get("old_string").and_then(|v| v.as_str()),
                    inp.get("new_string").and_then(|v| v.as_str()),
                ) {
                    let (a, r) = count_diff_lines(old_s, new_s);
                    added_lines = Some(a);
                    removed_lines = Some(r);
                } else if let Some(edits) = inp.get("edits").and_then(|v| v.as_array()) {
                    let mut total_a = 0i32;
                    let mut total_r = 0i32;
                    let mut counted = false;
                    for ed in edits {
                        if let (Some(o), Some(n)) = (
                            ed.get("old_string").and_then(|v| v.as_str()),
                            ed.get("new_string").and_then(|v| v.as_str()),
                        ) {
                            let (a, r) = count_diff_lines(o, n);
                            total_a += a;
                            total_r += r;
                            counted = true;
                        }
                    }
                    if counted {
                        added_lines = Some(total_a);
                        removed_lines = Some(total_r);
                    }
                } else if let Some(content) = inp.get("content").and_then(|v| v.as_str()) {
                    added_lines = Some(content.lines().count() as i32);
                    removed_lines = Some(0);
                }
            }
            StepKind::Command => {
                if let Some(cmd) = inp
                    .get("command")
                    .or_else(|| inp.get("cmd"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    command = cmd.to_string();
                    title = inp
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| take_chars(s, 84))
                        .unwrap_or_else(|| strip_shell_wrapper(cmd));
                }
            }
            StepKind::Web => {
                if let Some(q) = inp
                    .get("query")
                    .or_else(|| inp.get("url"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    title = take_chars(q, 80);
                }
            }
            StepKind::Mcp | StepKind::Tool | StepKind::Phase | StepKind::Thinking => {
                if let Some(t) = inp
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    title = format!("{} · {}", format_clean_tool_title(name), take_chars(t, 48));
                }
            }
        }
    }

    Some(ExecutionStep {
        id,
        kind,
        status,
        title,
        file_path,
        line_range,
        added_lines,
        removed_lines,
        exit_code: None,
        command,
        detail: String::new(),
        started_at_ms: now,
        finished_at_ms: if status == StepStatus::Running {
            None
        } else {
            Some(now)
        },
    })
}

pub(super) fn decode_anthropic_tool_result(
    block: &Map<String, Value>,
    steps: &mut Vec<ExecutionStep>,
) -> Option<ExecutionStep> {
    let tool_use_id = block
        .get("tool_use_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let is_err = block
        .get("is_error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let content_text = block
        .get("content")
        .map(extract_content_text)
        .unwrap_or_default();
    let existing = steps.iter().find(|s| s.id == tool_use_id)?;
    let now = now_epoch_ms();
    let incoming = ExecutionStep {
        id: tool_use_id.to_string(),
        kind: existing.kind,
        status: if is_err {
            StepStatus::Error
        } else {
            StepStatus::Done
        },
        title: String::new(),
        file_path: String::new(),
        line_range: String::new(),
        added_lines: None,
        removed_lines: None,
        exit_code: None,
        command: String::new(),
        detail: content_text,
        started_at_ms: existing.started_at_ms,
        finished_at_ms: Some(now),
    };
    Some(upsert_execution_step(steps, incoming, MAX_LIVE_EXECUTION_STEPS))
}
