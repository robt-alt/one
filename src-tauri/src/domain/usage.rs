//! Provider-agnostic token, cache, latency, and session-cumulative telemetry models.
//!
//! Zero IO / SQLite dependencies — 100% unit-testable in memory.
//!
//! Accounting convention (normalized across Anthropic/Agy/OpenAI/Codex/Qoder):
//! - `input_tokens`: **uncached new** input tokens (excluding `cache_read_tokens` and `cache_write_tokens`).
//! - `cache_read_tokens`: prompt-cache hit input tokens.
//! - `cache_write_tokens`: prompt-cache creation input tokens (e.g. Anthropic `cache_creation_input_tokens`).
//! - Total input / context = `input_tokens + cache_read_tokens + cache_write_tokens`.
//! - `output_tokens`: total generated output tokens (including `reasoning_tokens` when reported).
//! - `reasoning_tokens`: thinking/reasoning subset of `output_tokens` (`0` when provider does not split it).

use serde::{Deserialize, Serialize};

/// Cumulative usage statistics for a live CLI session (persisted on `room_sessions` and snapshotted
/// inside each message's `TurnUsage`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionUsage {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default)]
    pub turns: u32,
    #[serde(default)]
    pub calls: u32,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub latest_input_tokens: u64,
    #[serde(default)]
    pub latest_cache_read_tokens: u64,
    #[serde(default)]
    pub latest_cache_write_tokens: u64,
    #[serde(default)]
    pub latest_output_tokens: u64,
    #[serde(default)]
    pub latest_reasoning_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage_ratio: Option<f64>,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub credits: f64,
    #[serde(default)]
    pub updated_at: f64,
}

impl SessionUsage {
    pub fn is_empty(&self) -> bool {
        self.turns == 0
            && self.calls == 0
            && self.input_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
            && self.output_tokens == 0
            && self.cost_usd <= 0.0
            && self.credits <= 0.0
            && self.context_usage_ratio.is_none()
    }

    pub fn from_json_lossy(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "{}" {
            return None;
        }
        serde_json::from_str::<Self>(trimmed)
            .ok()
            .filter(|u| !u.is_empty())
    }

    pub fn to_json(&self) -> String {
        if self.is_empty() {
            "{}".to_string()
        } else {
            serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
        }
    }

    pub fn total_input_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    pub fn latest_context_tokens(&self) -> u64 {
        self.latest_input_tokens
            .saturating_add(self.latest_cache_read_tokens)
            .saturating_add(self.latest_cache_write_tokens)
    }

    /// Reconcile this persisted session accumulator with a freshly completed `turn`.
    ///
    /// When `turn.session` carries ground-truth cumulative totals parsed directly from the CLI's
    /// native session log (e.g. Agy transcript / Codex rollout / Qoder JSONL), prefer those exact
    /// totals so pre-existing turns are accurately reflected; otherwise accumulate incrementally.
    pub fn merge_turn(&mut self, turn: &TurnUsage, now_ts: f64) {
        if let Some(ref native) = turn.session {
            if !native.is_empty() {
                if !native.model.trim().is_empty() {
                    self.model = native.model.clone();
                } else if !turn.model.trim().is_empty() {
                    self.model = turn.model.clone();
                }
                self.turns = native.turns.max(self.turns.saturating_add(1));
                self.calls = native.calls.max(self.calls.saturating_add(turn.calls.max(1)));
                self.input_tokens = native.input_tokens;
                self.cache_read_tokens = native.cache_read_tokens;
                self.cache_write_tokens = native.cache_write_tokens;
                self.output_tokens = native.output_tokens;
                self.reasoning_tokens = native.reasoning_tokens;
                self.latest_input_tokens = if turn.latest_context_tokens() > 0 {
                    turn.latest_input_tokens
                } else {
                    native.latest_input_tokens
                };
                self.latest_cache_read_tokens = if turn.latest_context_tokens() > 0 {
                    turn.latest_cache_read_tokens
                } else {
                    native.latest_cache_read_tokens
                };
                self.latest_cache_write_tokens = if turn.latest_context_tokens() > 0 {
                    turn.latest_cache_write_tokens
                } else {
                    native.latest_cache_write_tokens
                };
                self.latest_output_tokens = if turn.latest_output_tokens > 0 {
                    turn.latest_output_tokens
                } else {
                    native.latest_output_tokens
                };
                self.latest_reasoning_tokens = if turn.latest_reasoning_tokens > 0 {
                    turn.latest_reasoning_tokens
                } else {
                    native.latest_reasoning_tokens
                };
                self.context_window = turn
                    .context_window
                    .or(native.context_window)
                    .or(self.context_window);
                self.context_usage_ratio = turn
                    .context_usage_ratio
                    .or(native.context_usage_ratio)
                    .or(self.context_usage_ratio);
                if native.cost_usd > 0.0 {
                    self.cost_usd = native.cost_usd;
                } else if let Some(c) = turn.cost_usd {
                    self.cost_usd += c.max(0.0);
                }
                if native.credits > 0.0 {
                    self.credits = native.credits;
                } else if let Some(c) = turn.credits {
                    self.credits += c.max(0.0);
                }
                self.updated_at = now_ts;
                return;
            }
        }

        if !turn.model.trim().is_empty() {
            self.model = turn.model.clone();
        }
        self.turns = self.turns.saturating_add(1);
        self.calls = self.calls.saturating_add(turn.calls.max(1));
        self.input_tokens = self.input_tokens.saturating_add(turn.input_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(turn.cache_read_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(turn.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(turn.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(turn.reasoning_tokens);

        let latest_ctx = turn.latest_context_tokens();
        if latest_ctx > 0 {
            self.latest_input_tokens = turn.latest_input_tokens;
            self.latest_cache_read_tokens = turn.latest_cache_read_tokens;
            self.latest_cache_write_tokens = turn.latest_cache_write_tokens;
            self.latest_output_tokens = turn.latest_output_tokens;
            self.latest_reasoning_tokens = turn.latest_reasoning_tokens;
        }
        if let Some(cw) = turn.context_window {
            self.context_window = Some(cw);
        }
        if let Some(ratio) = turn.context_usage_ratio {
            self.context_usage_ratio = Some(ratio);
        }
        if let Some(cost) = turn.cost_usd {
            self.cost_usd += cost.max(0.0);
        }
        if let Some(cred) = turn.credits {
            self.credits += cred.max(0.0);
        }
        self.updated_at = now_ts;
    }
}

/// Telemetry for a single provider turn (stored under `message.meta["usage"]`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TurnUsage {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Number of LLM API calls executed within this turn.
    #[serde(default)]
    pub calls: u32,
    /// Latest LLM call's uncached new input tokens.
    #[serde(default)]
    pub latest_input_tokens: u64,
    /// Latest LLM call's cache-read input tokens.
    #[serde(default)]
    pub latest_cache_read_tokens: u64,
    /// Latest LLM call's cache-write input tokens.
    #[serde(default)]
    pub latest_cache_write_tokens: u64,
    /// Latest LLM call's output tokens (including reasoning when present).
    #[serde(default)]
    pub latest_output_tokens: u64,
    /// Latest LLM call's reasoning/thinking output tokens (0 if unsplit).
    #[serde(default)]
    pub latest_reasoning_tokens: u64,
    /// Sum of uncached new input tokens across all calls in this turn.
    #[serde(default)]
    pub input_tokens: u64,
    /// Sum of cache-read input tokens across all calls in this turn.
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Sum of cache-write input tokens across all calls in this turn.
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// Sum of output tokens across all calls in this turn.
    #[serde(default)]
    pub output_tokens: u64,
    /// Sum of reasoning/thinking output tokens across all calls in this turn.
    #[serde(default)]
    pub reasoning_tokens: u64,
    /// Model context window size in tokens (provider-reported or inferred).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Direct context window ratio `[0.0, 1.0]` when reported (e.g. Qoder) or derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage_ratio: Option<f64>,
    /// Wall-clock duration of the turn in milliseconds.
    #[serde(default)]
    pub duration_ms: u64,
    /// Time to first streamed thinking/text chunk in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    /// Provider-reported USD cost for this turn (if available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// Provider-reported credit consumption for this turn (e.g. Qoder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<f64>,
    /// Cumulative session usage snapshot right after this turn finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionUsage>,
}

impl TurnUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
            && self.output_tokens == 0
            && self.latest_input_tokens == 0
            && self.latest_cache_read_tokens == 0
            && self.latest_cache_write_tokens == 0
            && self.latest_output_tokens == 0
            && self.cost_usd.unwrap_or(0.0) <= 0.0
            && self.credits.unwrap_or(0.0) <= 0.0
            && self.context_usage_ratio.is_none()
    }

    pub fn latest_context_tokens(&self) -> u64 {
        let direct = self
            .latest_input_tokens
            .saturating_add(self.latest_cache_read_tokens)
            .saturating_add(self.latest_cache_write_tokens);
        if direct > 0 {
            direct
        } else {
            self.input_tokens
                .saturating_add(self.cache_read_tokens)
                .saturating_add(self.cache_write_tokens)
        }
    }

    pub fn total_input_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    /// Populate missing `latest_*` fields from turn totals (for single-step/result-only payloads),
    /// fill inferred `context_window` when provider did not supply one, and clamp ratio safely.
    pub fn normalize(&mut self) {
        if self.latest_input_tokens == 0
            && self.latest_cache_read_tokens == 0
            && self.latest_cache_write_tokens == 0
            && (self.input_tokens > 0 || self.cache_read_tokens > 0 || self.cache_write_tokens > 0)
        {
            self.latest_input_tokens = self.input_tokens;
            self.latest_cache_read_tokens = self.cache_read_tokens;
            self.latest_cache_write_tokens = self.cache_write_tokens;
        }
        if self.latest_output_tokens == 0 && self.output_tokens > 0 {
            self.latest_output_tokens = self.output_tokens;
            self.latest_reasoning_tokens = self.reasoning_tokens;
        }
        if self.calls == 0 && !self.is_empty() {
            self.calls = 1;
        }
        if self.context_window.is_none() {
            let inferred = infer_context_window(&self.provider, &self.model);
            let ctx = self.latest_context_tokens();
            self.context_window = match inferred {
                Some(w) if ctx > w => None,
                other => other,
            };
        }
        if self.context_usage_ratio.is_none() {
            if let Some(cw) = self.context_window.filter(|&w| w > 0) {
                let ctx = self.latest_context_tokens();
                if ctx > 0 {
                    self.context_usage_ratio = Some((ctx as f64 / cw as f64).clamp(0.0, 1.0));
                }
            }
        }
    }
}

/// Best-effort fallback context window lookup when a CLI does not report `contextWindow` explicitly.
pub fn infer_context_window(provider: &str, model: &str) -> Option<u64> {
    let m = model.trim().to_ascii_lowercase();
    let p = provider.trim().to_ascii_lowercase();
    if m.contains("[1m]") || m.contains("1m") {
        return Some(1_000_000);
    }
    if m.starts_with("gemini") || m.contains("gemini-") {
        return Some(1_000_000);
    }
    if m.contains("claude") {
        // Opus 4.6+ / Opus 5.x / Sonnet 4.6+ support 1M context in modern harnesses;
        // default earlier Claude 3.x / 4.0-4.5 models to 200k.
        if m.contains("opus-5")
            || m.contains("opus-4-6")
            || m.contains("opus-4.6")
            || m.contains("sonnet-5")
        {
            return Some(1_000_000);
        }
        return Some(200_000);
    }
    if m.starts_with("gpt-5") || m.starts_with("gpt-6") || m.contains("codex") {
        return Some(400_000);
    }
    if m.starts_with("gpt-4") || m.starts_with("o3") || m.starts_with("o4") {
        return Some(200_000);
    }
    if m.contains("deepseek") {
        return Some(128_000);
    }
    if p == "agy" && m.is_empty() {
        return Some(1_000_000);
    }
    None
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
