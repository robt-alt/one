mod acp;
mod claude;
mod codex;

use serde_json::Value;

use crate::domain::activity::{
    summarize_step_for_activity, upsert_execution_step, ExecutionStep, StepKind, StepStatus,
    MAX_LIVE_EXECUTION_STEPS,
};
use crate::infra::providers::output_parser::{extract_content_text, pick_session_id, pick_text};

pub use acp::decode_acp_tool_update;

use acp::decode_agy_tool_step;
use claude::{decode_anthropic_tool_result, decode_anthropic_tool_use};
use codex::decode_codex_item;

/// Incremental result returned by [`StreamEventDecoder::feed_line`].
#[derive(Debug, Default, Clone)]
pub struct StreamDecodeDelta {
    pub changed: bool,
    pub step_updates: Vec<ExecutionStep>,
}

/// Pluggable provider stream decoding boundary.
///
/// Upper-layer One orchestration (Workbench, Group Chat, SQLite, UI) depends exclusively on
/// [`ExecutionStep`] and [`StreamProgress`]. Future CLI adapters with proprietary JSONL formats
/// only need to implement this trait and attach it on [`super::cli_executor::CliInvocation`] —
/// zero changes required in Workbench, Chat, EventBus, or Frontend.
pub trait StreamEventDecoder: Send {
    fn feed_line(&mut self, raw_line: &str) -> StreamDecodeDelta;
    fn session_id(&self) -> &str;
    fn best_text(&self) -> String;
    fn current_text(&self) -> &str;
    fn thinking_text(&self) -> &str;
    fn activity(&self) -> &str;
    fn steps(&self) -> &[ExecutionStep];
}

/// Built-in multi-protocol CLI stream decoder covering:
/// - Antigravity CLI (`agy --output-format stream-json`)
/// - Claude Code & Qoder CLI (`--output-format stream-json`)
/// - Codex CLI (`codex exec --json`)
#[derive(Debug, Default)]
pub struct DefaultCliStreamDecoder {
    pub session_id: String,
    pub current_text: String,
    pub thinking_text: String,
    pub final_text: String,
    pub activity: String,
    pub steps: Vec<ExecutionStep>,
    last_agy_step_index: Option<i64>,
    synthetic_step_seq: u64,
}

impl DefaultCliStreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn next_synthetic_id(&mut self, prefix: &str) -> String {
        self.synthetic_step_seq += 1;
        format!("{prefix}_{}", self.synthetic_step_seq)
    }

    fn record_step(&mut self, incoming: ExecutionStep, emitted: &mut Vec<ExecutionStep>) {
        let merged = upsert_execution_step(&mut self.steps, incoming, MAX_LIVE_EXECUTION_STEPS);
        if merged.status == StepStatus::Running {
            let label = summarize_step_for_activity(&merged);
            if !label.is_empty() {
                self.activity = label;
            }
        } else if let Some(active_running) = self
            .steps
            .iter()
            .rev()
            .find(|s| s.status == StepStatus::Running)
        {
            self.activity = summarize_step_for_activity(active_running);
        } else {
            self.activity.clear();
        }
        emitted.push(merged);
    }
}

impl StreamEventDecoder for DefaultCliStreamDecoder {
    fn feed_line(&mut self, raw_line: &str) -> StreamDecodeDelta {
        let line = raw_line.trim();
        if !line.starts_with('{') {
            return StreamDecodeDelta::default();
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            return StreamDecodeDelta::default();
        };

        let prev_text_len = self.current_text.len();
        let prev_thinking_len = self.thinking_text.len();
        let prev_activity = self.activity.clone();
        let mut text_replaced = false;
        let mut thinking_replaced = false;
        let mut step_updates: Vec<ExecutionStep> = Vec::new();

        if self.session_id.is_empty() {
            let sid = pick_session_id(&obj);
            if !sid.is_empty() {
                self.session_id = sid;
            }
        }

        // ---- 1. Antigravity CLI (`agy --output-format stream-json`) ----
        if let Some(ev_name) = obj.get("event").and_then(|v| v.as_str()) {
            match ev_name {
                "init" => {
                    if self.session_id.is_empty() {
                        let sid = pick_session_id(&obj);
                        if !sid.is_empty() {
                            self.session_id = sid;
                        }
                    }
                    if self.current_text.is_empty() && self.activity.is_empty() {
                        self.activity = "thinking".to_string();
                    }
                }
                "step_update" => {
                    if let Some(Value::Object(su)) = obj.get("step_update") {
                        if self.session_id.is_empty() {
                            let sid = pick_session_id(su);
                            if !sid.is_empty() {
                                self.session_id = sid;
                            }
                        }
                        let step_type = su.get("step_type").and_then(|v| v.as_str()).unwrap_or("");
                        let state = su.get("state").and_then(|v| v.as_str()).unwrap_or("");
                        match step_type {
                            "user_input" => {
                                if state == "DONE" && self.current_text.is_empty() {
                                    self.activity = "thinking".to_string();
                                }
                            }
                            "tool" => {
                                if let Some(step) = decode_agy_tool_step(su) {
                                    self.record_step(step, &mut step_updates);
                                }
                            }
                            "agent_response" => {
                                if let Some(td) = su
                                    .get("thinking_delta")
                                    .or_else(|| su.get("thought_delta"))
                                    .or_else(|| su.get("thinking"))
                                    .and_then(|v| v.as_str())
                                {
                                    if !td.is_empty() {
                                        self.thinking_text.push_str(td);
                                        if self.current_text.is_empty() {
                                            self.activity = "thinking".to_string();
                                        }
                                    }
                                }
                                if let Some(delta) = su.get("text_delta").and_then(|v| v.as_str()) {
                                    if !delta.is_empty() {
                                        let step_idx = su.get("step_index").and_then(|v| v.as_i64());
                                        if let (Some(prev), Some(cur)) =
                                            (self.last_agy_step_index, step_idx)
                                        {
                                            if cur != prev {
                                                self.current_text.clear();
                                                text_replaced = true;
                                            }
                                        }
                                        self.last_agy_step_index = step_idx;
                                        self.current_text.push_str(delta);
                                        self.activity.clear();
                                    }
                                } else if state == "ACTIVE" && self.current_text.is_empty() {
                                    self.activity = "thinking".to_string();
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "result" => {
                    if let Some(Value::Object(res)) = obj.get("result") {
                        let sid = pick_session_id(res);
                        if !sid.is_empty() {
                            self.session_id = sid;
                        }
                        let text = pick_text(res);
                        if !text.is_empty() {
                            self.final_text = text.clone();
                            if self.current_text != text {
                                self.current_text = text;
                                text_replaced = true;
                            }
                        }
                        self.activity.clear();
                    }
                }
                _ => {}
            }
            let changed = text_replaced
                || thinking_replaced
                || !step_updates.is_empty()
                || self.current_text.len() != prev_text_len
                || self.thinking_text.len() != prev_thinking_len
                || self.activity != prev_activity;
            return StreamDecodeDelta {
                changed,
                step_updates,
            };
        }

        // ---- 2. Claude Code / Qoder (`stream-json`) & 3. Codex (`codex exec --json`) ----
        if let Some(etype) = obj.get("type").and_then(|v| v.as_str()) {
            match etype {
                "stream_event" => {
                    if let Some(Value::Object(inner)) = obj.get("event") {
                        let itype = inner.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if itype == "content_block_delta" {
                            if let Some(Value::Object(delta)) = inner.get("delta") {
                                match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                                    "text_delta" => {
                                        if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                                            if !t.is_empty() {
                                                self.current_text.push_str(t);
                                                self.activity.clear();
                                            }
                                        }
                                    }
                                    "thinking_delta" => {
                                        if let Some(th) = delta
                                            .get("thinking")
                                            .or_else(|| delta.get("text"))
                                            .and_then(|v| v.as_str())
                                        {
                                            if !th.is_empty() {
                                                self.thinking_text.push_str(th);
                                            }
                                        }
                                        if self.current_text.is_empty() {
                                            self.activity = "thinking".to_string();
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } else if itype == "content_block_start" {
                            if let Some(Value::Object(cb)) = inner.get("content_block") {
                                match cb.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                                    "tool_use" => {
                                        let fallback_id = self.next_synthetic_id("tool");
                                        if let Some(step) =
                                            decode_anthropic_tool_use(cb, StepStatus::Running, &fallback_id)
                                        {
                                            self.record_step(step, &mut step_updates);
                                        }
                                    }
                                    "thinking" if self.current_text.is_empty() => {
                                        self.activity = "thinking".to_string();
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                "assistant" => {
                    if let Some(Value::Object(msg)) = obj.get("message") {
                        if let Some(Value::Array(blocks)) = msg.get("content") {
                            let mut text_parts: Vec<String> = Vec::new();
                            for b in blocks {
                                if let Value::Object(bm) = b {
                                    match bm.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                                        "text" => {
                                            if let Some(t) = bm.get("text").and_then(|v| v.as_str()) {
                                                if !t.trim().is_empty() {
                                                    text_parts.push(t.to_string());
                                                }
                                            }
                                        }
                                        "tool_use" => {
                                            let fallback_id = self.next_synthetic_id("tool");
                                            if let Some(step) = decode_anthropic_tool_use(
                                                bm,
                                                StepStatus::Running,
                                                &fallback_id,
                                            ) {
                                                self.record_step(step, &mut step_updates);
                                            }
                                        }
                                        "thinking" => {
                                            if let Some(th) = bm
                                                .get("thinking")
                                                .or_else(|| bm.get("text"))
                                                .and_then(|v| v.as_str())
                                            {
                                                let clean_th = th.trim();
                                                if !clean_th.is_empty()
                                                    && self.thinking_text != clean_th
                                                {
                                                    if !self.thinking_text.is_empty()
                                                        && !clean_th
                                                            .starts_with(&self.thinking_text)
                                                    {
                                                        self.thinking_text.push_str("\n\n");
                                                        self.thinking_text.push_str(clean_th);
                                                    } else {
                                                        self.thinking_text = clean_th.to_string();
                                                    }
                                                    thinking_replaced = true;
                                                }
                                            }
                                            if self.current_text.is_empty() {
                                                self.activity = "thinking".to_string();
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if !text_parts.is_empty() {
                                let merged = text_parts.join("\n");
                                if self.current_text != merged {
                                    self.current_text = merged;
                                    text_replaced = true;
                                }
                                self.activity.clear();
                            }
                        }
                    }
                }
                "user" => {
                    // Match `tool_result` blocks back to their `tool_use` step by `tool_use_id`.
                    if let Some(Value::Object(msg)) = obj.get("message") {
                        if let Some(Value::Array(blocks)) = msg.get("content") {
                            for b in blocks {
                                if let Value::Object(bm) = b {
                                    if bm.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                                    {
                                        if let Some(updated) =
                                            decode_anthropic_tool_result(bm, &mut self.steps)
                                        {
                                            if self.activity.is_empty()
                                                || self.activity != "thinking"
                                            {
                                                self.activity.clear();
                                            }
                                            step_updates.push(updated);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                "result" | "final" => {
                    let found = pick_text(&obj);
                    if !found.is_empty() {
                        self.final_text = found.clone();
                        if self.current_text != found {
                            self.current_text = found;
                            text_replaced = true;
                        }
                    }
                    self.activity.clear();
                }
                // ---- 3. Codex CLI (`codex exec --json`) ----
                "turn.started" => {
                    if self.current_text.is_empty() && self.activity.is_empty() {
                        self.activity = "thinking".to_string();
                    }
                }
                "item.started" | "item.updated" | "item.completed" => {
                    if let Some(Value::Object(item)) = obj.get("item") {
                        let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        match itype {
                            "agent_message" | "message" => {
                                let candidate = item.get("text").or_else(|| item.get("content"));
                                if let Some(v) = candidate {
                                    let t = extract_content_text(v);
                                    if !t.is_empty() {
                                        if self.current_text != t {
                                            self.current_text = t.clone();
                                            text_replaced = true;
                                        }
                                        if etype == "item.completed" {
                                            self.final_text = t;
                                        }
                                        self.activity.clear();
                                    }
                                }
                            }
                            "reasoning" => {
                                let candidate = item
                                    .get("text")
                                    .or_else(|| item.get("summary"))
                                    .or_else(|| item.get("content"));
                                if let Some(v) = candidate {
                                    let th = extract_content_text(v);
                                    if !th.is_empty() && self.thinking_text != th {
                                        if !self.thinking_text.is_empty()
                                            && !th.starts_with(&self.thinking_text)
                                            && etype == "item.completed"
                                        {
                                            self.thinking_text.push_str("\n\n");
                                            self.thinking_text.push_str(&th);
                                        } else {
                                            self.thinking_text = th;
                                        }
                                        thinking_replaced = true;
                                    }
                                }
                                if etype != "item.completed" && self.current_text.is_empty() {
                                    self.activity = "thinking".to_string();
                                }
                            }
                            "command_execution"
                            | "mcp_tool_call"
                            | "custom_tool_call"
                            | "function_call"
                            | "tool_call"
                            | "file_change"
                            | "web_search" => {
                                let fallback_id = self.next_synthetic_id("codex");
                                let decoded =
                                    decode_codex_item(etype, itype, item, &fallback_id);
                                for step in decoded {
                                    self.record_step(step, &mut step_updates);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "agent_message_delta" | "item.delta" => {
                    if let Some(delta) = obj
                        .get("delta")
                        .or_else(|| obj.get("text"))
                        .and_then(|v| v.as_str())
                    {
                        if !delta.is_empty() {
                            self.current_text.push_str(delta);
                            self.activity.clear();
                        }
                    }
                }
                "reasoning_delta" | "item.reasoning_delta" => {
                    if let Some(delta) = obj
                        .get("delta")
                        .or_else(|| obj.get("text"))
                        .and_then(|v| v.as_str())
                    {
                        if !delta.is_empty() {
                            self.thinking_text.push_str(delta);
                            if self.current_text.is_empty() {
                                self.activity = "thinking".to_string();
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let changed = text_replaced
            || thinking_replaced
            || !step_updates.is_empty()
            || self.current_text.len() != prev_text_len
            || self.thinking_text.len() != prev_thinking_len
            || self.activity != prev_activity;
        StreamDecodeDelta {
            changed,
            step_updates,
        }
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn best_text(&self) -> String {
        if !self.final_text.trim().is_empty() {
            self.final_text.trim().to_string()
        } else {
            self.current_text.trim().to_string()
        }
    }

    fn current_text(&self) -> &str {
        &self.current_text
    }

    fn thinking_text(&self) -> &str {
        &self.thinking_text
    }

    fn activity(&self) -> &str {
        &self.activity
    }

    fn steps(&self) -> &[ExecutionStep] {
        &self.steps
    }
}

fn classify_tool_name(name: &str) -> StepKind {
    let lower = name.trim().to_ascii_lowercase();
    if lower.starts_with("mcp__") || lower.contains("::") {
        return StepKind::Mcp;
    }
    match lower.as_str() {
        "read" | "read_file" | "view_file" | "view" => StepKind::Read,
        "glob" | "grep" | "grep_search" | "find_by_name" | "list_dir" | "search" => {
            StepKind::Search
        }
        "edit" | "edit_file" | "multiedit" | "multi_edit" | "write" | "write_file"
        | "notebookedit" | "apply_patch" => StepKind::Edit,
        "bash" | "run_command" | "exec_command" | "shell" | "terminal" => StepKind::Command,
        "websearch" | "web_search" | "webfetch" | "web_fetch" | "search_web" => StepKind::Web,
        _ => StepKind::Tool,
    }
}

pub(crate) fn format_clean_tool_title(name: &str) -> String {
    let trimmed = name.trim();
    if let Some(rest) = trimmed.strip_prefix("mcp__") {
        let parts: Vec<&str> = rest.splitn(2, "__").collect();
        if parts.len() == 2 {
            if parts[0].eq_ignore_ascii_case("one") {
                return parts[1].to_string();
            }
            return format!("{}.{}", parts[0], parts[1]);
        }
    }
    trimmed.to_string()
}
