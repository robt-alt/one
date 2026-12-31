use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

use crate::domain::activity::{
    now_epoch_ms, path_basename, strip_shell_wrapper, summarize_step_for_activity,
    upsert_execution_step, ExecutionStep, StepKind, StepStatus, MAX_LIVE_EXECUTION_STEPS,
};
use crate::domain::usage::{SessionUsage, TurnUsage};
use crate::infra::providers::output_parser::extract_content_text;
use crate::infra::providers::stream_decoder::format_clean_tool_title;
use crate::shared::text::take_chars;

/// Incremental decode result for a single `codex app-server` JSON-RPC notification.
#[derive(Debug, Default)]
pub struct AppServerDelta {
    pub changed: bool,
    pub step_updates: Vec<ExecutionStep>,
}

/// Pure, stateful event buffer for one `codex app-server` turn.
/// Decodes v2 notifications (`item/agentMessage/delta`, `item/reasoning/*Delta`, `item/started`,
/// `item/completed`, `turn/completed`, `error`) into One's provider-agnostic `StreamProgress`
/// and `ExecutionStep` timeline.
#[derive(Debug, Default)]
pub struct CodexAppServerBuffer {
    pub thread_id: String,
    pub native_turn_id: String,
    pub current_agent_item_id: Option<String>,
    pub current_text: String,
    pub last_completed_text: String,
    pub final_answer_text: String,
    pub thinking_text: String,
    pub activity: String,
    pub steps: Vec<ExecutionStep>,
    pub denied_actions: Vec<String>,
    pub turn_completed: bool,
    pub turn_status: String,
    pub turn_error: String,
    /// Normalized usage captured from `thread/tokenUsage/updated` notifications during this turn.
    pub usage: Option<TurnUsage>,
    token_usage_calls: u32,
    turn_uncached_in: u64,
    turn_cache_read: u64,
    turn_cache_write: u64,
    turn_out: u64,
    turn_reasoning: u64,
    reasoning_items_with_summary: HashSet<String>,
    /// Cached `(file_paths, diff_preview)` indexed by `fileChange` item ID so subsequent
    /// `item/fileChange/requestApproval` server requests (which carry only `itemId`) can
    /// render exact target file paths and diffs in the approval card.
    pub(super) file_changes_by_item: HashMap<String, (Vec<String>, String)>,
    synthetic_step_seq: u64,
}

impl CodexAppServerBuffer {
    pub fn new(initial_thread_id: &str) -> Self {
        Self {
            thread_id: initial_thread_id.to_string(),
            ..Default::default()
        }
    }

    fn next_synthetic_id(&mut self, prefix: &str) -> String {
        self.synthetic_step_seq += 1;
        format!("{prefix}_{}", self.synthetic_step_seq)
    }

    pub(super) fn push_denied(&mut self, summary: String) {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return;
        }
        let clipped = take_chars(trimmed, 240);
        if !self.denied_actions.contains(&clipped) {
            self.denied_actions.push(clipped);
        }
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

    fn has_running_step(&self) -> bool {
        self.steps.iter().any(|s| s.status == StepStatus::Running)
    }

    /// Best finalized assistant text for this turn (preferring explicit `final_answer`,
    /// then the latest completed `agentMessage`, then live streamed deltas).
    pub fn best_text(&self) -> String {
        if !self.final_answer_text.trim().is_empty() {
            self.final_answer_text.trim().to_string()
        } else if !self.last_completed_text.trim().is_empty() {
            self.last_completed_text.trim().to_string()
        } else {
            self.current_text.trim().to_string()
        }
    }

    /// Apply one `codex app-server` v2 JSON-RPC notification to the buffer.
    pub fn apply_notification(&mut self, method: &str, params: &Value) -> AppServerDelta {
        let prev_text_len = self.current_text.len();
        let prev_thinking_len = self.thinking_text.len();
        let prev_activity = self.activity.clone();
        let mut text_replaced = false;
        let mut thinking_replaced = false;
        let mut step_updates: Vec<ExecutionStep> = Vec::new();

        if self.thread_id.is_empty() {
            if let Some(tid) = params
                .get("threadId")
                .or_else(|| params.get("thread").and_then(|t| t.get("id")))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.thread_id = tid.to_string();
            }
        }

        match method {
            "turn/started" => {
                if let Some(tid) = params
                    .get("turn")
                    .and_then(|t| t.get("id"))
                    .or_else(|| params.get("turnId"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.native_turn_id = tid.to_string();
                }
                if self.current_text.is_empty() && self.activity.is_empty() {
                    self.activity = "thinking".to_string();
                }
            }
            "item/agentMessage/delta" => {
                let item_id = params
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(id) = item_id {
                    if self.current_agent_item_id.as_deref() != Some(id) {
                        self.current_agent_item_id = Some(id.to_string());
                        if !self.current_text.is_empty() {
                            self.current_text.clear();
                            text_replaced = true;
                        }
                    }
                }
                if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                    if !delta.is_empty() {
                        self.current_text.push_str(delta);
                        if !self.has_running_step() {
                            self.activity.clear();
                        }
                    }
                }
            }
            "item/reasoning/summaryPartAdded" => {
                if !self.thinking_text.is_empty() && !self.thinking_text.ends_with("\n\n") {
                    self.thinking_text.push_str("\n\n");
                    thinking_replaced = true;
                }
                if self.current_text.is_empty() && !self.has_running_step() {
                    self.activity = "thinking".to_string();
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let Some(id) = params
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.reasoning_items_with_summary.insert(id.to_string());
                }
                if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                    if !delta.is_empty() {
                        self.thinking_text.push_str(delta);
                        if self.current_text.is_empty() && !self.has_running_step() {
                            self.activity = "thinking".to_string();
                        }
                    }
                }
            }
            "item/reasoning/textDelta" => {
                let item_id = params
                    .get("itemId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let has_summary = !item_id.is_empty()
                    && self.reasoning_items_with_summary.contains(item_id);
                if !has_summary {
                    if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                        if !delta.is_empty() {
                            self.thinking_text.push_str(delta);
                            if self.current_text.is_empty() && !self.has_running_step() {
                                self.activity = "thinking".to_string();
                            }
                        }
                    }
                }
            }
            "item/started" | "item/completed" => {
                let is_completed = method == "item/completed";
                if let Some(Value::Object(item)) = params.get("item") {
                    self.apply_thread_item(
                        item,
                        is_completed,
                        &mut text_replaced,
                        &mut thinking_replaced,
                        &mut step_updates,
                    );
                }
            }
            "item/fileChange/patchUpdated" => {
                if let (Some(item_id), Some(changes)) = (
                    params
                        .get("itemId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    params.get("changes").and_then(|v| v.as_array()),
                ) {
                    self.record_file_changes(
                        item_id,
                        changes,
                        StepStatus::Running,
                        false,
                        &mut step_updates,
                    );
                }
            }
            "turn/completed" => {
                self.turn_completed = true;
                if let Some(Value::Object(turn)) = params.get("turn") {
                    if let Some(tid) = turn
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.native_turn_id = tid.to_string();
                    }
                    self.turn_status = turn
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("completed")
                        .to_string();
                    if let Some(err_msg) = turn
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.turn_error = err_msg.to_string();
                    }
                    // Fallback: if any finalized items appear only in `turn.items`, absorb them.
                    if let Some(Value::Array(items)) = turn.get("items") {
                        for it in items {
                            if let Value::Object(item) = it {
                                let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                if itype == "agentMessage" && self.best_text().is_empty() {
                                    self.apply_thread_item(
                                        item,
                                        true,
                                        &mut text_replaced,
                                        &mut thinking_replaced,
                                        &mut step_updates,
                                    );
                                }
                            }
                        }
                    }
                }
                self.activity.clear();
            }
            "thread/tokenUsage/updated" => {
                if let Some(tu) = params.get("tokenUsage") {
                    let unpack = |obj: &Value| -> (u64, u64, u64, u64, u64) {
                        let raw_in = obj
                            .get("inputTokens")
                            .or_else(|| obj.get("input_tokens"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let cr = obj
                            .get("cachedInputTokens")
                            .or_else(|| obj.get("cached_input_tokens"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let cw = obj
                            .get("cacheWriteInputTokens")
                            .or_else(|| obj.get("cache_write_input_tokens"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let out = obj
                            .get("outputTokens")
                            .or_else(|| obj.get("output_tokens"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let reason = obj
                            .get("reasoningOutputTokens")
                            .or_else(|| obj.get("reasoning_output_tokens"))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let uncached = raw_in.saturating_sub(cr).saturating_sub(cw);
                        (uncached, cr, cw, out.max(reason), reason)
                    };
                    let cw_win = tu
                        .get("modelContextWindow")
                        .or_else(|| tu.get("model_context_window"))
                        .and_then(|v| v.as_u64())
                        .filter(|&w| w > 0);
                    let last = tu.get("last").map(unpack).unwrap_or((0, 0, 0, 0, 0));
                    let total = tu.get("total").map(unpack).unwrap_or((0, 0, 0, 0, 0));
                    if last.0 > 0 || last.1 > 0 || last.3 > 0 {
                        self.token_usage_calls = self.token_usage_calls.saturating_add(1);
                        self.turn_uncached_in = self.turn_uncached_in.saturating_add(last.0);
                        self.turn_cache_read = self.turn_cache_read.saturating_add(last.1);
                        self.turn_cache_write = self.turn_cache_write.saturating_add(last.2);
                        self.turn_out = self.turn_out.saturating_add(last.3);
                        self.turn_reasoning = self.turn_reasoning.saturating_add(last.4);
                    }
                    let mut u = TurnUsage {
                        provider: "codex".to_string(),
                        model: String::new(),
                        calls: self.token_usage_calls.max(1),
                        latest_input_tokens: last.0,
                        latest_cache_read_tokens: last.1,
                        latest_cache_write_tokens: last.2,
                        latest_output_tokens: last.3,
                        latest_reasoning_tokens: last.4,
                        input_tokens: self.turn_uncached_in,
                        cache_read_tokens: self.turn_cache_read,
                        cache_write_tokens: self.turn_cache_write,
                        output_tokens: self.turn_out,
                        reasoning_tokens: self.turn_reasoning,
                        context_window: cw_win,
                        context_usage_ratio: None,
                        duration_ms: 0,
                        ttft_ms: None,
                        cost_usd: None,
                        credits: None,
                        session: if total.0 > 0 || total.1 > 0 || total.3 > 0 {
                            Some(SessionUsage {
                                model: String::new(),
                                turns: 0,
                                calls: 0,
                                input_tokens: total.0,
                                cache_read_tokens: total.1,
                                cache_write_tokens: total.2,
                                output_tokens: total.3,
                                reasoning_tokens: total.4,
                                latest_input_tokens: last.0,
                                latest_cache_read_tokens: last.1,
                                latest_cache_write_tokens: last.2,
                                latest_output_tokens: last.3,
                                latest_reasoning_tokens: last.4,
                                context_window: cw_win,
                                context_usage_ratio: None,
                                cost_usd: 0.0,
                                credits: 0.0,
                                updated_at: 0.0,
                            })
                        } else {
                            None
                        },
                    };
                    u.normalize();
                    if !u.is_empty() {
                        self.usage = Some(u);
                    }
                }
            }
            "error" => {
                let will_retry = params
                    .get("willRetry")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !will_retry {
                    if let Some(msg) = params
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .or_else(|| params.get("message"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.turn_error = msg.to_string();
                    }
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

        AppServerDelta {
            changed,
            step_updates,
        }
    }

    fn apply_thread_item(
        &mut self,
        item: &Map<String, Value>,
        is_completed: bool,
        text_replaced: &mut bool,
        thinking_replaced: &mut bool,
        step_updates: &mut Vec<ExecutionStep>,
    ) {
        let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let item_id = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| self.next_synthetic_id("codex_as"));

        match itype {
            "agentMessage" => {
                if !is_completed && self.current_agent_item_id.as_deref() != Some(item_id.as_str())
                {
                    self.current_agent_item_id = Some(item_id);
                    if !self.current_text.is_empty() {
                        self.current_text.clear();
                        *text_replaced = true;
                    }
                }
                let text = item
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| {
                        item.get("content")
                            .map(extract_content_text)
                            .unwrap_or_default()
                    });
                if !text.is_empty() {
                    if self.current_text != text {
                        self.current_text = text.clone();
                        *text_replaced = true;
                    }
                    if is_completed {
                        self.last_completed_text = text.clone();
                        let phase = item.get("phase").and_then(|v| v.as_str()).unwrap_or("");
                        if phase != "commentary" {
                            self.final_answer_text = text;
                        }
                    }
                    if !self.has_running_step() {
                        self.activity.clear();
                    }
                }
            }
            "reasoning" => {
                if !is_completed {
                    if self.current_text.is_empty() && !self.has_running_step() {
                        self.activity = "thinking".to_string();
                    }
                    return;
                }
                if self.thinking_text.trim().is_empty() {
                    let summary = item
                        .get("summary")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(str::trim))
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n\n")
                        })
                        .unwrap_or_default();
                    let raw = if summary.is_empty() {
                        item.get("content")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|x| x.as_str().map(str::trim))
                                    .filter(|s| !s.is_empty())
                                    .collect::<Vec<_>>()
                                    .join("\n\n")
                            })
                            .unwrap_or_default()
                    } else {
                        summary
                    };
                    if !raw.is_empty() {
                        self.thinking_text = raw;
                        *thinking_replaced = true;
                    }
                }
            }
            "commandExecution" => {
                let cmd = item
                    .get("command")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if cmd.is_empty() {
                    return;
                }
                let status_str = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let exit_code = item
                    .get("exitCode")
                    .and_then(|v| v.as_i64())
                    .map(|n| n as i32);
                let output = item
                    .get("aggregatedOutput")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let is_declined = status_str.eq_ignore_ascii_case("declined");
                let is_failed = is_declined
                    || status_str.eq_ignore_ascii_case("failed")
                    || exit_code.map(|c| c != 0).unwrap_or(false);
                if is_declined
                    || (is_failed && {
                        let lower = output.to_ascii_lowercase();
                        lower.contains("read-only")
                            || lower.contains("permission")
                            || lower.contains("denied")
                    })
                {
                    self.push_denied(format!("command: {}", strip_shell_wrapper(cmd)));
                }
                let step_status = if is_failed {
                    StepStatus::Error
                } else if is_completed || status_str.eq_ignore_ascii_case("completed") {
                    StepStatus::Done
                } else {
                    StepStatus::Running
                };
                let now = now_epoch_ms();
                self.record_step(
                    ExecutionStep {
                        id: item_id,
                        kind: StepKind::Command,
                        status: step_status,
                        title: strip_shell_wrapper(cmd),
                        file_path: String::new(),
                        line_range: String::new(),
                        added_lines: None,
                        removed_lines: None,
                        exit_code,
                        command: cmd.to_string(),
                        detail: take_chars(output, 1200),
                        started_at_ms: now,
                        finished_at_ms: if step_status == StepStatus::Running {
                            None
                        } else {
                            Some(now)
                        },
                    },
                    step_updates,
                );
            }
            "fileChange" => {
                let status_str = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let is_declined = status_str.eq_ignore_ascii_case("declined");
                let is_failed = is_declined || status_str.eq_ignore_ascii_case("failed");
                let step_status = if is_failed {
                    StepStatus::Error
                } else if is_completed || status_str.eq_ignore_ascii_case("completed") {
                    StepStatus::Done
                } else {
                    StepStatus::Running
                };
                if let Some(changes) = item.get("changes").and_then(|v| v.as_array()) {
                    self.record_file_changes(
                        &item_id,
                        changes,
                        step_status,
                        is_declined,
                        step_updates,
                    );
                }
            }
            "mcpToolCall" => {
                let server = item
                    .get("server")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let tool = item
                    .get("tool")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("mcp_tool");
                let title = if server.is_empty() || server.eq_ignore_ascii_case("one") {
                    format_clean_tool_title(tool)
                } else {
                    format!("{server}.{tool}")
                };
                let status_str = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let err_text = item
                    .get("error")
                    .filter(|v| !v.is_null())
                    .and_then(|v| {
                        v.as_str()
                            .or_else(|| v.get("message").and_then(|m| m.as_str()))
                            .map(String::from)
                    })
                    .unwrap_or_default();
                let res_text = item
                    .get("result")
                    .filter(|v| !v.is_null())
                    .map(extract_content_text)
                    .unwrap_or_default();
                let is_failed = status_str.eq_ignore_ascii_case("failed")
                    || !err_text.trim().is_empty();
                if is_failed {
                    let lower = err_text.to_ascii_lowercase();
                    if lower.contains("approval")
                        || lower.contains("denied")
                        || lower.contains("declined")
                        || lower.contains("permission")
                    {
                        self.push_denied(format!("mcp:{title}: {err_text}"));
                    }
                }
                let step_status = if is_failed {
                    StepStatus::Error
                } else if is_completed || status_str.eq_ignore_ascii_case("completed") {
                    StepStatus::Done
                } else {
                    StepStatus::Running
                };
                let now = now_epoch_ms();
                self.record_step(
                    ExecutionStep {
                        id: item_id,
                        kind: StepKind::Mcp,
                        status: step_status,
                        title,
                        file_path: String::new(),
                        line_range: String::new(),
                        added_lines: None,
                        removed_lines: None,
                        exit_code: None,
                        command: String::new(),
                        detail: if !err_text.trim().is_empty() {
                            take_chars(&err_text, 1200)
                        } else {
                            take_chars(&res_text, 1200)
                        },
                        started_at_ms: now,
                        finished_at_ms: if step_status == StepStatus::Running {
                            None
                        } else {
                            Some(now)
                        },
                    },
                    step_updates,
                );
            }
            "webSearch" => {
                let query = item
                    .get("query")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("web_search");
                let step_status = if is_completed {
                    StepStatus::Done
                } else {
                    StepStatus::Running
                };
                let now = now_epoch_ms();
                self.record_step(
                    ExecutionStep {
                        id: item_id,
                        kind: StepKind::Web,
                        status: step_status,
                        title: take_chars(query, 120),
                        file_path: String::new(),
                        line_range: String::new(),
                        added_lines: None,
                        removed_lines: None,
                        exit_code: None,
                        command: String::new(),
                        detail: String::new(),
                        started_at_ms: now,
                        finished_at_ms: if step_status == StepStatus::Running {
                            None
                        } else {
                            Some(now)
                        },
                    },
                    step_updates,
                );
            }
            "imageView" => {
                let fp = item
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !fp.is_empty() {
                    let step_status = if is_completed {
                        StepStatus::Done
                    } else {
                        StepStatus::Running
                    };
                    let now = now_epoch_ms();
                    self.record_step(
                        ExecutionStep {
                            id: item_id,
                            kind: StepKind::Read,
                            status: step_status,
                            title: path_basename(fp),
                            file_path: fp.to_string(),
                            line_range: String::new(),
                            added_lines: None,
                            removed_lines: None,
                            exit_code: None,
                            command: String::new(),
                            detail: String::new(),
                            started_at_ms: now,
                            finished_at_ms: if step_status == StepStatus::Running {
                                None
                            } else {
                                Some(now)
                            },
                        },
                        step_updates,
                    );
                }
            }
            "dynamicToolCall" | "collabAgentToolCall" => {
                let tool = item
                    .get("tool")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(itype);
                let status_str = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let step_status = if status_str.eq_ignore_ascii_case("failed") {
                    StepStatus::Error
                } else if is_completed || status_str.eq_ignore_ascii_case("completed") {
                    StepStatus::Done
                } else {
                    StepStatus::Running
                };
                let now = now_epoch_ms();
                self.record_step(
                    ExecutionStep {
                        id: item_id,
                        kind: StepKind::Tool,
                        status: step_status,
                        title: format_clean_tool_title(tool),
                        file_path: String::new(),
                        line_range: String::new(),
                        added_lines: None,
                        removed_lines: None,
                        exit_code: None,
                        command: String::new(),
                        detail: String::new(),
                        started_at_ms: now,
                        finished_at_ms: if step_status == StepStatus::Running {
                            None
                        } else {
                            Some(now)
                        },
                    },
                    step_updates,
                );
            }
            _ => {}
        }
    }

    fn record_file_changes(
        &mut self,
        item_id: &str,
        changes: &[Value],
        step_status: StepStatus,
        is_declined: bool,
        step_updates: &mut Vec<ExecutionStep>,
    ) {
        let now = now_epoch_ms();
        let mut cached_paths: Vec<String> = Vec::new();
        let mut cached_diffs: Vec<String> = Vec::new();
        for ch in changes {
            let Some(fp) = ch
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !cached_paths.iter().any(|p| p == fp) {
                cached_paths.push(fp.to_string());
            }
            if is_declined {
                self.push_denied(format!("file_change: {fp}"));
            }
            let kind_label = ch
                .get("kind")
                .and_then(|k| {
                    k.as_str()
                        .or_else(|| k.get("type").and_then(|t| t.as_str()))
                })
                .unwrap_or("");
            let diff_text = ch.get("diff").and_then(|v| v.as_str()).unwrap_or("");
            if !diff_text.trim().is_empty() && cached_diffs.len() < 4 {
                cached_diffs.push(format!(
                    "--- {fp}\n{}",
                    take_chars(diff_text.trim(), 600)
                ));
            }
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
            self.record_step(
                ExecutionStep {
                    id: format!("{item_id}:{fp}"),
                    kind: StepKind::Edit,
                    status: step_status,
                    title: path_basename(fp),
                    file_path: fp.to_string(),
                    line_range: String::new(),
                    added_lines: added,
                    removed_lines: removed,
                    exit_code: None,
                    command: String::new(),
                    detail: if !diff_text.is_empty() {
                        take_chars(diff_text, 1200)
                    } else {
                        kind_label.to_string()
                    },
                    started_at_ms: now,
                    finished_at_ms: if step_status == StepStatus::Running {
                        None
                    } else {
                        Some(now)
                    },
                },
                step_updates,
            );
        }
        if !cached_paths.is_empty() {
            let combined_diff = take_chars(&cached_diffs.join("\n\n"), 1800);
            self.file_changes_by_item
                .insert(item_id.to_string(), (cached_paths, combined_diff));
        }
    }
}
