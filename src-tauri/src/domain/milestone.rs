//! Group chat Milestone (phase boundary) domain entities and pure scoring/summary helpers.
//!
//! Zero IO / SQLite dependencies — 100% unit-testable in memory.
//! - Each closed milestone `M1, M2, ...` seals an inclusive message range `[start_msg_id..=end_msg_id]`.
//! - Current open phase is `current_seq = max_closed_seq + 1` (or `0` when no milestones exist yet).
//! - Any message or closed milestone from an earlier phase automatically gets `delta_m = current_seq - ms.seq`
//!   so `memory_scorer` applies the FSRS × Milestone step decay `gamma^(delta_m)` (`0.25, 0.0625, ...`)
//!   while allowing FTS5 BM25 + RRF to pull relevant historical milestones back on demand.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::domain::message::Message;
use crate::domain::orchestration::memory_scorer::{
    rank_and_pack_mmr, MemoryCandidate, MemorySelectionTrace, MemorySignalKind, MemoryTier,
    DEFAULT_MMR_LAMBDA,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::shared::text::{clean_short, take_chars};

/// Default character budget for scored historical milestone summary cards in a turn prompt.
pub const MILESTONE_CONTEXT_BUDGET_CHARS: usize = 1_800;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoomMilestone {
    pub id: String,
    pub room_id: String,
    pub seq: i32,
    pub title: String,
    pub start_msg_id: i64,
    pub end_msg_id: i64,
    pub summary: String,
    #[serde(default)]
    pub deliverables: Vec<String>,
    pub status: String,
    #[serde(default)]
    pub access_count: i32,
    pub created_at: f64,
    pub closed_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateMilestoneInput {
    pub title: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub end_msg_id: Option<i64>,
    #[serde(default)]
    pub reset_member_sessions: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateMilestoneInput {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub deliverables: Option<Vec<String>>,
}

/// Output of scoring historical milestones against the current turn query and FTS5 BM25 hits.
#[derive(Debug, Clone)]
pub struct MilestoneContextPlan {
    pub section: Option<String>,
    /// Milestone IDs that received a BM25 boost and were recalled into the prompt (for ACT-R access reinforcement).
    pub recalled_milestone_ids: Vec<String>,
    pub trace: MemorySelectionTrace,
}

/// Current active phase sequence number (`0` if no milestone sealed yet; otherwise `max_closed_seq + 1`).
pub fn current_phase_seq(milestones: &[RoomMilestone]) -> u32 {
    let max_seq = milestones
        .iter()
        .filter(|m| m.status == "closed")
        .map(|m| m.seq)
        .max();
    match max_seq {
        Some(s) if s >= 1 => (s + 1) as u32,
        _ => 0,
    }
}

/// Exclusive message ID watermark where the current active phase begins (`0` if no milestone exists).
pub fn active_phase_start_msg_id(milestones: &[RoomMilestone]) -> i64 {
    milestones
        .iter()
        .filter(|m| m.status == "closed")
        .map(|m| m.end_msg_id)
        .max()
        .unwrap_or(0)
}

/// Resolve ALL tasks (`room_milestones`, both `closed` and `active`) touched by a Stage Report.
/// - When `authored_ids` is non-empty, a task matches iff at least one authored message ID falls
///   inside that task's effective span (avoiding false attribution across silent intermediate tasks).
/// - Otherwise falls back to `[start_msg_id..=end_msg_id]` range overlap.
/// - Supports a single Stage Report spanning multiple tasks (e.g. quick pivot from Task A to Task B
///   before the 30m idle timer fires). Returns matched tasks ordered by `seq ASC`.
pub fn resolve_tasks_for_stage_report<'a>(
    start_msg_id: i64,
    end_msg_id: i64,
    authored_ids: &[i64],
    milestones: &'a [RoomMilestone],
) -> Vec<&'a RoomMilestone> {
    if milestones.is_empty() || (end_msg_id <= 0 && authored_ids.is_empty()) {
        return Vec::new();
    }
    let prev_closed_end = active_phase_start_msg_id(milestones);
    let mut sorted: Vec<&'a RoomMilestone> = milestones.iter().collect();
    sorted.sort_by_key(|m| m.seq);

    let mut matched: Vec<&'a RoomMilestone> = Vec::new();
    for ms in sorted {
        let hit = if ms.status == "closed" {
            let lo = ms.start_msg_id.max(1);
            let hi = ms.end_msg_id;
            if hi < lo {
                false
            } else if !authored_ids.is_empty() {
                authored_ids.iter().any(|&id| id >= lo && id <= hi)
            } else {
                start_msg_id <= hi && end_msg_id >= lo
            }
        } else if ms.status == "active" {
            let lo = ms.start_msg_id.max(prev_closed_end + 1).max(1);
            if !authored_ids.is_empty() {
                authored_ids.iter().any(|&id| id >= lo)
            } else {
                end_msg_id >= lo
            }
        } else {
            false
        };
        if hit && !matched.iter().any(|existing| existing.id == ms.id) {
            matched.push(ms);
        }
    }
    matched
}

/// Resolve how many milestones behind the current active phase a given `msg_id` sits (`delta_m >= 0`).
pub fn resolve_message_milestone_delta(msg_id: i64, milestones: &[RoomMilestone]) -> u32 {
    let cur_seq = current_phase_seq(milestones);
    if cur_seq == 0 {
        return 0;
    }
    let active_start = active_phase_start_msg_id(milestones);
    if msg_id > active_start {
        return 0;
    }
    // Find the sealed milestone containing `msg_id` (or the earliest milestone covering up to it).
    for ms in milestones.iter().filter(|m| m.status == "closed") {
        if msg_id >= ms.start_msg_id && msg_id <= ms.end_msg_id {
            return cur_seq.saturating_sub(ms.seq.max(0) as u32).max(1);
        }
    }
    // Fallback for any pre-milestone gap: assign delta relative to the nearest subsequent milestone.
    if let Some(nearest) = milestones
        .iter()
        .filter(|m| m.status == "closed" && msg_id <= m.end_msg_id)
        .min_by_key(|m| m.seq)
    {
        return cur_seq.saturating_sub(nearest.seq.max(0) as u32).max(1);
    }
    cur_seq
}

/// Deterministic zero-LLM milestone closing summary & deliverables extractor.
/// Used immediately upon sealing a milestone (and kept as fallback if async Admin LLM refinement fails).
pub fn build_rule_based_milestone_summary(
    messages: &[Message],
    title: &str,
    locale: PromptLocale,
) -> (String, Vec<String>) {
    let mut deliverables: Vec<String> = Vec::new();
    let mut push_deliv = |item: String| {
        let clean = item.trim().to_string();
        if !clean.is_empty() && !deliverables.contains(&clean) && deliverables.len() < 10 {
            deliverables.push(clean);
        }
    };

    let mut highlights: Vec<String> = Vec::new();
    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };

    for m in messages {
        if m.sender_type == "system" {
            // Capture delivered Workbench work orders from system notices
            if m.meta.get("work_milestone").and_then(|v| v.as_str()) == Some("delivered") {
                if let Some(t) = m
                    .meta
                    .get("sys_params")
                    .and_then(|v| v.get("title"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    push_deliv(match locale {
                        PromptLocale::ZhCn => format!("工单交付：{}", take_chars(t, 48)),
                        PromptLocale::EnUs => format!("Delivered: {}", take_chars(t, 48)),
                    });
                }
            }
            continue;
        }

        if let Some(wt) = m
            .meta
            .get("work_order_title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            push_deliv(take_chars(wt, 48));
        }

        for key in ["cited_docs", "fetched_docs"] {
            if let Some(arr) = m.meta.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(id) = item.get("id").and_then(|v| v.as_i64()) {
                        let doc_title = item
                            .get("title")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        let tag = if doc_title.is_empty() {
                            format!("Doc #{id}")
                        } else {
                            format!("Doc #{id} {}", take_chars(doc_title, 28))
                        };
                        push_deliv(tag);
                    }
                }
            }
        }

        let summary = m
            .meta
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let handoff = m
            .meta
            .get("handoff_status")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let is_work_conclusion = m
            .meta
            .get("is_work_conclusion")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if let Some(s) = summary {
            let entry = match locale {
                PromptLocale::ZhCn => format!("{}：{}", m.sender_name, take_chars(s, 72)),
                PromptLocale::EnUs => format!("{}: {}", m.sender_name, take_chars(s, 72)),
            };
            highlights.push(entry);
        } else if is_work_conclusion || matches!(handoff, "APPROVED" | "BLOCK") {
            let short = clean_short(m.content.trim(), 72, code_marker);
            if !short.is_empty() {
                let entry = match locale {
                    PromptLocale::ZhCn => format!("{}：{}", m.sender_name, short),
                    PromptLocale::EnUs => format!("{}: {}", m.sender_name, short),
                };
                highlights.push(entry);
            }
        }
    }

    // Keep the last 4 most consequential highlights (deduplicated) so closing decisions surface cleanly.
    let mut selected: Vec<String> = Vec::new();
    for line in highlights.into_iter().rev() {
        if !selected.contains(&line) {
            selected.push(line);
        }
        if selected.len() >= 4 {
            break;
        }
    }
    selected.reverse();

    // If no explicit summaries existed, pull concise excerpts from the last 2 visible messages.
    if selected.is_empty() {
        for m in messages
            .iter()
            .filter(|m| m.sender_type != "system")
            .rev()
            .take(2)
        {
            let short = clean_short(m.content.trim(), 80, code_marker);
            if !short.is_empty() {
                selected.push(match locale {
                    PromptLocale::ZhCn => format!("{}：{}", m.sender_name, short),
                    PromptLocale::EnUs => format!("{}: {}", m.sender_name, short),
                });
            }
        }
        selected.reverse();
    }

    let summary_text = if selected.is_empty() {
        match locale {
            PromptLocale::ZhCn => format!("阶段「{}」已封口结项。", title.trim()),
            PromptLocale::EnUs => format!("Phase \"{}\" sealed and closed.", title.trim()),
        }
    } else {
        let sep = match locale {
            PromptLocale::ZhCn => "；",
            PromptLocale::EnUs => "; ",
        };
        selected.join(sep)
    };

    (take_chars(&summary_text, 420), deliverables)
}

/// Build the scored Historical Milestones prompt section via `memory_scorer` (FSRS×Milestone + BM25 RRF + MMR).
///
/// - Milestones naturally decay by `gamma^(delta_m)` (`0.25`, `0.0625`, ...) as new phases begin.
/// - If any FTS5 BM25 hit in `bm25_ranks` falls inside `[ms.start_msg_id..=ms.end_msg_id]`, that milestone
///   inherits the strongest matching BM25 rank so RRF pulls it back into `DetailedMinute` automatically.
#[allow(clippy::too_many_arguments)]
pub fn build_milestone_context_section(
    milestones: &[RoomMilestone],
    query: &str,
    bm25_ranks: &HashMap<i64, usize>,
    now_secs: f64,
    has_platform_mcp: bool,
    phase_just_switched: bool,
    locale: PromptLocale,
) -> MilestoneContextPlan {
    let closed: Vec<&RoomMilestone> = milestones
        .iter()
        .filter(|m| m.status == "closed")
        .collect();

    if closed.is_empty() {
        return MilestoneContextPlan {
            section: None,
            recalled_milestone_ids: Vec::new(),
            trace: MemorySelectionTrace {
                budget_limit_chars: MILESTONE_CONTEXT_BUDGET_CHARS,
                ..Default::default()
            },
        };
    }

    let cur_seq = current_phase_seq(milestones);
    let mut detailed_map: HashMap<i64, String> = HashMap::new();
    let mut compact_map: HashMap<i64, String> = HashMap::new();
    let mut id_by_seq: HashMap<i64, String> = HashMap::new();
    let mut bm25_matched_seqs: HashMap<i64, usize> = HashMap::new();
    let mut candidates: Vec<MemoryCandidate> = Vec::with_capacity(closed.len());

    for ms in &closed {
        let key = ms.seq as i64;
        id_by_seq.insert(key, ms.id.clone());

        // Best FTS5 BM25 rank among messages falling inside this closed milestone's range.
        let best_bm25 = bm25_ranks
            .iter()
            .filter(|(&msg_id, _)| msg_id >= ms.start_msg_id && msg_id <= ms.end_msg_id)
            .map(|(_, &rank)| rank)
            .min();
        if let Some(rank) = best_bm25 {
            bm25_matched_seqs.insert(key, rank);
        }

        let range_tag = if ms.start_msg_id > 0 && ms.end_msg_id >= ms.start_msg_id {
            format!("#{}~#{}", ms.start_msg_id, ms.end_msg_id)
        } else {
            format!("#{}", ms.end_msg_id)
        };

        let deliv_suffix = if ms.deliverables.is_empty() {
            String::new()
        } else {
            let joined = ms.deliverables.iter().take(4).cloned().collect::<Vec<_>>().join(
                match locale {
                    PromptLocale::ZhCn => "、",
                    PromptLocale::EnUs => ", ",
                },
            );
            match locale {
                PromptLocale::ZhCn => format!(" → 产物：{joined}"),
                PromptLocale::EnUs => format!(" -> Deliverables: {joined}"),
            }
        };

        let summary_clean = if ms.summary.trim().is_empty() {
            match locale {
                PromptLocale::ZhCn => "（无详细结项摘要）".to_string(),
                PromptLocale::EnUs => "(no closing summary)".to_string(),
            }
        } else {
            take_chars(ms.summary.trim(), 280)
        };

        let detailed = match locale {
            PromptLocale::ZhCn => format!(
                "- [M{}「{}」· {}] {}{}",
                ms.seq, ms.title, range_tag, summary_clean, deliv_suffix
            ),
            PromptLocale::EnUs => format!(
                "- [M{} \"{}\" | {}] {}{}",
                ms.seq, ms.title, range_tag, summary_clean, deliv_suffix
            ),
        };
        let compact = match locale {
            PromptLocale::ZhCn => format!(
                "- [M{}「{}」· {}] {}",
                ms.seq,
                ms.title,
                range_tag,
                take_chars(&summary_clean, 80)
            ),
            PromptLocale::EnUs => format!(
                "- [M{} \"{}\" | {}] {}",
                ms.seq,
                ms.title,
                range_tag,
                take_chars(&summary_clean, 80)
            ),
        };

        let elapsed_hours = if now_secs > 0.0 && ms.closed_at > 0.0 {
            ((now_secs - ms.closed_at) / 3600.0).max(0.0)
        } else {
            0.0
        };
        let delta_m = cur_seq.saturating_sub(ms.seq.max(0) as u32).max(1);

        candidates.push(MemoryCandidate {
            id: key,
            text_for_similarity: format!(
                "{} {} {}",
                ms.title,
                ms.summary,
                ms.deliverables.join(" ")
            ),
            detailed_chars: detailed.chars().count(),
            compact_chars: compact.chars().count(),
            elapsed_hours,
            milestone_delta: delta_m,
            signal: MemorySignalKind::EpisodicRecord,
            access_count: ms.access_count.max(0) as u32,
            // Pin only the single most recently closed milestone on an explicit phase switch turn
            // so teammates immediately receive the clean handoff into the new phase.
            pinned: phase_just_switched && delta_m == 1,
            bm25_rank: best_bm25,
        });
        detailed_map.insert(key, detailed);
        compact_map.insert(key, compact);
    }

    let plan = rank_and_pack_mmr(
        &candidates,
        query,
        MILESTONE_CONTEXT_BUDGET_CHARS,
        DEFAULT_MMR_LAMBDA,
    );
    let tier_map = plan.tier_map();

    let mut lines: Vec<String> = Vec::new();
    let mut recalled_milestone_ids: Vec<String> = Vec::new();

    for ms in &closed {
        let key = ms.seq as i64;
        let tier = tier_map.get(&key).copied().unwrap_or(MemoryTier::Cold);
        match tier {
            MemoryTier::Pinned | MemoryTier::DetailedMinute => {
                if let Some(line) = detailed_map.get(&key) {
                    lines.push(line.clone());
                }
                if bm25_matched_seqs.contains_key(&key) {
                    if let Some(id) = id_by_seq.get(&key) {
                        recalled_milestone_ids.push(id.clone());
                    }
                }
            }
            MemoryTier::CompactLine => {
                if let Some(line) = compact_map.get(&key) {
                    lines.push(line.clone());
                }
                if bm25_matched_seqs.contains_key(&key) {
                    if let Some(id) = id_by_seq.get(&key) {
                        recalled_milestone_ids.push(id.clone());
                    }
                }
            }
            MemoryTier::Cold => {}
        }
    }

    let section = if lines.is_empty() {
        None
    } else {
        let latest = closed.last();
        let header = match (locale, phase_just_switched, has_platform_mcp) {
            (PromptLocale::ZhCn, true, true) => format!(
                "【阶段切换与历史里程碑结项纪要（已进入新阶段 M{}；旧里程碑结论权重已自动降权，若与当前阶段冲突一律以当前阶段最新决定为准；如需回溯某阶段原文请用 `fetch_message_range` 或 `search_room_history`）】",
                cur_seq
            ),
            (PromptLocale::ZhCn, true, false) => format!(
                "【阶段切换与历史里程碑结项纪要（已进入新阶段 M{}；旧里程碑结论权重已自动降权，若与当前阶段冲突一律以当前阶段最新决定为准）】",
                cur_seq
            ),
            (PromptLocale::ZhCn, false, true) => format!(
                "【历史里程碑结项纪要（当前处于阶段 M{}；仅作背景参考，若与当前阶段冲突以当前阶段为准；如需回溯请按 #区间 调用 `fetch_message_range`）】",
                cur_seq
            ),
            (PromptLocale::ZhCn, false, false) => format!(
                "【历史里程碑结项纪要（当前处于阶段 M{}；仅作背景参考，若与当前阶段冲突以当前阶段为准）】",
                cur_seq
            ),
            (PromptLocale::EnUs, true, true) => format!(
                "[Phase Transition & Closed Milestones (now in Phase M{}; prior phases are down-weighted and current-phase decisions always override conflicts; use `fetch_message_range` or `search_room_history` to inspect verbatim ranges)]",
                cur_seq
            ),
            (PromptLocale::EnUs, true, false) => format!(
                "[Phase Transition & Closed Milestones (now in Phase M{}; prior phases are down-weighted and current-phase decisions always override conflicts)]",
                cur_seq
            ),
            (PromptLocale::EnUs, false, true) => format!(
                "[Closed Milestone Summaries (active Phase M{}; background only — current phase overrides conflicts; call `fetch_message_range` by #range when verbatim detail is needed)]",
                cur_seq
            ),
            (PromptLocale::EnUs, false, false) => format!(
                "[Closed Milestone Summaries (active Phase M{}; background only — current phase overrides conflicts)]",
                cur_seq
            ),
        };
        let mut body = format!("{header}\n{}", lines.join("\n"));
        if phase_just_switched {
            if let Some(last_ms) = latest {
                let notice = match locale {
                    PromptLocale::ZhCn => format!(
                        "（注：M{}「{}」已在 #{} 封口结项，当前请聚焦 M{} 新阶段目标。）",
                        last_ms.seq, last_ms.title, last_ms.end_msg_id, cur_seq
                    ),
                    PromptLocale::EnUs => format!(
                        "(Note: M{} \"{}\" closed at #{}; focus on the new Phase M{} goals.)",
                        last_ms.seq, last_ms.title, last_ms.end_msg_id, cur_seq
                    ),
                };
                body.push('\n');
                body.push_str(&notice);
            }
        }
        Some(body)
    };

    MilestoneContextPlan {
        section,
        recalled_milestone_ids,
        trace: plan.trace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map};

    fn sample_ms(seq: i32, title: &str, start: i64, end: i64, summary: &str, closed_at: f64) -> RoomMilestone {
        RoomMilestone {
            id: format!("ms_{seq}"),
            room_id: "r1".to_string(),
            seq,
            title: title.to_string(),
            start_msg_id: start,
            end_msg_id: end,
            summary: summary.to_string(),
            deliverables: vec![],
            status: "closed".to_string(),
            access_count: 0,
            created_at: closed_at,
            closed_at,
        }
    }

    #[test]
    fn milestone_delta_and_active_boundary_compute_accurately() {
        let now = 1_766_500_000.0;
        let ms = vec![
            sample_ms(1, "鉴权基础", 1, 50, "完成 JWT 签发", now - 72.0 * 3600.0),
            sample_ms(2, "代理内核", 51, 120, "完成流式转发", now - 24.0 * 3600.0),
        ];

        assert_eq!(current_phase_seq(&ms), 3);
        assert_eq!(active_phase_start_msg_id(&ms), 120);
        // Active phase messages (#121+) have delta 0
        assert_eq!(resolve_message_milestone_delta(121, &ms), 0);
        // M2 messages (#51..=120) have delta 1 (3 - 2)
        assert_eq!(resolve_message_milestone_delta(88, &ms), 1);
        // M1 messages (#1..=50) have delta 2 (3 - 1)
        assert_eq!(resolve_message_milestone_delta(20, &ms), 2);
    }

    #[test]
    fn old_milestone_drops_to_cold_unless_recalled_by_bm25_rrf() {
        let now = 1_766_500_000.0;
        let ms = vec![
            sample_ms(1, "M1 支付网关", 1, 40, "敲定 Stripe 回调签名校验与幂等重放防护", now - 200.0 * 3600.0),
            sample_ms(2, "M2 通知中心", 41, 90, "完成邮件模板与飞书推送适配", now - 24.0 * 3600.0),
        ];

        // Unrelated query: M1 (delta=2, gamma^2=0.0625) is filtered to Cold (0 bytes), M2 stays CompactLine
        let plan_unrelated = build_milestone_context_section(
            &ms,
            "给前端加个暗黑模式切换开关",
            &HashMap::new(),
            now,
            true,
            false,
            PromptLocale::ZhCn,
        );
        let text_unrelated = plan_unrelated.section.unwrap_or_default();
        assert!(!text_unrelated.contains("M1"), "old unrelated M1 should drop to cold: {text_unrelated}");
        assert!(text_unrelated.contains("M2"), "recent M2 should stay as compact summary");

        // Query hitting message #18 inside M1 via FTS5 BM25 rank #1 pulls M1 back with #1~#40 anchor!
        let mut bm25 = HashMap::new();
        bm25.insert(18, 1);
        let plan_recalled = build_milestone_context_section(
            &ms,
            "复用之前 Stripe 回调签名校验逻辑",
            &bm25,
            now,
            true,
            false,
            PromptLocale::ZhCn,
        );
        let text_recalled = plan_recalled.section.expect("recalled section present");
        assert!(text_recalled.contains("M1"));
        assert!(text_recalled.contains("#1~#40"));
        assert!(plan_recalled.recalled_milestone_ids.contains(&"ms_1".to_string()));
    }

    #[test]
    fn rule_based_milestone_summary_extracts_summaries_and_deliverables() {
        let mut m1 = Message {
            id: 10,
            room_id: "r1".to_string(),
            sender_type: "agent".to_string(),
            sender_id: "arch".to_string(),
            sender_name: "架构师".to_string(),
            content: "详细分析".to_string(),
            attachments: vec![],
            mentions: vec![],
            meta: Map::new(),
            created_at: 100.0,
        };
        m1.meta.insert("summary".to_string(), json!("确定采用 SQLite FTS5 trigram 索引"));
        m1.meta.insert("cited_docs".to_string(), json!([{ "id": 3, "title": "检索架构" }]));

        let mut m2 = Message {
            id: 11,
            room_id: "r1".to_string(),
            sender_type: "system".to_string(),
            sender_id: "work".to_string(),
            sender_name: "WorkOrder".to_string(),
            content: "[delivered] 实现 FTS5".to_string(),
            attachments: vec![],
            mentions: vec![],
            meta: Map::new(),
            created_at: 110.0,
        };
        m2.meta.insert("work_milestone".to_string(), json!("delivered"));
        m2.meta.insert("sys_params".to_string(), json!({ "title": "实现 FTS5 索引" }));

        let (summary, deliverables) =
            build_rule_based_milestone_summary(&[m1, m2], "第一阶段检索底座", PromptLocale::ZhCn);
        assert!(summary.contains("确定采用 SQLite FTS5 trigram 索引"));
        assert!(deliverables.iter().any(|d| d.contains("Doc #3")));
        assert!(deliverables.iter().any(|d| d.contains("实现 FTS5 索引")));
    }

    #[test]
    fn resolve_tasks_for_stage_report_handles_multi_task_span_and_skips_silent_middle() {
        let mut t1 = sample_ms(1, "设计接口安全加解密方案", 107, 110, "完成加密前提梳理", 100.0);
        t1.status = "closed".to_string();
        let mut t2 = sample_ms(2, "临时小任务", 111, 114, "短暂插曲", 200.0);
        t2.status = "closed".to_string();
        let mut t3 = sample_ms(3, "建立接口接收数据模型", 115, 0, "", 0.0);
        t3.status = "active".to_string();
        let tasks = vec![t1, t2, t3];

        // Quick pivot A -> B before 30m idle report: authored in T1 (#109) and T3 (#116), silent in T2.
        let matched = resolve_tasks_for_stage_report(107, 118, &[109, 116], &tasks);
        let ids: Vec<&str> = matched.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["ms_1", "ms_3"]);

        // Span across adjacent closed T1 + closed T2 + active T3
        let all_three = resolve_tasks_for_stage_report(107, 118, &[109, 112, 116], &tasks);
        let ids3: Vec<&str> = all_three.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids3, vec!["ms_1", "ms_2", "ms_3"]);

        // Purely inside T1 must not leak into T2 or active T3
        let only_t1 = resolve_tasks_for_stage_report(107, 110, &[109], &tasks);
        assert_eq!(only_t1.len(), 1);
        assert_eq!(only_t1[0].id, "ms_1");
    }
}
