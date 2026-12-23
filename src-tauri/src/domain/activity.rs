use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::shared::text::take_chars;

pub const MAX_LIVE_EXECUTION_STEPS: usize = 120;
pub const MAX_STORED_EXECUTION_STEPS: usize = 80;
pub const MAX_LIVE_DETAIL_CHARS: usize = 4_000;
pub const MAX_STORED_DETAIL_CHARS: usize = 1_500;
pub const MAX_STORED_COMMAND_CHARS: usize = 600;

/// Provider-agnostic semantic category for a single execution step rendered in One's
/// Workbench timeline and Group Chat activity drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Phase,
    Thinking,
    Read,
    Search,
    Edit,
    Command,
    Mcp,
    Web,
    Tool,
}

/// Lifecycle state of an [`ExecutionStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Running,
    Done,
    Error,
}

/// Canonical, harness-independent structured execution step emitted by One's provider decoders
/// (Codex, Claude Code, Qoder, ACP, Agy, and Workbench host phases).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionStep {
    /// Stable per-step identifier (`item.id`, `tool_use.id`, `toolCallId`, `phase:*`) used for
    /// in-place upserts (`Running -> Done/Error`), eliminating duplicate log rows.
    pub id: String,
    pub kind: StepKind,
    pub status: StepStatus,
    /// Concise human-readable headline (basename, stripped command summary, MCP tool name, query).
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub line_range: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_lines: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_lines: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Upsert `incoming` into `steps` by stable `id`, preserving original `started_at_ms` and any
/// previously populated metadata (`file_path`, `command`, `line_range`, line counts) when a later
/// completion event only delivers `status` / `exit_code` / `detail`.
/// Returns the canonical merged step for incremental event emission.
pub fn upsert_execution_step(
    steps: &mut Vec<ExecutionStep>,
    mut incoming: ExecutionStep,
    max_steps: usize,
) -> ExecutionStep {
    if !incoming.detail.is_empty() {
        incoming.detail = take_chars(incoming.detail.trim(), MAX_LIVE_DETAIL_CHARS);
    }
    if incoming.started_at_ms <= 0 {
        incoming.started_at_ms = now_epoch_ms();
    }
    if incoming.status != StepStatus::Running && incoming.finished_at_ms.is_none() {
        incoming.finished_at_ms = Some(now_epoch_ms());
    }

    if let Some(existing) = steps.iter_mut().find(|s| s.id == incoming.id) {
        existing.status = incoming.status;
        if incoming.kind != StepKind::Tool || existing.kind == StepKind::Tool {
            existing.kind = incoming.kind;
        }
        if !incoming.title.trim().is_empty() {
            existing.title = incoming.title;
        }
        if !incoming.file_path.trim().is_empty() {
            existing.file_path = incoming.file_path;
        }
        if !incoming.line_range.trim().is_empty() {
            existing.line_range = incoming.line_range;
        }
        if incoming.added_lines.is_some() {
            existing.added_lines = incoming.added_lines;
        }
        if incoming.removed_lines.is_some() {
            existing.removed_lines = incoming.removed_lines;
        }
        if incoming.exit_code.is_some() {
            existing.exit_code = incoming.exit_code;
        }
        if !incoming.command.trim().is_empty() {
            existing.command = incoming.command;
        }
        if !incoming.detail.trim().is_empty() {
            existing.detail = incoming.detail;
        }
        if incoming.finished_at_ms.is_some() {
            existing.finished_at_ms = incoming.finished_at_ms;
        }
        return existing.clone();
    }

    steps.push(incoming.clone());
    if max_steps > 0 && steps.len() > max_steps {
        let drop_n = steps.len() - max_steps;
        steps.drain(0..drop_n);
    }
    incoming
}

/// Produce a compact, bounded step vector safe for SQLite / message metadata persistence
/// (typically 3–8 KB per completed turn, never storing raw CLI rollouts).
pub fn compact_steps_for_storage(steps: &[ExecutionStep]) -> Vec<ExecutionStep> {
    let start = steps.len().saturating_sub(MAX_STORED_EXECUTION_STEPS);
    steps[start..]
        .iter()
        .map(|s| {
            let mut copy = s.clone();
            if copy.status == StepStatus::Running {
                copy.status = StepStatus::Done;
                if copy.finished_at_ms.is_none() {
                    copy.finished_at_ms = Some(now_epoch_ms());
                }
            }
            if !copy.detail.is_empty() {
                copy.detail = take_chars(copy.detail.trim(), MAX_STORED_DETAIL_CHARS);
            }
            if !copy.command.is_empty() {
                copy.command = take_chars(copy.command.trim(), MAX_STORED_COMMAND_CHARS);
            }
            copy
        })
        .collect()
}

/// Strip outer non-interactive shell wrapper prefixes (e.g. `/bin/zsh -lc '...'`,
/// `/bin/bash -c "..."`, `cmd /C ...`) so command rows read cleanly while the full
/// command remains available inside expandable detail.
pub fn strip_shell_wrapper(raw: &str) -> String {
    let mut s = raw.trim();
    for prefix in [
        "/bin/zsh -lc ",
        "/bin/zsh -c ",
        "zsh -lc ",
        "zsh -c ",
        "/bin/bash -lc ",
        "/bin/bash -c ",
        "bash -lc ",
        "bash -c ",
        "/bin/sh -lc ",
        "/bin/sh -c ",
        "sh -lc ",
        "sh -c ",
        "cmd.exe /C ",
        "cmd /C ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim();
            break;
        }
    }
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        let first = bytes[0];
        let last = bytes[s.len() - 1];
        if (first == b'\'' && last == b'\'') || (first == b'"' && last == b'"') {
            s = &s[1..s.len() - 1];
        }
    }
    let first_line = s.lines().next().unwrap_or(s).trim();
    take_chars(first_line, 96)
}

/// Extract the clean file basename from a Unix or Windows path.
pub fn path_basename(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

/// Count `(added_lines, removed_lines)` between `old_text` and `new_text` using prefix/suffix
/// common-line trimming (fast, zero-dependency, accurate for standard single/multi-hunk edits).
pub fn count_diff_lines(old_text: &str, new_text: &str) -> (i32, i32) {
    let old_lines: Vec<&str> = if old_text.is_empty() {
        Vec::new()
    } else {
        old_text.lines().collect()
    };
    let new_lines: Vec<&str> = if new_text.is_empty() {
        Vec::new()
    } else {
        new_text.lines().collect()
    };

    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while prefix + suffix < min_len
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let removed = (old_lines.len() - prefix - suffix) as i32;
    let added = (new_lines.len() - prefix - suffix) as i32;
    (added, removed)
}

/// Parse Codex / unified `apply_patch` (`*** Begin Patch`) hunks into `(path, added, removed)` tuples.
pub fn parse_apply_patch_stats(patch: &str) -> Vec<(String, i32, i32)> {
    let mut out: Vec<(String, i32, i32)> = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_add = 0i32;
    let mut cur_del = 0i32;

    let flush = |out: &mut Vec<(String, i32, i32)>,
                 cur_path: &mut Option<String>,
                 cur_add: &mut i32,
                 cur_del: &mut i32| {
        if let Some(p) = cur_path.take() {
            if !p.is_empty() {
                out.push((p, *cur_add, *cur_del));
            }
        }
        *cur_add = 0;
        *cur_del = 0;
    };

    for raw_line in patch.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(p) = line
            .strip_prefix("*** Add File:")
            .or_else(|| line.strip_prefix("*** Update File:"))
            .or_else(|| line.strip_prefix("*** Delete File:"))
        {
            flush(&mut out, &mut cur_path, &mut cur_add, &mut cur_del);
            cur_path = Some(p.trim().to_string());
        } else if line.starts_with("*** End Patch") {
            flush(&mut out, &mut cur_path, &mut cur_add, &mut cur_del);
        } else if cur_path.is_some() {
            if line.starts_with('+') && !line.starts_with("+++") {
                cur_add += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                cur_del += 1;
            }
        }
    }
    flush(&mut out, &mut cur_path, &mut cur_add, &mut cur_del);
    out
}

/// Concise single-line activity summary derived from an [`ExecutionStep`] for compact status bars.
pub fn summarize_step_for_activity(step: &ExecutionStep) -> String {
    let label = step.title.trim();
    if label.is_empty() {
        return String::new();
    }
    match step.kind {
        StepKind::Read => format!("read: {label}"),
        StepKind::Search => format!("search: {label}"),
        StepKind::Edit => format!("edit: {label}"),
        StepKind::Command => format!("exec: {label}"),
        StepKind::Mcp => format!("mcp: {label}"),
        StepKind::Web => format!("web: {label}"),
        StepKind::Thinking => "thinking".to_string(),
        StepKind::Phase | StepKind::Tool => label.to_string(),
    }
}
