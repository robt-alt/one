//! Experience (`Memory`) & Skill domain entities, pure critique-lesson parsing, and
//! deterministic dual-layer deduplication / `dismissed` blacklist engine.
//!
//! Zero IO / SQLite dependencies — 100% unit-testable in memory.

use serde::{Deserialize, Serialize};

use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::text_similarity::{
    extract_similarity_tokens, token_set_dice, token_set_overlap,
};
use crate::shared::text::{clean_short, take_chars};

/// Similarity threshold against `status = 'dismissed'` items: matching candidates are silently
/// dropped so One never pesters the user with a lesson they already rejected.
pub const DISMISSED_BLACKLIST_THRESHOLD: f64 = 0.55;

/// Similarity threshold against existing `approved` / `pending` items: matching candidates
/// reinforce `evidence_count += 1` instead of creating duplicate cards.
pub const ACTIVE_DEDUP_THRESHOLD: f64 = 0.55;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoryEvidenceRef {
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub room_name: String,
    #[serde(default)]
    pub msg_id: Option<i64>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub recorded_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    /// `"global"` | `"project"` | `"agent"`
    pub scope: String,
    pub agent_id: Option<String>,
    /// Root workspace ID for project-scoped memories (or origin project for pending candidates).
    #[serde(default)]
    pub root_workspace_id: String,
    /// `"pending"` | `"approved"` | `"dismissed"`
    #[serde(default = "default_approved_status")]
    pub status: String,
    /// `"manual"` | `"critique"` | `"agent_proposal"`
    #[serde(default = "default_manual_source")]
    pub source_kind: String,
    #[serde(default = "default_evidence_count")]
    pub evidence_count: i32,
    #[serde(default)]
    pub evidence_refs: Vec<MemoryEvidenceRef>,
    pub title: String,
    pub content: String,
    pub source_room_id: Option<String>,
    pub source_msg_id: Option<i64>,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

fn default_approved_status() -> String {
    "approved".to_string()
}

fn default_manual_source() -> String {
    "manual".to_string()
}

fn default_evidence_count() -> i32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateMemoryInput {
    pub title: String,
    pub content: String,
    #[serde(default = "default_global_scope")]
    pub scope: String,
    pub agent_id: Option<String>,
    #[serde(default)]
    pub root_workspace_id: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub source_kind: Option<String>,
    pub source_room_id: Option<String>,
    pub source_msg_id: Option<i64>,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_global_scope() -> String {
    "global".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateMemoryInput {
    pub title: Option<String>,
    pub content: Option<String>,
    pub scope: Option<String>,
    pub agent_id: Option<Option<String>>,
    pub root_workspace_id: Option<String>,
    pub status: Option<String>,
    pub tags: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

/// Candidate distilled from Workbench rework, Stage Report piggyback, or `propose_learning`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistilledLesson {
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
}

/// Outcome of pure mathematical deduplication against existing project + global memories.
#[derive(Debug, Clone, PartialEq)]
pub enum MemoryDedupDecision {
    /// Matches a previously dismissed rule (`>= 0.55`) — silently discard.
    BlockedByDismissed { matched_id: String, score: f64 },
    /// Matches an existing `approved` or `pending` rule (`>= 0.55`) — increment `evidence_count` instead of duplicating.
    ReinforceExisting { matched_id: String, score: f64 },
    /// Genuine new experience — persist as `status = 'pending'` for user review.
    InsertNewPending,
}

/// Compute asymmetric-safe experience similarity: `max(Sørensen–Dice, 0.85 * Overlap)`.
/// Handles both equal-length paraphrases (Dice) and concise rule vs detailed variant (Overlap).
pub fn experience_similarity_score(cand_title: &str, cand_content: &str, existing: &Memory) -> f64 {
    let cand_text = format!("{} {}", cand_title.trim(), cand_content.trim());
    let exist_text = format!("{} {}", existing.title.trim(), existing.content.trim());
    let cand_toks = extract_similarity_tokens(&cand_text);
    let exist_toks = extract_similarity_tokens(&exist_text);
    if cand_toks.len() < 2 || exist_toks.len() < 2 {
        // Exact normalized title fallback for very short rules
        let ct = cand_title.trim().to_ascii_lowercase();
        let et = existing.title.trim().to_ascii_lowercase();
        return if !ct.is_empty() && ct == et { 1.0 } else { 0.0 };
    }
    let dice = token_set_dice(&cand_toks, &exist_toks);
    let overlap = token_set_overlap(&cand_toks, &exist_toks);
    dice.max(0.85 * overlap).clamp(0.0, 1.0)
}

/// Evaluate a candidate lesson against the combined `(global + current project)` pool covering
/// `dismissed`, `approved`, and `pending` memories.
pub fn evaluate_memory_dedup(
    cand_title: &str,
    cand_content: &str,
    existing_pool: &[Memory],
) -> MemoryDedupDecision {
    // Pass 1: Strict dismissed blacklist check first (never re-suggest rejected lessons)
    let mut best_dismissed: Option<(String, f64)> = None;
    for mem in existing_pool.iter().filter(|m| m.status == "dismissed") {
        let score = experience_similarity_score(cand_title, cand_content, mem);
        if score >= DISMISSED_BLACKLIST_THRESHOLD
            && best_dismissed.as_ref().is_none_or(|(_, b)| score > *b)
        {
            best_dismissed = Some((mem.id.clone(), score));
        }
    }
    if let Some((matched_id, score)) = best_dismissed {
        return MemoryDedupDecision::BlockedByDismissed { matched_id, score };
    }

    // Pass 2: Active (`approved` / `pending`) dedup — reinforce evidence instead of duplicating
    let mut best_active: Option<(String, f64)> = None;
    for mem in existing_pool
        .iter()
        .filter(|m| m.status == "approved" || m.status == "pending")
    {
        let score = experience_similarity_score(cand_title, cand_content, mem);
        if score >= ACTIVE_DEDUP_THRESHOLD
            && best_active.as_ref().is_none_or(|(_, b)| score > *b)
        {
            best_active = Some((mem.id.clone(), score));
        }
    }
    if let Some((matched_id, score)) = best_active {
        return MemoryDedupDecision::ReinforceExisting { matched_id, score };
    }

    MemoryDedupDecision::InsertNewPending
}

/// Parse structured JSON output from the critique-to-experience distiller prompt.
/// Expects `{"lessons":[{"title":"...","content":"...","tags":["..."]}]}` or a bare JSON array.
pub fn parse_distilled_lessons_output(raw: &str) -> Vec<DistilledLesson> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let parse_array = |arr: &[serde_json::Value]| -> Vec<DistilledLesson> {
        let mut out = Vec::new();
        for item in arr.iter().take(3) {
            let Some(title) = item.get("title").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            let Some(content) = item.get("content").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if title.chars().count() < 4 || content.chars().count() < 10 {
                continue;
            }
            let tags: Vec<String> = item
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|tarr| {
                    tarr.iter()
                        .filter_map(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .take(4)
                        .map(|s| take_chars(s, 24))
                        .collect()
                })
                .unwrap_or_default();
            out.push(DistilledLesson {
                title: take_chars(title, 72),
                content: take_chars(content, 420),
                tags,
            });
        }
        out
    };

    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&trimmed[start..=end]) {
                if let Some(arr) = val.get("lessons").and_then(|v| v.as_array()) {
                    return parse_array(arr);
                }
                // Single object fallback
                if val.get("title").is_some() && val.get("content").is_some() {
                    return parse_array(&[val]);
                }
            }
        }
    }
    if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']')) {
        if end > start {
            if let Ok(serde_json::Value::Array(arr)) =
                serde_json::from_str::<serde_json::Value>(&trimmed[start..=end])
            {
                return parse_array(&arr);
            }
        }
    }
    Vec::new()
}

/// Deterministic zero-LLM fallback extracting a reusable lesson from a verified Workbench
/// rework cycle when the Group Admin model is disabled or unavailable.
pub fn build_rule_based_rework_lesson(
    order_title: &str,
    critique_summaries: &[String],
    locale: PromptLocale,
) -> Option<DistilledLesson> {
    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };
    let cleaned_critiques: Vec<String> = critique_summaries
        .iter()
        .map(|s| clean_short(s.trim(), 180, code_marker))
        .filter(|s| s.chars().count() >= 12)
        .take(2)
        .collect();
    if cleaned_critiques.is_empty() {
        return None;
    }
    let clean_title = take_chars(order_title.trim(), 40);
    let title = match locale {
        PromptLocale::ZhCn => {
            if clean_title.is_empty() {
                "审查返工避坑要点".to_string()
            } else {
                format!("避坑：{clean_title}")
            }
        }
        PromptLocale::EnUs => {
            if clean_title.is_empty() {
                "Verified review pitfall".to_string()
            } else {
                format!("Pitfall: {clean_title}")
            }
        }
    };
    let joined = cleaned_critiques.join(match locale {
        PromptLocale::ZhCn => "；",
        PromptLocale::EnUs => "; ",
    });
    let content = match locale {
        PromptLocale::ZhCn => format!("审查曾指出并在返工后验证修复的问题：{joined}"),
        PromptLocale::EnUs => {
            format!("Issue caught during review and verified after rework: {joined}")
        }
    };
    Some(DistilledLesson {
        title: take_chars(&title, 72),
        content: take_chars(&content, 400),
        tags: vec!["review-rework".to_string()],
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateSkillInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateSkillInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub enabled: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_mem(id: &str, status: &str, title: &str, content: &str) -> Memory {
        Memory {
            id: id.to_string(),
            scope: "project".to_string(),
            agent_id: None,
            root_workspace_id: "ws_1".to_string(),
            status: status.to_string(),
            source_kind: "critique".to_string(),
            evidence_count: 1,
            evidence_refs: vec![],
            title: title.to_string(),
            content: content.to_string(),
            source_room_id: None,
            source_msg_id: None,
            tags: vec![],
            enabled: status == "approved",
            created_at: 100.0,
            updated_at: 100.0,
        }
    }

    #[test]
    fn dedup_blocks_dismissed_blacklist_reinforces_active_and_accepts_novel_lessons() {
        let pool = vec![
            mk_mem(
                "mem_dismissed",
                "dismissed",
                "禁用全局颜色变量覆盖",
                "不要在局部样式中覆盖全局主题颜色变量，保持默认样式即可。",
            ),
            mk_mem(
                "mem_approved",
                "approved",
                "SQLite FTS5 trigram 查询禁止表别名",
                "执行 SQLite FTS5 trigram 虚拟表 MATCH 与 bm25 查询时不能给虚拟表起别名，且不可同时开启 detail=column。",
            ),
        ];

        // 1. Near-duplicate of dismissed lesson -> silently blocked
        let blocked = evaluate_memory_dedup(
            "避免在局部样式里覆盖全局主题颜色变量",
            "局部组件样式不要覆盖全局主题颜色变量，保持默认主题样式。",
            &pool,
        );
        assert!(
            matches!(blocked, MemoryDedupDecision::BlockedByDismissed { ref matched_id, .. } if matched_id == "mem_dismissed"),
            "expected BlockedByDismissed, got {blocked:?}"
        );

        // 2. Near-duplicate (or concise subset) of approved lesson -> reinforces evidence_count instead of duplicating
        let reinforce = evaluate_memory_dedup(
            "FTS5 trigram 查询不要用表别名",
            "SQLite FTS5 trigram 虚拟表执行 MATCH 和 bm25 查询时禁止加表别名。",
            &pool,
        );
        assert!(
            matches!(reinforce, MemoryDedupDecision::ReinforceExisting { ref matched_id, .. } if matched_id == "mem_approved"),
            "expected ReinforceExisting, got {reinforce:?}"
        );

        // 3. Genuinely novel technical pitfall -> accepted as new pending candidate
        let novel = evaluate_memory_dedup(
            "支付回调验签必须使用常量时间比较",
            "Webhook HMAC-SHA256 验签切勿使用普通字符串 == 对比，需采用恒定时间比较函数防止时序侧信道攻击。",
            &pool,
        );
        assert_eq!(novel, MemoryDedupDecision::InsertNewPending);
    }

    #[test]
    fn parses_distilled_lessons_json_and_ignores_empty_or_trivial_items() {
        let raw = r#"```json
        {
          "lessons": [
            {
              "title": "子进程取消需启用 kill_on_drop",
              "content": "后台 CLI 协程通过 tokio::select 取消时必须为 Command 设置 kill_on_drop(true)，避免孤儿子进程占满底座配额。",
              "tags": ["concurrency", "cli"]
            },
            { "title": "短", "content": "太短被过滤" }
          ]
        }
        ```"#;
        let parsed = parse_distilled_lessons_output(raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].title, "子进程取消需启用 kill_on_drop");
        assert_eq!(parsed[0].tags, vec!["concurrency".to_string(), "cli".to_string()]);

        assert!(parse_distilled_lessons_output(r#"{"lessons":[]}"#).is_empty());
    }
}
