use serde_json::{Map, Value};

use crate::domain::activity::{
    now_epoch_ms, parse_apply_patch_stats, path_basename, strip_shell_wrapper, ExecutionStep,
    StepKind, StepStatus,
};
use crate::infra::providers::output_parser::extract_content_text;
use crate::shared::text::take_chars;

use super::{classify_tool_name, format_clean_tool_title};

pub(super) fn decode_codex_item(
    etype: &str,
    itype: &str,
    item: &Map<String, Value>,
    fallback_id: &str,
) -> Vec<ExecutionStep> {
    let item_id = item
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id);
    let item_status_str = item
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let is_completed = etype == "item.completed" || item_status_str == "completed";
    let is_failed = matches!(
        item_status_str.to_ascii_lowercase().as_str(),
        "failed" | "error" | "declined" | "cancelled" | "canceled"
    );
    let now = now_epoch_ms();

    match itype {
        "command_execution" => {
            let cmd = item
                .get("command")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if cmd.is_empty() {
                return Vec::new();
            }
            let exit_code = item.get("exit_code").and_then(|v| v.as_i64()).map(|n| n as i32);
            let output = item
                .get("aggregated_output")
                .or_else(|| item.get("output"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let status = if is_failed || exit_code.map(|c| c != 0).unwrap_or(false) {
                StepStatus::Error
            } else if is_completed {
                StepStatus::Done
            } else {
                StepStatus::Running
            };
            vec![ExecutionStep {
                id: item_id.to_string(),
                kind: StepKind::Command,
                status,
                title: strip_shell_wrapper(cmd),
                file_path: String::new(),
                line_range: String::new(),
                added_lines: None,
                removed_lines: None,
                exit_code,
                command: cmd.to_string(),
                detail: output.to_string(),
                started_at_ms: now,
                finished_at_ms: if status == StepStatus::Running {
                    None
                } else {
                    Some(now)
                },
            }]
        }
        "file_change" => {
            let status = if is_failed {
                StepStatus::Error
            } else if is_completed {
                StepStatus::Done
            } else {
                StepStatus::Running
            };
            let mut out = Vec::new();
            if let Some(changes) = item.get("changes").and_then(|v| v.as_array()) {
                for ch in changes {
                    let Some(fp) = ch
                        .get("path")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let change_kind = ch
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("");
                    let diff_text = ch
                        .get("diff")
                        .or_else(|| ch.get("patch"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let (added, removed) = if !diff_text.is_empty() {
                        let a = diff_text
                            .lines()
                            .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                            .count() as i32;
                        let r = diff_text
                            .lines()
                            .filter(|l| l.starts_with('-') && !l.starts_with("---"))
                            .count() as i32;
                        (Some(a), Some(r))
                    } else {
                        (None, None)
                    };
                    out.push(ExecutionStep {
                        id: format!("{item_id}:{fp}"),
                        kind: StepKind::Edit,
                        status,
                        title: path_basename(fp),
                        file_path: fp.to_string(),
                        line_range: String::new(),
                        added_lines: added,
                        removed_lines: removed,
                        exit_code: None,
                        command: String::new(),
                        detail: if !diff_text.is_empty() {
                            diff_text.to_string()
                        } else {
                            change_kind.to_string()
                        },
                        started_at_ms: now,
                        finished_at_ms: if status == StepStatus::Running {
                            None
                        } else {
                            Some(now)
                        },
                    });
                }
            } else if let Some(fp) = item
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push(ExecutionStep {
                    id: format!("{item_id}:{fp}"),
                    kind: StepKind::Edit,
                    status,
                    title: path_basename(fp),
                    file_path: fp.to_string(),
                    line_range: String::new(),
                    added_lines: None,
                    removed_lines: None,
                    exit_code: None,
                    command: String::new(),
                    detail: String::new(),
                    started_at_ms: now,
                    finished_at_ms: if status == StepStatus::Running {
                        None
                    } else {
                        Some(now)
                    },
                });
            }
            out
        }
        "custom_tool_call" | "function_call" | "tool_call" => {
            let name = item
                .get("tool")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let input_str = item
                .get("input")
                .or_else(|| item.get("arguments"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let status = if is_failed {
                StepStatus::Error
            } else if is_completed {
                StepStatus::Done
            } else {
                StepStatus::Running
            };

            if input_str.contains("*** Begin Patch") {
                let stats = parse_apply_patch_stats(input_str);
                if !stats.is_empty() {
                    return stats
                        .into_iter()
                        .map(|(fp, add, del)| ExecutionStep {
                            id: format!("{item_id}:{fp}"),
                            kind: StepKind::Edit,
                            status,
                            title: path_basename(&fp),
                            file_path: fp,
                            line_range: String::new(),
                            added_lines: Some(add),
                            removed_lines: Some(del),
                            exit_code: None,
                            command: String::new(),
                            detail: String::new(),
                            started_at_ms: now,
                            finished_at_ms: if status == StepStatus::Running {
                                None
                            } else {
                                Some(now)
                            },
                        })
                        .collect();
                }
            }
            // Codex's JS batch executor wraps inner `command_execution` / `file_change` items in
            // a bare `custom_tool_call(name="exec")` envelope; suppress that wrapper noise so the
            // timeline displays only the concrete inner commands and file edits.
            if name == "exec" || name.is_empty() {
                return Vec::new();
            }
            vec![ExecutionStep {
                id: item_id.to_string(),
                kind: classify_tool_name(name),
                status,
                title: format_clean_tool_title(name),
                file_path: String::new(),
                line_range: String::new(),
                added_lines: None,
                removed_lines: None,
                exit_code: None,
                command: String::new(),
                detail: String::new(),
                started_at_ms: now,
                finished_at_ms: if status == StepStatus::Running {
                    None
                } else {
                    Some(now)
                },
            }]
        }
        "mcp_tool_call" => {
            let server = item
                .get("server")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let tool = item
                .get("tool")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("mcp_tool");
            let title = if server.is_empty() || server.eq_ignore_ascii_case("one") {
                format_clean_tool_title(tool)
            } else {
                format!("{server}.{tool}")
            };
            let err_text = item
                .get("error")
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_str()
                        .or_else(|| v.get("message").and_then(|m| m.as_str()))
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_default();
            let res_text = item
                .get("result")
                .map(extract_content_text)
                .unwrap_or_default();
            let status = if is_failed || !err_text.trim().is_empty() {
                StepStatus::Error
            } else if is_completed {
                StepStatus::Done
            } else {
                StepStatus::Running
            };
            vec![ExecutionStep {
                id: item_id.to_string(),
                kind: StepKind::Mcp,
                status,
                title,
                file_path: String::new(),
                line_range: String::new(),
                added_lines: None,
                removed_lines: None,
                exit_code: None,
                command: String::new(),
                detail: if !err_text.trim().is_empty() {
                    err_text
                } else {
                    res_text
                },
                started_at_ms: now,
                finished_at_ms: if status == StepStatus::Running {
                    None
                } else {
                    Some(now)
                },
            }]
        }
        "web_search" => {
            let query = item
                .get("query")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("web_search");
            let status = if is_failed {
                StepStatus::Error
            } else if is_completed {
                StepStatus::Done
            } else {
                StepStatus::Running
            };
            vec![ExecutionStep {
                id: item_id.to_string(),
                kind: StepKind::Web,
                status,
                title: take_chars(query, 80),
                file_path: String::new(),
                line_range: String::new(),
                added_lines: None,
                removed_lines: None,
                exit_code: None,
                command: String::new(),
                detail: String::new(),
                started_at_ms: now,
                finished_at_ms: if status == StepStatus::Running {
                    None
                } else {
                    Some(now)
                },
            }]
        }
        _ => Vec::new(),
    }
}
