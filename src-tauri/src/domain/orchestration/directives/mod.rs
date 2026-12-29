mod handoff_directives;
mod room_doc_directives;
mod text_cleanup;
mod work_directives;

use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::domain::agent::parse_role_enum;
use crate::shared::text::{strip_code, take_chars};

pub use handoff_directives::{
    extract_handoff_card_directive, extract_legacy_handoff_note, HandoffCardDirective,
};
pub use room_doc_directives::{
    extract_read_room_doc_ids, extract_room_doc_directives, has_streaming_room_doc_block,
    strip_room_doc_blocks, RoomDocDirective,
};
pub use text_cleanup::{
    extract_mentions, render_member_key_mentions, sanitize_stream_preview, sanitize_work_brief,
    strip_leading_speaker_prefix, strip_self_directives, strip_self_directives_allow_empty,
};
pub use work_directives::{
    extract_ready_work, extract_work_order, extract_work_rework, parse_subtask_spawn_spec,
    ReadyWorkDirective, WorkOrderDirective, WorkReworkDirective, WorkSubtaskSpec,
};

// Canonical fallback wire-protocol directives (single ASCII protocol token per directive;
// MCP-capable providers call structured One Platform MCP tools directly).
pub(super) static LEARN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[LEARN\s*[:：]\s*([^\]]+?)\s*\]\s*(.+?)\s*$").unwrap()
});
pub(super) static NICK_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[NICK\s*[:：]\s*([^\]]*)\]\s*$").unwrap()
});
pub(super) static PROFILE_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[PROFILE\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static NEXT_HINT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[NEXT\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static DONE_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[DONE\]\s*$").unwrap()
});
pub(super) static FETCH_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[FETCH\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static READ_DOC_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[READ_DOC\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static CITE_DOC_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[CITE_DOC\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static SUMMARY_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[SUMMARY\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static REROUTE_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[REROUTE\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static GOAL_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[GOAL\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});
pub(super) static GOAL_SHIFT_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[GOAL_SHIFT(?:\s*[:：]\s*([^\]]*))?\]\s*$").unwrap()
});
static HEX_COLOR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap());
pub(super) static STATUS_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?im)^\s*(?:[#>*\-\s]*)(?:【\s*(?:结论|verdict|conclusion|status)\s*[:：]\s*|(?:结论|verdict|conclusion|status)\s*[:：]\s*)?(APPROVED|BLOCK|NEED_HUMAN)(?:\s*】)?(?:\s*$|[:：。！(（])",
    )
    .unwrap()
});
pub(super) static EXPLICIT_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:【\s*(?:结论|verdict|conclusion|status)\s*[:：]\s*|\[(?:STATUS|VERDICT)\s*[:：]\s*)(APPROVED|BLOCK|NEED_HUMAN)\s*[】\]]",
    )
    .unwrap()
});
pub(super) static ASK_USER_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[(?:WAIT_USER|NEED_HUMAN|ASK_USER)(?:\s*[:：][^\]]*)?\]\s*$").unwrap()
});
pub(super) static VERDICT_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[VERDICT\s*[:：]\s*[^\]]*\]\s*$").unwrap()
});
pub(super) static HANDOFF_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*(?:HANDOFF|NEXT|交接)\s*[:：]\s*(.+?)\s*$").unwrap()
});
static NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
pub(super) static CODE_SPLIT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?```").unwrap());
pub(super) static MULTI_NL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
pub(super) static STREAM_DIRECTIVE_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:\[(?:SUMMARY|DONE|NEXT|FETCH|READ_DOC|READ_ROOM_DOC|ROOM_DOC|HANDOFF|CITE_DOC|REROUTE|GOAL_SHIFT|GOAL|READY_WORK|WORK_ORDER|WORK_REWORK|WAIT_USER|ASK_USER|NEED_HUMAN|NICK|PROFILE|LEARN)\b|\[$|【\s*结论)",
    )
    .unwrap()
});

const CLEAR_NICK_TOKENS: &[&str] = &["none", "clear", "reset"];
const EMPTY_GOAL_TOKENS: &[&str] = &["none", "null", "-"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedItem {
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, Default)]
pub struct SelfUpdateDirectives {
    pub room_nickname: Option<String>,
    pub profile: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RerouteDirective {
    pub suggested_role: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalShiftDirective {
    pub new_goal: String,
    pub reason: String,
}

pub fn extract_handoff_status(text: &str) -> String {
    let cleaned = strip_code(text);
    if ASK_USER_TAG_RE.is_match(&cleaned) {
        return "NEED_HUMAN".to_string();
    }
    let explicit: Vec<String> = EXPLICIT_TAG_RE
        .captures_iter(&cleaned)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_ascii_uppercase()))
        .collect();
    let matches = if !explicit.is_empty() {
        explicit
    } else {
        STATUS_LINE_RE
            .captures_iter(&cleaned)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_ascii_uppercase()))
            .collect()
    };
    if matches.is_empty() {
        return String::new();
    }
    if matches.iter().any(|s| s == "NEED_HUMAN") {
        return "NEED_HUMAN".to_string();
    }
    matches.last().cloned().unwrap_or_default()
}

pub fn extract_learnings(text: &str) -> Vec<LearnedItem> {
    let cleaned = strip_code(text);
    let mut items = Vec::new();
    for caps in LEARN_RE.captures_iter(&cleaned) {
        let title = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let content = caps.get(2).map(|m| m.as_str().trim()).unwrap_or("");
        if !title.is_empty() && !content.is_empty() {
            items.push(LearnedItem {
                title: title.to_string(),
                content: content.to_string(),
            });
        }
    }
    items
}

fn map_profile_key(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "name" => Some("name"),
        "title" | "role" => Some("title"),
        "personality" => Some("personality"),
        "emoji" | "avatar_emoji" => Some("avatar_emoji"),
        "color" | "avatar_color" => Some("avatar_color"),
        "prompt" | "role_prompt" => Some("role_prompt"),
        _ => None,
    }
}

pub fn extract_self_updates(text: &str) -> SelfUpdateDirectives {
    let cleaned = strip_code(text);
    let mut out = SelfUpdateDirectives::default();

    for caps in NICK_LINE_RE.captures_iter(&cleaned) {
        let raw = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let val = raw.trim().trim_matches(['"', '\'', '「', '」']);
        let lower = val.to_ascii_lowercase();
        if val.is_empty() || CLEAR_NICK_TOKENS.contains(&lower.as_str()) {
            out.room_nickname = Some(String::new());
        } else {
            out.room_nickname = Some(take_chars(val, 32));
        }
    }

    for caps in PROFILE_LINE_RE.captures_iter(&cleaned) {
        let spec = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        for seg in spec.split(['|', ';', '；']) {
            let trimmed = seg.trim();
            let Some((raw_k, raw_v)) = trimmed.split_once('=') else {
                continue;
            };
            let Some(field) = map_profile_key(raw_k) else {
                continue;
            };
            let val = raw_v.trim().trim_matches(['"', '\'']);
            match field {
                "name" => {
                    if !val.is_empty() {
                        out.profile.insert("name".to_string(), take_chars(val, 24));
                    }
                }
                "title" => {
                    out.profile.insert("title".to_string(), take_chars(val, 40));
                }
                "personality" => {
                    out.profile
                        .insert("personality".to_string(), take_chars(val, 40));
                }
                "avatar_emoji" => {
                    if !val.is_empty() && val.chars().count() <= 8 {
                        out.profile
                            .insert("avatar_emoji".to_string(), val.to_string());
                    }
                }
                "avatar_color" => {
                    if HEX_COLOR_RE.is_match(val) {
                        out.profile
                            .insert("avatar_color".to_string(), val.to_ascii_lowercase());
                    }
                }
                "role_prompt" => {
                    if !val.is_empty() {
                        out.profile
                            .insert("role_prompt".to_string(), take_chars(val, 2000));
                    }
                }
                _ => {}
            }
        }
    }

    out
}

pub fn extract_next_hint(text: &str) -> String {
    let cleaned = strip_code(text);
    NEXT_HINT_RE
        .captures_iter(&cleaned)
        .filter_map(|c| c.get(1).map(|m| take_chars(m.as_str().trim(), 120)))
        .last()
        .unwrap_or_default()
}

pub fn extract_done_flag(text: &str) -> bool {
    DONE_LINE_RE.is_match(&strip_code(text))
}

pub fn extract_fetch_topic_ids(text: &str, max_topics: usize) -> Vec<i64> {
    let cleaned = strip_code(text);
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for caps in FETCH_LINE_RE.captures_iter(&cleaned) {
        let spec = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        for num in NUMBER_RE.find_iter(spec) {
            if let Ok(tid) = num.as_str().parse::<i64>() {
                if tid > 0 && seen.insert(tid) {
                    found.push(tid);
                    if found.len() >= max_topics {
                        return found;
                    }
                }
            }
        }
    }
    found
}

pub fn extract_read_doc_ids(text: &str, max_docs: usize) -> Vec<i64> {
    let cleaned = strip_code(text);
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for caps in READ_DOC_LINE_RE.captures_iter(&cleaned) {
        let spec = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        for num in NUMBER_RE.find_iter(spec) {
            if let Ok(did) = num.as_str().parse::<i64>() {
                if did > 0 && seen.insert(did) {
                    found.push(did);
                    if found.len() >= max_docs {
                        return found;
                    }
                }
            }
        }
    }
    found
}

pub fn extract_cite_doc_ids(text: &str, max_docs: usize) -> Vec<i64> {
    let cleaned = strip_code(text);
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for caps in CITE_DOC_LINE_RE.captures_iter(&cleaned) {
        let spec = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        for num in NUMBER_RE.find_iter(spec) {
            if let Ok(did) = num.as_str().parse::<i64>() {
                if did > 0 && seen.insert(did) {
                    found.push(did);
                    if found.len() >= max_docs {
                        return found;
                    }
                }
            }
        }
    }
    found
}

pub fn extract_reply_summary(text: &str) -> String {
    let cleaned = strip_code(text);
    SUMMARY_LINE_RE
        .captures_iter(&cleaned)
        .filter_map(|c| {
            c.get(1).map(|m| {
                let s = m.as_str().trim().trim_matches(['"', '\'', '「', '」']);
                take_chars(s, 100)
            })
        })
        .last()
        .unwrap_or_default()
}

pub fn extract_reroute(text: &str) -> Option<RerouteDirective> {
    let cleaned = strip_code(text);
    let body = REROUTE_LINE_RE
        .captures_iter(&cleaned)
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
        .last()?;
    if body.is_empty() {
        return None;
    }

    let mut suggested_role = String::new();
    let mut reason_parts: Vec<String> = Vec::new();
    for seg in body.split(['|', '｜', ';', '；']) {
        let part = seg.trim();
        if part.is_empty() {
            continue;
        }
        let kv = part
            .split_once('=')
            .or_else(|| part.split_once(':'))
            .or_else(|| part.split_once('：'));
        if let Some((raw_k, raw_v)) = kv {
            let k = raw_k.trim().to_ascii_lowercase();
            let v = raw_v
                .trim()
                .trim_matches(['"', '\'', '「', '」', '<', '>']);
            match k.as_str() {
                "role" | "target_role" => {
                    if let Some(canon) = parse_role_enum(v) {
                        suggested_role = canon.to_string();
                    }
                }
                "reason" => {
                    if !v.is_empty() {
                        reason_parts.push(take_chars(v, 100));
                    }
                }
                _ => {
                    if suggested_role.is_empty() {
                        if let Some(canon) = parse_role_enum(v) {
                            suggested_role = canon.to_string();
                            continue;
                        }
                    }
                    reason_parts.push(take_chars(part, 100));
                }
            }
        } else if suggested_role.is_empty() {
            if let Some(canon) = parse_role_enum(part) {
                suggested_role = canon.to_string();
            } else {
                reason_parts.push(take_chars(part, 100));
            }
        } else {
            reason_parts.push(take_chars(part, 100));
        }
    }

    Some(RerouteDirective {
        suggested_role,
        reason: take_chars(&reason_parts.join("；"), 100),
    })
}

fn clean_goal_title(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(['"', '\'', '「', '」', '《', '》', '<', '>'])
        .trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if EMPTY_GOAL_TOKENS.contains(&lower.as_str()) {
        return String::new();
    }
    take_chars(trimmed, 48)
}

pub fn extract_goal_directive(text: &str) -> Option<String> {
    let cleaned = strip_code(text);
    let raw = GOAL_LINE_RE
        .captures_iter(&cleaned)
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
        .last()?;
    let candidate = if let Some((k, v)) = raw
        .split_once('=')
        .or_else(|| raw.split_once(':'))
        .or_else(|| raw.split_once('：'))
    {
        match k.trim().to_ascii_lowercase().as_str() {
            "goal" | "title" => v,
            _ => raw.as_str(),
        }
    } else {
        raw.as_str()
    };
    let clean = clean_goal_title(candidate);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

pub fn extract_goal_shift_directive(text: &str) -> Option<GoalShiftDirective> {
    let cleaned = strip_code(text);
    let caps = GOAL_SHIFT_LINE_RE.captures_iter(&cleaned).last()?;
    let body = caps
        .get(1)
        .map(|m| m.as_str().trim())
        .unwrap_or_default();
    if body.is_empty() {
        return None;
    }

    let mut new_goal = String::new();
    let mut new_goal_seen = false;
    let mut reason_parts: Vec<String> = Vec::new();
    for seg in body.split(['|', '｜', ';', '；']) {
        let part = seg.trim();
        if part.is_empty() {
            continue;
        }
        let kv = part
            .split_once('=')
            .or_else(|| part.split_once(':'))
            .or_else(|| part.split_once('：'));
        if let Some((raw_k, raw_v)) = kv {
            let k = raw_k.trim().to_ascii_lowercase();
            let v = raw_v
                .trim()
                .trim_matches(['"', '\'', '「', '」', '《', '》', '<', '>'])
                .trim();
            match k.as_str() {
                "new_goal" | "goal" => {
                    new_goal_seen = true;
                    new_goal = clean_goal_title(v);
                }
                "reason" => {
                    if !v.is_empty() {
                        reason_parts.push(take_chars(v, 120));
                    }
                }
                _ => {
                    if !new_goal_seen {
                        new_goal_seen = true;
                        new_goal = clean_goal_title(part);
                    } else {
                        reason_parts.push(take_chars(part, 120));
                    }
                }
            }
        } else if !new_goal_seen {
            new_goal_seen = true;
            new_goal = clean_goal_title(part);
        } else {
            reason_parts.push(take_chars(part, 120));
        }
    }

    let reason = take_chars(&reason_parts.join("；"), 120);
    if new_goal.is_empty() && reason.is_empty() {
        return None;
    }
    Some(GoalShiftDirective { new_goal, reason })
}

/// Remove standalone internal `HANDOFF: @...` / `NEXT: @...` lines outside fenced code blocks
/// when an explicit `NEED_HUMAN` status overrides conflicting internal teammate handoffs.
pub fn strip_handoff_lines(text: &str) -> String {
    let mut out = String::new();
    let mut last_end = 0usize;

    let filter_plain = |segment: &str| -> String {
        let had_trailing_nl = segment.ends_with('\n');
        let mut joined = segment
            .lines()
            .filter(|line| !HANDOFF_LINE_RE.is_match(line))
            .collect::<Vec<_>>()
            .join("\n");
        if had_trailing_nl && !joined.is_empty() {
            joined.push('\n');
        }
        joined
    };

    for m in CODE_SPLIT_RE.find_iter(text) {
        out.push_str(&filter_plain(&text[last_end..m.start()]));
        out.push_str(m.as_str());
        last_end = m.end();
    }
    out.push_str(&filter_plain(&text[last_end..]));

    MULTI_NL_RE.replace_all(&out, "\n\n").trim().to_string()
}

#[cfg(test)]
#[path = "directives_tests.rs"]
mod tests;
