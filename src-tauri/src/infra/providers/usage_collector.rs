//! Provider-specific usage extractors (wire streams + local CLI transcripts).
//!
//! Normalizes token, cache, reasoning, context-window, cost, and credits telemetry from:
//! - Antigravity CLI (`agy`): `~/.gemini/antigravity-cli/brain/<sid>/.system_generated/logs/transcript_full.jsonl`
//! - Claude Code (`claude`): stream-json `assistant` + `result` events (`usage`, `modelUsage`, `total_cost_usd`)
//! - Codex (`codex`): `codex app-server` `thread/tokenUsage/updated` + rollout JSONL fallback
//! - Qoder (`qodercli`): `~/.qoder/projects/*/<sid>.jsonl` (`credits`, `context_usage_ratio`, tokens)
//! - Generic ACP (`session/prompt` `usage` + `session/update` `usage_update`)

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::domain::usage::{SessionUsage, TurnUsage};
use crate::infra::providers::claude_home::list_claude_project_roots;
use crate::infra::providers::codex_home::list_codex_session_roots;
use crate::infra::providers::session_cleanup::is_safe_session_id;
use crate::shared::paths::home_dir;

/// Parse a `u64` from JSON integer/float fields defensively.
fn json_u64(obj: &Value, keys: &[&str]) -> u64 {
    for k in keys {
        if let Some(v) = obj.get(*k) {
            if let Some(n) = v.as_u64() {
                return n;
            }
            if let Some(n) = v.as_i64().filter(|&n| n >= 0) {
                return n as u64;
            }
            if let Some(n) = v.as_f64().filter(|&n| n >= 0.0 && n.is_finite()) {
                return n as u64;
            }
        }
    }
    0
}

fn json_f64(obj: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(v) = obj.get(*k).and_then(|v| v.as_f64()) {
            if v.is_finite() && v >= 0.0 {
                return Some(v);
            }
        }
    }
    None
}

/// Extract Claude Code stream-json usage from the complete `raw_stdout` of a single turn.
/// Deduplicates `assistant` messages by `message.id` so streaming partials are never double-counted,
/// and pulls authoritative `usage`, `modelUsage[*].contextWindow`, `num_turns`, and `total_cost_usd`
/// from the final `"type": "result"` event.
pub fn parse_claude_stream_usage(raw_stdout: &str) -> Option<TurnUsage> {
    let mut step_order: Vec<String> = Vec::new();
    let mut step_by_id: HashMap<String, (String, u64, u64, u64, u64)> = HashMap::new();
    let mut synthetic_idx: usize = 0;

    let mut result_model = String::new();
    let mut result_in: u64 = 0;
    let mut result_cr: u64 = 0;
    let mut result_cw: u64 = 0;
    let mut result_out: u64 = 0;
    let mut result_turns: u32 = 0;
    let mut result_cost: Option<f64> = None;
    let mut context_window: Option<u64> = None;
    let mut saw_result_usage = false;

    for line in raw_stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ev_type {
            "assistant" => {
                let Some(msg) = val.get("message") else {
                    continue;
                };
                let Some(usage) = msg.get("usage") else {
                    continue;
                };
                let inp = json_u64(usage, &["input_tokens"]);
                let cr = json_u64(usage, &["cache_read_input_tokens"]);
                let cw = json_u64(usage, &["cache_creation_input_tokens"]);
                let out = json_u64(usage, &["output_tokens"]);
                if inp == 0 && cr == 0 && cw == 0 && out == 0 {
                    continue;
                }
                let model = msg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let id = msg
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| {
                        synthetic_idx += 1;
                        format!("__step_{synthetic_idx}")
                    });
                if !step_by_id.contains_key(&id) {
                    step_order.push(id.clone());
                }
                step_by_id.insert(id, (model, inp, cr, cw, out));
            }
            "result" => {
                if let Some(usage) = val.get("usage") {
                    let inp = json_u64(usage, &["input_tokens"]);
                    let cr = json_u64(usage, &["cache_read_input_tokens"]);
                    let cw = json_u64(usage, &["cache_creation_input_tokens"]);
                    let out = json_u64(usage, &["output_tokens"]);
                    if inp > 0 || cr > 0 || cw > 0 || out > 0 {
                        saw_result_usage = true;
                        result_in = inp;
                        result_cr = cr;
                        result_cw = cw;
                        result_out = out;
                    }
                }
                if let Some(nt) = val.get("num_turns").and_then(|v| v.as_u64()) {
                    result_turns = nt as u32;
                }
                if let Some(cost) = json_f64(&val, &["total_cost_usd", "cost_usd"]) {
                    if cost > 0.0 {
                        result_cost = Some(cost);
                    }
                }
                if let Some(mu_map) = val.get("modelUsage").and_then(|v| v.as_object()) {
                    // Pick the primary model with largest usage (or first entry with contextWindow).
                    let mut best_tokens = 0u64;
                    for (m_name, m_val) in mu_map {
                        let cw_win = json_u64(m_val, &["contextWindow", "context_window"]);
                        let score = json_u64(m_val, &["inputTokens", "input_tokens"])
                            + json_u64(m_val, &["cacheReadInputTokens", "cache_read_input_tokens"])
                            + json_u64(m_val, &["outputTokens", "output_tokens"]);
                        if result_model.is_empty() || score >= best_tokens {
                            best_tokens = score;
                            result_model = m_name.clone();
                            if cw_win > 0 {
                                context_window = Some(cw_win);
                            }
                        } else if context_window.is_none() && cw_win > 0 {
                            context_window = Some(cw_win);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if !saw_result_usage && step_order.is_empty() && result_cost.is_none() {
        return None;
    }

    let mut sum_in = 0u64;
    let mut sum_cr = 0u64;
    let mut sum_cw = 0u64;
    let mut sum_out = 0u64;
    let mut latest = (String::new(), 0u64, 0u64, 0u64, 0u64);
    for id in &step_order {
        if let Some(entry) = step_by_id.get(id) {
            sum_in = sum_in.saturating_add(entry.1);
            sum_cr = sum_cr.saturating_add(entry.2);
            sum_cw = sum_cw.saturating_add(entry.3);
            sum_out = sum_out.saturating_add(entry.4);
            latest = entry.clone();
        }
    }

    let mut out = TurnUsage {
        provider: "claude".to_string(),
        model: if !latest.0.is_empty() {
            latest.0
        } else {
            result_model
        },
        calls: if !step_order.is_empty() {
            step_order.len() as u32
        } else {
            result_turns.max(1)
        },
        latest_input_tokens: latest.1,
        latest_cache_read_tokens: latest.2,
        latest_cache_write_tokens: latest.3,
        latest_output_tokens: latest.4,
        latest_reasoning_tokens: 0,
        input_tokens: if saw_result_usage { result_in } else { sum_in },
        cache_read_tokens: if saw_result_usage { result_cr } else { sum_cr },
        cache_write_tokens: if saw_result_usage { result_cw } else { sum_cw },
        output_tokens: if saw_result_usage { result_out } else { sum_out },
        reasoning_tokens: 0,
        context_window,
        context_usage_ratio: None,
        duration_ms: 0,
        ttft_ms: None,
        cost_usd: result_cost,
        credits: None,
        session: None,
    };
    out.normalize();
    (!out.is_empty()).then_some(out)
}

/// Extract generic ACP `usage` from `session/prompt` result and/or `usage_update` notifications.
pub fn parse_acp_wire_usage(
    provider_id: &str,
    prompt_res: &Value,
    context_used: Option<u64>,
    context_size: Option<u64>,
    cost_usd: Option<f64>,
) -> Option<TurnUsage> {
    let usage = prompt_res
        .get("usage")
        .or_else(|| prompt_res.get("_meta").and_then(|m| m.get("usage")));
    let mut out = TurnUsage {
        provider: provider_id.to_string(),
        context_window: context_size.filter(|&s| s > 0),
        cost_usd: cost_usd.filter(|&c| c > 0.0),
        ..Default::default()
    };

    if let Some(u) = usage {
        let cr = json_u64(
            u,
            &[
                "cachedReadTokens",
                "cacheReadTokens",
                "cache_read_tokens",
                "cache_read_input_tokens",
            ],
        );
        let cw = json_u64(
            u,
            &[
                "cachedWriteTokens",
                "cacheWriteTokens",
                "cache_write_tokens",
                "cache_creation_input_tokens",
            ],
        );
        let raw_in = json_u64(u, &["inputTokens", "input_tokens", "promptTokens"]);
        // ACP spec `Usage.inputTokens` may include cached tokens when `inputTokens >= cr + cw`
        // depending on agent; however standard ACP separates or matches Anthropic/Gemini. If
        // `totalTokens` equals `raw_in + out + thought` and `raw_in >= cr + cw`, subtract `cr + cw`.
        let out_t = json_u64(u, &["outputTokens", "output_tokens", "completionTokens"]);
        let thought_t = json_u64(u, &["thoughtTokens", "thought_tokens", "reasoningTokens"]);
        let total_t = json_u64(u, &["totalTokens", "total_tokens"]);
        let uncached_in = if total_t > 0
            && raw_in >= cr.saturating_add(cw)
            && total_t <= raw_in.saturating_add(out_t).saturating_add(thought_t)
        {
            raw_in.saturating_sub(cr).saturating_sub(cw)
        } else {
            raw_in
        };
        let total_out = if thought_t > 0 && out_t < thought_t {
            out_t.saturating_add(thought_t)
        } else {
            out_t
        };
        out.input_tokens = uncached_in;
        out.cache_read_tokens = cr;
        out.cache_write_tokens = cw;
        out.output_tokens = total_out;
        out.reasoning_tokens = thought_t;
    }

    if let Some(used) = context_used.filter(|&u| u > 0) {
        if out.latest_context_tokens() == 0 {
            out.latest_input_tokens = used;
        }
        if let Some(sz) = out.context_window.filter(|&s| s > 0) {
            out.context_usage_ratio = Some((used as f64 / sz as f64).clamp(0.0, 1.0));
        }
    }

    out.normalize();
    (!out.is_empty()).then_some(out)
}

/// Parse Antigravity CLI (`agy`) local transcript JSONL (`transcript_full.jsonl` / `transcript.jsonl`)
/// to extract exact latest-turn per-step breakdown AND full-session cumulative totals.
pub fn parse_agy_transcript_file(path: &Path) -> Option<TurnUsage> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    let mut sess_turns: u32 = 0;
    let mut sess_calls: u32 = 0;
    let mut sess_in: u64 = 0;
    let mut sess_cr: u64 = 0;
    let mut sess_out: u64 = 0;

    let mut turn_calls: u32 = 0;
    let mut turn_in: u64 = 0;
    let mut turn_cr: u64 = 0;
    let mut turn_out: u64 = 0;

    let mut latest_model = String::new();
    let mut latest_in: u64 = 0;
    let mut latest_cr: u64 = 0;
    let mut latest_out: u64 = 0;

    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let rtype = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if rtype == "USER_INPUT" {
            sess_turns = sess_turns.saturating_add(1);
            turn_calls = 0;
            turn_in = 0;
            turn_cr = 0;
            turn_out = 0;
        } else if rtype == "PLANNER_RESPONSE" {
            let inp = json_u64(&val, &["input_tokens", "inputTokens"]);
            let cr = json_u64(&val, &["cache_read_tokens", "cacheReadTokens"]);
            let out = json_u64(&val, &["output_tokens", "outputTokens"]);
            if inp == 0 && cr == 0 && out == 0 {
                continue;
            }
            if let Some(m) = val.get("model").and_then(|v| v.as_str()).map(str::trim) {
                if !m.is_empty() {
                    latest_model = m.to_string();
                }
            }
            sess_calls = sess_calls.saturating_add(1);
            sess_in = sess_in.saturating_add(inp);
            sess_cr = sess_cr.saturating_add(cr);
            sess_out = sess_out.saturating_add(out);

            turn_calls = turn_calls.saturating_add(1);
            turn_in = turn_in.saturating_add(inp);
            turn_cr = turn_cr.saturating_add(cr);
            turn_out = turn_out.saturating_add(out);

            latest_in = inp;
            latest_cr = cr;
            latest_out = out;
        }
    }

    if sess_calls == 0 {
        return None;
    }

    let mut usage = TurnUsage {
        provider: "agy".to_string(),
        model: latest_model.clone(),
        calls: turn_calls.max(1),
        latest_input_tokens: latest_in,
        latest_cache_read_tokens: latest_cr,
        latest_cache_write_tokens: 0,
        latest_output_tokens: latest_out,
        latest_reasoning_tokens: 0,
        input_tokens: turn_in,
        cache_read_tokens: turn_cr,
        cache_write_tokens: 0,
        output_tokens: turn_out,
        reasoning_tokens: 0,
        context_window: None,
        context_usage_ratio: None,
        duration_ms: 0,
        ttft_ms: None,
        cost_usd: None,
        credits: None,
        session: Some(SessionUsage {
            model: latest_model,
            turns: sess_turns.max(1),
            calls: sess_calls,
            input_tokens: sess_in,
            cache_read_tokens: sess_cr,
            cache_write_tokens: 0,
            output_tokens: sess_out,
            reasoning_tokens: 0,
            latest_input_tokens: latest_in,
            latest_cache_read_tokens: latest_cr,
            latest_cache_write_tokens: 0,
            latest_output_tokens: latest_out,
            latest_reasoning_tokens: 0,
            context_window: None,
            context_usage_ratio: None,
            cost_usd: 0.0,
            credits: 0.0,
            updated_at: 0.0,
        }),
    };
    usage.normalize();
    if let Some(ref mut s) = usage.session {
        s.context_window = usage.context_window;
        s.context_usage_ratio = usage.context_usage_ratio;
    }
    Some(usage)
}

/// Parse Codex rollout JSONL (`token_usage_record` / `event_msg.token_count`) for exact turn &
/// thread cumulative token usage (converting OpenAI `input_tokens` that includes `cached_input_tokens`
/// into our normalized uncached `input_tokens` + `cache_read_tokens` convention).
pub fn parse_codex_rollout_file(path: &Path) -> Option<TurnUsage> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    let mut latest_model = String::new();
    let mut context_window: Option<u64> = None;

    let mut seen_turns: HashSet<String> = HashSet::new();
    let mut last_turn_id = String::new();
    let mut turn_calls: u32 = 0;
    let mut total_calls: u32 = 0;

    // Last single LLM call (latest step)
    let mut last_in: u64 = 0;
    let mut last_cr: u64 = 0;
    let mut last_cw: u64 = 0;
    let mut last_out: u64 = 0;
    let mut last_reason: u64 = 0;

    // Latest turn sum
    let mut turn_in: u64 = 0;
    let mut turn_cr: u64 = 0;
    let mut turn_cw: u64 = 0;
    let mut turn_out: u64 = 0;
    let mut turn_reason: u64 = 0;

    // Session/thread cumulative
    let mut sess_in: u64 = 0;
    let mut sess_cr: u64 = 0;
    let mut sess_cw: u64 = 0;
    let mut sess_out: u64 = 0;
    let mut sess_reason: u64 = 0;

    fn unpack_openai_usage(u: &Value) -> (u64, u64, u64, u64, u64) {
        let raw_in = json_u64(u, &["input_tokens", "inputTokens"]);
        let cr = json_u64(u, &["cached_input_tokens", "cachedInputTokens"]);
        let cw = json_u64(u, &["cache_write_input_tokens", "cacheWriteInputTokens"]);
        let uncached = raw_in.saturating_sub(cr).saturating_sub(cw);
        let out = json_u64(u, &["output_tokens", "outputTokens"]);
        let reason = json_u64(u, &["reasoning_output_tokens", "reasoningOutputTokens"]);
        let total_out = out.max(reason);
        (uncached, cr, cw, total_out, reason)
    }

    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let rtype = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if rtype == "token_usage_record" {
            let Some(p) = val.get("payload") else {
                continue;
            };
            if let Some(m) = p.get("model").and_then(|v| v.as_str()).map(str::trim) {
                if !m.is_empty() {
                    latest_model = m.to_string();
                }
            }
            let tid = p
                .get("turn_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !tid.is_empty() {
                seen_turns.insert(tid.clone());
                if tid != last_turn_id {
                    last_turn_id = tid;
                    turn_calls = 0;
                }
            }
            turn_calls = turn_calls.saturating_add(1);
            total_calls = total_calls.saturating_add(1);

            if let Some(u) = p.get("usage") {
                let (i, cr, cw, o, r) = unpack_openai_usage(u);
                last_in = i;
                last_cr = cr;
                last_cw = cw;
                last_out = o;
                last_reason = r;
            }
            if let Some(tu) = p.get("turn_token_usage") {
                let (i, cr, cw, o, r) = unpack_openai_usage(tu);
                turn_in = i;
                turn_cr = cr;
                turn_cw = cw;
                turn_out = o;
                turn_reason = r;
            }
            if let Some(thu) = p.get("thread_token_usage") {
                let (i, cr, cw, o, r) = unpack_openai_usage(thu);
                sess_in = i;
                sess_cr = cr;
                sess_cw = cw;
                sess_out = o;
                sess_reason = r;
            }
        } else if rtype == "event_msg" {
            let Some(p) = val.get("payload") else {
                continue;
            };
            if p.get("type").and_then(|v| v.as_str()) != Some("token_count") {
                continue;
            }
            let Some(info) = p.get("info") else {
                continue;
            };
            let cw_win = json_u64(info, &["model_context_window", "modelContextWindow"]);
            if cw_win > 0 {
                context_window = Some(cw_win);
            }
            if total_calls == 0 {
                if let Some(lu) = info.get("last_token_usage") {
                    let (i, cr, cw, o, r) = unpack_openai_usage(lu);
                    last_in = i;
                    last_cr = cr;
                    last_cw = cw;
                    last_out = o;
                    last_reason = r;
                }
                if let Some(tu) = info.get("total_token_usage") {
                    let (i, cr, cw, o, r) = unpack_openai_usage(tu);
                    sess_in = i;
                    sess_cr = cr;
                    sess_cw = cw;
                    sess_out = o;
                    sess_reason = r;
                }
            }
        }
    }

    if total_calls == 0 && sess_in == 0 && sess_cr == 0 && sess_out == 0 {
        return None;
    }

    if turn_in == 0 && turn_cr == 0 && turn_out == 0 {
        turn_in = last_in;
        turn_cr = last_cr;
        turn_cw = last_cw;
        turn_out = last_out;
        turn_reason = last_reason;
    }

    let mut usage = TurnUsage {
        provider: "codex".to_string(),
        model: latest_model.clone(),
        calls: turn_calls.max(1),
        latest_input_tokens: last_in,
        latest_cache_read_tokens: last_cr,
        latest_cache_write_tokens: last_cw,
        latest_output_tokens: last_out,
        latest_reasoning_tokens: last_reason,
        input_tokens: turn_in,
        cache_read_tokens: turn_cr,
        cache_write_tokens: turn_cw,
        output_tokens: turn_out,
        reasoning_tokens: turn_reason,
        context_window,
        context_usage_ratio: None,
        duration_ms: 0,
        ttft_ms: None,
        cost_usd: None,
        credits: None,
        session: Some(SessionUsage {
            model: latest_model,
            turns: (seen_turns.len() as u32).max(1),
            calls: total_calls.max(1),
            input_tokens: sess_in,
            cache_read_tokens: sess_cr,
            cache_write_tokens: sess_cw,
            output_tokens: sess_out,
            reasoning_tokens: sess_reason,
            latest_input_tokens: last_in,
            latest_cache_read_tokens: last_cr,
            latest_cache_write_tokens: last_cw,
            latest_output_tokens: last_out,
            latest_reasoning_tokens: last_reason,
            context_window,
            context_usage_ratio: None,
            cost_usd: 0.0,
            credits: 0.0,
            updated_at: 0.0,
        }),
    };
    usage.normalize();
    if let Some(ref mut s) = usage.session {
        s.context_window = usage.context_window;
        s.context_usage_ratio = usage.context_usage_ratio;
    }
    Some(usage)
}

/// Parse Qoder CLI local session JSONL (`~/.qoder/projects/*/<sid>.jsonl`) for exact per-turn
/// and cumulative `credits`, `context_usage_ratio`, step counts, and any non-zero token fields.
pub fn parse_qoder_session_file(path: &Path) -> Option<TurnUsage> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    struct StepRec {
        model: String,
        inp: u64,
        cr: u64,
        cw: u64,
        out: u64,
        credits: f64,
        ctx_ratio: Option<f64>,
    }

    let mut sess_turns: u32 = 0;
    let mut sess_steps: Vec<String> = Vec::new();
    let mut sess_map: HashMap<String, StepRec> = HashMap::new();
    let mut turn_steps: Vec<String> = Vec::new();
    let mut synthetic_id: usize = 0;

    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let rtype = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if rtype == "user" {
            // Only human prompt turns (not tool_result user records) start a new turn.
            let is_tool_res = val
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_array())
                .is_some_and(|arr| {
                    arr.iter()
                        .all(|it| it.get("type").and_then(|v| v.as_str()) == Some("tool_result"))
                });
            if !is_tool_res {
                sess_turns = sess_turns.saturating_add(1);
                turn_steps.clear();
            }
        } else if rtype == "assistant" {
            let Some(msg) = val.get("message") else {
                continue;
            };
            let Some(u) = msg.get("usage") else {
                continue;
            };
            let inp = json_u64(u, &["input_tokens"]);
            let cr = json_u64(u, &["cache_read_input_tokens"]);
            let cw = json_u64(u, &["cache_creation_input_tokens"]);
            let out = json_u64(u, &["output_tokens"]);
            let credits = json_f64(u, &["credits"]).unwrap_or(0.0);
            let ctx_ratio = json_f64(u, &["context_usage_ratio"]).filter(|&r| r > 0.0);
            if inp == 0 && cr == 0 && cw == 0 && out == 0 && credits <= 0.0 && ctx_ratio.is_none() {
                continue;
            }
            let key = u
                .get("request_id")
                .or_else(|| msg.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| {
                    synthetic_id += 1;
                    format!("__q_{synthetic_id}")
                });
            let model = msg
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !sess_map.contains_key(&key) {
                sess_steps.push(key.clone());
            }
            if !turn_steps.contains(&key) {
                turn_steps.push(key.clone());
            }
            sess_map.insert(
                key,
                StepRec {
                    model,
                    inp,
                    cr,
                    cw,
                    out,
                    credits,
                    ctx_ratio,
                },
            );
        }
    }

    if sess_steps.is_empty() {
        return None;
    }

    let mut sess_in = 0u64;
    let mut sess_cr = 0u64;
    let mut sess_cw = 0u64;
    let mut sess_out = 0u64;
    let mut sess_credits = 0.0f64;
    let mut latest_model = String::new();
    let mut latest_ctx_ratio: Option<f64> = None;
    let mut latest_in = 0u64;
    let mut latest_cr = 0u64;
    let mut latest_cw = 0u64;
    let mut latest_out = 0u64;

    for k in &sess_steps {
        if let Some(r) = sess_map.get(k) {
            sess_in = sess_in.saturating_add(r.inp);
            sess_cr = sess_cr.saturating_add(r.cr);
            sess_cw = sess_cw.saturating_add(r.cw);
            sess_out = sess_out.saturating_add(r.out);
            sess_credits += r.credits;
            if !r.model.is_empty() {
                latest_model = r.model.clone();
            }
            if r.ctx_ratio.is_some() {
                latest_ctx_ratio = r.ctx_ratio;
            }
            latest_in = r.inp;
            latest_cr = r.cr;
            latest_cw = r.cw;
            latest_out = r.out;
        }
    }

    let mut turn_in = 0u64;
    let mut turn_cr = 0u64;
    let mut turn_cw = 0u64;
    let mut turn_out = 0u64;
    let mut turn_credits = 0.0f64;
    for k in &turn_steps {
        if let Some(r) = sess_map.get(k) {
            turn_in = turn_in.saturating_add(r.inp);
            turn_cr = turn_cr.saturating_add(r.cr);
            turn_cw = turn_cw.saturating_add(r.cw);
            turn_out = turn_out.saturating_add(r.out);
            turn_credits += r.credits;
        }
    }

    let mut usage = TurnUsage {
        provider: "qodercli".to_string(),
        model: latest_model.clone(),
        calls: (turn_steps.len() as u32).max(1),
        latest_input_tokens: latest_in,
        latest_cache_read_tokens: latest_cr,
        latest_cache_write_tokens: latest_cw,
        latest_output_tokens: latest_out,
        latest_reasoning_tokens: 0,
        input_tokens: turn_in,
        cache_read_tokens: turn_cr,
        cache_write_tokens: turn_cw,
        output_tokens: turn_out,
        reasoning_tokens: 0,
        context_window: None,
        context_usage_ratio: latest_ctx_ratio,
        duration_ms: 0,
        ttft_ms: None,
        cost_usd: None,
        credits: (turn_credits > 0.0).then_some(turn_credits),
        session: Some(SessionUsage {
            model: latest_model,
            turns: sess_turns.max(1),
            calls: sess_steps.len() as u32,
            input_tokens: sess_in,
            cache_read_tokens: sess_cr,
            cache_write_tokens: sess_cw,
            output_tokens: sess_out,
            reasoning_tokens: 0,
            latest_input_tokens: latest_in,
            latest_cache_read_tokens: latest_cr,
            latest_cache_write_tokens: latest_cw,
            latest_output_tokens: latest_out,
            latest_reasoning_tokens: 0,
            context_window: None,
            context_usage_ratio: latest_ctx_ratio,
            cost_usd: 0.0,
            credits: sess_credits,
            updated_at: 0.0,
        }),
    };
    usage.normalize();
    (!usage.is_empty()).then_some(usage)
}

/// Locate a single matching file by filename predicate up to `max_depth` (skipping symlinks).
fn find_exact_session_file(
    root: &Path,
    max_depth: usize,
    matcher: &dyn Fn(&str) -> bool,
) -> Option<PathBuf> {
    fn walk(
        dir: &Path,
        depth: usize,
        max_depth: usize,
        matcher: &dyn Fn(&str) -> bool,
    ) -> Option<PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if matcher(&name) {
                    return Some(path);
                }
            } else if meta.is_dir() && depth < max_depth {
                if let Some(hit) = walk(&path, depth + 1, max_depth, matcher) {
                    return Some(hit);
                }
            }
        }
        None
    }
    if !root.is_dir() {
        return None;
    }
    walk(root, 0, max_depth, matcher)
}

/// Best-effort post-turn enrichment from local CLI transcript files when the wire protocol did not
/// supply full per-turn + session telemetry (notably `agy`, `qodercli`, `claude`, and `codex`).
pub fn collect_local_session_usage(
    provider: &str,
    session_id: &str,
    runtime_dir: Option<&Path>,
) -> Option<TurnUsage> {
    collect_local_session_usage_with_scope(provider, session_id, runtime_dir, None)
}

/// Space/session-aware transcript lookup honoring isolated `CODEX_HOME` and `CLAUDE_CONFIG_DIR`
/// directories through the shared single-source resolvers (N-P1-07 / T-P0-06).
pub fn collect_local_session_usage_with_scope(
    provider: &str,
    session_id: &str,
    runtime_dir: Option<&Path>,
    preferred_isolation_dir: Option<&Path>,
) -> Option<TurnUsage> {
    let sid = session_id.trim();
    if !is_safe_session_id(sid) {
        return None;
    }
    match provider.trim().to_ascii_lowercase().as_str() {
        "agy" => {
            let logs = home_dir()
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain")
                .join(sid)
                .join(".system_generated")
                .join("logs");
            let full = logs.join("transcript_full.jsonl");
            if full.is_file() {
                return parse_agy_transcript_file(&full);
            }
            let compact = logs.join("transcript.jsonl");
            if compact.is_file() {
                return parse_agy_transcript_file(&compact);
            }
            None
        }
        "claude" => {
            let exact = format!("{sid}.jsonl");
            for root in list_claude_project_roots(runtime_dir, &[], preferred_isolation_dir) {
                if let Some(path) = find_exact_session_file(&root, 3, &|name| name == exact) {
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        if let Some(u) = parse_claude_stream_usage(&content) {
                            return Some(u);
                        }
                    }
                }
            }
            None
        }
        "qodercli" => {
            let exact = format!("{sid}.jsonl");
            let root = home_dir().join(".qoder").join("projects");
            let path = find_exact_session_file(&root, 3, &|name| name == exact)?;
            parse_qoder_session_file(&path)
        }
        "codex" => {
            let exact = format!("{sid}.jsonl");
            let suffix = format!("-{sid}.jsonl");
            let matcher =
                |name: &str| name == exact || (name.starts_with("rollout-") && name.ends_with(&suffix));
            for root in list_codex_session_roots(runtime_dir, &[], preferred_isolation_dir) {
                if let Some(hit) = find_exact_session_file(&root, 5, &matcher) {
                    if let Some(u) = parse_codex_rollout_file(&hit) {
                        return Some(u);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "usage_collector_tests.rs"]
mod tests;
