//! Cross-topic Unread Meeting Minutes & Verbatim Trigger builder.
//!
//! Models human group-chat catch-up behavior:
//! - Background unread messages since the member's `last_seen_msg_id` (across topics) are scored
//!   by `memory_scorer` (FSRS×Milestone + RRF lexical recall + MMR budget packing) and formatted
//!   as high-density Meeting Minutes (`[MM-DD HH:mm #id] @Speaker: takeaway -> artifacts`).
//!   Short messages (<= 200 chars) stay verbatim so crisp human decisions are never diluted.
//! - The triggering message(s) for this turn are ALWAYS Pinned 100% verbatim with timestamps.

use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

use crate::domain::message::{Attachment, Message};
use crate::domain::milestone::{resolve_message_milestone_delta, RoomMilestone};
use crate::domain::orchestration::memory_scorer::{
    is_chatter_message, rank_and_pack_mmr, MemoryCandidate, MemorySelectionTrace, MemorySignalKind,
    MemoryTier, DEFAULT_MMR_LAMBDA,
};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::shared::text::{clean_short, take_chars};
use crate::shared::time::format_prompt_timestamp;

/// Maximum character length for a background unread message to be kept verbatim as-is.
pub const SHORT_UNREAD_VERBATIM_CHARS: usize = 200;
/// Default character budget for background unread meeting minutes.
pub const UNREAD_MINUTES_BUDGET_CHARS: usize = 6_000;

/// Formatted output ready to embed cleanly into `build_turn_prompt`.
#[derive(Debug, Clone)]
pub struct UnreadContextPlan {
    pub minutes_section: Option<String>,
    pub trigger_section: Option<String>,
    pub trace: MemorySelectionTrace,
}

fn format_speaker(msg: &Message, locale: PromptLocale) -> String {
    let raw = msg.sender_name.trim();
    if msg.sender_type == "user" {
        if raw.is_empty() {
            match locale {
                PromptLocale::ZhCn => "我".to_string(),
                PromptLocale::EnUs => "User".to_string(),
            }
        } else {
            raw.to_string()
        }
    } else if raw.is_empty() {
        match locale {
            PromptLocale::ZhCn => "@成员".to_string(),
            PromptLocale::EnUs => "@Member".to_string(),
        }
    } else {
        format!("@{raw}")
    }
}

/// Canonical single-source message header formatter shared by Meeting Minutes, prompt builders,
/// and room-history MCP tools (`[MM-DD HH:mm #id] @Speaker` or `[MM-DD HH:mm] @Speaker`).
pub fn format_message_header(msg: &Message, include_id: bool, locale: PromptLocale) -> String {
    let ts = format_prompt_timestamp(msg.created_at);
    let speaker = format_speaker(msg, locale);
    match (include_id, ts.is_empty()) {
        (true, true) => format!("[#{}] {speaker}", msg.id),
        (true, false) => format!("[{ts} #{}] {speaker}", msg.id),
        (false, true) => speaker,
        (false, false) => format!("[{ts}] {speaker}"),
    }
}

/// Canonical compact bullet-list transcript formatter shared by Milestone closing summaries
/// and delegate Personal Stage Report generation (single-source summary extraction + code stripping).
pub fn build_compact_transcript(
    msgs: &[Message],
    max_items: usize,
    summary_chars: usize,
    body_chars: usize,
    locale: PromptLocale,
) -> String {
    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };
    msgs.iter()
        .filter(|m| m.sender_type != "system")
        .take(max_items)
        .map(|m| {
            let head = format_message_header(m, true, locale);
            let gist = m
                .meta
                .get("summary")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| take_chars(s, summary_chars))
                .unwrap_or_else(|| clean_short(m.content.trim(), body_chars, code_marker));
            let rdoc_tag = m
                .meta
                .get("room_docs")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let id = item.get("id")?.as_i64().filter(|&n| n > 0)?;
                            let title = item
                                .get("title")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .unwrap_or("");
                            let ver = item.get("version").and_then(|v| v.as_i64()).unwrap_or(1);
                            Some(match locale {
                                PromptLocale::ZhCn => format!("[群文档 #{id}《{}》v{ver}]", take_chars(title, 28)),
                                PromptLocale::EnUs => format!("[Room Doc #{id} \"{}\" v{ver}]", take_chars(title, 28)),
                            })
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if rdoc_tag.is_empty() {
                format!("- {head}: {gist}")
            } else {
                format!("- {head}: {gist} {rdoc_tag}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Format room-scoped documents written/updated in a message as compact handoff pointers
/// so downstream agents immediately know which room doc ID & version to read.
pub fn format_room_docs_inline(
    meta: &Map<String, Value>,
    has_platform_mcp: bool,
    locale: PromptLocale,
) -> String {
    let Some(arr) = meta.get("room_docs").and_then(|v| v.as_array()) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(|v| v.as_i64()).filter(|&n| n > 0) else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let version = item.get("version").and_then(|v| v.as_i64()).unwrap_or(1);
        let action = item
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("created");
        let summary = item
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let line = match (locale, has_platform_mcp) {
            (PromptLocale::ZhCn, true) => {
                let act_label = if action == "updated" { "更新" } else { "新建" };
                let sum_part = if summary.is_empty() {
                    String::new()
                } else {
                    format!("｜摘要：{}", take_chars(summary, 72))
                };
                format!(
                    "[群文档 #{id}《{title}》v{version}（{act_label}）{sum_part}｜调用 read_room_doc([{id}]) 查全文]"
                )
            }
            (PromptLocale::ZhCn, false) => {
                let act_label = if action == "updated" { "更新" } else { "新建" };
                let sum_part = if summary.is_empty() {
                    String::new()
                } else {
                    format!("｜摘要：{}", take_chars(summary, 72))
                };
                format!(
                    "[群文档 #{id}《{title}》v{version}（{act_label}）{sum_part}｜输出 [READ_ROOM_DOC: #{id}] 查全文]"
                )
            }
            (PromptLocale::EnUs, true) => {
                let act_label = if action == "updated" {
                    "updated"
                } else {
                    "created"
                };
                let sum_part = if summary.is_empty() {
                    String::new()
                } else {
                    format!(" | summary: {}", take_chars(summary, 72))
                };
                format!(
                    "[Room Doc #{id} \"{title}\" v{version} ({act_label}){sum_part} | call read_room_doc([{id}]) for full text]"
                )
            }
            (PromptLocale::EnUs, false) => {
                let act_label = if action == "updated" {
                    "updated"
                } else {
                    "created"
                };
                let sum_part = if summary.is_empty() {
                    String::new()
                } else {
                    format!(" | summary: {}", take_chars(summary, 72))
                };
                format!(
                    "[Room Doc #{id} \"{title}\" v{version} ({act_label}){sum_part} | output [READ_ROOM_DOC: #{id}] for full text]"
                )
            }
        };
        parts.push(line);
    }
    parts.join("\n  ")
}

fn format_attachments_inline(attachments: &[Attachment], locale: PromptLocale) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let tag = match locale {
        PromptLocale::ZhCn => "附件",
        PromptLocale::EnUs => "Attachment",
    };
    attachments
        .iter()
        .map(|att| {
            let label = if att.name.is_empty() {
                att.path.as_str()
            } else {
                att.name.as_str()
            };
            format!("[{tag}: {} -> {}]", label, att.path)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Extract structured action/artifact trail (T3-style handoff evidence) from message metadata.
fn extract_artifact_trail(msg: &Message, locale: PromptLocale) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();

    if let Some(status) = msg.meta.get("handoff_status").and_then(|v| v.as_str()) {
        match (locale, status) {
            (PromptLocale::ZhCn, "BLOCK") => tags.push("审查打回 (BLOCK)".to_string()),
            (PromptLocale::EnUs, "BLOCK") => tags.push("Review BLOCK".to_string()),
            (PromptLocale::ZhCn, "APPROVED") => tags.push("审查通过 (APPROVED)".to_string()),
            (PromptLocale::EnUs, "APPROVED") => tags.push("Review APPROVED".to_string()),
            _ => {}
        }
    }

    if let Some(title) = msg
        .meta
        .get("work_order_title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tags.push(match locale {
            PromptLocale::ZhCn => format!("工作台任务「{}」", take_chars(title, 36)),
            PromptLocale::EnUs => format!("Workbench \"{}\"", take_chars(title, 36)),
        });
    } else if let Some(oid) = msg
        .meta
        .get("mcp_work_order_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tags.push(match locale {
            PromptLocale::ZhCn => format!("已发起工单 #{oid}"),
            PromptLocale::EnUs => format!("Launched WorkOrder #{oid}"),
        });
    }

    if msg
        .meta
        .get("work_order_delivery")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || msg.meta.get("work_order_id").is_some()
    {
        if let Some(count) = msg.meta.get("artifact_count").and_then(|v| v.as_u64()) {
            tags.push(match locale {
                PromptLocale::ZhCn => format!("交付产物 {count} 项"),
                PromptLocale::EnUs => format!("Delivered {count} artifact(s)"),
            });
        }
    }

    // Collect referenced/cited/fetched Project Space docs
    let mut doc_ids: Vec<i64> = Vec::new();
    for key in ["cited_docs", "fetched_docs"] {
        if let Some(arr) = msg.meta.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(|v| v.as_i64()) {
                    if !doc_ids.contains(&id) {
                        doc_ids.push(id);
                    }
                }
            }
        }
    }
    if !doc_ids.is_empty() {
        let joined = doc_ids
            .iter()
            .take(4)
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        tags.push(match locale {
            PromptLocale::ZhCn => format!("关联文档 {joined}"),
            PromptLocale::EnUs => format!("Docs {joined}"),
        });
    }

    if let Some(arr) = msg.meta.get("room_docs").and_then(|v| v.as_array()) {
        for item in arr.iter().take(3) {
            let Some(id) = item.get("id").and_then(|v| v.as_i64()).filter(|&n| n > 0) else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            let version = item.get("version").and_then(|v| v.as_i64()).unwrap_or(1);
            tags.push(match locale {
                PromptLocale::ZhCn => {
                    if title.is_empty() {
                        format!("群文档 #{id} v{version}")
                    } else {
                        format!("群文档 #{id}《{}》v{version}", take_chars(title, 24))
                    }
                }
                PromptLocale::EnUs => {
                    if title.is_empty() {
                        format!("Room Doc #{id} v{version}")
                    } else {
                        format!("Room Doc #{id} \"{}\" v{version}", take_chars(title, 24))
                    }
                }
            });
        }
    }

    if let Some(card) = msg.meta.get("handoff_card").and_then(|v| v.as_object()) {
        let task = card
            .get("task")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let targets: Vec<String> = card
            .get("to_names")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .take(3)
                    .map(|n| format!("@{n}"))
                    .collect()
            })
            .unwrap_or_default();
        if !targets.is_empty() {
            let to_str = targets.join(match locale {
                PromptLocale::ZhCn => "、",
                PromptLocale::EnUs => ", ",
            });
            tags.push(match locale {
                PromptLocale::ZhCn => {
                    if task.is_empty() {
                        format!("交接给 {to_str}")
                    } else {
                        format!("交接给 {to_str}：{}", take_chars(task, 36))
                    }
                }
                PromptLocale::EnUs => {
                    if task.is_empty() {
                        format!("Handoff -> {to_str}")
                    } else {
                        format!("Handoff -> {to_str}: {}", take_chars(task, 36))
                    }
                }
            });
        }
    }

    if !msg.attachments.is_empty() {
        let names: Vec<&str> = msg
            .attachments
            .iter()
            .take(3)
            .map(|a| if a.name.is_empty() { a.path.as_str() } else { a.name.as_str() })
            .collect();
        tags.push(match locale {
            PromptLocale::ZhCn => format!("附件：{}", names.join("、")),
            PromptLocale::EnUs => format!("Files: {}", names.join(", ")),
        });
    }

    tags
}

fn classify_message_signal(msg: &Message) -> MemorySignalKind {
    let handoff = msg
        .meta
        .get("handoff_status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let is_work_delivery = msg
        .meta
        .get("work_order_delivery")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || msg.meta.get("work_order_id").is_some()
        || msg.meta.get("mcp_work_order_id").is_some();

    if matches!(handoff, "BLOCK" | "APPROVED") || is_work_delivery {
        return MemorySignalKind::CritiqueOrDelivery;
    }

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
            .unwrap_or(false);
    let has_summary = msg
        .meta
        .get("summary")
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_handoff_card = msg
        .meta
        .get("handoff_card")
        .and_then(|v| v.as_object())
        .is_some();
    if has_docs || has_handoff_card || !msg.attachments.is_empty() || has_summary {
        return MemorySignalKind::ArtifactOrDoc;
    }

    if is_chatter_message(&msg.content) {
        return MemorySignalKind::Chatter;
    }
    MemorySignalKind::Normal
}

/// Format one background message as a concise Meeting Minute line (`DetailedMinute`).
fn format_detailed_minute(msg: &Message, locale: PromptLocale) -> String {
    let header = format_message_header(msg, true, locale);
    let body_trimmed = msg.content.trim();
    let char_count = body_trimmed.chars().count();
    let trail = extract_artifact_trail(msg, locale);
    let (code_marker, colon, sep, pipe, open_p, close_p) = match locale {
        PromptLocale::ZhCn => (" [代码] ", "：", " → ", "｜", "（", "）"),
        PromptLocale::EnUs => (" [code] ", ": ", " -> ", " | ", " (", ")"),
    };

    let core = if char_count <= SHORT_UNREAD_VERBATIM_CHARS && !body_trimmed.is_empty() {
        body_trimmed.replace('\n', " ")
    } else if let Some(sum) = msg
        .meta
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let excerpt = clean_short(body_trimmed, 90, code_marker);
        if excerpt.is_empty() || sum.chars().count() >= 28 {
            sum.to_string()
        } else {
            format!("{sum}{open_p}{excerpt}{close_p}")
        }
    } else {
        clean_short(body_trimmed, 160, code_marker)
    };

    if trail.is_empty() {
        format!("- {header}{colon}{core}")
    } else {
        let joined = trail.join(pipe);
        if core.is_empty() {
            format!("- {header}{colon}[{joined}]")
        } else {
            format!("- {header}{colon}{core}{sep}{joined}")
        }
    }
}

/// Format one medium-priority background message as an ultra-compact 1-line index (`CompactLine`).
fn format_compact_line(msg: &Message, locale: PromptLocale) -> String {
    let header = format_message_header(msg, true, locale);
    let (code_marker, colon, open_p, close_p) = match locale {
        PromptLocale::ZhCn => (" [代码] ", "：", "（", "）"),
        PromptLocale::EnUs => (" [code] ", ": ", " (", ")"),
    };
    let sum = msg
        .meta
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| take_chars(s, 64))
        .unwrap_or_else(|| clean_short(msg.content.trim(), 64, code_marker));
    let trail = extract_artifact_trail(msg, locale);
    if trail.is_empty() {
        format!("- {header}{colon}{sum}")
    } else {
        format!("- {header}{colon}{sum}{open_p}{}{close_p}", trail[0])
    }
}

/// Format one triggering message 100% verbatim with timestamp, attachments, and room doc pointers.
fn format_verbatim_message(msg: &Message, has_platform_mcp: bool, locale: PromptLocale) -> String {
    let header = format_message_header(msg, true, locale);
    let att_text = format_attachments_inline(&msg.attachments, locale);
    let rdoc_text = format_room_docs_inline(&msg.meta, has_platform_mcp, locale);
    let body = msg.content.trim();
    let mut extras: Vec<String> = Vec::new();
    if !att_text.is_empty() {
        extras.push(att_text);
    }
    if !rdoc_text.is_empty() {
        extras.push(rdoc_text);
    }
    let combined = if extras.is_empty() {
        body.to_string()
    } else if body.is_empty() {
        extras.join("\n  ")
    } else {
        format!("{body}\n  {}", extras.join("\n  "))
    };
    format!("{header}: {combined}")
}

/// Identify pinned triggering message IDs for the current turn:
/// 1. Root user message (`trace_id`) if present in this window.
/// 2. Immediate handoff / review trigger (`parent_msg_id`) if present.
/// 3. Latest visible message in the window + same-trace user messages.
fn identify_pinned_trigger_ids(
    filtered: &[&Message],
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
) -> HashSet<i64> {
    let mut pinned_ids: HashSet<i64> = HashSet::new();
    if let Some(tid) = trace_id {
        if filtered.iter().any(|m| m.id == tid) {
            pinned_ids.insert(tid);
        }
    }
    if let Some(pid) = parent_msg_id {
        if filtered.iter().any(|m| m.id == pid) {
            pinned_ids.insert(pid);
        }
    }
    if let Some(last) = filtered.last() {
        pinned_ids.insert(last.id);
        if let Some(tid) = trace_id {
            for m in filtered {
                let msg_tid = m
                    .meta
                    .get("trace_id")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(m.id);
                if m.sender_type == "user" && msg_tid == tid {
                    pinned_ids.insert(m.id);
                }
            }
        }
    }
    pinned_ids
}

/// Canonical trigger query shared by SQLite FTS5 BM25 search (`turn_runner`) and in-memory
/// lexical scoring (`build_unread_context_plan`) so multi-hop handoffs/reviews search on the
/// exact triggering messages rather than only an older user prompt.
pub fn extract_trigger_query(
    visible_messages: &[Message],
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
) -> String {
    let filtered: Vec<&Message> = visible_messages
        .iter()
        .filter(|m| m.sender_type != "system")
        .collect();
    if filtered.is_empty() {
        return String::new();
    }
    let pinned_ids = identify_pinned_trigger_ids(&filtered, trace_id, parent_msg_id);
    filtered
        .iter()
        .filter(|m| pinned_ids.contains(&m.id))
        .map(|m| m.content.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build the structured two-part Unread Meeting Minutes + Verbatim Trigger plan.
///
/// - `visible_messages`: chronological non-system messages loaded for this member (either all
///   unread messages since `last_seen_msg_id`, or recent room messages for a fresh/reset session).
/// - `trace_id` / `parent_msg_id`: identify the exact triggering messages that must stay Pinned
///   100% verbatim so user instructions, code snippets, and immediate handoffs are never lost.
#[allow(clippy::too_many_arguments)]
pub fn build_unread_context_plan(
    visible_messages: &[Message],
    milestones: &[RoomMilestone],
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
    is_resume: bool,
    has_platform_mcp: bool,
    bm25_ranks: &HashMap<i64, usize>,
    now_secs: f64,
    locale: PromptLocale,
) -> UnreadContextPlan {
    let filtered: Vec<&Message> = visible_messages
        .iter()
        .filter(|m| m.sender_type != "system")
        .collect();

    if filtered.is_empty() {
        return UnreadContextPlan {
            minutes_section: None,
            trigger_section: None,
            trace: MemorySelectionTrace {
                budget_limit_chars: UNREAD_MINUTES_BUDGET_CHARS,
                ..Default::default()
            },
        };
    }

    let pinned_ids = identify_pinned_trigger_ids(&filtered, trace_id, parent_msg_id);

    // Extract query text from pinned trigger messages for lexical recall against background unread.
    let query_text: String = filtered
        .iter()
        .filter(|m| pinned_ids.contains(&m.id))
        .map(|m| m.content.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    // Pre-format detailed & compact forms so character budgets are exact.
    let mut detailed_map: HashMap<i64, String> = HashMap::new();
    let mut compact_map: HashMap<i64, String> = HashMap::new();
    let mut candidates: Vec<MemoryCandidate> = Vec::with_capacity(filtered.len());

    for m in &filtered {
        let is_pinned = pinned_ids.contains(&m.id);
        let detailed = format_detailed_minute(m, locale);
        let compact = format_compact_line(m, locale);
        let elapsed_hours = if now_secs > 0.0 && m.created_at > 0.0 {
            ((now_secs - m.created_at) / 3600.0).max(0.0)
        } else {
            0.0
        };
        // Keep similarity text purely topical (summary + message body) without timestamp prefixes
        // or speaker role names so shared hours (`12-23 16:xx`) or role titles (`@设计师`) never
        // cause false lexical matches or inflated MMR similarity.
        let sim_text = match m
            .meta
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(sum) => format!("{sum} {}", take_chars(m.content.trim(), 160)),
            None => take_chars(m.content.trim(), 220),
        };
        candidates.push(MemoryCandidate {
            id: m.id,
            text_for_similarity: sim_text,
            detailed_chars: detailed.chars().count(),
            compact_chars: compact.chars().count(),
            elapsed_hours,
            milestone_delta: resolve_message_milestone_delta(m.id, milestones),
            signal: classify_message_signal(m),
            access_count: 0,
            pinned: is_pinned,
            bm25_rank: bm25_ranks.get(&m.id).copied(),
        });
        detailed_map.insert(m.id, detailed);
        compact_map.insert(m.id, compact);
    }

    let plan = rank_and_pack_mmr(
        &candidates,
        &query_text,
        UNREAD_MINUTES_BUDGET_CHARS,
        DEFAULT_MMR_LAMBDA,
    );
    let tier_map = plan.tier_map();

    // Render selected background minutes in natural chronological order (`id ASC`).
    let mut minute_lines: Vec<String> = Vec::new();
    let mut trigger_blocks: Vec<String> = Vec::new();

    for m in &filtered {
        match tier_map.get(&m.id).copied().unwrap_or(MemoryTier::Cold) {
            MemoryTier::Pinned => {
                trigger_blocks.push(format_verbatim_message(m, has_platform_mcp, locale));
            }
            MemoryTier::DetailedMinute => {
                if let Some(line) = detailed_map.get(&m.id) {
                    minute_lines.push(line.clone());
                }
            }
            MemoryTier::CompactLine => {
                if let Some(line) = compact_map.get(&m.id) {
                    minute_lines.push(line.clone());
                }
            }
            MemoryTier::Cold => {}
        }
    }

    let minutes_section = if minute_lines.is_empty() {
        None
    } else {
        let header = match (locale, is_resume, has_platform_mcp) {
            (PromptLocale::ZhCn, true, true) => {
                "【你上次离开后的群聊会议纪要（背景参考，无需逐条回复；如需某条完整原文可调用 `fetch_message_range` 或 `search_room_history`）】"
            }
            (PromptLocale::ZhCn, true, false) => {
                "【你上次离开后的群聊会议纪要（背景参考，无需逐条回复）】"
            }
            (PromptLocale::ZhCn, false, true) => {
                "【本群近期会议纪要（入群前情参考；如需某条完整原文可调用 `fetch_message_range` 或 `search_room_history`）】"
            }
            (PromptLocale::ZhCn, false, false) => {
                "【本群近期会议纪要（入群前情参考）】"
            }
            (PromptLocale::EnUs, true, true) => {
                "[Prior Unread Group Minutes (context only; call `fetch_message_range` or `search_room_history` if you need verbatim quotes)]"
            }
            (PromptLocale::EnUs, true, false) => {
                "[Prior Unread Group Minutes (context only)]"
            }
            (PromptLocale::EnUs, false, true) => {
                "[Recent Group Minutes (onboarding context; call `fetch_message_range` or `search_room_history` for verbatim history)]"
            }
            (PromptLocale::EnUs, false, false) => "[Recent Group Minutes (onboarding context)]",
        };
        Some(format!("{header}\n{}", minute_lines.join("\n")))
    };

    let trigger_section = if trigger_blocks.is_empty() {
        None
    } else {
        let header = match locale {
            PromptLocale::ZhCn => "【本轮需要你处理的消息（请结合上方纪要直接针对此部分回应）】",
            PromptLocale::EnUs => "[Messages To Handle In This Turn (reply directly to this section)]",
        };
        Some(format!("{header}\n{}", trigger_blocks.join("\n\n")))
    };

    UnreadContextPlan {
        minutes_section,
        trigger_section,
        trace: plan.trace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map};

    fn make_msg(id: i64, sender_type: &str, sender_name: &str, content: &str, created_at: f64) -> Message {
        Message {
            id,
            room_id: "r1".to_string(),
            sender_type: sender_type.to_string(),
            sender_id: sender_name.to_string(),
            sender_name: sender_name.to_string(),
            content: content.to_string(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            meta: Map::new(),
            created_at,
        }
    }

    #[test]
    fn separates_cross_topic_unread_minutes_from_verbatim_trigger() {
        let now = 1_766_500_000.0;
        let mut arch = make_msg(
            102,
            "agent",
            "架构师",
            &"方案详细分析：".repeat(60),
            now - 300.0,
        );
        arch.meta
            .insert("summary".to_string(), json!("敲定 JWT + Refresh Token 鉴权方案"));
        arch.meta
            .insert("cited_docs".to_string(), json!([{ "id": 4, "title": "鉴权设计" }]));

        let mut rev = make_msg(
            103,
            "agent",
            "审查官",
            &"审查发现 Refresh Token 需要单次轮换防重放。".repeat(20),
            now - 180.0,
        );
        rev.meta.insert("handoff_status".to_string(), json!("BLOCK"));
        rev.meta
            .insert("summary".to_string(), json!("Refresh Token 必须单次轮换防重放"));

        let short_confirm = make_msg(104, "user", "老大", "好，就按这个方案定了", now - 60.0);
        let trigger = make_msg(
            105,
            "user",
            "老大",
            "@开发工程师 按上面定的写登录接口，返回 { code: \"AUTH_EXPIRED\" }，别动 user.rs",
            now,
        );

        let plan = build_unread_context_plan(
            &[arch, rev, short_confirm, trigger],
            &[],
            Some(105),
            Some(105),
            true,
            true,
            &HashMap::new(),
            now,
            PromptLocale::ZhCn,
        );

        let minutes = plan.minutes_section.expect("minutes section present");
        let trig = plan.trigger_section.expect("trigger section present");

        // Long prior messages compressed to concise meeting minutes with artifact & verdict trail
        assert!(minutes.contains("#102"));
        assert!(minutes.contains("敲定 JWT + Refresh Token 鉴权方案"));
        assert!(minutes.contains("关联文档 #4"));
        assert!(minutes.contains("#103"));
        assert!(minutes.contains("审查打回 (BLOCK)"));
        // Short decision message kept verbatim
        assert!(minutes.contains("好，就按这个方案定了"));
        // Triggering message kept 100% verbatim
        assert!(trig.contains("#105"));
        assert!(trig.contains("AUTH_EXPIRED"));
        assert!(trig.contains("别动 user.rs"));
        assert!(!minutes.contains("#105"));
    }

    #[test]
    fn en_us_minutes_have_zero_chinese_leakage_and_trigger_query_includes_parent_handoff() {
        let now = 1_766_500_000.0;
        let mut old_user = make_msg(201, "user", "", "Build auth gateway", now - 600.0);
        old_user.meta.insert("trace_id".to_string(), json!(201));

        let mut arch = make_msg(
            202,
            "agent",
            "",
            &format!("Detailed architecture notes with ```rust\nfn main() {{}}\n``` {}", "word ".repeat(60)),
            now - 300.0,
        );
        arch.meta.insert("handoff_status".to_string(), json!("APPROVED"));
        arch.meta
            .insert("cited_docs".to_string(), json!([{ "id": 7, "title": "Auth Spec" }]));

        let rev = make_msg(
            203,
            "agent",
            "Reviewer",
            "BLOCK: fix refresh_token replay window before merge",
            now,
        );

        let msgs = vec![old_user, arch, rev];
        let query = extract_trigger_query(&msgs, Some(201), Some(203));
        assert!(query.contains("Build auth gateway"));
        assert!(query.contains("refresh_token replay window"));

        let plan = build_unread_context_plan(
            &msgs,
            &[],
            Some(201),
            Some(203),
            true,
            true,
            &HashMap::new(),
            now,
            PromptLocale::EnUs,
        );
        let minutes = plan.minutes_section.expect("en-US minutes present");
        assert!(minutes.contains("@Member"));
        assert!(minutes.contains("[code]"));
        assert!(minutes.contains("Review APPROVED | Docs #7"));
        assert!(!minutes.contains("代码"));
        assert!(!minutes.contains('：'));
        assert!(!minutes.contains('｜'));
        assert!(!minutes.contains('（'));
    }

    #[test]
    fn milestone_boundary_downweights_pre_milestone_unread_messages() {
        let now = 1_766_500_000.0;
        let ms = vec![
            RoomMilestone {
                id: "ms_1".to_string(),
                room_id: "r1".to_string(),
                seq: 1,
                title: "阶段1".to_string(),
                start_msg_id: 1,
                end_msg_id: 50,
                summary: "旧阶段1".to_string(),
                deliverables: vec![],
                status: "closed".to_string(),
                access_count: 0,
                created_at: now - 48.0 * 3600.0,
                closed_at: now - 48.0 * 3600.0,
            },
            RoomMilestone {
                id: "ms_2".to_string(),
                room_id: "r1".to_string(),
                seq: 2,
                title: "阶段2".to_string(),
                start_msg_id: 51,
                end_msg_id: 100,
                summary: "旧阶段2".to_string(),
                deliverables: vec![],
                status: "closed".to_string(),
                access_count: 0,
                created_at: now - 12.0 * 3600.0,
                closed_at: now - 12.0 * 3600.0,
            },
        ];

        // Msg #20 belongs to M1 (delta=2 -> gamma^2 = 0.0625 < COLD_ARCHIVE_THRESHOLD),
        // Msg #105 belongs to active M3 (delta=0 -> high retention),
        // Msg #106 is the trigger (Pinned).
        let old_m1 = make_msg(20, "agent", "设计师", "讨论首页按钮圆角细节", now - 3600.0);
        let active_m3 = make_msg(105, "agent", "架构师", "本阶段数据库分片设计已确认", now - 600.0);
        let trigger = make_msg(106, "user", "老大", "@开发 按最新分片设计落表", now);

        let plan = build_unread_context_plan(
            &[old_m1, active_m3, trigger],
            &ms,
            Some(106),
            Some(106),
            true,
            true,
            &HashMap::new(),
            now,
            PromptLocale::ZhCn,
        );
        let minutes = plan.minutes_section.expect("active phase minutes present");
        assert!(minutes.contains("#105"));
        assert!(!minutes.contains("#20"), "2-milestone-old unrelated chatter should be cold-archived");
    }
}
