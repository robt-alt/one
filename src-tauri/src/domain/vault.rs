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
    /// Owning Space ID for `"global"` (space-wide) and `"project"` memories; `""` for `"agent"` memories.
    #[serde(default)]
    pub space_id: String,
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
    /// Optional Skill ID & display name when this experience has been written back into a reusable Skill.
    #[serde(default)]
    pub linked_skill_id: String,
    #[serde(default)]
    pub linked_skill_name: String,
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
    #[serde(default = "default_skill_revision")]
    pub revision: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

fn default_skill_revision() -> i64 {
    1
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
    /// Optional optimistic concurrency guard (`A187`): when supplied, update fails with
    /// `vault.skill_version_conflict` if the stored Skill's `revision` has moved.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// Request payload to write an Experience (`Memory`) into a reusable `Skill`
/// (either appending into an existing Skill or creating a new Skill), optionally
/// approving the memory and ensuring the owning agent's explicit skill allowlist includes it.
#[derive(Debug, Clone, Deserialize)]
pub struct AdoptMemoryToSkillInput {
    pub mem_id: String,
    /// Optional review action (`"approve_agent" | "approve_project" | "approve_global"`).
    /// When omitted on a `pending` memory, automatically inferred from `agent_id` / `root_workspace_id`.
    #[serde(default)]
    pub review_action: Option<String>,
    #[serde(default)]
    pub root_workspace_id: Option<String>,
    /// Existing Skill ID to append into (mutually preferred over `new_skill_name`).
    #[serde(default)]
    pub skill_id: Option<String>,
    /// Name for a newly created Skill when `skill_id` is omitted or empty.
    #[serde(default)]
    pub new_skill_name: Option<String>,
    #[serde(default)]
    pub new_skill_description: Option<String>,
    /// Optional edited Markdown block to append; defaults to formatted memory title + content.
    #[serde(default)]
    pub rule_markdown: Option<String>,
    /// When true and the memory has an `agent_id` with an explicit skill allowlist, add the Skill ID to it.
    #[serde(default = "default_true")]
    pub bind_agent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdoptMemoryToSkillResult {
    pub memory: Memory,
    pub skill: Skill,
    pub agent_updated: bool,
}

/// Format an experience item into a clean, self-contained Markdown rule section suitable
/// for appending into a Skill's `instructions`.
pub fn format_memory_skill_entry(
    title: &str,
    content: &str,
    custom_markdown: Option<&str>,
) -> String {
    if let Some(raw) = custom_markdown.map(str::trim).filter(|s| !s.is_empty()) {
        return raw.to_string();
    }
    let clean_title = title.trim();
    let clean_content = content.trim();
    if clean_title.is_empty() {
        clean_content.to_string()
    } else if clean_content.is_empty() {
        format!("### {clean_title}")
    } else {
        format!("### {clean_title}\n{clean_content}")
    }
}

/// Normalize whitespace for idempotent rule containment checks across retries (`A179`).
fn normalize_whitespace_compact(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Idempotently append a formatted experience rule entry onto an existing Skill's instructions.
pub fn append_memory_entry_to_skill(existing_instructions: &str, entry: &str) -> String {
    let base = existing_instructions.trim();
    let block = entry.trim();
    if block.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return block.to_string();
    }
    if base.contains(block) {
        return base.to_string();
    }
    let norm_base = normalize_whitespace_compact(base);
    let norm_block = normalize_whitespace_compact(block);
    if !norm_block.is_empty() && norm_base.contains(&norm_block) {
        return base.to_string();
    }
    format!("{base}\n\n{block}")
}

/// Same-turn deduplication (`A179`): when a turn hits both an approved `Memory` and an active
/// enabled `Skill` that either links to it (`linked_skill_id == skill.id`) or already embeds the
/// same method body (`instructions` substring or `>= 0.80` token overlap), suppress the duplicate
/// Memory entry so the method body is injected strictly ONCE into the turn prompt.
pub fn dedup_memories_against_skills(memories: &[Memory], skills: &[Skill]) -> Vec<Memory> {
    if memories.is_empty() || skills.is_empty() {
        return memories.to_vec();
    }
    let active_skills: Vec<&Skill> = skills.iter().filter(|s| s.enabled).collect();
    if active_skills.is_empty() {
        return memories.to_vec();
    }

    memories
        .iter()
        .filter(|mem| {
            let linked = mem.linked_skill_id.trim();
            if !linked.is_empty() && active_skills.iter().any(|s| s.id == linked) {
                return false;
            }
            let norm_content = normalize_whitespace_compact(mem.content.trim());
            let mem_tokens =
                extract_similarity_tokens(&format!("{} {}", mem.title.trim(), mem.content.trim()));
            for sk in &active_skills {
                let norm_inst = normalize_whitespace_compact(&sk.instructions);
                if norm_content.chars().count() >= 12 && norm_inst.contains(&norm_content) {
                    return false;
                }
                if mem_tokens.len() >= 4 {
                    let sk_tokens = extract_similarity_tokens(&format!(
                        "{} {} {}",
                        sk.name, sk.description, sk.instructions
                    ));
                    if !sk_tokens.is_empty() && token_set_overlap(&mem_tokens, &sk_tokens) >= 0.80 {
                        return false;
                    }
                }
            }
            true
        })
        .cloned()
        .collect()
}

#[cfg(test)]
#[path = "vault_tests.rs"]
mod tests;
