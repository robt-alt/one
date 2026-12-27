use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::domain::agent::normalize_role_key;
use crate::domain::message::Message;
use crate::domain::orchestration::directives::{
    extract_handoff_status, extract_mentions, sanitize_work_brief,
};
use crate::domain::orchestration::routing_pipeline::RuleTraceEntry;
use crate::domain::room::{Room, RoomMember};
use crate::shared::text::{clean_short, strip_code, take_chars, truncate_chars};

static FENCE_STRIP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)^```(?:json)?\s*|\s*```$").unwrap());
static JSON_OBJ_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\{.*\}").unwrap());

#[derive(Debug, Clone, Default)]
pub struct RerouteHint {
    pub from_name: String,
    pub suggested_role: String,
    pub reason: String,
}

/// One chronological participant step from a sequential multi-agent prior turn
/// (e.g., multi-hop relay or Produce -> Review work-order pipeline).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PriorTurnStep {
    pub agent_id: String,
    pub agent_name: String,
    pub summary: String,
    pub is_work_review: bool,
}

/// Structured Hop-1 prior-turn context strictly separating:
/// - a unique `prior_speaker` (1-on-1 or paused awaiting user),
/// - any conditional `pending_handoff` suggested while awaiting user confirmation, and
/// - `prior_turn_steps` (chronological steps of a sequential multi-agent relay / work-order
///   pipeline that finished without pausing for user; empty after open parallel Hop-1 waves).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hop1PriorContext {
    pub prior_speaker_id: String,
    pub prior_speaker_name: String,
    pub prior_summary: String,
    pub prior_awaiting_user: bool,
    pub prior_awaiting_tail: String,
    /// Trailing paragraph/option-list focus of a long non-`NEED_HUMAN` prior reply (`> 120` chars)
    /// so small Hop-1 routers still see trailing questions/choices even when the agent omitted
    /// an explicit `【结论: NEED_HUMAN】` tag.
    pub prior_closing_tail: String,
    pub pending_handoff_ids: Vec<String>,
    pub pending_handoff_names: Vec<String>,
    pub pending_handoff_hint: String,
    pub prior_turn_steps: Vec<PriorTurnStep>,
}

impl Hop1PriorContext {
    pub fn has_prior_speaker(&self) -> bool {
        !self.prior_speaker_id.trim().is_empty()
    }

    pub fn has_pending_handoff(&self) -> bool {
        !self.pending_handoff_ids.is_empty()
    }

    pub fn has_prior_turn_steps(&self) -> bool {
        !self.prior_turn_steps.is_empty()
    }

    /// Canonical fallback owner for `intent == "follow_up"` in a multi-step sequential turn
    /// (prefers the latest non-review producer over an approving review tail).
    pub fn primary_step_agent_id(&self) -> Option<&str> {
        self.prior_turn_steps
            .iter()
            .rev()
            .find(|s| !s.is_work_review)
            .or_else(|| self.prior_turn_steps.last())
            .map(|s| s.agent_id.as_str())
            .filter(|id| !id.trim().is_empty())
    }
}

#[derive(Debug, Clone, Default)]
pub struct AdminDecision {
    pub next_ids: Vec<String>,
    pub next_names: Vec<String>,
    pub done: bool,
    pub intervene: bool,
    pub notice: String,
    pub notice_code: String,
    pub notice_params: Value,
    pub reason: String,
    pub raw_error: String,
    pub session_id: String,
    pub session_refreshed: bool,
    /// Canonical Hop-1 `intent` declared by the compact schema router (`follow_up`,
    /// `<worker_role>`, `confirm_handoff`, `broadcast`, `others`, `no_reply`).
    /// Empty for Hop 2+ (`action`) and non-schema CLI admin prompts.
    pub declared_intent: String,
    /// Raw resolved candidate IDs parsed from `agents`/`next` prior to `no_reply` suppression,
    /// allowing downstream structural guards to detect contradictory `no_reply` + literal addressee.
    pub raw_agent_ids: Vec<String>,
    /// Name of the final rule in the routing chain that produced or overrode this decision.
    pub matched_rule: String,
    /// Ordered step-by-step evaluation trace of every rule node run for this hop.
    pub trace_steps: Vec<RuleTraceEntry>,
}

/// Returns true if the member's role enum is `companion`.
pub fn is_companion_member(m: &RoomMember) -> bool {
    normalize_role_key(&m.agent.title) == "companion"
}

/// Extract a strictly summary-only digest for an Agent message so small router models
/// never receive verbose raw prose: prefers `meta.summary` (`[SUMMARY: ...]`), and when
/// absent falls back to a concise single-line headline (<= `max_chars`).
pub fn summarize_agent_for_admin(msg: &Message, max_chars: usize) -> String {
    let self_sum = msg
        .meta
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !self_sum.is_empty() {
        return truncate_chars(self_sum, max_chars);
    }
    let first_line = msg
        .content
        .lines()
        .map(|line| {
            line.trim()
                .trim_start_matches(['#', '-', '*', '>', ' '])
                .trim()
        })
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or_else(|| msg.content.trim());
    clean_short(first_line, max_chars, "[代码]")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkdownListKind {
    None,
    Bullet,
    Numbered,
}

fn markdown_list_kind(line: &str) -> MarkdownListKind {
    let t = line.trim_start();
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ") {
        return MarkdownListKind::Bullet;
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits <= 2 {
        let rest = &t[digits..];
        if rest.starts_with(". ")
            || rest.starts_with(") ")
            || rest.starts_with('、')
            || rest.starts_with('）')
        {
            return MarkdownListKind::Numbered;
        }
    }
    MarkdownListKind::None
}

/// Extract the trailing decision-request block from an awaiting-user (`NEED_HUMAN`) message
/// using pure Markdown paragraph/list structure (zero natural-language wordlists):
/// - Strips fenced code blocks, self-directives, and trailing status/verdict markers;
/// - Groups consecutive same-kind trailing list paragraphs (handling both tight and loose lists);
/// - Prepends an immediately preceding short colon lead-in line (`<= 60` chars) if present;
/// - Strips lightweight inline Markdown formatting and caps to `max_chars`.
pub fn extract_awaiting_user_tail(content: &str, max_chars: usize) -> String {
    let stripped = strip_code(&sanitize_work_brief(content));
    // Each paragraph stores `(cleaned_line, list_kind, is_heading)`.
    let mut paragraphs: Vec<Vec<(String, MarkdownListKind, bool)>> = Vec::new();
    let mut current: Vec<(String, MarkdownListKind, bool)> = Vec::new();
    for raw_line in stripped.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                paragraphs.push(std::mem::take(&mut current));
            }
            continue;
        }
        let is_heading = trimmed.starts_with('#');
        let kind = markdown_list_kind(trimmed);
        let cleaned_line = trimmed
            .trim_start_matches(['#', '>', '-', '*', ' '])
            .trim_end_matches('*')
            .replace("**", "")
            .trim()
            .to_string();
        if !cleaned_line.is_empty() {
            current.push((cleaned_line, kind, is_heading));
        }
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }
    let Some(last_para) = paragraphs.pop() else {
        return String::new();
    };

    let mut tail_paras: Vec<Vec<(String, MarkdownListKind, bool)>> = vec![last_para];
    // If the final block is a single closing call-to-action / confirmation paragraph sitting
    // directly below a Markdown option list (including nested sub-bullet option items), pull
    // that option list in so concrete choices are never dropped.
    let is_closing_note = tail_paras[0].len() == 1
        && tail_paras[0][0].1 == MarkdownListKind::None
        && !tail_paras[0][0].2
        && tail_paras[0][0].0.chars().count() <= 140;
    if is_closing_note {
        let first_list_kind = |para: &[(String, MarkdownListKind, bool)]| {
            para.iter()
                .find_map(|(_, k, _)| (*k != MarkdownListKind::None).then_some(*k))
        };
        if let Some(prev_kind) = paragraphs.last().and_then(|p| first_list_kind(p)) {
            if let Some(prev) = paragraphs.pop() {
                tail_paras.push(prev);
                while let Some(earlier) = paragraphs.last() {
                    if earlier.first().map(|(_, k, _)| *k) == Some(prev_kind)
                        && tail_paras.len() < 5
                    {
                        tail_paras.push(paragraphs.pop().unwrap());
                    } else {
                        break;
                    }
                }
            }
        }
    } else {
        // Group consecutive loose-list paragraphs whose leading line shares the same list kind
        // (supports both flat lists and numbered items with nested `- A` / `- B` sub-bullets).
        let tail_kind = tail_paras[0]
            .first()
            .map(|(_, k, _)| *k)
            .unwrap_or(MarkdownListKind::None);
        if tail_kind != MarkdownListKind::None {
            while let Some(prev) = paragraphs.last() {
                if prev.first().map(|(_, k, _)| *k) == Some(tail_kind) && tail_paras.len() < 4 {
                    tail_paras.push(paragraphs.pop().unwrap());
                } else {
                    break;
                }
            }
        }
    }
    tail_paras.reverse();

    let mut selected_lines: Vec<String> = Vec::new();
    if let Some(prev_para) = paragraphs.last() {
        if prev_para.len() == 1 {
            let lead = prev_para[0].0.trim();
            let is_lead = prev_para[0].2 || lead.ends_with(':') || lead.ends_with('：');
            if is_lead && lead.chars().count() <= 60 {
                selected_lines.push(lead.to_string());
            }
        }
    }
    for para in tail_paras {
        for (line, _, _) in para {
            selected_lines.push(line);
        }
    }
    let joined = selected_lines.join(" ");
    if joined.chars().count() > max_chars && selected_lines.len() >= 3 {
        // Budget each line proportionally so multi-question option lists keep every item number
        // & option cue visible inside `max_chars` instead of letting item 1 consume the budget.
        let per_line = (max_chars / selected_lines.len()).clamp(18, 48);
        let compact: Vec<String> = selected_lines
            .iter()
            .map(|l| clean_short(l, per_line, "[代码]"))
            .collect();
        return clean_short(&compact.join(" "), max_chars, "[代码]");
    }
    clean_short(&joined, max_chars, "[代码]")
}

/// Compute unique, human-readable routing labels for `candidate_members`.
/// Uses exact member display name when distinct; appends ` (<agent_id>)` only on duplicate names.
pub fn candidate_route_labels(candidate_members: &[RoomMember]) -> Vec<String> {
    let raw_names: Vec<String> = candidate_members
        .iter()
        .map(|m| m.effective_name().to_string())
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for n in &raw_names {
        *counts.entry(n.as_str()).or_insert(0) += 1;
    }
    candidate_members
        .iter()
        .zip(raw_names.iter())
        .map(|(m, name)| {
            if counts.get(name.as_str()).copied().unwrap_or(0) > 1 {
                format!("{name} ({})", m.agent.id)
            } else {
                name.clone()
            }
        })
        .collect()
}

/// Extract clean name aliases for a member (full display name, raw name, and short prefix before `(` / `（`).
pub fn member_short_aliases(m: &RoomMember) -> Vec<String> {
    let mut aliases = Vec::new();
    let mut push_unique = |s: &str| {
        let clean = s.trim();
        if clean.chars().count() >= 2 && !aliases.iter().any(|x: &String| x == clean) {
            aliases.push(clean.to_string());
        }
    };
    let disp = m.effective_name();
    push_unique(disp);
    push_unique(&m.agent.name);
    for raw in [disp, m.agent.name.as_str()] {
        if let Some(idx) = raw.find(['(', '（']) {
            push_unique(&raw[..idx]);
        }
    }
    aliases
}

/// Detect whether the immediately preceding Hop-1 turn before a new user message was a direct
/// 1-on-1 conversation or `NEED_HUMAN` pause with a specific room member (including a shadowed
/// non-lead explicitly woken by the user via `@`).
///
/// Strictly scoped to Hop 1 with no `last_speakers` and no `reroute_hints`: as soon as the
/// conversation advances to Hop 2+, another speaker replies, or `relay_paused` occurs, any
/// shadowed non-lead automatically drops back out of the main-group candidate pool.
pub fn detect_active_hop1_prior_speaker_id(
    recent_messages: &[Message],
    room: &Room,
    excluded_ids: &HashSet<String>,
    hop: i32,
    last_speakers: &[String],
    reroute_hints: &[RerouteHint],
) -> Option<String> {
    if hop != 1 || !last_speakers.is_empty() || !reroute_hints.is_empty() {
        return None;
    }
    let admin_id = room.admin_agent_id.trim();
    let non_admin_members: Vec<RoomMember> = room
        .members
        .iter()
        .filter(|m| m.agent.id != admin_id && !excluded_ids.contains(&m.agent.id))
        .cloned()
        .collect();
    if non_admin_members.is_empty() {
        return None;
    }
    let prior = detect_hop1_prior_context(
        recent_messages,
        room,
        &non_admin_members,
        hop,
        last_speakers,
    );
    if prior.has_prior_speaker() {
        Some(prior.prior_speaker_id)
    } else {
        None
    }
}

/// Resolve structured Hop-1 prior context from `recent_messages`:
/// - Stops scanning backwards at any `relay_paused` boundary or prior `user` message;
/// - Skips `system`, `is_reroute`, `is_error`, and `is_admin_intervention` noise messages;
/// - Sets `prior_speaker` to the immediately preceding eligible agent when the prior turn
///   was 1-on-1 OR ended waiting for user confirmation (`saw_admin_pause`, `NEED_HUMAN`, or
///   waiting-for-user `[NEXT]` hint) — NEVER sticks after a multi-agent non-waiting broadcast;
/// - Sets `pending_handoff_*` ONLY when awaiting user confirmation AND the `[NEXT]` hint
///   names distinct eligible collaborator(s) other than `[prior_speaker_id]` (never overwrites
///   `prior_speaker` with the handoff target).
pub fn detect_hop1_prior_context(
    recent_messages: &[Message],
    room: &Room,
    eligible_candidates: &[RoomMember],
    hop: i32,
    last_speakers: &[String],
) -> Hop1PriorContext {
    if hop != 1 || !last_speakers.is_empty() || eligible_candidates.is_empty() {
        return Hop1PriorContext::default();
    }
    let Some(last_non_sys_idx) = recent_messages
        .iter()
        .rposition(|m| m.sender_type != "system")
    else {
        return Hop1PriorContext::default();
    };
    if recent_messages[last_non_sys_idx].sender_type != "user" {
        return Hop1PriorContext::default();
    }

    let admin_id = room.admin_agent_id.trim();
    let mut saw_admin_pause = false;
    let mut latest_agent_msg: Option<&Message> = None;
    let mut prev_user_id: Option<i64> = None;
    let mut rev_agent_msgs: Vec<&Message> = Vec::new();
    let mut prev_agent_keys: Vec<String> = Vec::new();

    for m in recent_messages[..last_non_sys_idx].iter().rev() {
        if m.sender_type == "system" {
            let is_pause = m
                .meta
                .get("sys_code")
                .and_then(|v| v.as_str())
                .map(|c| c == "relay_paused")
                .unwrap_or(false);
            if is_pause {
                break;
            }
            continue;
        }
        if m.sender_type == "user" {
            if latest_agent_msg.is_none() {
                // Skip consecutive unanswered user messages (e.g. rapid multi-part follow-ups or
                // retries after a `no_reply` turn) so the preceding active agent stays visible.
                continue;
            }
            prev_user_id = Some(m.id);
            break;
        }
        if m.sender_type == "agent" {
            let is_admin_pause = m
                .meta
                .get("is_admin_intervention")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || (!admin_id.is_empty() && m.sender_id == admin_id);
            if is_admin_pause {
                saw_admin_pause = true;
                continue;
            }
            let is_reroute = m
                .meta
                .get("is_reroute")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let is_error = m
                .meta
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_reroute || is_error {
                continue;
            }
            if latest_agent_msg.is_none() {
                latest_agent_msg = Some(m);
            }
            rev_agent_msgs.push(m);
            let key = if !m.sender_id.trim().is_empty() {
                m.sender_id.trim().to_string()
            } else {
                m.sender_name.trim().to_string()
            };
            if !key.is_empty() && !prev_agent_keys.iter().any(|x| x == &key) {
                prev_agent_keys.push(key);
            }
        }
    }

    let Some(last_ag) = latest_agent_msg else {
        return Hop1PriorContext::default();
    };

    let next_hint = last_ag
        .meta
        .get("next_hint")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let meta_handoff_status = last_ag
        .meta
        .get("handoff_status")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let effective_handoff_status = if !meta_handoff_status.is_empty() {
        meta_handoff_status.to_string()
    } else {
        extract_handoff_status(&last_ag.content)
    };
    let awaiting_user = saw_admin_pause || effective_handoff_status == "NEED_HUMAN";

    let find_eligible_member = |msg: &Message| -> Option<&RoomMember> {
        eligible_candidates
            .iter()
            .find(|m| !msg.sender_id.trim().is_empty() && m.agent.id == msg.sender_id.trim())
            .or_else(|| {
                let name = msg.sender_name.trim();
                if name.is_empty() {
                    None
                } else {
                    eligible_candidates
                        .iter()
                        .find(|m| m.effective_name() == name || m.agent.name == name)
                }
            })
    };

    // Distinguish open multi-agent Hop-1 parallel broadcast waves from sequential multi-hop relays
    // or Produce->Review work-order pipelines using pure message topology metadata (zero wordlists).
    if prev_agent_keys.len() > 1 && !awaiting_user {
        let is_sequential_pipeline = rev_agent_msgs.iter().any(|m| {
            let is_work = m
                .meta
                .get("is_work_conclusion")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || m.meta
                    .get("is_work_review")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            let hop_num = m.meta.get("hop").and_then(|v| v.as_i64()).unwrap_or(1);
            let different_parent = match (
                prev_user_id,
                m.meta.get("parent_msg_id").and_then(|v| v.as_i64()),
            ) {
                (Some(uid), Some(pid)) => pid != uid,
                _ => false,
            };
            is_work || hop_num >= 2 || different_parent
        });
        if !is_sequential_pipeline {
            return Hop1PriorContext::default();
        }

        // Keep each distinct eligible participant's latest substantive message in chronological order.
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut steps_rev: Vec<PriorTurnStep> = Vec::new();
        for m in &rev_agent_msgs {
            let Some(pm) = find_eligible_member(m) else {
                continue;
            };
            if !seen_ids.insert(pm.agent.id.clone()) {
                continue;
            }
            let is_work_review = m
                .meta
                .get("is_work_review")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            steps_rev.push(PriorTurnStep {
                agent_id: pm.agent.id.clone(),
                agent_name: pm.effective_name().to_string(),
                summary: summarize_agent_for_admin(m, 60),
                is_work_review,
            });
            if steps_rev.len() >= 3 {
                break;
            }
        }
        steps_rev.reverse();

        if steps_rev.len() >= 2 {
            return Hop1PriorContext {
                prior_turn_steps: steps_rev,
                ..Default::default()
            };
        }
        if let Some(only) = steps_rev.into_iter().next() {
            return Hop1PriorContext {
                prior_speaker_id: only.agent_id,
                prior_speaker_name: only.agent_name,
                prior_summary: only.summary,
                ..Default::default()
            };
        }
        return Hop1PriorContext::default();
    }

    let prior_member = find_eligible_member(last_ag);

    let mut ctx = Hop1PriorContext::default();
    if let Some(pm) = prior_member {
        ctx.prior_speaker_id = pm.agent.id.clone();
        ctx.prior_speaker_name = pm.effective_name().to_string();
        ctx.prior_summary = summarize_agent_for_admin(last_ag, 60);
        ctx.prior_awaiting_user = awaiting_user;
        if awaiting_user {
            ctx.prior_awaiting_tail = extract_awaiting_user_tail(&last_ag.content, 160);
        } else if last_ag.content.chars().count() > 120 {
            let tail = extract_awaiting_user_tail(&last_ag.content, 160);
            if !tail.is_empty() && !ctx.prior_summary.contains(&tail) {
                ctx.prior_closing_tail = tail;
            }
        }
    }

    if awaiting_user && !next_hint.is_empty() {
        let id_to_name: HashMap<&str, &str> = eligible_candidates
            .iter()
            .map(|m| (m.agent.id.as_str(), m.effective_name()))
            .collect();

        // 1. Prefer explicit `@Member` syntax inside the pending waiting-for-user hint.
        let mut handoff_ids = extract_mentions(next_hint, eligible_candidates, "", false);

        // 2. Fallback: unambiguous collaborator alias mentioned in the pending hint,
        //    preserving order of first appearance so the lead collaborator speaks first.
        if handoff_ids.is_empty() {
            let lower_hint = next_hint.to_lowercase();
            let mut alias_hits: Vec<(usize, String)> = eligible_candidates
                .iter()
                .filter_map(|m| {
                    member_short_aliases(m)
                        .iter()
                        .filter_map(|alias| lower_hint.find(&alias.to_lowercase()))
                        .min()
                        .map(|pos| (pos, m.agent.id.clone()))
                })
                .collect();
            alias_hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            handoff_ids = alias_hits.into_iter().map(|(_, id)| id).collect();
        }

        // Ignore self-led hints where `prior_speaker_id` is itself the lead target (`handoff_ids[0]`):
        // e.g. `设计小芳` asking A/B/C with "待确认后由@设计小芳联动@方案专家..." is NOT handing off away
        // from herself—keeping it in `【上轮待用户拍板】` routes the user's choice straight back to her
        // via `follow_up` (so she can open a huddle or hand off cleanly) instead of pulling the router
        // toward another role prematurely.
        let is_self_led = !ctx.prior_speaker_id.is_empty()
            && handoff_ids
                .first()
                .map(|id| id == &ctx.prior_speaker_id)
                .unwrap_or(false);

        if !handoff_ids.is_empty() && !is_self_led {
            ctx.pending_handoff_names = handoff_ids
                .iter()
                .filter_map(|id| id_to_name.get(id.as_str()).map(|s| (*s).to_string()))
                .collect();
            ctx.pending_handoff_ids = handoff_ids;
            ctx.pending_handoff_hint = truncate_chars(next_hint, 90);
        }
    }

    ctx
}

pub fn extract_json_object(text: &str) -> Option<Map<String, Value>> {
    let stripped = FENCE_STRIP_RE.replace_all(text.trim(), "");
    let cleaned = stripped.trim();
    if cleaned.is_empty() {
        return None;
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(cleaned) {
        return Some(map);
    }
    if let Some(m) = JSON_OBJ_RE.find(cleaned) {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(m.as_str()) {
            return Some(map);
        }
    }
    None
}

/// Extract the canonical Hop-1 `intent` enum token from a compact schema payload.
pub fn extract_declared_intent(payload: &Map<String, Value>) -> String {
    payload
        .get("intent")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn parse_admin_decision(
    payload: &Map<String, Value>,
    candidate_members: &[RoomMember],
    session_id: String,
    session_refreshed: bool,
) -> AdminDecision {
    let action = payload
        .get("action")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let declared_intent = extract_declared_intent(payload);
    let mut done = action == "done"
        || declared_intent == "no_reply"
        || payload.get("done").and_then(|v| v.as_bool()).unwrap_or(false);
    let intervene = action == "stop"
        || payload
            .get("intervene")
            .or_else(|| payload.get("stop"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let mut notice = payload
        .get("notice")
        .or_else(|| payload.get("msg"))
        .and_then(|v| v.as_str())
        .map(|s| take_chars(s.trim(), 1000))
        .unwrap_or_default();
    let reason = payload
        .get("reason")
        .and_then(|v| v.as_str())
        .map(|s| take_chars(s.trim(), 120))
        .unwrap_or_default();

    if intervene {
        let mut notice_code = String::new();
        let mut notice_params = Value::Null;
        if notice.is_empty() {
            if reason.is_empty() {
                notice_code = "admin_intervene_default".to_string();
                notice_params = serde_json::json!({});
                notice = "本轮讨论已暂停：需要你介入拍板后再继续。请告诉我你的决定或下一步指示。".to_string();
            } else {
                notice_code = "admin_intervene_reason".to_string();
                notice_params = serde_json::json!({ "reason": reason });
                notice = format!("本轮讨论已暂停：{reason}。请告诉我你的决定或下一步指示。");
            }
        }
        return AdminDecision {
            next_ids: Vec::new(),
            next_names: Vec::new(),
            done: true,
            intervene: true,
            notice,
            notice_code,
            notice_params,
            reason: if reason.is_empty() {
                "管理员强制叫停并向用户汇报".to_string()
            } else {
                reason
            },
            raw_error: String::new(),
            session_id,
            session_refreshed,
            ..Default::default()
        };
    }

    let mut by_key_or_name: HashMap<String, String> = HashMap::new();
    let mut name_display: HashMap<String, String> = HashMap::new();
    let mut alias_counts: HashMap<String, usize> = HashMap::new();
    for m in candidate_members {
        for alias in member_short_aliases(m) {
            *alias_counts.entry(alias).or_insert(0) += 1;
        }
    }
    let labels = candidate_route_labels(candidate_members);
    for (m, label) in candidate_members.iter().zip(labels.iter()) {
        let disp = m.effective_name().to_string();
        by_key_or_name.insert(m.agent.id.clone(), m.agent.id.clone());
        by_key_or_name.insert(label.clone(), m.agent.id.clone());
        by_key_or_name
            .entry(m.agent.name.clone())
            .or_insert_with(|| m.agent.id.clone());
        by_key_or_name
            .entry(disp.clone())
            .or_insert_with(|| m.agent.id.clone());
        for alias in member_short_aliases(m) {
            if alias_counts.get(&alias).copied().unwrap_or(0) == 1 {
                by_key_or_name.entry(alias).or_insert_with(|| m.agent.id.clone());
            }
        }
        name_display.insert(m.agent.id.clone(), disp);
    }

    let mut raw_agent_ids = Vec::new();
    let mut raw_seen = HashSet::new();
    if let Some(arr) = payload
        .get("agents")
        .or_else(|| payload.get("next"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            if let Some(raw) = item.as_str() {
                let trimmed = raw.trim().trim_start_matches('@');
                let matched = by_key_or_name.get(trimmed).or_else(|| {
                    let stripped = trimmed.trim_matches(['[', ']', '(', ')', '（', '）']);
                    by_key_or_name.get(stripped)
                });
                if let Some(aid) = matched {
                    if raw_seen.insert(aid.clone()) {
                        raw_agent_ids.push(aid.clone());
                    }
                }
            }
        }
    }

    let mut next_ids = Vec::new();
    let mut next_names = Vec::new();
    let mut seen = HashSet::new();
    if action != "done" && declared_intent != "no_reply" {
        for aid in &raw_agent_ids {
            if seen.insert(aid.clone()) {
                next_ids.push(aid.clone());
                if let Some(disp) = name_display.get(aid) {
                    next_names.push(disp.clone());
                }
            }
        }
        if declared_intent == "broadcast" && next_ids.is_empty() {
            for m in candidate_members {
                if seen.insert(m.agent.id.clone()) {
                    next_ids.push(m.agent.id.clone());
                    if let Some(disp) = name_display.get(&m.agent.id) {
                        next_names.push(disp.clone());
                    }
                }
            }
        }
    }

    if next_ids.is_empty() {
        done = true;
    }

    AdminDecision {
        next_ids,
        next_names,
        done,
        intervene: false,
        notice: String::new(),
        notice_code: String::new(),
        notice_params: Value::Null,
        reason,
        raw_error: String::new(),
        session_id,
        session_refreshed,
        declared_intent,
        raw_agent_ids,
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "routing_rules_tests.rs"]
mod tests;
