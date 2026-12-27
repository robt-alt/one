//! Compact Parent-Room Memory Capsule for Role Huddles.
//!
//! Replaces expensive CLI session forking (`fork_from_session_id`, which cold-prefills
//! 200k–500k parent tokens with zero KV-cache hit per huddle participant) with a strictly
//! budgeted (~1–1.5k token) read-only alignment digest injected once on each participant's
//! first huddle turn (`!is_resume`).
//!
//! Zero IO / SQLite dependencies — 100% unit-testable in memory.

use std::collections::HashSet;

use crate::domain::journal::AgentJournal;
use crate::domain::message::Message;
use crate::domain::milestone::RoomMilestone;
use crate::shared::text::{clean_short, take_chars};

/// Hard ceiling for the entire `[PARENT_MEMORY_CAPSULE]` block (chars).
pub const HUDDLE_MEMORY_CAPSULE_MAX_CHARS: usize = 2_600;

const MAX_GOAL_CHARS: usize = 160;
const MAX_BLACKBOARD_CHARS: usize = 480;
const MAX_MILESTONES_BLOCK_CHARS: usize = 560;
const MAX_DECISIONS_BLOCK_CHARS: usize = 680;
const MAX_SELF_JOURNALS_BLOCK_CHARS: usize = 540;
const MAX_SYNTH_HEADER_CHARS: usize = 450;

fn short(text: &str, max_chars: usize) -> String {
    clean_short(text, max_chars, "[code]")
}

pub struct HuddleParentMemoryCapsuleInput<'a> {
    pub parent_active_goal: &'a str,
    pub parent_blackboard: &'a str,
    pub parent_milestones: &'a [RoomMilestone],
    /// Visible non-system messages from the parent room's active phase (after last closed milestone).
    pub parent_active_messages: &'a [Message],
    /// This participant's own recent Stage Reports / Weekly Rollups in the parent room.
    pub self_parent_journals: &'a [AgentJournal],
    /// Journal IDs already injected via Lead-shared journals (deduplicated out of `self_parent_journals`).
    pub lead_shared_journal_ids: &'a [String],
    /// Parent room doc IDs authorized by the Lead for this huddle (filters doc `#id` citations).
    pub allowed_room_doc_ids: &'a [i64],
    pub has_platform_mcp: bool,
}

/// Build the compact read-only Parent-Room Memory Capsule injected on a participant's first huddle turn.
/// Returns `None` when the parent room has no alignment state to carry over.
pub fn build_huddle_parent_memory_capsule(
    input: &HuddleParentMemoryCapsuleInput<'_>,
) -> Option<String> {
    let mut blocks: Vec<String> = Vec::new();

    // 1. Parent active goal.
    let goal = short(input.parent_active_goal, MAX_GOAL_CHARS);
    if !goal.is_empty() {
        blocks.push(format!("GOAL: {goal}"));
    }

    // 2. Parent shared blackboard (collapsed to tight lines).
    let bb = compact_multiline(input.parent_blackboard, MAX_BLACKBOARD_CHARS);
    if !bb.is_empty() {
        blocks.push(format!("BLACKBOARD:\n{bb}"));
    }

    // 3. Parent recent milestones (closed phases + active phase if summarized).
    if let Some(ms_block) = format_parent_milestones(input.parent_milestones) {
        blocks.push(ms_block);
    }

    // 4. Parent active-phase key decisions & user sign-offs (1-line cues, never full essays).
    if let Some(dec_block) = format_active_phase_decisions(input.parent_active_messages) {
        blocks.push(dec_block);
    }

    // 5. This participant's own parent-room Stage Reports / Weekly Rollups (deduped against Lead-shared).
    if let Some(self_jrn_block) = format_self_parent_journals(
        input.self_parent_journals,
        input.lead_shared_journal_ids,
        input.allowed_room_doc_ids,
    ) {
        blocks.push(self_jrn_block);
    }

    if blocks.is_empty() {
        return None;
    }

    let header =
        "[PARENT_MEMORY_CAPSULE (read-only main-group alignment; clean session without parent history fork)]";
    let footer = if input.has_platform_mcp {
        "Note: Stay aligned with this capsule + authorized main docs/ranges below. For large docs, call `read_room_doc(mode=\"outline\")` first, then `sections=[...]` instead of `mode=\"full\"`."
    } else {
        "Note: Stay aligned with this capsule + authorized main docs/ranges below."
    };

    // Assemble while strictly honoring `HUDDLE_MEMORY_CAPSULE_MAX_CHARS`.
    let overhead = header.chars().count() + footer.chars().count() + 4;
    let body_budget = HUDDLE_MEMORY_CAPSULE_MAX_CHARS.saturating_sub(overhead);
    let mut kept_blocks: Vec<String> = Vec::new();
    let mut used = 0usize;
    for blk in blocks {
        let sep = if kept_blocks.is_empty() { 0 } else { 1 };
        let blk_len = blk.chars().count();
        if used + sep + blk_len <= body_budget {
            used += sep + blk_len;
            kept_blocks.push(blk);
        } else if kept_blocks.is_empty() && body_budget > 40 {
            kept_blocks.push(take_chars(&blk, body_budget));
            break;
        }
    }

    if kept_blocks.is_empty() {
        return None;
    }

    Some(format!("{header}\n{}\n{footer}", kept_blocks.join("\n")))
}

/// Build a tiny parent alignment header prepended to fallback huddle synthesis prompts so
/// synthesis stays aligned with the main group without forking the Lead's parent session.
pub fn build_huddle_synth_parent_header(
    parent_active_goal: &str,
    parent_blackboard: &str,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let goal = short(parent_active_goal, MAX_GOAL_CHARS);
    if !goal.is_empty() {
        parts.push(format!("主群当前目标：{goal}"));
    }
    let bb = compact_multiline(parent_blackboard, 240);
    if !bb.is_empty() {
        parts.push(format!("主群共享黑板：\n{bb}"));
    }
    if parts.is_empty() {
        return None;
    }
    let joined = format!("【主群对齐锚点】\n{}", parts.join("\n"));
    Some(take_chars(&joined, MAX_SYNTH_HEADER_CHARS))
}

fn compact_multiline(raw: &str, max_chars: usize) -> String {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    take_chars(&lines.join("\n"), max_chars)
}

fn format_parent_milestones(milestones: &[RoomMilestone]) -> Option<String> {
    if milestones.is_empty() {
        return None;
    }
    let mut candidates: Vec<&RoomMilestone> = milestones
        .iter()
        .filter(|m| m.status == "closed" || !m.summary.trim().is_empty())
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|m| m.seq);
    // Keep up to the 3 most recent phases.
    let recent: Vec<&RoomMilestone> = if candidates.len() > 3 {
        candidates[candidates.len() - 3..].to_vec()
    } else {
        candidates
    };

    let mut lines: Vec<String> = Vec::new();
    let mut used = "MILESTONES:\n".chars().count();
    for m in recent {
        let title = short(&m.title, 48);
        let summary = short(&m.summary, 140);
        if title.is_empty() && summary.is_empty() {
            continue;
        }
        let deliv = if m.deliverables.is_empty() {
            String::new()
        } else {
            let joined = m
                .deliverables
                .iter()
                .take(3)
                .map(|s| short(s, 28))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            if joined.is_empty() {
                String::new()
            } else {
                format!(" | Deliverables: {joined}")
            }
        };
        let line = if summary.is_empty() {
            format!("- [M{} · {}]{}", m.seq, title, deliv)
        } else {
            format!("- [M{} · {}] {}{}", m.seq, title, summary, deliv)
        };
        let line_len = line.chars().count() + 1;
        if used + line_len > MAX_MILESTONES_BLOCK_CHARS && !lines.is_empty() {
            break;
        }
        used += line_len;
        lines.push(line);
    }

    if lines.is_empty() {
        None
    } else {
        Some(format!("MILESTONES:\n{}", lines.join("\n")))
    }
}

fn format_active_phase_decisions(messages: &[Message]) -> Option<String> {
    if messages.is_empty() {
        return None;
    }

    let mut picked_user: Vec<&Message> = Vec::new();
    let mut picked_agent: Vec<&Message> = Vec::new();

    for m in messages.iter().rev() {
        if m.sender_type == "system" {
            continue;
        }
        if m.meta.get("is_huddle_card").and_then(|v| v.as_bool()) == Some(true)
            || m.meta.get("rerouted").and_then(|v| v.as_bool()) == Some(true)
        {
            continue;
        }
        if m.sender_type == "user" {
            if picked_user.len() < 4 && !m.content.trim().is_empty() {
                picked_user.push(m);
            }
        } else if m.sender_type == "agent" && picked_agent.len() < 4 {
            let has_summary = m
                .meta
                .get("summary")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            let is_need_human = m
                .meta
                .get("handoff_status")
                .and_then(|v| v.as_str())
                .map(|s| s == "NEED_HUMAN")
                .unwrap_or(false);
            if has_summary || is_need_human {
                picked_agent.push(m);
            }
        }
        if picked_user.len() >= 4 && picked_agent.len() >= 4 {
            break;
        }
    }

    let mut combined: Vec<&Message> = Vec::new();
    let mut seen_ids: HashSet<i64> = HashSet::new();
    for m in picked_user.into_iter().chain(picked_agent.into_iter()) {
        if seen_ids.insert(m.id) {
            combined.push(m);
        }
    }
    if combined.is_empty() {
        return None;
    }
    combined.sort_by_key(|m| m.id);
    if combined.len() > 6 {
        combined = combined[combined.len() - 6..].to_vec();
    }

    let mut lines: Vec<String> = Vec::new();
    let mut used = "ACTIVE_PHASE_DECISIONS:\n".chars().count();
    for m in combined {
        let line = if m.sender_type == "user" {
            let text = short(&m.content, 110);
            if text.is_empty() {
                continue;
            }
            format!("- [#{} User] {text}", m.id)
        } else {
            let summary = m
                .meta
                .get("summary")
                .and_then(|v| v.as_str())
                .map(|s| short(s, 96))
                .unwrap_or_default();
            let body_fallback = if summary.is_empty() {
                short(&m.content, 96)
            } else {
                summary
            };
            if body_fallback.is_empty() {
                continue;
            }
            let need_human_tag = if m
                .meta
                .get("handoff_status")
                .and_then(|v| v.as_str())
                == Some("NEED_HUMAN")
            {
                " [NEED_HUMAN]"
            } else {
                ""
            };
            let who = if m.sender_name.trim().is_empty() {
                m.sender_id.as_str()
            } else {
                m.sender_name.trim()
            };
            format!("- [#{} @{who}{need_human_tag}] {body_fallback}", m.id)
        };
        let line_len = line.chars().count() + 1;
        if used + line_len > MAX_DECISIONS_BLOCK_CHARS && !lines.is_empty() {
            break;
        }
        used += line_len;
        lines.push(line);
    }

    if lines.is_empty() {
        None
    } else {
        Some(format!("ACTIVE_PHASE_DECISIONS:\n{}", lines.join("\n")))
    }
}

fn format_self_parent_journals(
    self_journals: &[AgentJournal],
    lead_shared_journal_ids: &[String],
    allowed_room_doc_ids: &[i64],
) -> Option<String> {
    if self_journals.is_empty() {
        return None;
    }
    let shared_set: HashSet<&str> = lead_shared_journal_ids.iter().map(String::as_str).collect();
    let mut lines: Vec<String> = Vec::new();
    let mut used = "YOUR_PARENT_STAGE_MEMORY:\n".chars().count();

    for j in self_journals.iter().filter(|j| !shared_set.contains(j.id.as_str())).take(2) {
        let kind_label = if j.kind == "weekly" { "Weekly" } else { "Stage" };
        let range = if j.start_msg_id > 0 && j.end_msg_id >= j.start_msg_id {
            format!("#{}~#{}", j.start_msg_id, j.end_msg_id)
        } else {
            format!("#{}", j.end_msg_id)
        };
        let summary = short(&j.summary, 180);
        if summary.is_empty() {
            continue;
        }
        let deliv = if j.deliverables.is_empty() {
            String::new()
        } else {
            let joined = j
                .deliverables
                .iter()
                .take(3)
                .map(|s| short(s, 32))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            if joined.is_empty() {
                String::new()
            } else {
                format!(" | Deliverables: {joined}")
            }
        };
        // Strictly filter doc IDs to Lead-authorized parent docs so agents never waste MCP calls
        // trying to open unauthorized docs inside the huddle.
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
            format!(" | Authorized Docs: {}", visible_docs.join(", "))
        };
        let open = if j.open_items.trim().is_empty() {
            String::new()
        } else {
            format!(" | Open: {}", short(&j.open_items, 70))
        };
        let line = format!(
            "- [{} {} · {}] {}{}{}{}",
            kind_label, j.period_key, range, summary, deliv, rdocs, open
        );
        let line_len = line.chars().count() + 1;
        if used + line_len > MAX_SELF_JOURNALS_BLOCK_CHARS && !lines.is_empty() {
            break;
        }
        used += line_len;
        lines.push(line);
    }

    if lines.is_empty() {
        None
    } else {
        Some(format!("YOUR_PARENT_STAGE_MEMORY:\n{}", lines.join("\n")))
    }
}

#[cfg(test)]
#[path = "huddle_memory_capsule_tests.rs"]
mod tests;
