use serde_json::{Map, Value};

use crate::infra::providers::stream_decoder::{DefaultCliStreamDecoder, StreamEventDecoder};

/// Stateful incremental JSONL stream accumulator backed by [`DefaultCliStreamDecoder`].
/// Retained as a thin facade so all callers and tests share ONE single protocol parser.
#[derive(Debug, Default)]
pub struct CliStreamAccumulator {
    decoder: DefaultCliStreamDecoder,
    pub session_id: String,
    pub current_text: String,
    pub thinking_text: String,
    pub final_text: String,
    pub activity: String,
}

impl CliStreamAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one stdout line. Returns `true` if text, thinking, activity, or structured steps changed.
    pub fn feed_line(&mut self, raw_line: &str) -> bool {
        let delta = self.decoder.feed_line(raw_line);
        self.session_id = self.decoder.session_id.clone();
        self.current_text = self.decoder.current_text.clone();
        self.thinking_text = self.decoder.thinking_text.clone();
        self.final_text = self.decoder.final_text.clone();
        self.activity = self.decoder.activity.clone();
        delta.changed
    }

    pub fn best_text(&self) -> String {
        self.decoder.best_text()
    }
}

/// Split `<think>...</think>` blocks from an incremental or completed text stream into `(thinking, visible_text)`.
/// Safely handles unclosed `<think>...` blocks mid-stream so raw tags never flash to the user.
pub fn split_think_tags(raw: &str) -> (String, String) {
    if !raw.contains("<think>") {
        let trimmed = raw.trim_start();
        if trimmed.len() < 7 && "<think>".starts_with(trimmed) {
            return (String::new(), String::new());
        }
        return (String::new(), raw.to_string());
    }

    let mut thoughts: Vec<String> = Vec::new();
    let mut visible = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find("<think>") {
        let before = &rest[..start];
        if !before.is_empty() {
            visible.push_str(before);
        }
        let after_open = &rest[start + "<think>".len()..];
        if let Some(end) = after_open.find("</think>") {
            let chunk = after_open[..end].trim();
            if !chunk.is_empty() {
                thoughts.push(chunk.to_string());
            }
            rest = &after_open[end + "</think>".len()..];
        } else {
            let chunk = after_open.trim();
            if !chunk.is_empty() {
                thoughts.push(chunk.to_string());
            }
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        visible.push_str(rest);
    }
    (thoughts.join("\n\n"), visible.trim_start().to_string())
}

/// Defensively extract `(reply_text, session_id)` from single-JSON or JSONL CLI stdout.
pub fn parse_json_or_jsonl(stdout: &str) -> (String, String) {
    let stripped = stdout.trim();
    if stripped.is_empty() {
        return (String::new(), String::new());
    }

    let mut session_id = String::new();
    let mut texts: Vec<String> = Vec::new();

    // Case 1: Entire stdout is a single JSON object (legacy `--output-format json`)
    if stripped.starts_with('{') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(stripped) {
            let sid = pick_session_id(&obj);
            let text = pick_text(&obj);
            if !text.is_empty() {
                return (text, sid);
            }
            if !sid.is_empty() {
                session_id = sid;
            }
        }
    }

    // Case 2: Streaming JSONL (`agy stream-json`, `qodercli stream-json`, `codex exec --json`)
    let mut acc = CliStreamAccumulator::new();
    let mut parsed_protocol_events = 0usize;
    for raw_line in stripped.lines() {
        acc.feed_line(raw_line);
        let line = raw_line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(Value::Object(event)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event.contains_key("event")
            || event.contains_key("type")
            || event.contains_key("step_update")
            || event.contains_key("result")
            || event.contains_key("item")
            || event.contains_key("msg")
        {
            parsed_protocol_events += 1;
        }

        if session_id.is_empty() {
            let sid = pick_session_id(&event);
            if !sid.is_empty() {
                session_id = sid;
            }
        }

        if let Some(Value::Object(item)) = event.get("item") {
            let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(itype, "agent_message" | "message") {
                let candidate = item.get("text").or_else(|| item.get("content"));
                if let Some(v) = candidate {
                    let t = extract_content_text(v);
                    if !t.is_empty() {
                        texts.push(t);
                        continue;
                    }
                }
            }
        }

        let etype = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if matches!(etype, "result" | "final" | "assistant_message" | "message") {
            let found = pick_text(&event);
            if !found.is_empty() {
                texts.push(found);
                continue;
            }
        }

        if let Some(Value::Object(msg)) = event.get("msg") {
            if msg.get("type").and_then(|v| v.as_str()) == Some("agent_message") {
                let candidate = msg
                    .get("message")
                    .or_else(|| msg.get("text"))
                    .or_else(|| msg.get("content"));
                if let Some(v) = candidate {
                    let t = extract_content_text(v);
                    if !t.is_empty() {
                        texts.push(t);
                    }
                }
            }
        }
    }

    let final_sid = if !acc.session_id.is_empty() {
        acc.session_id.clone()
    } else {
        session_id
    };
    let acc_text = acc.best_text();
    if !acc_text.is_empty() {
        return (acc_text, final_sid);
    }
    if let Some(last) = texts.pop() {
        return (last.trim().to_string(), final_sid);
    }
    // Never leak raw protocol NDJSON frames (e.g. `agy stream-json` with empty `result.response`
    // after a sandbox-denied action) into visible chat bubbles or WorkOrder summaries.
    if parsed_protocol_events > 0 {
        return (String::new(), final_sid);
    }
    (stripped.to_string(), final_sid)
}

/// Extract structured tool actions denied by a read-only / plan-mode CLI sandbox across
/// `agy` (`denied_actions`), `claude`/`qodercli` (`permission_denials` / `tool_result` error),
/// and `codex` (`command_execution` / `file_change` read-only sandbox errors).
pub fn extract_denied_actions(stdout: &str) -> Vec<String> {
    let mut denied: Vec<String> = Vec::new();
    let mut push_unique = |label: &str| {
        let clean = label.trim();
        if !clean.is_empty() && !denied.iter().any(|x| x == clean) {
            denied.push(clean.to_string());
        }
    };

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        // 1. Antigravity CLI (`agy`): `result.denied_actions` & `step_update.error`
        if let Some(Value::Object(res)) = obj.get("result") {
            if let Some(Value::Array(arr)) = res.get("denied_actions") {
                for act in arr {
                    if let Some(name) = act
                        .get("display_name")
                        .or_else(|| act.get("action"))
                        .and_then(|v| v.as_str())
                    {
                        push_unique(name);
                    }
                }
            }
        }
        if let Some(Value::Object(step)) = obj.get("step_update") {
            if step.get("state").and_then(|v| v.as_str()) == Some("ERROR") {
                let err_msg = step
                    .get("error")
                    .and_then(|v| {
                        v.as_str()
                            .or_else(|| v.get("message").and_then(|m| m.as_str()))
                    })
                    .unwrap_or("");
                let lower = err_msg.to_ascii_lowercase();
                if lower.contains("permission") || lower.contains("denied") || lower.contains("read-only") {
                    let tool = step
                        .get("tool_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool");
                    push_unique(tool);
                }
            }
        }

        // 2. Claude Code / Qoder CLI: top-level `permission_denials` on `result` event
        if let Some(Value::Array(denials)) = obj.get("permission_denials") {
            for item in denials {
                if let Some(name) = item
                    .get("tool_name")
                    .or_else(|| item.get("name"))
                    .or_else(|| item.get("tool"))
                    .and_then(|v| v.as_str())
                {
                    push_unique(name);
                }
            }
        }
        if obj.get("type").and_then(|v| v.as_str()) == Some("user") {
            if let Some(Value::Array(blocks)) = obj
                .get("message")
                .and_then(|m| m.get("content"))
            {
                for b in blocks {
                    if b.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                        && b.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false)
                    {
                        let text = b.get("content").map(extract_content_text).unwrap_or_default();
                        if let Some(tool) = extract_disallowed_readonly_tool_name(&text) {
                            push_unique(tool);
                        } else {
                            let lower = text.to_ascii_lowercase();
                            if lower.contains("plan mode")
                                || lower.contains("permission")
                                || lower.contains("read-only")
                                || lower.contains("not allowed")
                            {
                                push_unique("write_tool");
                            }
                        }
                    }
                }
            }
        }

        // 3. Codex CLI: `item.completed` on `file_change` / `command_execution` rejected by read-only sandbox
        if obj.get("type").and_then(|v| v.as_str()) == Some("item.completed") {
            if let Some(Value::Object(item)) = obj.get("item") {
                let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(itype, "command_execution" | "file_change") {
                    let status = item
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let out = item
                        .get("aggregated_output")
                        .or_else(|| item.get("error"))
                        .or_else(|| item.get("output"))
                        .map(extract_content_text)
                        .unwrap_or_default();
                    let lower = out.to_ascii_lowercase();
                    let sandbox_blocked = matches!(status.as_str(), "declined" | "denied")
                        || lower.contains("read-only file system")
                        || lower.contains("readonly")
                        || lower.contains("read-only")
                        || lower.contains("operation not permitted")
                        || lower.contains("sandbox");
                    if sandbox_blocked {
                        let label = if itype == "file_change" {
                            "file_edit"
                        } else {
                            "shell_write"
                        };
                        push_unique(label);
                    }
                }
            }
        }
    }

    denied
}

/// Detect when a read-only CLI (`qodercli` / `claude`) rejected a disallowed local write/shell
/// tool with a missing/disabled error such as `Tool "Bash" not found` or `Tool "Write" not found`.
pub fn extract_disallowed_readonly_tool_name(err_text: &str) -> Option<&'static str> {
    let lower = err_text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let looks_missing_or_blocked = lower.contains("not found")
        || lower.contains("disallowed")
        || lower.contains("not available")
        || lower.contains("not allowed")
        || lower.contains("disabled")
        || lower.contains("permission");
    if !looks_missing_or_blocked {
        return None;
    }
    for (needle, canonical) in [
        ("multiedit", "MultiEdit"),
        ("notebookedit", "NotebookEdit"),
        ("write_to_file", "write_file"),
        ("write_file", "write_file"),
        ("edit_file", "edit_file"),
        ("apply_patch", "apply_patch"),
        ("write", "Write"),
        ("edit", "Edit"),
        ("bash", "Bash"),
    ] {
        let quoted_dq = format!("\"{needle}\"");
        let quoted_sq = format!("'{needle}'");
        let quoted_bt = format!("`{needle}`");
        let prefixed = format!("tool {needle}");
        if lower.contains(&quoted_dq)
            || lower.contains(&quoted_sq)
            || lower.contains(&quoted_bt)
            || lower.contains(&prefixed)
        {
            return Some(canonical);
        }
    }
    None
}

/// Classify whether any denied CLI tool action is an explicit file-mutation tool (rather than an
/// ambiguous shell runner like `Bash` / `run_command` that a planning agent may call for `ls`).
pub fn has_explicit_write_denial(actions: &[String]) -> bool {
    actions.iter().any(|raw| {
        let lower = raw.trim().to_ascii_lowercase();
        matches!(
            lower.as_str(),
            "write"
                | "edit"
                | "multiedit"
                | "notebookedit"
                | "write_to_file"
                | "write_file"
                | "replace_file_content"
                | "multi_replace_file_content"
                | "sed_file"
                | "file_edit"
                | "write_tool"
                | "create_file"
                | "delete_file"
                | "apply_patch"
                | "patch_file"
        ) || lower.contains("write_file")
            || lower.contains("edit_file")
            || lower.contains("file_edit")
            || lower.contains("replace_file")
    })
}

/// Extract a concise human-readable diagnostic from structured JSONL CLI streams
/// when no assistant text was produced (e.g. `agy` `denied_actions` or `step_update.error`).
pub fn extract_stream_error_diagnostic(stdout: &str) -> Option<String> {
    let mut denied: Vec<String> = Vec::new();
    let mut last_err = String::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(Value::Object(res)) = obj.get("result") {
            if let Some(Value::Array(arr)) = res.get("denied_actions") {
                for act in arr {
                    if let Some(name) = act
                        .get("display_name")
                        .or_else(|| act.get("action"))
                        .and_then(|v| v.as_str())
                    {
                        let clean = name.trim();
                        if !clean.is_empty() && !denied.iter().any(|x| x == clean) {
                            denied.push(clean.to_string());
                        }
                    }
                }
            }
            if let Some(msg) = res.get("error").and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("message").and_then(|m| m.as_str()))
            }) {
                let first = msg.lines().next().unwrap_or("").trim();
                if !first.is_empty() {
                    last_err = first.to_string();
                }
            }
        }
        if let Some(Value::Object(step)) = obj.get("step_update") {
            if let Some(msg) = step.get("error").and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("message").and_then(|m| m.as_str()))
            }) {
                let first = msg.lines().next().unwrap_or("").trim();
                if !first.is_empty() {
                    last_err = first.to_string();
                }
            }
        }
    }
    if !denied.is_empty() {
        let joined = denied.join(", ");
        let detail = if last_err.is_empty() {
            format!("CLI sandbox denied tool action(s): {joined}")
        } else {
            format!("CLI sandbox denied tool action(s) ({joined}): {last_err}")
        };
        return Some(detail.chars().take(320).collect());
    }
    if !last_err.is_empty() {
        return Some(last_err.chars().take(320).collect());
    }
    None
}

pub fn pick_session_id(obj: &Map<String, Value>) -> String {
    for key in [
        "session_id",
        "sessionId",
        "thread_id",
        "threadId",
        "conversation_id",
        "conversationId",
    ] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    for nested_key in ["session", "thread", "conversation", "metadata", "result", "step_update"] {
        if let Some(Value::Object(nested)) = obj.get(nested_key) {
            let found = pick_session_id(nested);
            if !found.is_empty() {
                return found;
            }
        }
    }
    String::new()
}

pub fn extract_content_text(val: &Value) -> String {
    match val {
        Value::String(s) => s.trim().to_string(),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                match item {
                    Value::String(s) if !s.trim().is_empty() => parts.push(s.clone()),
                    Value::Object(map) => {
                        if let Some(s) = map
                            .get("text")
                            .or_else(|| map.get("content"))
                            .and_then(|v| v.as_str())
                        {
                            if !s.trim().is_empty() {
                                parts.push(s.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
            parts.join("\n").trim().to_string()
        }
        Value::Object(map) => {
            if let Some(s) = map.get("text").and_then(|v| v.as_str()) {
                return s.trim().to_string();
            }
            if let Some(c) = map.get("content") {
                return extract_content_text(c);
            }
            String::new()
        }
        _ => String::new(),
    }
}

pub fn pick_text(obj: &Map<String, Value>) -> String {
    for key in ["result", "response", "text", "output", "message", "final_message", "content"] {
        if let Some(v) = obj.get(key) {
            let extracted = extract_content_text(v);
            if !extracted.is_empty() {
                return extracted;
            }
        }
    }
    String::new()
}
