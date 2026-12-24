use regex::Regex;
use std::collections::{HashMap, HashSet};

use crate::domain::room::RoomMember;
use crate::shared::text::strip_code;

use super::handoff_directives::HANDOFF_CARD_LINE_RE;
use super::room_doc_directives::{
    strip_room_doc_blocks, READ_ROOM_DOC_LINE_RE, ROOM_DOC_CLOSE_RE, ROOM_DOC_START_RE,
};
use super::work_directives::{
    strip_balanced_json_directives, READY_WORK_LINE_RE, WORK_ORDER_LINE_RE, WORK_ORDER_START_RE,
    WORK_REWORK_LINE_RE, WORK_REWORK_START_RE,
};
use super::{
    ASK_USER_TAG_RE, CITE_DOC_LINE_RE, CODE_SPLIT_RE, DONE_LINE_RE, EXPLICIT_TAG_RE,
    FETCH_LINE_RE, GOAL_LINE_RE, GOAL_SHIFT_LINE_RE, HANDOFF_LINE_RE, LEARN_RE, MULTI_NL_RE,
    NEXT_HINT_RE, NICK_LINE_RE, PROFILE_LINE_RE, READ_DOC_LINE_RE, REROUTE_LINE_RE,
    STATUS_LINE_RE, STREAM_DIRECTIVE_START_RE, SUMMARY_LINE_RE, VERDICT_LINE_RE,
};

/// Strip internal directive lines (`[SUMMARY]`, `[NEXT]`, `[WORK_ORDER]`, `[WORK_REWORK]`, etc.)
/// outside fenced code blocks, returning empty string if the message contained only directives.
pub fn strip_self_directives_allow_empty(text: &str) -> String {
    let without_room_docs = strip_room_doc_blocks(text);
    let mut out = String::new();
    let mut last_end = 0usize;

    let filter_plain = |segment: &str| -> String {
        let no_blocks = strip_balanced_json_directives(segment);
        no_blocks
            .lines()
            .filter(|line| {
                !NICK_LINE_RE.is_match(line)
                    && !PROFILE_LINE_RE.is_match(line)
                    && !NEXT_HINT_RE.is_match(line)
                    && !DONE_LINE_RE.is_match(line)
                    && !FETCH_LINE_RE.is_match(line)
                    && !READ_DOC_LINE_RE.is_match(line)
                    && !READ_ROOM_DOC_LINE_RE.is_match(line)
                    && !HANDOFF_CARD_LINE_RE.is_match(line)
                    && !CITE_DOC_LINE_RE.is_match(line)
                    && !SUMMARY_LINE_RE.is_match(line)
                    && !REROUTE_LINE_RE.is_match(line)
                    && !GOAL_LINE_RE.is_match(line)
                    && !GOAL_SHIFT_LINE_RE.is_match(line)
                    && !READY_WORK_LINE_RE.is_match(line)
                    && !WORK_ORDER_LINE_RE.is_match(line)
                    && !WORK_REWORK_LINE_RE.is_match(line)
                    && !ASK_USER_TAG_RE.is_match(line)
                    && !LEARN_RE.is_match(line)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    for m in CODE_SPLIT_RE.find_iter(&without_room_docs) {
        out.push_str(&filter_plain(&without_room_docs[last_end..m.start()]));
        out.push_str(m.as_str());
        last_end = m.end();
    }
    out.push_str(&filter_plain(&without_room_docs[last_end..]));

    MULTI_NL_RE.replace_all(&out, "\n\n").trim().to_string()
}

pub fn strip_self_directives(text: &str) -> String {
    let trimmed = strip_self_directives_allow_empty(text);
    if trimmed.is_empty() {
        text.trim().to_string()
    } else {
        trimmed
    }
}

/// Sanitize a chat-originated WorkOrder brief before passing it into an autonomous execution unit:
/// strips internal self-directives AND stale chat-phase status/handoff markers (such as
/// `【结论: NEED_HUMAN】`, `【结论: BLOCK】`, `[VERDICT: ...]`, `交接: @...`) outside fenced code blocks
/// so the executing agent does not mistake an already-approved WorkOrder for a paused chat proposal.
pub fn sanitize_work_brief(text: &str) -> String {
    let stripped = strip_self_directives_allow_empty(text);
    let mut out = String::new();
    let mut last_end = 0usize;

    let filter_plain = |segment: &str| -> String {
        segment
            .lines()
            .filter(|line| {
                !STATUS_LINE_RE.is_match(line)
                    && !HANDOFF_LINE_RE.is_match(line)
                    && !VERDICT_LINE_RE.is_match(line)
            })
            .map(|line| EXPLICIT_TAG_RE.replace_all(line, "").trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };

    for m in CODE_SPLIT_RE.find_iter(&stripped) {
        out.push_str(&filter_plain(&stripped[last_end..m.start()]));
        out.push_str(m.as_str());
        last_end = m.end();
    }
    out.push_str(&filter_plain(&stripped[last_end..]));

    MULTI_NL_RE.replace_all(&out, "\n\n").trim().to_string()
}

/// Sanitize an in-progress streaming reply for live display:
/// strips redundant speaker prefixes and hides completed or half-typed internal directive lines
/// (`[SUMMARY:...`, `[DONE]`, `[REROUTE:...`, `[FETCH:...`, etc.) so they never flicker in the UI.
pub fn sanitize_stream_preview(raw: &str, names: &[&str], role_label: &str) -> String {
    let trimmed_start = raw.trim_start();
    if trimmed_start.is_empty() {
        return String::new();
    }
    let without_closed_rdocs = strip_room_doc_blocks(trimmed_start);
    let mut without_completed_blocks = String::with_capacity(without_closed_rdocs.len());
    let mut last_end = 0usize;
    for m in CODE_SPLIT_RE.find_iter(&without_closed_rdocs) {
        without_completed_blocks
            .push_str(&strip_balanced_json_directives(&without_closed_rdocs[last_end..m.start()]));
        without_completed_blocks.push_str(m.as_str());
        last_end = m.end();
    }
    without_completed_blocks
        .push_str(&strip_balanced_json_directives(&without_closed_rdocs[last_end..]));

    let mut kept_lines: Vec<&str> = Vec::new();
    let mut in_fence = false;
    for line in without_completed_blocks.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            kept_lines.push(line);
            continue;
        }
        if !in_fence
            && (WORK_ORDER_START_RE.is_match(line)
                || WORK_REWORK_START_RE.is_match(line)
                || ROOM_DOC_START_RE.is_match(line))
        {
            // Hide an in-progress unclosed multi-line JSON or `[ROOM_DOC]` block tail while streaming.
            break;
        }
        if !in_fence
            && (NICK_LINE_RE.is_match(line)
                || PROFILE_LINE_RE.is_match(line)
                || NEXT_HINT_RE.is_match(line)
                || DONE_LINE_RE.is_match(line)
                || FETCH_LINE_RE.is_match(line)
                || READ_DOC_LINE_RE.is_match(line)
                || READ_ROOM_DOC_LINE_RE.is_match(line)
                || HANDOFF_CARD_LINE_RE.is_match(line)
                || ROOM_DOC_CLOSE_RE.is_match(line)
                || CITE_DOC_LINE_RE.is_match(line)
                || SUMMARY_LINE_RE.is_match(line)
                || REROUTE_LINE_RE.is_match(line)
                || GOAL_LINE_RE.is_match(line)
                || GOAL_SHIFT_LINE_RE.is_match(line)
                || READY_WORK_LINE_RE.is_match(line)
                || WORK_ORDER_LINE_RE.is_match(line)
                || WORK_REWORK_LINE_RE.is_match(line)
                || LEARN_RE.is_match(line)
                || STREAM_DIRECTIVE_START_RE.is_match(line))
        {
            continue;
        }
        kept_lines.push(line);
    }
    let joined = kept_lines.join("\n");
    let collapsed = MULTI_NL_RE.replace_all(&joined, "\n\n");
    let clean = collapsed.trim();
    if clean.is_empty() {
        return String::new();
    }
    strip_leading_speaker_prefix(clean, names, role_label)
}

/// Strip redundant leading self-name prefixes like `开发工程师：` or `铁锤(开发工程师)：`
/// without ever stripping legitimate prose headers like `结论：` or `方案一（推荐）：`.
pub fn strip_leading_speaker_prefix(text: &str, names: &[&str], title: &str) -> String {
    let src = text.trim();
    if src.is_empty() {
        return String::new();
    }
    let mut clean_names: Vec<String> = Vec::new();
    for n in names {
        let t = n.trim();
        if !t.is_empty() && !clean_names.iter().any(|x| x == t) {
            clean_names.push(t.to_string());
        }
    }
    let mut ident_tokens = clean_names.clone();
    let clean_title = title.trim();
    if !clean_title.is_empty() && !ident_tokens.iter().any(|x| x == clean_title) {
        ident_tokens.push(clean_title.to_string());
    }
    if ident_tokens.is_empty() {
        return src.to_string();
    }

    ident_tokens.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
    clean_names.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));

    let mut patterns: Vec<String> = Vec::new();
    if !clean_names.is_empty() {
        let name_alt = clean_names
            .iter()
            .map(|n| regex::escape(n))
            .collect::<Vec<_>>()
            .join("|");
        patterns.push(format!(
            r"^(?:\*\*|__|【|\[|@)?\s*(?:{name_alt})(?:\s*[\(（][^)）\n]{{1,24}}[\)）])?\s*(?:\*\*|__|】|\])?\s*[:：][ \t]*"
        ));
    }
    let ident_alt = ident_tokens
        .iter()
        .map(|n| regex::escape(n))
        .collect::<Vec<_>>()
        .join("|");
    patterns.push(format!(
        r"^(?:\*\*|__|【|\[|@)?\s*[^\s:：\n\(\)（）]{{1,12}}\s*[\(（]\s*(?:{ident_alt})\s*[\)）]\s*(?:\*\*|__|】|\])?\s*[:：][ \t]*"
    ));

    for pat_str in patterns {
        if let Ok(re) = Regex::new(&pat_str) {
            if let Some(m) = re.find(src) {
                let rest = src[m.end()..].trim_start_matches([' ', '\t']);
                if !rest.is_empty() {
                    return rest.to_string();
                }
            }
        }
    }
    src.to_string()
}

/// Match `@成员名` against room members (longest alias wins).
/// Supports full display names, room nicknames, raw names, and unique short prefixes before `(`/`（`,
/// plus CJK names immediately followed by text (e.g. `@审查官评审...`) without false-matching emails.
/// In `agent_reply_mode=true`, ONLY explicit standalone `交接/转交/唤醒/HANDOFF: @某人` lines trigger.
pub fn extract_mentions(
    text: &str,
    members: &[RoomMember],
    exclude_agent_id: &str,
    agent_reply_mode: bool,
) -> Vec<String> {
    let cleaned = strip_code(text);
    if cleaned.trim().is_empty() {
        return Vec::new();
    }

    let haystack = if agent_reply_mode {
        let lines: Vec<String> = HANDOFF_LINE_RE
            .captures_iter(&cleaned)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .collect();
        if lines.is_empty() {
            return Vec::new();
        }
        lines.join("\n")
    } else {
        cleaned
    };

    // Count short prefixes before `(` / `（` across all members so ambiguous prefixes are skipped.
    let mut short_prefix_counts: HashMap<String, usize> = HashMap::new();
    for m in members {
        let mut local_prefixes: HashSet<String> = HashSet::new();
        for cand in [&m.display_name, &m.room_nickname, &m.agent.name] {
            let t = cand.trim();
            if let Some(idx) = t.find(['(', '（']) {
                let pref = t[..idx].trim();
                if pref.chars().count() >= 2 {
                    local_prefixes.insert(pref.to_string());
                }
            }
        }
        for pref in local_prefixes {
            *short_prefix_counts.entry(pref).or_insert(0) += 1;
        }
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    for m in members {
        if m.agent.id == exclude_agent_id {
            continue;
        }
        let mut aliases: Vec<String> = Vec::new();
        for cand in [&m.display_name, &m.room_nickname, &m.agent.name] {
            let t = cand.trim();
            if !t.is_empty() && !aliases.iter().any(|x| x == t) {
                aliases.push(t.to_string());
            }
            if let Some(idx) = t.find(['(', '（']) {
                let pref = t[..idx].trim();
                if pref.chars().count() >= 2
                    && short_prefix_counts.get(pref).copied().unwrap_or(0) == 1
                    && !aliases.iter().any(|x| x == pref)
                {
                    aliases.push(pref.to_string());
                }
            }
        }
        for alias in aliases {
            pairs.push((alias, m.agent.id.clone()));
        }
    }
    pairs.sort_by_key(|(alias, _)| std::cmp::Reverse(alias.chars().count()));

    let mut matched = Vec::new();
    let mut seen = HashSet::new();
    let mut claimed_at_offsets: HashSet<usize> = HashSet::new();
    for (alias, aid) in pairs {
        let pat = if alias.is_ascii() {
            format!(r"(?i)@{}(?:$|[^A-Za-z0-9_])", regex::escape(&alias))
        } else {
            format!(r"@{}", regex::escape(&alias))
        };
        let Ok(re) = Regex::new(&pat) else {
            continue;
        };
        for m in re.find_iter(&haystack) {
            let at_start = m.start();
            if claimed_at_offsets.contains(&at_start) {
                continue;
            }
            // Reject email addresses like `user@dev.com` where `@` is preceded by an ASCII word char.
            let preceded_by_ascii_word = haystack[..at_start]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false);
            if preceded_by_ascii_word {
                continue;
            }
            claimed_at_offsets.insert(at_start);
            if seen.insert(aid.clone()) {
                matched.push(aid.clone());
            }
        }
    }
    matched
}
