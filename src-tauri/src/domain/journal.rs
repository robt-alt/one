//! Personal Stage Report (`阶段报告`) & Weekly Rollup (`周报`) domain entities and pure rules.
//!
//! Zero IO / SQLite dependencies — 100% unit-testable in memory.
//! Covers:
//! - Structured `AgentJournal` (`kind = "stage" | "weekly"`) with `[start_msg_id..=end_msg_id]` anchors
//! - Min-Activity Guard (skips trivial <80-char acknowledgements with 0 CLI calls)
//! - Zero-LLM Similarity Pre-Check & Range Extension (powered by `text_similarity` Containment + Dice)
//! - Deterministic rule-based report builder & LLM JSON output parser (forward-compatible with Phase 4 `critique_lessons`)
//! - ISO week rollup aggregator & fresh/rolled-over session handover prompt builder

use chrono::{DateTime, Datelike, Local, NaiveDate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;

use crate::domain::message::Message;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room_doc::RoomDoc;
use crate::domain::orchestration::text_similarity::{
    extract_similarity_tokens, token_set_containment, token_set_dice,
};
use crate::shared::text::{clean_short, take_chars};

/// Minimum authored text characters in a quiet window to justify generating a Stage Report
/// when there are no structural artifacts (work deliveries, docs, review verdicts, attachments).
pub const MIN_STAGE_ACTIVITY_CHARS: usize = 80;

/// Maximum authored text characters in a follow-up window eligible for zero-LLM range extension
/// (larger follow-up blocks indicate substantial new work and should produce a fresh report).
pub const MAX_RANGE_EXTENSION_CHARS: usize = 600;

/// Containment threshold (`|new ∩ prev| / |new|`) to treat a short follow-up window as a direct
/// continuation of the member's previous same-day, same-milestone Stage Report.
pub const STAGE_EXTENSION_CONTAINMENT_THRESHOLD: f64 = 0.55;

/// Sørensen–Dice threshold for equal-length follow-up continuation detection.
pub const STAGE_EXTENSION_DICE_THRESHOLD: f64 = 0.45;

/// Auto-rollover threshold for long-lived group CLI sessions (Plan 1A).
pub const AUTO_ROLLOVER_TURN_THRESHOLD: i64 = 25;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentJournal {
    pub id: String,
    pub room_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub role_key: String,
    /// `"stage"` or `"weekly"`
    pub kind: String,
    /// `"YYYY-MM-DD"` for stage reports, `"YYYY-Www"` for weekly rollups
    pub period_key: String,
    pub start_msg_id: i64,
    pub end_msg_id: i64,
    pub milestone_id: String,
    #[serde(default)]
    pub milestone_ids: Vec<String>,
    #[serde(default)]
    pub room_doc_ids: Vec<i64>,
    pub milestone_seq: i32,
    pub summary: String,
    pub responsibilities: String,
    #[serde(default)]
    pub deliverables: Vec<String>,
    pub open_items: String,
    #[serde(default)]
    pub source_stage_ids: Vec<String>,
    /// `"self_fork"` | `"self_session"` | `"peer_fallback"` | `"admin_fallback"` | `"rule_fallback"`
    pub author_mode: String,
    pub author_agent_name: String,
    #[serde(default)]
    pub access_count: i32,
    pub created_at: f64,
    pub updated_at: f64,
}

impl AgentJournal {
    /// Canonical list of all task/milestone IDs linked to this journal (preserving order, deduplicated).
    pub fn effective_milestone_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in &self.milestone_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        let primary = self.milestone_id.trim();
        if !primary.is_empty() && !out.iter().any(|x| x == primary) {
            out.push(primary.to_string());
        }
        out
    }
}

/// Optional lesson extracted piggyback-style inside a Stage Report (consumed in Phase 4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PiggybackLesson {
    pub title: String,
    pub content: String,
}

/// Parsed structured draft produced by a CLI turn (or deterministic rule builder).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StageReportDraft {
    pub summary: String,
    pub responsibilities: String,
    pub deliverables: Vec<String>,
    pub open_items: String,
    pub critique_lessons: Vec<PiggybackLesson>,
}

static EXPLICIT_ROOM_DOC_REF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:(?:群?文档|方案|设计|报告|契约|room\s*doc|doc)\s*#(\d+)|#(\d+)\s+v\d+)")
        .unwrap()
});

/// Extract unique positive room-document IDs created, revised, read, or handed off by/to
/// `agent_id` inside a stage window (`meta.room_docs`, `meta.fetched_room_docs`, and
/// `meta.handoff_card.room_docs`).
pub fn extract_room_doc_ids_for_journal(agent_id: &str, window_msgs: &[Message]) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::new();
    let mut push_id = |id: i64| {
        if id > 0 && !ids.contains(&id) {
            ids.push(id);
        }
    };
    for m in window_msgs.iter().filter(|m| m.sender_type == "agent") {
        let is_author = m.sender_id == agent_id;
        if is_author {
            for key in ["room_docs", "fetched_room_docs"] {
                if let Some(arr) = m.meta.get(key).and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|v| v.as_i64()) {
                            push_id(id);
                        }
                    }
                }
            }
        }
        if let Some(card) = m.meta.get("handoff_card").and_then(|v| v.as_object()) {
            let targets_agent = card
                .get("to_agent_ids")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(agent_id)));
            if is_author || targets_agent {
                if let Some(arr) = card.get("room_docs").and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(id) = item.get("id").and_then(|v| v.as_i64()) {
                            push_id(id);
                        }
                    }
                }
            }
        }
    }
    ids
}

/// Enrich journal room-doc IDs against actual room documents in the same room via:
/// 1. `doc.source_msg_id` matching an authored message in this stage window;
/// 2. `doc.author_agent_id == agent_id` whose `created_at`/`updated_at` falls in the authored window;
/// 3. Explicit doc citations (`方案 #3`, `文档 #3`, `#3 v2`, or exact `《doc.title》`) in the
///    agent's window messages or generated report texts.
pub fn match_room_doc_ids_for_stage(
    agent_id: &str,
    window_msgs: &[Message],
    authored_ids: &[i64],
    room_docs: &[RoomDoc],
    extra_texts: &[&str],
) -> Vec<i64> {
    let mut ids = extract_room_doc_ids_for_journal(agent_id, window_msgs);
    if room_docs.is_empty() {
        return ids;
    }

    let valid_ids: HashSet<i64> = room_docs.iter().map(|d| d.id).collect();
    let authored_msgs: Vec<&Message> = window_msgs
        .iter()
        .filter(|m| m.sender_type == "agent" && m.sender_id == agent_id)
        .collect();
    let (min_ts, max_ts) = authored_msgs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), m| {
        (lo.min(m.created_at), hi.max(m.created_at))
    });
    let has_ts_window = min_ts.is_finite() && max_ts.is_finite();

    for doc in room_docs {
        if ids.contains(&doc.id) {
            continue;
        }
        let by_source_msg = doc
            .source_msg_id
            .is_some_and(|src_id| authored_ids.contains(&src_id));
        let by_author_window = has_ts_window
            && !doc.author_agent_id.is_empty()
            && doc.author_agent_id == agent_id
            && ((doc.created_at >= min_ts - 10.0 && doc.created_at <= max_ts + 10.0)
                || (doc.updated_at >= min_ts - 10.0 && doc.updated_at <= max_ts + 10.0));
        if by_source_msg || by_author_window {
            ids.push(doc.id);
        }
    }

    let mut scan_texts: Vec<&str> = authored_msgs.iter().map(|m| m.content.as_str()).collect();
    scan_texts.extend_from_slice(extra_texts);
    for text in scan_texts {
        if text.trim().is_empty() {
            continue;
        }
        for caps in EXPLICIT_ROOM_DOC_REF_RE.captures_iter(text) {
            let num = caps.get(1).or_else(|| caps.get(2)).and_then(|m| m.as_str().parse::<i64>().ok());
            if let Some(did) = num {
                if valid_ids.contains(&did) && !ids.contains(&did) {
                    ids.push(did);
                }
            }
        }
        for doc in room_docs {
            if ids.contains(&doc.id) {
                continue;
            }
            let title = doc.title.trim();
            if title.chars().count() < 4 {
                continue;
            }
            let zh_ref = format!("《{title}》");
            if text.contains(&zh_ref) {
                ids.push(doc.id);
            }
        }
    }

    ids
}

/// Format an epoch timestamp as local calendar day key `YYYY-MM-DD`.
pub fn local_day_key(epoch_secs: f64) -> String {
    let dt = DateTime::from_timestamp(epoch_secs.floor() as i64, 0)
        .map(|u| u.with_timezone(&Local))
        .unwrap_or_else(Local::now);
    dt.format("%Y-%m-%d").to_string()
}

/// Format an epoch timestamp as local ISO-8601 week key `YYYY-Www`.
pub fn local_iso_week_key(epoch_secs: f64) -> String {
    let dt = DateTime::from_timestamp(epoch_secs.floor() as i64, 0)
        .map(|u| u.with_timezone(&Local))
        .unwrap_or_else(Local::now);
    let iso = dt.iso_week();
    format!("{:04}-W{:02}", iso.year(), iso.week())
}

/// Convert a `YYYY-MM-DD` calendar day key into its ISO-8601 week key `YYYY-Www`.
pub fn day_key_to_iso_week(day_key: &str) -> Option<String> {
    let date = NaiveDate::parse_from_str(day_key.trim(), "%Y-%m-%d").ok()?;
    let iso = date.iso_week();
    Some(format!("{:04}-W{:02}", iso.year(), iso.week()))
}

fn has_structural_work_signal(msg: &Message) -> bool {
    let is_work = msg
        .meta
        .get("is_work_conclusion")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || msg.meta.get("work_order_id").is_some()
        || msg.meta.get("mcp_work_order_id").is_some();
    let handoff = msg
        .meta
        .get("handoff_status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let has_docs = msg
        .meta
        .get("cited_docs")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false)
        || msg
            .meta
            .get("fetched_docs")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
        || msg
            .meta
            .get("room_docs")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
        || msg
            .meta
            .get("fetched_room_docs")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false);
    is_work || matches!(handoff, "APPROVED" | "BLOCK") || has_docs || !msg.attachments.is_empty()
}

/// Guard #4: Min-Activity Guard.
/// Returns `true` only if `agent_id` performed substantive work in `window_msgs`
/// (prevents burning a CLI call on a single short "收到/好的" acknowledgement).
pub fn passes_min_activity_guard(agent_id: &str, window_msgs: &[Message]) -> bool {
    let authored: Vec<&Message> = window_msgs
        .iter()
        .filter(|m| m.sender_type == "agent" && m.sender_id == agent_id)
        .collect();
    if authored.is_empty() {
        return false;
    }
    if authored.iter().any(|m| has_structural_work_signal(m)) {
        return true;
    }
    let total_chars: usize = authored.iter().map(|m| m.content.trim().chars().count()).sum();
    authored.len() >= 2 || total_chars >= MIN_STAGE_ACTIVITY_CHARS
}

/// Guard #5: Zero-LLM Similarity Pre-Check & Range Extension.
/// Returns `true` when `window_msgs` is a low-delta continuation of `prev_stage` in the exact same
/// milestone phase & calendar day (zero new deliverables/verdicts/docs, and high prose containment/Dice),
/// so the scheduler can simply extend `prev_stage.end_msg_id` with **0 CLI calls**.
pub fn should_extend_previous_stage_report(
    agent_id: &str,
    window_msgs: &[Message],
    prev_stage: &AgentJournal,
    current_milestone_seq: i32,
    current_day_key: &str,
) -> bool {
    if prev_stage.kind != "stage"
        || prev_stage.milestone_seq != current_milestone_seq
        || prev_stage.period_key != current_day_key
    {
        return false;
    }

    let authored: Vec<&Message> = window_msgs
        .iter()
        .filter(|m| m.sender_type == "agent" && m.sender_id == agent_id)
        .collect();
    if authored.is_empty() {
        return false;
    }

    // Hard force-new barriers: any work delivery, review verdict, cited doc, attachment, or large output
    // must always trigger a dedicated Stage Report.
    if authored.iter().any(|m| has_structural_work_signal(m)) {
        return false;
    }
    let total_chars: usize = authored.iter().map(|m| m.content.trim().chars().count()).sum();
    if total_chars > MAX_RANGE_EXTENSION_CHARS {
        return false;
    }

    let new_prose: String = authored
        .iter()
        .map(|m| {
            let sum = m
                .meta
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if sum.is_empty() {
                m.content.trim().to_string()
            } else {
                format!("{sum} {}", m.content.trim())
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let prev_prose = format!(
        "{}\n{}\n{}\n{}",
        prev_stage.summary,
        prev_stage.responsibilities,
        prev_stage.deliverables.join(" "),
        prev_stage.open_items
    );

    let new_tokens = extract_similarity_tokens(&new_prose);
    let prev_tokens = extract_similarity_tokens(&prev_prose);
    if new_tokens.len() < 3 || prev_tokens.len() < 3 {
        return false;
    }

    let containment = token_set_containment(&new_tokens, &prev_tokens);
    let dice = token_set_dice(&new_tokens, &prev_tokens);
    containment >= STAGE_EXTENSION_CONTAINMENT_THRESHOLD || dice >= STAGE_EXTENSION_DICE_THRESHOLD
}

/// Deterministic zero-LLM structured Stage Report extractor (used as ultimate safety net).
pub fn build_rule_based_stage_report(
    agent_id: &str,
    role_label: &str,
    window_msgs: &[Message],
    locale: PromptLocale,
) -> StageReportDraft {
    let authored: Vec<&Message> = window_msgs
        .iter()
        .filter(|m| m.sender_type == "agent" && m.sender_id == agent_id)
        .collect();

    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };

    let mut summary_items: Vec<String> = Vec::new();
    let mut deliverables: Vec<String> = Vec::new();
    let mut open_notes: Vec<String> = Vec::new();

    for m in &authored {
        if let Some(s) = m
            .meta
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            summary_items.push(take_chars(s, 100));
        } else {
            let short = clean_short(m.content.trim(), 110, code_marker);
            if !short.is_empty() {
                summary_items.push(short);
            }
        }

        if let Some(wt) = m
            .meta
            .get("work_order_title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let tag = take_chars(wt, 50);
            if !deliverables.contains(&tag) && deliverables.len() < 8 {
                deliverables.push(tag);
            }
        }
        for key in ["cited_docs", "fetched_docs"] {
            if let Some(arr) = m.meta.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(id) = item.get("id").and_then(|v| v.as_i64()) {
                        let title = item
                            .get("title")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        let tag = if title.is_empty() {
                            format!("Doc #{id}")
                        } else {
                            format!("Doc #{id} {}", take_chars(title, 28))
                        };
                        if !deliverables.contains(&tag) && deliverables.len() < 8 {
                            deliverables.push(tag);
                        }
                    }
                }
            }
        }
        if let Some(arr) = m.meta.get("room_docs").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(|v| v.as_i64()).filter(|&n| n > 0) {
                    let title = item
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("");
                    let tag = match locale {
                        PromptLocale::ZhCn => {
                            if title.is_empty() {
                                format!("群文档 #{id}")
                            } else {
                                format!("群文档 #{id}《{}》", take_chars(title, 24))
                            }
                        }
                        PromptLocale::EnUs => {
                            if title.is_empty() {
                                format!("Room Doc #{id}")
                            } else {
                                format!("Room Doc #{id} \"{}\"", take_chars(title, 24))
                            }
                        }
                    };
                    if !deliverables.contains(&tag) && deliverables.len() < 8 {
                        deliverables.push(tag);
                    }
                }
            }
        }
        if let Some(hint) = m
            .meta
            .get("next_hint")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            open_notes.push(take_chars(hint, 80));
        }
    }

    let mut dedup_summary = Vec::new();
    for item in summary_items.into_iter().rev() {
        if !dedup_summary.contains(&item) {
            dedup_summary.push(item);
        }
        if dedup_summary.len() >= 4 {
            break;
        }
    }
    dedup_summary.reverse();

    let sep = match locale {
        PromptLocale::ZhCn => "；",
        PromptLocale::EnUs => "; ",
    };
    let summary = if dedup_summary.is_empty() {
        match locale {
            PromptLocale::ZhCn => "完成本阶段群内协作讨论与任务推进。".to_string(),
            PromptLocale::EnUs => "Completed stage collaboration and task updates.".to_string(),
        }
    } else {
        take_chars(&dedup_summary.join(sep), 360)
    };

    let responsibilities = if role_label.trim().is_empty() {
        match locale {
            PromptLocale::ZhCn => "参与本阶段讨论并承担对应模块推进".to_string(),
            PromptLocale::EnUs => "Contributed to stage execution and coordination".to_string(),
        }
    } else {
        match locale {
            PromptLocale::ZhCn => format!("负责「{}」相关方案推进与交付核验", role_label.trim()),
            PromptLocale::EnUs => format!("Owned \"{}\" analysis, execution, and verification", role_label.trim()),
        }
    };

    let open_items = open_notes
        .into_iter()
        .last()
        .unwrap_or_default();

    StageReportDraft {
        summary,
        responsibilities,
        deliverables,
        open_items,
        critique_lessons: Vec::new(),
    }
}

/// Parse structured JSON output returned by a Stage Report CLI turn, falling back to plain prose cleanly.
pub fn parse_stage_report_output(raw: &str, fallback_role: &str) -> Option<StageReportDraft> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Extract the outermost JSON object if wrapped in markdown fences or prose.
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&trimmed[start..=end]) {
                let summary = val
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !summary.is_empty() {
                    let responsibilities = val
                        .get("responsibilities")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(fallback_role);
                    let deliverables: Vec<String> = val
                        .get("deliverables")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| item.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .take(8)
                                .map(|s| take_chars(s, 72))
                                .collect()
                        })
                        .unwrap_or_default();
                    let open_items = val
                        .get("open_items")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("");
                    let critique_lessons: Vec<PiggybackLesson> = val
                        .get("critique_lessons")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    let t = item.get("title").and_then(|v| v.as_str())?.trim();
                                    let c = item.get("content").and_then(|v| v.as_str())?.trim();
                                    if t.is_empty() || c.is_empty() {
                                        None
                                    } else {
                                        Some(PiggybackLesson {
                                            title: take_chars(t, 80),
                                            content: take_chars(c, 400),
                                        })
                                    }
                                })
                                .take(3)
                                .collect()
                        })
                        .unwrap_or_default();

                    return Some(StageReportDraft {
                        summary: take_chars(summary, 420),
                        responsibilities: take_chars(responsibilities, 200),
                        deliverables,
                        open_items: take_chars(open_items, 240),
                        critique_lessons,
                    });
                }
            }
        }
    }

    // Plain-text fallback when a CLI returned concise prose without JSON braces
    if trimmed.chars().count() >= 15 {
        return Some(StageReportDraft {
            summary: take_chars(trimmed, 420),
            responsibilities: take_chars(fallback_role, 200),
            deliverables: Vec::new(),
            open_items: String::new(),
            critique_lessons: Vec::new(),
        });
    }
    None
}

/// Aggregate multiple `kind = "stage"` reports in the same ISO week into a Weekly Rollup draft.
pub fn build_weekly_rollup_draft(
    stages: &[AgentJournal],
    week_key: &str,
    locale: PromptLocale,
) -> Option<(i64, i64, Vec<String>, StageReportDraft)> {
    if stages.is_empty() {
        return None;
    }
    let min_start = stages
        .iter()
        .map(|s| s.start_msg_id)
        .filter(|&id| id > 0)
        .min()
        .unwrap_or(0);
    let max_end = stages.iter().map(|s| s.end_msg_id).max().unwrap_or(0);
    let source_ids: Vec<String> = stages.iter().map(|s| s.id.clone()).collect();

    let mut deliverables: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut latest_resp = String::new();
    let mut latest_open = String::new();

    for st in stages {
        if !st.responsibilities.trim().is_empty() {
            latest_resp = st.responsibilities.trim().to_string();
        }
        if !st.open_items.trim().is_empty() {
            latest_open = st.open_items.trim().to_string();
        }
        for d in &st.deliverables {
            if !deliverables.contains(d) && deliverables.len() < 12 {
                deliverables.push(d.clone());
            }
        }
        let range = if st.start_msg_id > 0 && st.end_msg_id >= st.start_msg_id {
            format!("#{}~#{}", st.start_msg_id, st.end_msg_id)
        } else {
            format!("#{}", st.end_msg_id)
        };
        lines.push(format!(
            "[{} · {}] {}",
            st.period_key,
            range,
            take_chars(st.summary.trim(), 120)
        ));
    }

    let summary = match locale {
        PromptLocale::ZhCn => format!(
            "本周（{}）共完成 {} 份阶段沉淀：\n{}",
            week_key,
            stages.len(),
            lines.join("\n")
        ),
        PromptLocale::EnUs => format!(
            "Weekly rollup ({}, {} stage report(s)):\n{}",
            week_key,
            stages.len(),
            lines.join("\n")
        ),
    };

    Some((
        min_start,
        max_end,
        source_ids,
        StageReportDraft {
            summary: take_chars(&summary, 900),
            responsibilities: latest_resp,
            deliverables,
            open_items: latest_open,
            critique_lessons: Vec::new(),
        },
    ))
}

/// Format chronological Stage Reports from one ISO week into a compact structured digest
/// fed into the LLM weekly distillation prompt (much cheaper and cleaner than raw chat logs).
pub fn format_stages_for_weekly_prompt(stages: &[AgentJournal], locale: PromptLocale) -> String {
    let mut blocks: Vec<String> = Vec::with_capacity(stages.len());
    for (idx, st) in stages.iter().enumerate() {
        let range = if st.start_msg_id > 0 && st.end_msg_id >= st.start_msg_id {
            format!("#{}~#{}", st.start_msg_id, st.end_msg_id)
        } else {
            format!("#{}", st.end_msg_id)
        };
        let mut lines = vec![format!(
            "{}. [{} · {}] {}",
            idx + 1,
            st.period_key,
            range,
            st.summary.trim()
        )];
        if !st.responsibilities.trim().is_empty() {
            let label = match locale {
                PromptLocale::ZhCn => "职责",
                PromptLocale::EnUs => "Scope",
            };
            lines.push(format!("   {label}: {}", take_chars(st.responsibilities.trim(), 120)));
        }
        if !st.deliverables.is_empty() {
            let label = match locale {
                PromptLocale::ZhCn => "产物",
                PromptLocale::EnUs => "Deliverables",
            };
            lines.push(format!("   {label}: {}", st.deliverables.join(", ")));
        }
        if !st.open_items.trim().is_empty() {
            let label = match locale {
                PromptLocale::ZhCn => "待跟进",
                PromptLocale::EnUs => "Open",
            };
            lines.push(format!("   {label}: {}", take_chars(st.open_items.trim(), 180)));
        }
        blocks.push(lines.join("\n"));
    }
    take_chars(&blocks.join("\n\n"), 4800)
}

/// Tiered memory deduplication shared by session handover and MCP `list_journals`:
/// - **Current ISO week**: prefer granular `stage` reports; suppress any overlapping current-week
///   `weekly` rollup so the exact same week's work is never injected twice.
/// - **Completed past ISO weeks** (`week < current_week_key`): prefer the compressed `weekly`
///   rollup and collapse its superseded individual `stage` reports (agents can still drill into
///   `source_stage_ids` via `read_journal`). If a past week has no weekly rollup (e.g. only 1
///   stage report that week), keep its `stage` report intact.
pub fn select_tiered_journals_for_recall(
    journals: &[AgentJournal],
    current_week_key: &str,
    max_items: usize,
) -> Vec<AgentJournal> {
    if journals.is_empty() || max_items == 0 {
        return Vec::new();
    }
    let mut past_weekly_buckets: HashSet<(&str, &str)> = HashSet::new();
    let mut covered_past_stage_ids: HashSet<&str> = HashSet::new();
    let mut current_week_stage_agents: HashSet<&str> = HashSet::new();

    for j in journals {
        if j.kind == "weekly" {
            if !j.period_key.is_empty() && j.period_key.as_str() < current_week_key {
                past_weekly_buckets.insert((j.agent_id.as_str(), j.period_key.as_str()));
                for sid in &j.source_stage_ids {
                    covered_past_stage_ids.insert(sid.as_str());
                }
            }
        } else if let Some(wk) = day_key_to_iso_week(&j.period_key) {
            if wk == current_week_key {
                current_week_stage_agents.insert(j.agent_id.as_str());
            }
        }
    }

    let mut out = Vec::with_capacity(max_items.min(journals.len()));
    for j in journals {
        if out.len() >= max_items {
            break;
        }
        if j.kind == "weekly" {
            if j.period_key == current_week_key
                && current_week_stage_agents.contains(j.agent_id.as_str())
            {
                continue;
            }
            out.push(j.clone());
        } else {
            let is_covered_past_stage = covered_past_stage_ids.contains(j.id.as_str())
                || day_key_to_iso_week(&j.period_key)
                    .map(|wk| {
                        wk.as_str() < current_week_key
                            && past_weekly_buckets.contains(&(j.agent_id.as_str(), wk.as_str()))
                    })
                    .unwrap_or(false);
            if is_covered_past_stage {
                continue;
            }
            out.push(j.clone());
        }
    }
    out
}

/// Format an agent's recent personal Stage Reports / Weekly Rollup for seamless handover into a
/// fresh or rolled-over CLI session (Plan 1A).
pub fn build_journal_handover_section(
    journals: &[AgentJournal],
    has_platform_mcp: bool,
    locale: PromptLocale,
) -> Option<String> {
    if journals.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    for j in journals.iter().take(3) {
        let kind_label = match (locale, j.kind.as_str()) {
            (PromptLocale::ZhCn, "weekly") => "周报",
            (PromptLocale::ZhCn, _) => "阶段报告",
            (PromptLocale::EnUs, "weekly") => "Weekly Rollup",
            (PromptLocale::EnUs, _) => "Stage Report",
        };
        let range = if j.start_msg_id > 0 && j.end_msg_id >= j.start_msg_id {
            format!("#{}~#{}", j.start_msg_id, j.end_msg_id)
        } else {
            format!("#{}", j.end_msg_id)
        };
        let deliv = if j.deliverables.is_empty() {
            String::new()
        } else {
            let joined = j.deliverables.iter().take(4).cloned().collect::<Vec<_>>().join(
                match locale {
                    PromptLocale::ZhCn => "、",
                    PromptLocale::EnUs => ", ",
                },
            );
            match locale {
                PromptLocale::ZhCn => format!("｜产物：{joined}"),
                PromptLocale::EnUs => format!(" | Deliverables: {joined}"),
            }
        };
        let rdocs = if j.room_doc_ids.is_empty() {
            String::new()
        } else {
            let joined = j
                .room_doc_ids
                .iter()
                .take(4)
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join(match locale {
                    PromptLocale::ZhCn => "、",
                    PromptLocale::EnUs => ", ",
                });
            match locale {
                PromptLocale::ZhCn => format!("｜群文档：{joined}"),
                PromptLocale::EnUs => format!(" | Room Docs: {joined}"),
            }
        };
        let open = if j.open_items.trim().is_empty() {
            String::new()
        } else {
            match locale {
                PromptLocale::ZhCn => format!("｜待跟进：{}", take_chars(j.open_items.trim(), 80)),
                PromptLocale::EnUs => format!(" | Open: {}", take_chars(j.open_items.trim(), 80)),
            }
        };
        lines.push(format!(
            "- [{} {} · {} · {}] {}{}{}{}",
            kind_label,
            j.period_key,
            range,
            j.id,
            take_chars(j.summary.trim(), 220),
            deliv,
            rdocs,
            open
        ));
    }

    let header = match (locale, has_platform_mcp) {
        (PromptLocale::ZhCn, true) => {
            "【你近期在本群的个人阶段报告 / 周报（换新会话衔接记忆；如需完整细节或对应消息原文，可通过 One 平台 MCP 按编号调阅）】"
        }
        (PromptLocale::ZhCn, false) => "【你近期在本群的个人阶段报告 / 周报（换新会话衔接记忆）】",
        (PromptLocale::EnUs, true) => {
            "[Your Recent Personal Stage Reports / Weekly Rollup (session continuity; fetch full details or message ranges via One Platform MCP if needed)]"
        }
        (PromptLocale::EnUs, false) => {
            "[Your Recent Personal Stage Reports / Weekly Rollup (session continuity)]"
        }
    };
    Some(format!("{header}\n{}", lines.join("\n")))
}

/// Format main-group Stage Reports / Weekly Rollups explicitly shared read-only by the Role Lead
/// into a child Role Huddle (strictly filtering linked room doc IDs to Lead-authorized docs).
pub fn build_huddle_shared_journals_section(
    journals: &[AgentJournal],
    allowed_room_doc_ids: &[i64],
    has_platform_mcp: bool,
    locale: PromptLocale,
) -> Option<String> {
    if journals.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    for j in journals.iter().take(6) {
        let kind_label = match (locale, j.kind.as_str()) {
            (PromptLocale::ZhCn, "weekly") => "周报",
            (PromptLocale::ZhCn, _) => "阶段报告",
            (PromptLocale::EnUs, "weekly") => "Weekly Rollup",
            (PromptLocale::EnUs, _) => "Stage Report",
        };
        let author = if j.agent_name.trim().is_empty() {
            j.agent_id.as_str()
        } else {
            j.agent_name.trim()
        };
        let deliv = if j.deliverables.is_empty() {
            String::new()
        } else {
            let joined = j.deliverables.iter().take(4).cloned().collect::<Vec<_>>().join(
                match locale {
                    PromptLocale::ZhCn => "、",
                    PromptLocale::EnUs => ", ",
                },
            );
            match locale {
                PromptLocale::ZhCn => format!("｜产物：{joined}"),
                PromptLocale::EnUs => format!(" | Deliverables: {joined}"),
            }
        };
        let visible_docs: Vec<String> = j
            .room_doc_ids
            .iter()
            .filter(|id| allowed_room_doc_ids.contains(id))
            .take(4)
            .map(|id| format!("#{id}"))
            .collect();
        let rdocs = if visible_docs.is_empty() {
            String::new()
        } else {
            let joined = visible_docs.join(match locale {
                PromptLocale::ZhCn => "、",
                PromptLocale::EnUs => ", ",
            });
            match locale {
                PromptLocale::ZhCn => format!("｜关联授权群文档：{joined}"),
                PromptLocale::EnUs => format!(" | Shared Docs: {joined}"),
            }
        };
        let open = if j.open_items.trim().is_empty() {
            String::new()
        } else {
            match locale {
                PromptLocale::ZhCn => format!("｜待跟进：{}", take_chars(j.open_items.trim(), 80)),
                PromptLocale::EnUs => format!(" | Open: {}", take_chars(j.open_items.trim(), 80)),
            }
        };
        lines.push(format!(
            "- [{} @{} · {} · {}] {}{}{}{}",
            kind_label,
            author,
            j.period_key,
            j.id,
            take_chars(j.summary.trim(), 220),
            deliv,
            rdocs,
            open
        ));
    }

    let header = match (locale, has_platform_mcp) {
        (PromptLocale::ZhCn, true) => {
            "【主骨干共享的主群阶段报告（只读｜仅限本小群授权范围；如需完整详情可通过 One 平台 MCP 按编号调阅）】"
        }
        (PromptLocale::ZhCn, false) => "【主骨干共享的主群阶段报告（只读｜仅限本小群授权范围）】",
        (PromptLocale::EnUs, true) => {
            "[Lead-Shared Main-Group Stage Reports (Read-Only | Authorized Huddle Scope; fetch full details by ID via One Platform MCP if needed)]"
        }
        (PromptLocale::EnUs, false) => {
            "[Lead-Shared Main-Group Stage Reports (Read-Only | Authorized Huddle Scope)]"
        }
    };
    Some(format!("{header}\n{}", lines.join("\n")))
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
