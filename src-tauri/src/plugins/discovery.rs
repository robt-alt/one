//! `one-predict` Local Small-Model Candidate Pre-Screening & Deterministic Hybrid Retrieval
//! (`D08` / `A17` / `A18` / `A19` / `A55`).
//!
//! Architecture & Small-Model Engineering Principles:
//! - **Zero-LLM Fast Paths (`A19`)**: empty/chitchat utterances, tiny authorized catalogs, and
//!   unambiguous single-target explicit mentions skip local model inference completely (`0` calls).
//! - **Autoregressive Fact-First Schema**: when the local small model runs, it extracts concrete
//!   source-text `phrases` FIRST, then selects authorized `category_ids` from a dynamic strict
//!   JSON Schema `enum` containing ONLY categories currently authorized for `(space_id, agent_id)`.
//! - **Deterministic Rust Code Guardrails (`A17` / `A18`)**:
//!   - Scope & `blocked_ids` (strictly overriding `preferred_ids`) filter capabilities BEFORE
//!     building the category catalog AND BEFORE returning candidates.
//!   - Hallucinated or out-of-scope category IDs are deterministically stripped.
//!   - Hybrid BM25 (CJK bigram/unigram + ASCII) runs on BOTH original user text and extracted
//!     phrases so a missed category never hides a direct text match.
//!   - Strict timeout budget & error isolation guarantee instant fallback when the local model is
//!     offline, busy, timed out, or returns malformed output.
//! - **Lazy Loading (`A19` / `A55`)**: candidates carry lightweight summaries only; full Skill
//!   instructions and MCP tool schemas remain on disk until explicitly loaded.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::infra::local_runtime::model_catalog::DEFAULT_MANAGED_MODEL_ID;
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::builtin_local::run_builtin_chat;
use crate::plugins::manifest::{PluginCapabilityKind, PluginGrantPolicy};
use crate::plugins::store::{AgentDiscoveryMode, AgentDiscoveryScope};
use crate::shared::error::{AppError, AppResult};
use crate::shared::text::take_chars;

/// Authorized catalogs at or below this size are ranked directly via deterministic BM25
/// without incurring a local small-model round trip (`A19`).
pub const SMALL_CATALOG_THRESHOLD: usize = 4;

/// Default maximum time budget for interactive `one-predict` pre-screening before falling back
/// cleanly to deterministic BM25 retrieval (`A18`).
pub const DEFAULT_PREDICTOR_TIMEOUT_MS: u64 = 2_500;

/// Default candidate shortlist cap passed to the Harness (keeps prompt compact while signaling
/// `fallback_catalog_available` when additional authorized capabilities exist).
pub const DEFAULT_TOP_K_CANDIDATES: usize = 12;

/// Authorized capability entry ready for ranking (lightweight metadata; Skill bodies & heavy
/// MCP schemas are intentionally excluded from candidate pre-screening).
#[derive(Debug, Clone)]
pub struct AuthorizedCapabilityEntry {
    pub capability_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub name: String,
    pub kind: PluginCapabilityKind,
    pub categories: Vec<String>,
    pub description: String,
    pub risk_level: String,
    pub policy: PluginGrantPolicy,
    pub source: String,
}

/// One authorized category presented to `one-predict`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryCatalogItem {
    pub id: String,
    pub summary: String,
    pub capability_count: usize,
}

/// Structured output returned by `LocalCategoryPredictor` after strict code sanitization.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryPrediction {
    pub phrases: Vec<String>,
    pub category_ids: Vec<String>,
}

/// Which path produced the candidate list (observable for QA, telemetry, and `A18`/`A19` assertions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiscoveryFastPath {
    ChitchatOrEmpty,
    ExplicitMention,
    SmallAuthorizedCatalog,
    LocalModelPredicted,
    DeterministicFallback { reason: String },
}

/// Lightweight candidate summary returned by `discover_for_intent` (Skill bodies & MCP input
/// schemas stay lazy until loaded via `one_plugin_load_skill` or full lookup).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityCandidate {
    pub capability_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub name: String,
    pub kind: PluginCapabilityKind,
    pub categories: Vec<String>,
    pub summary: String,
    pub risk_level: String,
    pub policy: PluginGrantPolicy,
    pub preferred: bool,
    pub score: f64,
    pub matched_via: Vec<String>,
    pub source: String,
}

/// Full result of `one-predict` intent discovery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentDiscoveryResult {
    pub space_id: String,
    pub agent_id: String,
    pub mode: AgentDiscoveryMode,
    pub path: DiscoveryFastPath,
    pub predictor_invoked: bool,
    pub predictor_latency_ms: u64,
    pub extracted_phrases: Vec<String>,
    pub predicted_category_ids: Vec<String>,
    pub total_authorized_count: usize,
    pub candidates: Vec<CapabilityCandidate>,
    pub fallback_catalog_available: bool,
}

/// Options controlling `discover_for_intent`.
#[derive(Debug, Clone)]
pub struct IntentDiscoveryOptions {
    pub top_k: usize,
    pub timeout_ms: u64,
    pub workflow_context: bool,
    pub allow_local_predictor: bool,
}

impl Default for IntentDiscoveryOptions {
    fn default() -> Self {
        Self {
            top_k: DEFAULT_TOP_K_CANDIDATES,
            timeout_ms: DEFAULT_PREDICTOR_TIMEOUT_MS,
            workflow_context: false,
            allow_local_predictor: true,
        }
    }
}

/// Pluggable async predictor port for `one-predict` (implemented by `BuiltinLocalCategoryPredictor`
/// in production and by deterministic mocks in unit tests).
pub trait LocalCategoryPredictor: Send + Sync {
    fn predict<'a>(
        &'a self,
        user_intent: &'a str,
        catalog: &'a [CategoryCatalogItem],
    ) -> Pin<Box<dyn Future<Output = AppResult<CategoryPrediction>> + Send + 'a>>;
}

/// Production `one-predict` implementation backed by One's managed local `llama-server` sidecar.
#[derive(Clone)]
pub struct BuiltinLocalCategoryPredictor {
    sidecar: BuiltinSidecarManager,
    model_id: String,
}

impl BuiltinLocalCategoryPredictor {
    pub fn new(sidecar: BuiltinSidecarManager, model_id: impl Into<String>) -> Self {
        let raw = model_id.into();
        let effective = if raw.trim().is_empty() {
            DEFAULT_MANAGED_MODEL_ID.to_string()
        } else {
            raw.trim().to_string()
        };
        Self {
            sidecar,
            model_id: effective,
        }
    }
}

impl LocalCategoryPredictor for BuiltinLocalCategoryPredictor {
    fn predict<'a>(
        &'a self,
        user_intent: &'a str,
        catalog: &'a [CategoryCatalogItem],
    ) -> Pin<Box<dyn Future<Output = AppResult<CategoryPrediction>> + Send + 'a>> {
        Box::pin(async move {
            let category_ids: Vec<String> = catalog.iter().map(|c| c.id.clone()).collect();
            let schema_str = discovery_pre_screen_json_schema_str(&category_ids);
            let (system_prompt, user_prompt) = build_pre_screen_prompts(catalog, user_intent);

            let res = run_builtin_chat(
                &self.sidecar,
                &self.model_id,
                &system_prompt,
                &user_prompt,
                Some(schema_str),
                15,
                None,
            )
            .await;

            if res.returncode != 0 {
                let err_msg = if res.error.trim().is_empty() {
                    format!("builtin predictor exited with code {}", res.returncode)
                } else {
                    res.error
                };
                return Err(AppError::internal(err_msg));
            }
            parse_and_sanitize_prediction(&res.text, catalog)
        })
    }
}

/// Build the strict autoregressive JSON Schema for `one-predict` candidate pre-screening:
/// 1. `phrases` FIRST (source-text fact extraction from the user's request)
/// 2. `category_ids` SECOND (strict enum constrained exclusively to authorized category IDs)
///
/// Field order is preserved literally so llama-server's JSON-Schema-to-GBNF grammar enforces
/// fact-first generation without overlapping enum fields or long negative-sentence attractors.
pub fn discovery_pre_screen_json_schema_str(authorized_category_ids: &[String]) -> String {
    let mut unique_ids = Vec::new();
    for id in authorized_category_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !unique_ids.iter().any(|x| x == trimmed) {
            unique_ids.push(trimmed.to_string());
        }
    }
    let max_cats = unique_ids.len().clamp(1, 6);
    let cat_items = if unique_ids.is_empty() {
        r#"{"type":"string"}"#.to_string()
    } else {
        let enum_json = serde_json::to_string(&unique_ids).unwrap_or_else(|_| "[]".to_string());
        format!(r#"{{"type":"string","enum":{enum_json}}}"#)
    };
    format!(
        r#"{{"type":"object","properties":{{"phrases":{{"type":"array","items":{{"type":"string","maxLength":40}},"maxItems":6}},"category_ids":{{"type":"array","items":{cat_items},"maxItems":{max_cats}}}}},"required":["phrases","category_ids"],"additionalProperties":false}}"#
    )
}

/// Build the minimal, role/business-agnostic system & user prompts for `one-predict`.
/// Deliberately avoids keyword patches, hardcoded test/persona names, and recency priming lines.
pub fn build_pre_screen_prompts(
    catalog: &[CategoryCatalogItem],
    user_intent: &str,
) -> (String, String) {
    let system_prompt = "\
Classify a user request into authorized capability categories.\n\
1. Extract each distinct action or target phrase from the request into `phrases` using original wording. Return `[]` if the message is only a greeting or brief acknowledgment.\n\
2. Select every category ID from the Catalog needed to fulfill any extracted phrase into `category_ids`. Multiple categories may be selected when the request spans multiple actions. Use only IDs listed in the Catalog, or `[]` if none match."
        .to_string();

    let mut lines = Vec::with_capacity(catalog.len() + 4);
    lines.push("Catalog:".to_string());
    for item in catalog {
        lines.push(format!("- {}: {}", item.id, item.summary));
    }
    lines.push(String::new());
    lines.push(format!("Request: {}", take_chars(user_intent.trim(), 500)));

    (system_prompt, lines.join("\n"))
}

/// Parse raw local-model output and enforce deterministic Rust code guardrails:
/// - Extract JSON object robustly
/// - Normalize, deduplicate, and bound `phrases`
/// - Strip any `category_id` outside the Agent's authorized `catalog`
pub fn parse_and_sanitize_prediction(
    raw: &str,
    catalog: &[CategoryCatalogItem],
) -> AppResult<CategoryPrediction> {
    let trimmed = raw.trim();
    let json_slice = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if end >= start => &trimmed[start..=end],
        _ => {
            return Err(AppError::validation(
                "one_predict.invalid_json: missing JSON object",
            ))
        }
    };
    let val: Value = serde_json::from_str(json_slice)
        .map_err(|e| AppError::validation(format!("one_predict.invalid_json: {e}")))?;

    let allowed: HashSet<&str> = catalog.iter().map(|c| c.id.as_str()).collect();
    let mut phrases = Vec::new();
    if let Some(arr) = val.get("phrases").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let bounded = take_chars(s, 40);
                if !phrases.iter().any(|existing: &String| existing == &bounded) {
                    phrases.push(bounded);
                }
                if phrases.len() >= 6 {
                    break;
                }
            }
        }
    }

    let mut category_ids = Vec::new();
    let raw_cats = val
        .get("category_ids")
        .or_else(|| val.get("categoryIds"))
        .and_then(|v| v.as_array());
    if let Some(arr) = raw_cats {
        for item in arr {
            if let Some(raw_id) = item.as_str().map(str::trim) {
                let norm = raw_id.to_ascii_lowercase();
                if allowed.contains(norm.as_str())
                    && !category_ids.iter().any(|existing: &String| existing == &norm)
                {
                    category_ids.push(norm);
                }
            }
        }
    }

    Ok(CategoryPrediction {
        phrases,
        category_ids,
    })
}

/// Build the dynamic authorized category catalog strictly from the Agent's eligible entries.
pub fn build_category_catalog(entries: &[AuthorizedCapabilityEntry]) -> Vec<CategoryCatalogItem> {
    let mut grouped: HashMap<String, Vec<String>> = HashMap::new();
    for entry in entries {
        for cat in &entry.categories {
            let summary = if entry.description.trim().is_empty() {
                entry.name.trim().to_string()
            } else {
                format!("{} ({})", entry.name.trim(), take_chars(entry.description.trim(), 48))
            };
            let list = grouped.entry(cat.clone()).or_default();
            if list.len() < 4 && !list.iter().any(|s| s == &summary) {
                list.push(summary);
            }
        }
    }
    let mut cat_ids: Vec<String> = grouped.keys().cloned().collect();
    cat_ids.sort();
    cat_ids
        .into_iter()
        .map(|id| {
            let samples = grouped.remove(&id).unwrap_or_default();
            let count = entries
                .iter()
                .filter(|e| e.categories.iter().any(|c| c == &id))
                .count();
            CategoryCatalogItem {
                id,
                summary: take_chars(&samples.join("; "), 140),
                capability_count: count,
            }
        })
        .collect()
}

/// Check whether `user_intent` is empty or pure social chitchat / acknowledgment with no task.
/// Segments the stripped lowercase string greedily over pure greeting/ack tokens so natural
/// combinations like `"你好，收到谢谢！"` or `"ok, thanks!"` classify cleanly without hardcoding
/// every permutation.
pub fn is_chitchat_or_empty(user_intent: &str) -> bool {
    let trimmed = user_intent.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut rem: String = trimmed
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation() && !is_cjk_punctuation(*c))
        .collect::<String>()
        .to_ascii_lowercase();
    if rem.is_empty() {
        return true;
    }
    if rem.chars().count() > 16 {
        return false;
    }
    // Longest phrases first so greedy prefix matching cleanly consumes compound greetings/acks.
    const CHITCHAT_PARTS: &[&str] = &[
        "goodmorning",
        "goodnight",
        "thankyou",
        "thanks",
        "hello",
        "gotit",
        "okay",
        "sure",
        "hey",
        "thx",
        "bye",
        "yes",
        "ok",
        "hi",
        "no",
        "早上好",
        "下午好",
        "晚上好",
        "知道了",
        "明白了",
        "辛苦了",
        "没问题",
        "你好",
        "您好",
        "哈喽",
        "早安",
        "晚安",
        "好的",
        "好哒",
        "好滴",
        "收到",
        "明白",
        "嗯嗯",
        "谢谢",
        "感谢",
        "多谢",
        "再见",
        "拜拜",
        "没事",
        "嗨",
        "早",
        "好",
        "行",
        "嗯",
        "啊",
        "呀",
        "哦",
        "哈",
    ];
    let mut steps = 0usize;
    while !rem.is_empty() && steps < 8 {
        steps += 1;
        if let Some(part) = CHITCHAT_PARTS.iter().find(|p| rem.starts_with(*p)) {
            rem = rem[part.len()..].to_string();
        } else {
            return false;
        }
    }
    rem.is_empty()
}

fn is_cjk_punctuation(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '！'
            | '？'
            | '、'
            | '；'
            | '：'
            | '（'
            | '）'
            | '「'
            | '」'
            | '『'
            | '』'
            | '【'
            | '】'
            | '《'
            | '》'
            | '…'
            | '—'
            | '～'
            | '·'
    )
}

fn has_multi_action_connector(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    // Multi-action conjunctions indicate compound tasks (e.g. "读表并发送至飞书") that must not
    // short-circuit on a single explicit mention.
    const CN_CONNECTORS: &[&str] = &["并且", "并", "然后", "接着", "再", "以及", "同时", "顺便", "之后"];
    if CN_CONNECTORS.iter().any(|k| text.contains(k)) {
        return true;
    }
    const EN_CONNECTORS: &[&str] = &[" and ", " then ", " also ", " plus ", " after that "];
    EN_CONNECTORS.iter().any(|k| lower.contains(k))
}

/// Detect explicit references to authorized plugins or capabilities (`@plugin_id`, exact
/// `capability_id`, exact `plugin_id`, or exact non-trivial `name` / `plugin_name`).
pub fn find_explicit_mentions(
    user_intent: &str,
    entries: &[AuthorizedCapabilityEntry],
) -> Vec<String> {
    let lower = user_intent.to_ascii_lowercase();
    let mut matched = Vec::new();
    for entry in entries {
        let cap_l = entry.capability_id.to_ascii_lowercase();
        let pid_l = entry.plugin_id.to_ascii_lowercase();
        let name_l = entry.name.trim().to_ascii_lowercase();
        let pname_l = entry.plugin_name.trim().to_ascii_lowercase();
        let at_pid = format!("@{pid_l}");
        let at_name = format!("@{name_l}");

        let hit = lower.contains(&cap_l)
            || lower.contains(&at_pid)
            || (name_l.chars().count() >= 3 && (lower.contains(&at_name) || lower.contains(&name_l)))
            || (pid_l.len() >= 4 && lower.contains(&pid_l))
            || (pname_l.chars().count() >= 3 && lower.contains(&pname_l));
        if hit && !matched.iter().any(|x| x == &entry.capability_id) {
            matched.push(entry.capability_id.clone());
        }
    }
    matched
}

/// Determine whether a request qualifies for a zero-LLM fast path (`A19`).
pub fn classify_fast_path(
    user_intent: &str,
    entries: &[AuthorizedCapabilityEntry],
    catalog: &[CategoryCatalogItem],
    explicit_mentions: &[String],
) -> Option<DiscoveryFastPath> {
    if is_chitchat_or_empty(user_intent) && explicit_mentions.is_empty() {
        return Some(DiscoveryFastPath::ChitchatOrEmpty);
    }

    if !explicit_mentions.is_empty() && !has_multi_action_connector(user_intent) {
        // Explicit single-target mention (or explicit `@plugin_id` / exact `capability_id`) without
        // compound multi-step conjunctions skips local small-model inference completely.
        return Some(DiscoveryFastPath::ExplicitMention);
    }

    if entries.len() <= SMALL_CATALOG_THRESHOLD || catalog.len() <= 1 {
        return Some(DiscoveryFastPath::SmallAuthorizedCatalog);
    }

    None
}

/// Tokenize mixed Chinese/ASCII text into weighted search terms:
/// - ASCII words (`len >= 2`) split on non-alphanumeric & camelCase boundaries: weight `1.0`
/// - CJK bigrams: weight `1.0`
/// - CJK unigrams: weight `0.30` (allows `"销售表"` to partially connect with `"表格"` without
///   drowning out multi-character matches)
pub fn tokenize_weighted(text: &str) -> Vec<(String, f64)> {
    let mut tokens: Vec<(String, f64)> = Vec::new();
    let mut ascii_buf = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<(String, f64)>| {
        if buf.len() >= 2 {
            out.push((buf.to_ascii_lowercase(), 1.0));
        }
        buf.clear();
    };
    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<(String, f64)>| {
        if run.is_empty() {
            return;
        }
        for &ch in run.iter() {
            out.push((ch.to_string(), 0.30));
        }
        for win in run.windows(2) {
            let mut bi = String::with_capacity(8);
            bi.push(win[0]);
            bi.push(win[1]);
            out.push((bi, 1.0));
        }
        run.clear();
    };

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            flush_cjk(&mut cjk_run, &mut tokens);
            if ch.is_ascii_uppercase() && !ascii_buf.is_empty() {
                // Split camelCase boundary (e.g. `sendMessage` -> `send`, `message`)
                let last_is_lower = ascii_buf
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_lowercase());
                if last_is_lower {
                    flush_ascii(&mut ascii_buf, &mut tokens);
                }
            }
            ascii_buf.push(ch);
        } else if is_cjk_ideograph(ch) {
            flush_ascii(&mut ascii_buf, &mut tokens);
            cjk_run.push(ch);
        } else {
            flush_ascii(&mut ascii_buf, &mut tokens);
            flush_cjk(&mut cjk_run, &mut tokens);
        }
    }
    flush_ascii(&mut ascii_buf, &mut tokens);
    flush_cjk(&mut cjk_run, &mut tokens);
    tokens
}

fn is_cjk_ideograph(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

/// Deterministic BM25 scorer across authorized capabilities (CJK bigram/unigram + ASCII).
pub fn rank_capabilities_bm25(
    query: &str,
    entries: &[AuthorizedCapabilityEntry],
) -> HashMap<String, f64> {
    let mut scores = HashMap::new();
    if entries.is_empty() || query.trim().is_empty() {
        return scores;
    }

    let query_terms = tokenize_weighted(query);
    if query_terms.is_empty() {
        return scores;
    }

    let mut doc_term_freqs: Vec<HashMap<String, f64>> = Vec::with_capacity(entries.len());
    let mut doc_lens: Vec<f64> = Vec::with_capacity(entries.len());
    let mut doc_freq: HashMap<String, usize> = HashMap::new();

    for entry in entries {
        let mut tf: HashMap<String, f64> = HashMap::new();
        let mut add_field = |text: &str, field_weight: f64| {
            for (tok, w) in tokenize_weighted(text) {
                *tf.entry(tok).or_insert(0.0) += w * field_weight;
            }
        };
        add_field(&entry.name, 2.0);
        add_field(&entry.plugin_name, 1.5);
        add_field(&entry.capability_id, 1.2);
        for cat in &entry.categories {
            add_field(cat, 1.3);
        }
        add_field(&entry.description, 1.0);

        let dl: f64 = tf.values().sum::<f64>().max(1.0);
        for tok in tf.keys() {
            *doc_freq.entry(tok.clone()).or_insert(0) += 1;
        }
        doc_lens.push(dl);
        doc_term_freqs.push(tf);
    }

    let n = entries.len() as f64;
    let avg_dl = (doc_lens.iter().sum::<f64>() / n).max(1.0);
    let k1 = 1.2;
    let b = 0.75;

    // Deduplicate query terms while preserving max weight per token
    let mut unique_query: HashMap<String, f64> = HashMap::new();
    for (tok, w) in query_terms {
        let slot = unique_query.entry(tok).or_insert(0.0);
        if w > *slot {
            *slot = w;
        }
    }

    for (idx, entry) in entries.iter().enumerate() {
        let tf_map = &doc_term_freqs[idx];
        let dl = doc_lens[idx];
        let mut total = 0.0;
        for (qtok, qw) in &unique_query {
            let Some(&tf) = tf_map.get(qtok) else {
                continue;
            };
            let df = *doc_freq.get(qtok).unwrap_or(&0) as f64;
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.1);
            let denom = tf + k1 * (1.0 - b + b * (dl / avg_dl));
            total += qw * idf * (tf * (k1 + 1.0) / denom);
        }
        if total > 0.0 {
            scores.insert(entry.capability_id.clone(), total);
        }
    }

    scores
}

/// Minimum BM25 score required for a capability that matched neither a predicted category nor
/// an explicit mention to enter the candidate shortlist (prevents single-character CJK unigram
/// noise like `"图"` in `"图片"` from pulling unrelated plugins into the shortlist).
const MIN_STANDALONE_BM25_SCORE: f64 = 0.65;

/// Execute the full `one-predict` candidate pre-screening pipeline:
/// 1. Filter eligible policies (`Disabled` already excluded; `Manual` only on explicit mention;
///    `WorkflowOnly` only in workflow context).
/// 2. Compute deterministic BM25 baseline + explicit mentions.
/// 3. Apply zero-LLM fast paths (`ChitchatOrEmpty`, `ExplicitMention`, `SmallAuthorizedCatalog`).
/// 4. Otherwise invoke `LocalCategoryPredictor` inside strict `timeout_ms` budget, falling back
///    cleanly on offline/timeout/error (`A18`).
/// 5. Fuse BM25 (original text + extracted phrases) + predicted categories + `preferred_ids` +
///    `Always` pinned capabilities into a deduplicated, lightweight candidate shortlist.
pub async fn discover_candidates_for_intent(
    space_id: &str,
    agent_id: &str,
    user_intent: &str,
    scope: &AgentDiscoveryScope,
    authorized_entries: &[AuthorizedCapabilityEntry],
    predictor: Option<&dyn LocalCategoryPredictor>,
    options: IntentDiscoveryOptions,
) -> IntentDiscoveryResult {
    let total_authorized_count = authorized_entries.len();

    // Pre-detect explicit mentions across all authorized entries (needed for `Manual` policy eligibility).
    let explicit_mentions = find_explicit_mentions(user_intent, authorized_entries);
    let explicit_set: HashSet<&str> = explicit_mentions.iter().map(String::as_str).collect();

    let eligible: Vec<AuthorizedCapabilityEntry> = authorized_entries
        .iter()
        .filter(|e| match e.policy {
            PluginGrantPolicy::Disabled => false,
            PluginGrantPolicy::Manual => explicit_set.contains(e.capability_id.as_str()),
            PluginGrantPolicy::WorkflowOnly => options.workflow_context,
            PluginGrantPolicy::Always | PluginGrantPolicy::Smart => true,
        })
        .cloned()
        .collect();

    let catalog = build_category_catalog(&eligible);
    let bm25_orig = rank_capabilities_bm25(user_intent, &eligible);

    let (path, predictor_invoked, predictor_latency_ms, prediction) =
        if let Some(fast_path) = classify_fast_path(
            user_intent,
            &eligible,
            &catalog,
            &explicit_mentions,
        ) {
            (fast_path, false, 0u64, CategoryPrediction::default())
        } else if !options.allow_local_predictor {
            (
                DiscoveryFastPath::DeterministicFallback {
                    reason: "predictor_disabled".to_string(),
                },
                false,
                0u64,
                CategoryPrediction::default(),
            )
        } else if let Some(pred) = predictor {
            let started = Instant::now();
            let budget = Duration::from_millis(options.timeout_ms.max(50));
            match tokio::time::timeout(budget, pred.predict(user_intent, &catalog)).await {
                Ok(Ok(parsed)) => (
                    DiscoveryFastPath::LocalModelPredicted,
                    true,
                    started.elapsed().as_millis() as u64,
                    parsed,
                ),
                Ok(Err(err)) => (
                    DiscoveryFastPath::DeterministicFallback {
                        reason: format!("predictor_error: {}", take_chars(&err.to_string(), 120)),
                    },
                    true,
                    started.elapsed().as_millis() as u64,
                    CategoryPrediction::default(),
                ),
                Err(_) => (
                    DiscoveryFastPath::DeterministicFallback {
                        reason: format!("timeout_{}ms", budget.as_millis()),
                    },
                    true,
                    started.elapsed().as_millis() as u64,
                    CategoryPrediction::default(),
                ),
            }
        } else {
            (
                DiscoveryFastPath::DeterministicFallback {
                    reason: "predictor_unavailable".to_string(),
                },
                false,
                0u64,
                CategoryPrediction::default(),
            )
        };

    // Hybrid scoring: keep original-text BM25 AND extracted-phrase BM25 so missed categories
    // never lose original text matches (`A18`).
    let bm25_phrases = if prediction.phrases.is_empty() {
        HashMap::new()
    } else {
        rank_capabilities_bm25(&prediction.phrases.join(" "), &eligible)
    };
    let predicted_cat_set: HashSet<&str> = prediction
        .category_ids
        .iter()
        .map(String::as_str)
        .collect();

    let is_chitchat = matches!(path, DiscoveryFastPath::ChitchatOrEmpty);
    let mut candidates = Vec::new();
    for entry in &eligible {
        let mut score = 0.0;
        let mut matched_via = Vec::new();

        let is_explicit = explicit_set.contains(entry.capability_id.as_str());
        if is_explicit {
            score += 4.0;
            matched_via.push("explicit_mention".to_string());
        }

        let matched_cats: Vec<&String> = entry
            .categories
            .iter()
            .filter(|c| predicted_cat_set.contains(c.as_str()))
            .collect();
        if !matched_cats.is_empty() {
            // Multiple matched categories boost multi-action plugins without duplicating entries (`A18`).
            score += 2.5 + 0.35 * (matched_cats.len().saturating_sub(1) as f64);
            for cat in &matched_cats {
                matched_via.push(format!("category:{cat}"));
            }
        }

        let s_orig = bm25_orig.get(&entry.capability_id).copied().unwrap_or(0.0);
        let s_phr = bm25_phrases
            .get(&entry.capability_id)
            .copied()
            .unwrap_or(0.0);
        let s_bm25 = s_orig.max(s_phr);
        let has_semantic_or_explicit = is_explicit || !matched_cats.is_empty();
        if s_bm25 > 0.0 && (has_semantic_or_explicit || s_bm25 >= MIN_STANDALONE_BM25_SCORE) {
            score += s_bm25;
            matched_via.push("bm25".to_string());
        }

        let is_always = entry.policy == PluginGrantPolicy::Always;
        if is_always {
            score = score.max(1.0);
            matched_via.push("always_policy".to_string());
        }

        // For chitchat/empty utterances, only return `Always`-pinned items (zero bloat).
        if is_chitchat && !is_always {
            continue;
        }
        // For non-small-catalog queries, skip zero-relevance items unless `Always` or fallback-empty.
        let keep_in_small = matches!(path, DiscoveryFastPath::SmallAuthorizedCatalog);
        if score <= 0.0 && !keep_in_small {
            continue;
        }

        let preferred = scope.is_preferred(&entry.plugin_id, &entry.capability_id);
        if preferred {
            score += 1.2;
            matched_via.push("preferred".to_string());
        }

        candidates.push(CapabilityCandidate {
            capability_id: entry.capability_id.clone(),
            plugin_id: entry.plugin_id.clone(),
            plugin_name: entry.plugin_name.clone(),
            name: entry.name.clone(),
            kind: entry.kind,
            categories: entry.categories.clone(),
            summary: take_chars(entry.description.trim(), 120),
            risk_level: entry.risk_level.clone(),
            policy: entry.policy,
            preferred,
            score,
            matched_via,
            source: entry.source.clone(),
        });
    }

    // Only populate `catalog_fallback` when the local small model was unavailable/timed out
    // (`DeterministicFallback`) AND BM25 found zero overlap. When `LocalModelPredicted` explicitly
    // returned `category_ids = []` and BM25 had no real hits (e.g. weather / conceptual Q&A),
    // keep `candidates` empty (0 noise) while signaling `fallback_catalog_available = true`.
    let allow_empty_fallback = matches!(path, DiscoveryFastPath::DeterministicFallback { .. });
    if candidates.is_empty() && allow_empty_fallback && !eligible.is_empty() {
        for entry in &eligible {
            let preferred = scope.is_preferred(&entry.plugin_id, &entry.capability_id);
            candidates.push(CapabilityCandidate {
                capability_id: entry.capability_id.clone(),
                plugin_id: entry.plugin_id.clone(),
                plugin_name: entry.plugin_name.clone(),
                name: entry.name.clone(),
                kind: entry.kind,
                categories: entry.categories.clone(),
                summary: take_chars(entry.description.trim(), 120),
                risk_level: entry.risk_level.clone(),
                policy: entry.policy,
                preferred,
                score: if preferred { 1.2 } else { 0.1 },
                matched_via: vec!["catalog_fallback".to_string()],
                source: entry.source.clone(),
            });
        }
    }

    candidates.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.preferred.cmp(&a.preferred))
            .then_with(|| a.capability_id.cmp(&b.capability_id))
    });
    let cap = options.top_k.max(1);
    if candidates.len() > cap {
        candidates.truncate(cap);
    }

    let fallback_catalog_available = total_authorized_count > candidates.len();

    IntentDiscoveryResult {
        space_id: space_id.to_string(),
        agent_id: agent_id.to_string(),
        mode: scope.mode,
        path,
        predictor_invoked,
        predictor_latency_ms,
        extracted_phrases: prediction.phrases,
        predicted_category_ids: prediction.category_ids,
        total_authorized_count,
        candidates,
        fallback_catalog_available,
    }
}
