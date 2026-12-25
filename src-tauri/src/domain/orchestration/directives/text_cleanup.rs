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

/// Match `@成员名`, `@ag_x`, or `<@ag_x>` against room members (longest alias wins).
/// Supports stable ASCII member keys (`agent.id`), full display names, room nicknames, raw names,
/// and unique short prefixes before `(`/`（`, plus CJK names immediately followed by text
/// (e.g. `@审查官评审...`) without false-matching emails.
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
        let aid_trimmed = m.agent.id.trim();
        if !aid_trimmed.is_empty() {
            aliases.push(aid_trimmed.to_string());
        }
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
        let esc = regex::escape(&alias);
        let pat = if alias.is_ascii() {
            format!(r"(?i)(?:<@{esc}>|@{esc}(?:$|[^A-Za-z0-9_]))")
        } else {
            format!(r"(?:<@{esc}>|@{esc})")
        };
        let Ok(re) = Regex::new(&pat) else {
            continue;
        };
        for m in re.find_iter(&haystack) {
            let raw_start = m.start();
            let is_angle = m.as_str().starts_with('<');
            let at_start = if is_angle { raw_start + 1 } else { raw_start };
            if claimed_at_offsets.contains(&at_start) {
                continue;
            }
            // Reject email addresses like `user@dev.com` where `@` is preceded by an ASCII word char.
            if !is_angle {
                let preceded_by_ascii_word = haystack[..raw_start]
                    .chars()
                    .next_back()
                    .map(|c| c.is_ascii_alphanumeric() || c == '_')
                    .unwrap_or(false);
                if preceded_by_ascii_word {
                    continue;
                }
            }
            claimed_at_offsets.insert(at_start);
            if seen.insert(aid.clone()) {
                matched.push(aid.clone());
            }
        }
    }
    matched
}

/// Replace internal ASCII member-key mentions (`@ag_1`, `<@ag_1>`, or `@ag_1 显示名`) outside
/// fenced code blocks with the member's human-readable `@显示名` for UI display, streaming
/// previews, next-step hints, and archived documents.
pub fn render_member_key_mentions(text: &str, members: &[RoomMember]) -> String {
    if text.is_empty() || !text.contains('@') || members.is_empty() {
        return text.to_string();
    }
    let mut entries: Vec<(&str, &str, Vec<&str>)> = members
        .iter()
        .filter_map(|m| {
            let id = m.agent.id.trim();
            let disp = m.effective_name().trim();
            if id.is_empty() || disp.is_empty() || id.eq_ignore_ascii_case(disp) {
                return None;
            }
            let mut redundant_names = vec![disp];
            let raw = m.agent.name.trim();
            if !raw.is_empty() && !redundant_names.iter().any(|x| x.eq_ignore_ascii_case(raw)) {
                redundant_names.push(raw);
            }
            let nick = m.room_nickname.trim();
            if !nick.is_empty() && !redundant_names.iter().any(|x| x.eq_ignore_ascii_case(nick)) {
                redundant_names.push(nick);
            }
            redundant_names.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
            Some((id, disp, redundant_names))
        })
        .collect();
    if entries.is_empty() {
        return text.to_string();
    }
    entries.sort_by_key(|(id, _, _)| std::cmp::Reverse(id.len()));

    let replace_plain = |segment: &str| -> String {
        if !segment.contains('@') {
            return segment.to_string();
        }
        let mut current = segment.to_string();
        for &(id, disp, ref redundant_names) in &entries {
            let esc_id = regex::escape(id);
            let name_alt = redundant_names
                .iter()
                .map(|n| regex::escape(n))
                .collect::<Vec<_>>()
                .join("|");
            // Match `<@ag_1>` or `@ag_1` (optionally followed by redundant ` 方案专家` / `(方案专家)`),
            // preserving right boundary so `@ag_10` is never partially replaced.
            let pat = format!(
                r"(?i)(?:<@{esc_id}>|@{esc_id})(?:\s*(?:[\(（]\s*(?:{name_alt})\s*[\)）]|(?:{name_alt})))?"
            );
            let Ok(re) = Regex::new(&pat) else {
                continue;
            };
            let mut next = String::with_capacity(current.len());
            let mut last = 0usize;
            let mut changed = false;
            for m in re.find_iter(&current) {
                let start = m.start();
                let end = m.end();
                let matched_str = m.as_str();
                if !matched_str.starts_with('<') && start > 0 {
                    if let Some(prev_ch) = current[..start].chars().next_back() {
                        if prev_ch.is_ascii_alphanumeric() || prev_ch == '_' || prev_ch == '.' {
                            continue;
                        }
                    }
                }
                let ended_on_key = !matched_str.ends_with('>')
                    && matched_str
                        .get(1..)
                        .is_some_and(|rest| rest.eq_ignore_ascii_case(id));
                if ended_on_key && end < current.len() {
                    if let Some(next_ch) = current[end..].chars().next() {
                        if next_ch.is_ascii_alphanumeric() || next_ch == '_' {
                            continue;
                        }
                    }
                }
                next.push_str(&current[last..start]);
                next.push('@');
                next.push_str(disp);
                last = end;
                changed = true;
            }
            if changed {
                next.push_str(&current[last..]);
                current = next;
            }
        }
        current
    };

    let mut out = String::with_capacity(text.len());
    let mut last_end = 0usize;
    for m in CODE_SPLIT_RE.find_iter(text) {
        out.push_str(&replace_plain(&text[last_end..m.start()]));
        out.push_str(m.as_str());
        last_end = m.end();
    }
    out.push_str(&replace_plain(&text[last_end..]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::orchestration::directives::extract_handoff_status;

    fn mk_member(id: &str, name: &str) -> RoomMember {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "title": "planning",
            "personality": "",
            "avatar_emoji": "",
            "avatar_color": "",
            "provider": "test",
            "model": "",
            "reasoning_effort": "",
            "sandbox_mode": "readonly",
            "role_prompt": "",
            "default_cwd": "",
            "enabled_skills": [],
            "created_at": 0.0,
            "updated_at": 0.0,
            "room_nickname": "",
            "display_name": name,
            "last_seen_msg_id": 0,
            "session": {
                "provider_session_id": "",
                "fork_from_session_id": "",
                "turn_count": 0,
                "status": "idle",
                "last_error": ""
            }
        }))
        .expect("valid test RoomMember")
    }

    #[test]
    fn key_mentions_extract_and_render_cleanly_across_english_and_chinese() {
        let members = vec![
            mk_member("ag_1", "方案专家"),
            mk_member("ag_10", "架构十号"),
            mk_member("ag_3", "审核专家"),
        ];

        // 1. Key mentions work even in English prose and respect ASCII word boundaries.
        let ids = extract_mentions(
            "@ag_1 is requested to revise the plan, then hand off to <@ag_3> (ignore user@ag_10.com)",
            &members,
            "",
            false,
        );
        assert_eq!(ids, vec!["ag_1".to_string(), "ag_3".to_string()]);

        let id10 = extract_mentions("ask @ag_10 for review", &members, "", false);
        assert_eq!(id10, vec!["ag_10".to_string()]);

        // 2. Display renderer replaces @ag_x / <@ag_x> / redundant `@ag_1 方案专家` with `@方案专家`
        //    while leaving `@ag_10`, emails, and fenced code blocks intact.
        let rendered = render_member_key_mentions(
            "Ask @ag_1 and <@ag_3> (and @ag_1 方案专家) to sync with @ag_10.\nEmail: dev@ag_1.com\n```\n@ag_1 inside code\n```",
            &members,
        );
        assert_eq!(
            rendered,
            "Ask @方案专家 and @审核专家 (and @方案专家) to sync with @架构十号.\nEmail: dev@ag_1.com\n```\n@ag_1 inside code\n```"
        );

        // 3. English verdict tags like `【Verdict: APPROVED】` parse identically to `【结论: APPROVED】`.
        assert_eq!(
            extract_handoff_status("【Verdict: APPROVED】 (conditions: P0 items 1, 2)"),
            "APPROVED"
        );
        assert_eq!(
            extract_handoff_status("【Conclusion: BLOCK】 missing error handling"),
            "BLOCK"
        );
        assert_eq!(
            extract_handoff_status("[VERDICT: need_human]"),
            "NEED_HUMAN"
        );
    }
}
