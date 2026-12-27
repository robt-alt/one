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
use crate::domain::milestone::{
    active_phase_start_msg_id, resolve_message_milestone_delta, RoomMilestone,
};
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
/// Tighter character budget for background unread minutes when an incoming Handoff Task Card
/// already distills the assigned task and deliverables.
pub const HANDOFF_UNREAD_MINUTES_BUDGET_CHARS: usize = 1_500;
/// Maximum number of non-pinned background minute lines included alongside an incoming Handoff Card.
pub const HANDOFF_UNREAD_MINUTES_MAX_ITEMS: usize = 8;

/// Packing policy for background unread Meeting Minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnreadMinutesMode {
    /// Standard group-chat catch-up (6,000-char budget, full detailed/compact mix).
    #[default]
    Standard,
    /// Incoming Handoff Task Card mode: strictly scoped to the current active goal phase,
    /// capped at 1,500 chars / 8 background items, preserving same-trace messages, human
    /// decisions, and self-completed Workbench/Huddle memories while compressing other
    /// teammate chatter to single-line <=64-char summaries.
    HandoffCompact,
}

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
                    "[群文档 #{id}《{title}》v{version}（{act_label}）{sum_part}｜可通过 One 平台 MCP 查全文]"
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
                    "[Room Doc #{id} \"{title}\" v{version} ({act_label}){sum_part} | readable via One Platform MCP]"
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
        || msg
            .meta
            .get("is_huddle_conclusion")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelfEphemeralMemoryKind {
    Workbench,
    Huddle,
}

fn detect_self_ephemeral_memory(
    msg: &Message,
    viewer_agent_id: Option<&str>,
) -> Option<SelfEphemeralMemoryKind> {
    let viewer = viewer_agent_id.map(str::trim).filter(|s| !s.is_empty())?;
    let is_work = msg
        .meta
        .get("is_work_conclusion")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if is_work {
        let matched = msg.sender_id.trim() == viewer
            || msg
                .meta
                .get("work_executor_ids")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| arr.iter().filter_map(|v| v.as_str()).any(|id| id.trim() == viewer));
        if matched {
            return Some(SelfEphemeralMemoryKind::Workbench);
        }
    }
    let is_huddle = msg
        .meta
        .get("is_huddle_conclusion")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if is_huddle {
        let matched = msg.sender_id.trim() == viewer
            || msg
                .meta
                .get("huddle_participant_ids")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| arr.iter().filter_map(|v| v.as_str()).any(|id| id.trim() == viewer));
        if matched {
            return Some(SelfEphemeralMemoryKind::Huddle);
        }
    }
    None
}

fn format_self_ephemeral_memory_line(
    msg: &Message,
    kind: SelfEphemeralMemoryKind,
    max_digest_chars: usize,
    locale: PromptLocale,
) -> String {
    let ts = format_prompt_timestamp(msg.created_at);
    let id_tag = if ts.is_empty() {
        format!("[#{}]", msg.id)
    } else {
        format!("[{ts} #{}]", msg.id)
    };
    let (title_key, digest_key) = match kind {
        SelfEphemeralMemoryKind::Workbench => ("work_order_title", "work_self_digest"),
        SelfEphemeralMemoryKind::Huddle => ("huddle_title", "huddle_self_digest"),
    };
    let title = msg
        .meta
        .get(title_key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| take_chars(s, 38))
        .unwrap_or_default();
    let code_marker = match locale {
        PromptLocale::ZhCn => " [代码] ",
        PromptLocale::EnUs => " [code] ",
    };
    let digest = msg
        .meta
        .get(digest_key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| take_chars(s, max_digest_chars))
        .unwrap_or_else(|| clean_short(msg.content.trim(), max_digest_chars, code_marker));
    let rdoc_trail: Vec<String> = extract_artifact_trail(msg, locale)
        .into_iter()
        .filter(|t| t.starts_with("群文档") || t.starts_with("Room Doc"))
        .collect();
    let label = match (kind, locale, title.is_empty()) {
        (SelfEphemeralMemoryKind::Workbench, PromptLocale::ZhCn, false) => {
            format!("【你刚在工作台完成的任务记忆 · 「{title}」】")
        }
        (SelfEphemeralMemoryKind::Workbench, PromptLocale::ZhCn, true) => {
            "【你刚在工作台完成的任务记忆】".to_string()
        }
        (SelfEphemeralMemoryKind::Workbench, PromptLocale::EnUs, false) => {
            format!("[Your Completed Workbench Memory · \"{title}\"] ")
        }
        (SelfEphemeralMemoryKind::Workbench, PromptLocale::EnUs, true) => {
            "[Your Completed Workbench Memory] ".to_string()
        }
        (SelfEphemeralMemoryKind::Huddle, PromptLocale::ZhCn, false) => {
            format!("【你刚在小群对齐的讨论记忆 · 「{title}」】")
        }
        (SelfEphemeralMemoryKind::Huddle, PromptLocale::ZhCn, true) => {
            "【你刚在小群对齐的讨论记忆】".to_string()
        }
        (SelfEphemeralMemoryKind::Huddle, PromptLocale::EnUs, false) => {
            format!("[Your Completed Huddle Memory · \"{title}\"] ")
        }
        (SelfEphemeralMemoryKind::Huddle, PromptLocale::EnUs, true) => {
            "[Your Completed Huddle Memory] ".to_string()
        }
    };
    if rdoc_trail.is_empty() {
        format!("- {id_tag} {label}{digest}")
    } else {
        let sep = match locale {
            PromptLocale::ZhCn => " → ",
            PromptLocale::EnUs => " -> ",
        };
        format!("- {id_tag} {label}{digest}{sep}{}", rdoc_trail.join(" | "))
    }
}

/// Format one background message as a concise Meeting Minute line (`DetailedMinute`).
fn format_detailed_minute(
    msg: &Message,
    viewer_agent_id: Option<&str>,
    locale: PromptLocale,
) -> String {
    if let Some(kind) = detect_self_ephemeral_memory(msg, viewer_agent_id) {
        return format_self_ephemeral_memory_line(msg, kind, 680, locale);
    }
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
fn format_compact_line(
    msg: &Message,
    viewer_agent_id: Option<&str>,
    locale: PromptLocale,
) -> String {
    if let Some(kind) = detect_self_ephemeral_memory(msg, viewer_agent_id) {
        return format_self_ephemeral_memory_line(msg, kind, 220, locale);
    }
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

/// Build the structured two-part Unread Meeting Minutes + Verbatim Trigger plan using the
/// standard 6,000-char group-chat catch-up budget.
#[allow(clippy::too_many_arguments)]
pub fn build_unread_context_plan(
    visible_messages: &[Message],
    milestones: &[RoomMilestone],
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
    viewer_agent_id: Option<&str>,
    is_resume: bool,
    has_platform_mcp: bool,
    bm25_ranks: &HashMap<i64, usize>,
    now_secs: f64,
    locale: PromptLocale,
) -> UnreadContextPlan {
    build_unread_context_plan_with_mode(
        visible_messages,
        milestones,
        trace_id,
        parent_msg_id,
        viewer_agent_id,
        is_resume,
        has_platform_mcp,
        bm25_ranks,
        now_secs,
        UnreadMinutesMode::Standard,
        locale,
    )
}

/// Build the structured two-part Unread Meeting Minutes + Verbatim Trigger plan with an explicit
/// packing mode (`Standard` vs `HandoffCompact`).
///
/// - `visible_messages`: chronological non-system messages loaded for this member (either all
///   unread messages since `last_seen_msg_id.max(active_start_id)`, or recent room messages for a
///   fresh/reset session).
/// - `trace_id` / `parent_msg_id`: identify the exact triggering messages that must stay Pinned
///   100% verbatim so user instructions, code snippets, and immediate handoffs are never lost.
#[allow(clippy::too_many_arguments)]
pub fn build_unread_context_plan_with_mode(
    visible_messages: &[Message],
    milestones: &[RoomMilestone],
    trace_id: Option<i64>,
    parent_msg_id: Option<i64>,
    viewer_agent_id: Option<&str>,
    is_resume: bool,
    has_platform_mcp: bool,
    bm25_ranks: &HashMap<i64, usize>,
    now_secs: f64,
    mode: UnreadMinutesMode,
    locale: PromptLocale,
) -> UnreadContextPlan {
    let budget_limit = match mode {
        UnreadMinutesMode::Standard => UNREAD_MINUTES_BUDGET_CHARS,
        UnreadMinutesMode::HandoffCompact => HANDOFF_UNREAD_MINUTES_BUDGET_CHARS,
    };
    let filtered: Vec<&Message> = visible_messages
        .iter()
        .filter(|m| m.sender_type != "system")
        .collect();

    if filtered.is_empty() {
        return UnreadContextPlan {
            minutes_section: None,
            trigger_section: None,
            trace: MemorySelectionTrace {
                budget_limit_chars: budget_limit,
                ..Default::default()
            },
        };
    }

    let pinned_ids = identify_pinned_trigger_ids(&filtered, trace_id, parent_msg_id);
    let active_start_id = active_phase_start_msg_id(milestones);
    let is_handoff_compact = mode == UnreadMinutesMode::HandoffCompact;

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
    let mut handoff_priority_ids: HashSet<i64> = HashSet::new();
    let mut candidates: Vec<MemoryCandidate> = Vec::with_capacity(filtered.len());

    for m in &filtered {
        let is_pinned = pinned_ids.contains(&m.id);
        let msg_tid = m
            .meta
            .get("trace_id")
            .and_then(|v| v.as_i64())
            .unwrap_or(m.id);
        let is_same_trace = trace_id.is_some_and(|tid| msg_tid == tid);
        let is_user_msg = m.sender_type == "user";
        let is_self_memory = detect_self_ephemeral_memory(m, viewer_agent_id).is_some();

        if is_handoff_compact && !is_pinned {
            // Hard active-goal boundary: never pull archived previous-goal chatter into a handoff turn.
            if active_start_id > 0 && m.id <= active_start_id {
                continue;
            }
            // Drop low-signal cross-trace chatter ("好的"/"ok") outright when a Handoff Card is present.
            if !is_same_trace && !is_user_msg && !is_self_memory && is_chatter_message(&m.content) {
                continue;
            }
        }

        let compact = format_compact_line(m, viewer_agent_id, locale);
        let detailed = if is_handoff_compact && !is_pinned && !is_same_trace && !is_user_msg && !is_self_memory {
            // Compress other teammates' cross-trace discussion into 1-line <=64-char summaries.
            compact.clone()
        } else {
            format_detailed_minute(m, viewer_agent_id, locale)
        };
        if is_handoff_compact && !is_pinned && (is_same_trace || is_user_msg || is_self_memory) {
            handoff_priority_ids.insert(m.id);
        }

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
        let mut signal = classify_message_signal(m);
        if is_handoff_compact && !is_pinned && (is_same_trace || is_user_msg || is_self_memory) {
            // Ensure same-trace steps, human decisions, and self-memory outrank older peer chatter.
            signal = MemorySignalKind::CritiqueOrDelivery;
        }
        candidates.push(MemoryCandidate {
            id: m.id,
            text_for_similarity: sim_text,
            detailed_chars: detailed.chars().count(),
            compact_chars: compact.chars().count(),
            elapsed_hours,
            milestone_delta: resolve_message_milestone_delta(m.id, milestones),
            signal,
            access_count: 0,
            pinned: is_pinned,
            bm25_rank: bm25_ranks.get(&m.id).copied(),
        });
        detailed_map.insert(m.id, detailed);
        compact_map.insert(m.id, compact);
    }

    let mut plan = rank_and_pack_mmr(
        &candidates,
        &query_text,
        budget_limit,
        DEFAULT_MMR_LAMBDA,
    );
    let mut tier_map = plan.tier_map();

    // Enforce hard max background line count in HandoffCompact mode so even ultra-short messages
    // stay concise while prioritizing same-trace context, human decisions, and highest-scored items.
    if is_handoff_compact {
        let mut selected_bg: Vec<(bool, f64, i64)> = plan
            .decisions
            .iter()
            .filter(|d| matches!(d.tier, MemoryTier::DetailedMinute | MemoryTier::CompactLine))
            .map(|d| (handoff_priority_ids.contains(&d.id), d.final_score, d.id))
            .collect();
        if selected_bg.len() > HANDOFF_UNREAD_MINUTES_MAX_ITEMS {
            selected_bg.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
                    .then_with(|| b.2.cmp(&a.2))
            });
            let keep_ids: HashSet<i64> = selected_bg
                .into_iter()
                .take(HANDOFF_UNREAD_MINUTES_MAX_ITEMS)
                .map(|(_, _, id)| id)
                .collect();
            let mut detailed_count = 0usize;
            let mut compact_count = 0usize;
            let mut cold_count = 0usize;
            let mut budget_used = 0usize;
            for d in &mut plan.decisions {
                match d.tier {
                    MemoryTier::Pinned => {}
                    MemoryTier::DetailedMinute => {
                        if keep_ids.contains(&d.id) {
                            detailed_count += 1;
                            budget_used += detailed_map
                                .get(&d.id)
                                .map(|s| s.chars().count())
                                .unwrap_or(0);
                        } else {
                            d.tier = MemoryTier::Cold;
                            tier_map.insert(d.id, MemoryTier::Cold);
                            cold_count += 1;
                        }
                    }
                    MemoryTier::CompactLine => {
                        if keep_ids.contains(&d.id) {
                            compact_count += 1;
                            budget_used += compact_map
                                .get(&d.id)
                                .map(|s| s.chars().count())
                                .unwrap_or(0);
                        } else {
                            d.tier = MemoryTier::Cold;
                            tier_map.insert(d.id, MemoryTier::Cold);
                            cold_count += 1;
                        }
                    }
                    MemoryTier::Cold => {
                        cold_count += 1;
                    }
                }
            }
            plan.trace.detailed_count = detailed_count;
            plan.trace.compact_count = compact_count;
            plan.trace.cold_count = cold_count;
            plan.trace.budget_used_chars = budget_used;
        }
    }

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
        let header = if is_handoff_compact {
            match (locale, has_platform_mcp) {
                (PromptLocale::ZhCn, true) => {
                    "【当前目标前情概览（仅列关键脉络；具体任务见下方交接任务卡，如需某条原文可通过 One 平台 MCP 检索）】"
                }
                (PromptLocale::ZhCn, false) => {
                    "【当前目标前情概览（仅列关键脉络；具体任务见下方交接任务卡）】"
                }
                (PromptLocale::EnUs, true) => {
                    "[Current Goal Context Overview (high-level only; see Handoff Card below, or use One Platform MCP for verbatim quotes)]"
                }
                (PromptLocale::EnUs, false) => {
                    "[Current Goal Context Overview (high-level only; see Handoff Card below)]"
                }
            }
        } else {
            match (locale, is_resume, has_platform_mcp) {
                (PromptLocale::ZhCn, true, true) => {
                    "【你上次离开后的群聊会议纪要（背景参考，无需逐条回复；如需某条完整原文可通过 One 平台 MCP 检索或调阅历史消息）】"
                }
                (PromptLocale::ZhCn, true, false) => {
                    "【你上次离开后的群聊会议纪要（背景参考，无需逐条回复）】"
                }
                (PromptLocale::ZhCn, false, true) => {
                    "【本群近期会议纪要（入群前情参考；如需某条完整原文可通过 One 平台 MCP 检索或调阅历史消息）】"
                }
                (PromptLocale::ZhCn, false, false) => {
                    "【本群近期会议纪要（入群前情参考）】"
                }
                (PromptLocale::EnUs, true, true) => {
                    "[Prior Unread Group Minutes (context only; use One Platform MCP history tools if you need verbatim quotes)]"
                }
                (PromptLocale::EnUs, true, false) => {
                    "[Prior Unread Group Minutes (context only)]"
                }
                (PromptLocale::EnUs, false, true) => {
                    "[Recent Group Minutes (onboarding context; use One Platform MCP history tools for verbatim history)]"
                }
                (PromptLocale::EnUs, false, false) => "[Recent Group Minutes (onboarding context)]",
            }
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
#[path = "unread_minutes_tests.rs"]
mod tests;
