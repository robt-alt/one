use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, role_label, role_label_zh};
use crate::domain::orchestration::directives::extract_mentions;
use crate::domain::orchestration::loop_detector::{assess_relay_loop, TurnTraceNode};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::routing_rules::{
    is_companion_member, member_short_aliases, AdminDecision, Hop1PriorContext, RerouteHint,
};
use crate::domain::room::{Room, RoomMember};

use super::coarse_role::is_canonical_worker_role;
use super::RoutingTrace;

// ============================================================================
// Pipeline 2: Admin Hop Pre-LLM & Post-LLM Routing Chains
// ============================================================================

pub struct AdminPreInput<'a> {
    pub room: &'a Room,
    pub last_speakers: &'a [String],
    pub reroute_hints: &'a [RerouteHint],
    pub excluded_ids: &'a HashSet<String>,
    /// Optional member ID of the immediately preceding Hop-1 1-on-1 / `NEED_HUMAN` speaker so
    /// direct human follow-ups (e.g. replying "按照b" without re-`@`-mentioning a non-lead) stay
    /// routed to that active conversation partner, then automatically drop out once the turn moves on.
    pub active_prior_speaker_id: Option<&'a str>,
    pub hop: i32,
    pub session_id: &'a str,
}

#[derive(Debug, Clone)]
pub struct AdminRoutingContext {
    pub all_eligible: Vec<RoomMember>,
    pub candidates: Vec<RoomMember>,
    pub trace: RoutingTrace,
}

pub enum AdminPreOutcome {
    Handled(AdminDecision),
    Proceed(AdminRoutingContext),
}

enum PreStep {
    Pass,
    Narrowed(String),
    Handled(AdminDecision, String),
}

trait AdminPreRule: Sync {
    fn name(&self) -> &'static str;
    fn apply(&self, input: &AdminPreInput<'_>, ctx: &mut AdminRoutingContext) -> PreStep;
}

struct CandidatePoolRule;
impl AdminPreRule for CandidatePoolRule {
    fn name(&self) -> &'static str {
        "CandidatePoolRule"
    }
    fn apply(&self, input: &AdminPreInput<'_>, ctx: &mut AdminRoutingContext) -> PreStep {
        let admin_id = input.room.admin_agent_id.trim();
        let mut eligible: Vec<RoomMember> = input
            .room
            .members
            .iter()
            .filter(|m| m.agent.id != admin_id && !input.excluded_ids.contains(&m.agent.id))
            .cloned()
            .collect();
        if eligible.is_empty() && input.excluded_ids.is_empty() {
            eligible = input.room.members.clone();
        }
        // Main-group Role Lead filter: when multiple members share the same normalized role
        // in a top-level main group and a Role Lead is designated, only the Role Lead enters
        // the Group Admin candidate pool (non-lead teammates stay silent at 0 token cost unless
        // explicitly `@`-mentioned, pulled into a Role Huddle, or actively continuing a direct
        // Hop-1 1-on-1 / `NEED_HUMAN` exchange with the user).
        if !input.room.is_huddle() {
            let mut roles_with_lead: HashSet<&'static str> = HashSet::new();
            for m in &eligible {
                if m.is_role_lead {
                    roles_with_lead.insert(normalize_role_key(&m.agent.title));
                }
            }
            if !roles_with_lead.is_empty() {
                let active_prior = if input.hop == 1
                    && input.last_speakers.is_empty()
                    && input.reroute_hints.is_empty()
                {
                    input
                        .active_prior_speaker_id
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                } else {
                    None
                };
                eligible.retain(|m| {
                    let rk = normalize_role_key(&m.agent.title);
                    !roles_with_lead.contains(rk)
                        || m.is_role_lead
                        || active_prior == Some(m.agent.id.as_str())
                });
            }
        }
        let count = eligible.len();
        ctx.all_eligible = eligible.clone();
        ctx.candidates = eligible;
        PreStep::Narrowed(format!("eligible={count}, excluded={}", input.excluded_ids.len()))
    }
}

struct NoCandidateGuardRule;
impl AdminPreRule for NoCandidateGuardRule {
    fn name(&self) -> &'static str {
        "NoCandidateGuardRule"
    }
    fn apply(&self, input: &AdminPreInput<'_>, ctx: &mut AdminRoutingContext) -> PreStep {
        if !ctx.candidates.is_empty() {
            return PreStep::Pass;
        }
        if !input.excluded_ids.is_empty() {
            return PreStep::Handled(
                AdminDecision {
                    done: true,
                    intervene: true,
                    notice: "群内成员均反馈当前问题与自身职责不符，暂无可改派成员，请直接 @ 指定成员或补充说明需求。"
                        .to_string(),
                    notice_code: "admin_all_rerouted".to_string(),
                    notice_params: serde_json::json!({}),
                    reason: "已无可改派候选成员".to_string(),
                    session_id: input.session_id.to_string(),
                    ..Default::default()
                },
                "all_rerouted".to_string(),
            );
        }
        if input.room.is_chief_mode() {
            return PreStep::Handled(
                AdminDecision {
                    done: true,
                    intervene: true,
                    notice: "当前暂无可用的执行智能体，请先在「团队」页配置至少一位智能体。"
                        .to_string(),
                    notice_code: "admin_no_candidate_chief".to_string(),
                    notice_params: serde_json::json!({}),
                    reason: "暂无可用执行智能体".to_string(),
                    session_id: input.session_id.to_string(),
                    ..Default::default()
                },
                "empty_candidates_chief".to_string(),
            );
        }
        PreStep::Handled(
            AdminDecision {
                done: true,
                reason: "群内暂无可调度成员".to_string(),
                ..Default::default()
            },
            "empty_candidates".to_string(),
        )
    }
}

struct RerouteRoleFastPathRule;
impl AdminPreRule for RerouteRoleFastPathRule {
    fn name(&self) -> &'static str {
        "RerouteRoleFastPathRule"
    }
    fn apply(&self, input: &AdminPreInput<'_>, ctx: &mut AdminRoutingContext) -> PreStep {
        if input.reroute_hints.is_empty() {
            return PreStep::Pass;
        }
        let Some(hint) = input
            .reroute_hints
            .iter()
            .rev()
            .find(|h| !h.suggested_role.trim().is_empty())
        else {
            return PreStep::Pass;
        };
        let target_role = normalize_role_key(&hint.suggested_role);
        let role_matches: Vec<RoomMember> = ctx
            .candidates
            .iter()
            .filter(|m| normalize_role_key(&m.agent.title) == target_role)
            .cloned()
            .collect();
        if role_matches.len() == 1 {
            let target = &role_matches[0];
            let disp = target.effective_name().to_string();
            let detail = format!("role={target_role} -> {}", target.agent.id);
            PreStep::Handled(
                AdminDecision {
                    next_ids: vec![target.agent.id.clone()],
                    next_names: vec![disp],
                    done: false,
                    intervene: false,
                    notice: String::new(),
                    notice_code: String::new(),
                    notice_params: serde_json::Value::Null,
                    reason: format!(
                        "按「{}」转交建议，改派「{}」成员回答",
                        hint.from_name,
                        role_label_zh(target_role)
                    ),
                    raw_error: String::new(),
                    session_id: input.session_id.to_string(),
                    session_refreshed: false,
                    ..Default::default()
                },
                detail,
            )
        } else if role_matches.len() > 1 {
            let count = role_matches.len();
            ctx.candidates = role_matches;
            PreStep::Narrowed(format!("role={target_role}, matches={count}"))
        } else {
            PreStep::Pass
        }
    }
}

struct NonSelfRelayFilterRule;
impl AdminPreRule for NonSelfRelayFilterRule {
    fn name(&self) -> &'static str {
        "NonSelfRelayFilterRule"
    }
    fn apply(&self, input: &AdminPreInput<'_>, ctx: &mut AdminRoutingContext) -> PreStep {
        if input.hop <= 1 || !input.reroute_hints.is_empty() || input.last_speakers.is_empty() {
            return PreStep::Pass;
        }
        let before = ctx.candidates.len();
        let non_self: Vec<RoomMember> = ctx
            .candidates
            .iter()
            .filter(|m| {
                !input.last_speakers.iter().any(|s| {
                    s == m.effective_name() || s == &m.display_name || s == &m.agent.name
                })
            })
            .cloned()
            .collect();
        if !non_self.is_empty() && non_self.len() < before {
            let left = non_self.len();
            ctx.candidates = non_self;
            PreStep::Narrowed(format!("excluded_last={}, left={left}", before - left))
        } else {
            PreStep::Pass
        }
    }
}

const ADMIN_PRE_RULES: &[&dyn AdminPreRule] = &[
    &CandidatePoolRule,
    &NoCandidateGuardRule,
    &RerouteRoleFastPathRule,
    &NonSelfRelayFilterRule,
];

/// Run all pure pre-LLM rules in deterministic priority order.
pub fn run_admin_pre_pipeline(input: &AdminPreInput<'_>) -> AdminPreOutcome {
    let mut ctx = AdminRoutingContext {
        all_eligible: Vec::new(),
        candidates: Vec::new(),
        trace: RoutingTrace::default(),
    };
    for rule in ADMIN_PRE_RULES {
        match rule.apply(input, &mut ctx) {
            PreStep::Pass => {
                ctx.trace.record(rule.name(), "admin_pre", "pass", "");
            }
            PreStep::Narrowed(detail) => {
                ctx.trace.record(rule.name(), "admin_pre", "narrowed", detail);
            }
            PreStep::Handled(mut dec, detail) => {
                ctx.trace.record(rule.name(), "admin_pre", "matched", detail);
                dec.matched_rule = ctx.trace.matched_rule.clone();
                dec.trace_steps = ctx.trace.steps;
                return AdminPreOutcome::Handled(dec);
            }
        }
    }
    AdminPreOutcome::Proceed(ctx)
}

pub struct AdminPostInput<'a> {
    pub room: &'a Room,
    pub round_root_text: &'a str,
    pub last_speakers: &'a [String],
    pub prior_ctx: &'a Hop1PriorContext,
    pub wave_hints: &'a [(String, String)],
    pub reroute_hints: &'a [RerouteHint],
    pub required_ids: &'a [String],
    pub all_eligible: &'a [RoomMember],
    pub hop: i32,
    pub last_handoff_status: &'a str,
    pub trace_nodes: &'a [TurnTraceNode],
    pub locale: PromptLocale,
}

trait AdminPostRule: Sync {
    fn name(&self) -> &'static str;
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String>;
}

// ============================================================================
// Pure Metadata-Derived Helpers (ZERO Hardcoded Natural-Language Wordlists)
// ============================================================================

fn contains_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'))
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn ascii_whole_word_pos(token: &str, haystack: &str) -> Option<usize> {
    if token.is_empty() || haystack.len() < token.len() {
        return None;
    }
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(token) {
        let abs = start + rel;
        let end = abs + token.len();
        let prev_ok = haystack[..abs]
            .chars()
            .next_back()
            .map(|c| !is_ascii_word_char(c))
            .unwrap_or(true);
        let next_ok = haystack[end..]
            .chars()
            .next()
            .map(|c| !is_ascii_word_char(c))
            .unwrap_or(true);
        if prev_ok && next_ok {
            return Some(abs);
        }
        start = abs + token.len().max(1);
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    None
}

/// Pure metadata-derived lookup returning the earliest byte offset where `member` is literally
/// named in `root_text` via any full alias OR a unique non-role-label trailing nickname suffix
/// (e.g. `"老王"` from `"开发老王"`, `"Alex"` from `"Dev Alex"`). Uses whole-word matching for
/// ASCII tokens so single-word ASCII names never collide with unrelated words.
pub(super) fn member_literal_mention_pos(
    member: &RoomMember,
    all_members: &[RoomMember],
    root_text: &str,
) -> Option<usize> {
    let lower_root = root_text.to_lowercase();
    if lower_root.trim().is_empty() {
        return None;
    }

    let mut best: Option<usize> = None;
    let mut record = |pos: usize| {
        best = Some(best.map_or(pos, |cur| cur.min(pos)));
    };

    for alias in member_short_aliases(member) {
        let lower_alias = alias.to_lowercase();
        let hit = if contains_cjk(&lower_alias) {
            lower_root.find(&lower_alias)
        } else {
            ascii_whole_word_pos(&lower_alias, &lower_root)
        };
        if let Some(pos) = hit {
            record(pos);
        }
    }

    let role_zh = role_label(&member.agent.title, PromptLocale::ZhCn).to_lowercase();
    let role_en = role_label(&member.agent.title, PromptLocale::EnUs).to_lowercase();
    let mut suffix_candidates: Vec<(String, bool)> = Vec::new();

    for raw in [member.effective_name(), member.agent.name.as_str()] {
        let lower_name = raw.trim().to_lowercase();
        if lower_name.is_empty() {
            continue;
        }
        if lower_name.contains(char::is_whitespace) {
            if let Some(last_word) = lower_name.split_whitespace().last() {
                if last_word.chars().count() >= 2 {
                    let is_cjk = contains_cjk(last_word);
                    if !suffix_candidates.iter().any(|(s, _)| s == last_word) {
                        suffix_candidates.push((last_word.to_string(), is_cjk));
                    }
                }
            }
        } else if contains_cjk(&lower_name) {
            let chars: Vec<char> = lower_name.chars().collect();
            if chars.len() >= 3 {
                let suf: String = chars[chars.len() - 2..].iter().collect();
                if contains_cjk(&suf) && !suffix_candidates.iter().any(|(s, _)| s == &suf) {
                    suffix_candidates.push((suf, true));
                }
            }
        }
    }

    for (suf, is_cjk) in suffix_candidates {
        if role_zh.contains(&suf) || role_en.contains(&suf) {
            continue;
        }
        let pos_opt = if is_cjk {
            lower_root.find(&suf)
        } else {
            ascii_whole_word_pos(&suf, &lower_root)
        };
        let Some(pos) = pos_opt else {
            continue;
        };
        let match_count = all_members
            .iter()
            .filter(|m| {
                let eff = m.effective_name().to_lowercase();
                let raw = m.agent.name.to_lowercase();
                eff.ends_with(&suf) || raw.ends_with(&suf)
            })
            .count();
        if match_count == 1 {
            record(pos);
        }
    }
    best
}

pub(super) fn member_literally_named_in_text(
    member: &RoomMember,
    all_members: &[RoomMember],
    root_text: &str,
) -> bool {
    member_literal_mention_pos(member, all_members, root_text).is_some()
}

pub(super) fn match_members_in_text<'a>(
    members: &'a [RoomMember],
    text: &str,
) -> Vec<&'a RoomMember> {
    let lower = text.to_lowercase();
    if lower.trim().is_empty() {
        return Vec::new();
    }
    members
        .iter()
        .filter(|m| {
            member_short_aliases(m)
                .iter()
                .any(|alias| lower.contains(&alias.to_lowercase()))
        })
        .collect()
}

pub(super) fn hop2_eligible_candidates(
    all_eligible: &[RoomMember],
    last_speakers: &[String],
) -> Vec<RoomMember> {
    if last_speakers.is_empty() || all_eligible.len() <= 1 {
        return all_eligible.to_vec();
    }
    let last_set: HashSet<&str> = last_speakers.iter().map(String::as_str).collect();
    let filtered: Vec<RoomMember> = all_eligible
        .iter()
        .filter(|m| {
            let nick = m.room_nickname.trim();
            !last_set.contains(m.effective_name())
                && !last_set.contains(m.agent.name.as_str())
                && (nick.is_empty() || !last_set.contains(nick))
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        all_eligible.to_vec()
    } else {
        filtered
    }
}

fn apply_targets(
    decision: &mut AdminDecision,
    targets: &[&RoomMember],
    tag: &str,
) -> Option<String> {
    let next_ids: Vec<String> = targets.iter().map(|m| m.agent.id.clone()).collect();
    if next_ids == decision.next_ids && decision.done == next_ids.is_empty() {
        return None;
    }
    let prev = decision.next_ids.join(",");
    decision.next_ids = next_ids;
    decision.next_names = targets
        .iter()
        .map(|m| m.effective_name().to_string())
        .collect();
    decision.done = decision.next_ids.is_empty();
    Some(format!("{tag}, [{prev}] -> [{}]", decision.next_ids.join(",")))
}

// ============================================================================
// Post-LLM Guard Chain
// ============================================================================

/// Deterministic control-plane guard protecting healthy explicit `@Member` internal handoffs
/// without any hardcoded global `hop` cutoff (pure graph cycle × DEFLATE novelty loop detector).
struct ExplicitRelayGuardRule;
impl AdminPostRule for ExplicitRelayGuardRule {
    fn name(&self) -> &'static str {
        "ExplicitRelayGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if !decision.raw_error.is_empty()
            || !input.reroute_hints.is_empty()
            || input.last_handoff_status == "NEED_HUMAN"
            || input.hop <= 1
            || input.wave_hints.is_empty()
        {
            return None;
        }

        let is_block = input.last_handoff_status == "BLOCK";
        let is_blank_default_stop = decision.intervene
            && (decision.notice_code == "admin_intervene_default"
                || decision.notice.trim().is_empty());
        let is_empty_done = !decision.intervene && decision.done && decision.next_ids.is_empty();

        let should_check = if is_block {
            decision.intervene || is_empty_done
        } else {
            is_blank_default_stop || is_empty_done
        };
        if !should_check {
            return None;
        }

        let hints_joined = input
            .wave_hints
            .iter()
            .map(|(_, h)| h.as_str())
            .collect::<Vec<_>>()
            .join("；");

        let hop2_candidates = hop2_eligible_candidates(input.all_eligible, input.last_speakers);
        let at_ids = extract_mentions(&hints_joined, &hop2_candidates, "", false);
        if at_ids.is_empty() {
            return None;
        }

        let id_to_name_owned: HashMap<String, String> = input
            .room
            .members
            .iter()
            .map(|m| (m.agent.id.clone(), m.effective_name().to_string()))
            .collect();
        let assessment = assess_relay_loop(input.trace_nodes, &at_ids, &id_to_name_owned);
        if assessment.signal.is_loop() {
            if is_blank_default_stop {
                let diag = assessment.signal.format_warning(input.locale);
                if !diag.is_empty() {
                    decision.notice = diag;
                    decision.notice_code.clear();
                    decision.notice_params = Value::Null;
                }
            }
            return None;
        }

        let id_to_name: HashMap<&str, String> = hop2_candidates
            .iter()
            .map(|m| (m.agent.id.as_str(), m.effective_name().to_string()))
            .collect();
        let was = if decision.intervene { "stop" } else { "done" };
        decision.intervene = false;
        decision.done = false;
        decision.notice.clear();
        decision.notice_code.clear();
        decision.notice_params = Value::Null;
        decision.next_names = at_ids
            .iter()
            .filter_map(|id| id_to_name.get(id.as_str()).cloned())
            .collect();
        decision.next_ids = at_ids;
        decision.reason = if is_block {
            format!(
                "审查结论为 BLOCK 且仍在收敛推进，按推进建议交由 {} 修订（防误叫停守卫）",
                decision.next_names.join("、")
            )
        } else {
            format!(
                "按明确的内部交接建议交由 {} 继续处理（无环路停滞，防空理由误叫停守卫）",
                decision.next_names.join("、")
            )
        };
        let tag = if is_block { "block" } else { "handoff" };
        Some(format!(
            "rescued_{tag}_{was} -> [{}] (edge_x{}, novelty={})",
            decision.next_ids.join(","),
            assessment.max_active_edge_count,
            assessment
                .latest_novelty
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "n/a".to_string())
        ))
    }
}

/// Zero-wordlist structural resolver ensuring consistency between the compact router's
/// `intent` enum and `agents` keys on Hop 1, and aligning Hop 2+ `next` picks against
/// explicit `@member` syntax tokens in `wave_hints` while preserving Group Admin `stop`/`done`.
/// Complete no-op on Hop 1 when `declared_intent` is empty (non-schema CLI admins).
struct IntentResolutionGuardRule;
impl AdminPostRule for IntentResolutionGuardRule {
    fn name(&self) -> &'static str {
        "IntentResolutionGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if decision.intervene || !decision.raw_error.is_empty() {
            return None;
        }
        let intent = decision.declared_intent.trim().to_ascii_lowercase();
        if intent.is_empty() {
            // Hop 2+ structural `@member` alignment on `action == "next"` only.
            if input.last_speakers.is_empty()
                || decision.done
                || decision.next_ids.is_empty()
                || input.wave_hints.is_empty()
            {
                return None;
            }
            let hop2_candidates = hop2_eligible_candidates(input.all_eligible, input.last_speakers);
            let hints_joined = input
                .wave_hints
                .iter()
                .map(|(_, h)| h.as_str())
                .collect::<Vec<_>>()
                .join("；");
            let at_ids = extract_mentions(&hints_joined, &hop2_candidates, "", false);
            if at_ids.is_empty() {
                return None;
            }
            let named_members = match_members_in_text(&hop2_candidates, &hints_joined);
            let named_id_set: HashSet<&str> = named_members
                .iter()
                .map(|m| m.agent.id.as_str())
                .chain(at_ids.iter().map(String::as_str))
                .collect();

            let mut aligned_ids: Vec<String> = Vec::new();
            for id in &at_ids {
                if !aligned_ids.contains(id) {
                    aligned_ids.push(id.clone());
                }
            }
            for id in &decision.next_ids {
                if named_id_set.contains(id.as_str()) && !aligned_ids.contains(id) {
                    aligned_ids.push(id.clone());
                }
            }
            let same_set = aligned_ids.len() == decision.next_ids.len()
                && aligned_ids.iter().all(|id| decision.next_ids.contains(id));
            if same_set {
                return None;
            }
            let id_to_name: HashMap<&str, String> = hop2_candidates
                .iter()
                .map(|m| (m.agent.id.as_str(), m.effective_name().to_string()))
                .collect();
            let prev = decision.next_ids.join(",");
            decision.next_names = aligned_ids
                .iter()
                .filter_map(|id| id_to_name.get(id.as_str()).cloned())
                .collect();
            decision.next_ids = aligned_ids;
            decision.done = false;
            return Some(format!(
                "hop2_explicit_mention={}, [{prev}] -> [{}]",
                at_ids.join(","),
                decision.next_ids.join(",")
            ));
        }

        let by_id: HashMap<&str, &RoomMember> = input
            .all_eligible
            .iter()
            .map(|m| (m.agent.id.as_str(), m))
            .collect();

        // Grounded literal member names present in the model's selected `agents`,
        // ordered by earliest appearance in the user's message so the first-named leads.
        let candidate_selected_ids: &[String] = if intent == "no_reply" && decision.next_ids.is_empty() {
            &decision.raw_agent_ids
        } else {
            &decision.next_ids
        };
        let mut named_with_pos: Vec<(usize, &RoomMember)> = candidate_selected_ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .filter_map(|m| {
                member_literal_mention_pos(m, input.all_eligible, input.round_root_text)
                    .map(|pos| (pos, m))
            })
            .collect();

        // 1. Explicit silence (`no_reply`) -> honor cleanly with zero keyword override,
        //    UNLESS the model simultaneously populated `agents` with a member literally named
        //    in the user's message (structural contradiction on negative-constraint prompts
        //    like "don't let A interrupt, let B speak" where `agents` holds grounded B).
        if intent == "no_reply" {
            if !named_with_pos.is_empty() {
                named_with_pos.sort_by_key(|(pos, _)| *pos);
                let named_in_agents: Vec<&RoomMember> =
                    named_with_pos.into_iter().map(|(_, m)| m).collect();
                return apply_targets(decision, &named_in_agents, "grounded_named_over_no_reply");
            }
            return apply_targets(decision, &[], "intent=no_reply");
        }

        // 2. Grounded literal member names present in the model's selected `agents`.
        //    When the user's message literally mentions >= 2 distinct eligible members (e.g. SVO
        //    "Reviewer check Architect's diagram") and `agents` picked a member whose role conflicts
        //    with a canonical worker-role `intent`, reconcile to the literally named member(s)
        //    matching `intent` (preserving single-member cross-role asks & multi-member asks).
        if !named_with_pos.is_empty() {
            named_with_pos.sort_by_key(|(pos, _)| *pos);
            let named_in_agents: Vec<&RoomMember> =
                named_with_pos.into_iter().map(|(_, m)| m).collect();
            if is_canonical_worker_role(intent.as_str())
                && !named_in_agents
                    .iter()
                    .any(|m| normalize_role_key(&m.agent.title) == intent)
            {
                let mut all_named_in_text: Vec<(usize, &RoomMember)> = input
                    .all_eligible
                    .iter()
                    .filter_map(|m| {
                        member_literal_mention_pos(m, input.all_eligible, input.round_root_text)
                            .map(|pos| (pos, m))
                    })
                    .collect();
                if all_named_in_text.len() >= 2 {
                    all_named_in_text.sort_by_key(|(pos, _)| *pos);
                    let intent_matched_named: Vec<&RoomMember> = all_named_in_text
                        .into_iter()
                        .map(|(_, m)| m)
                        .filter(|m| normalize_role_key(&m.agent.title) == intent)
                        .collect();
                    if !intent_matched_named.is_empty() {
                        return apply_targets(
                            decision,
                            &intent_matched_named,
                            "grounded_multi_named_intent_reconcile",
                        );
                    }
                }
            }
            return apply_targets(decision, &named_in_agents, "grounded_named_agents");
        }

        // 3. Pure structural intent resolution
        match intent.as_str() {
            "broadcast" => {
                if input.all_eligible.is_empty() {
                    return None;
                }
                let non_shadowed: Vec<&RoomMember> = input
                    .all_eligible
                    .iter()
                    .filter(|m| !input.room.is_shadowed_non_lead_in_main_group(&m.agent.id))
                    .collect();
                let all_refs: Vec<&RoomMember> = if non_shadowed.is_empty() {
                    input.all_eligible.iter().collect()
                } else {
                    non_shadowed
                };
                apply_targets(decision, &all_refs, "intent=broadcast")
            }
            "others" => {
                if !input.all_eligible.is_empty()
                    && decision.next_ids.len() == input.all_eligible.len()
                {
                    return None;
                }
                let prior_id = input.prior_ctx.prior_speaker_id.as_str();
                let is_excluded_prev = |m: &RoomMember| -> bool {
                    (!prior_id.is_empty() && m.agent.id == prior_id)
                        || input
                            .last_speakers
                            .iter()
                            .any(|s| s == m.effective_name() || s == &m.agent.name)
                };
                let pool: Vec<&RoomMember> = input
                    .all_eligible
                    .iter()
                    .filter(|m| !is_companion_member(m) && !is_excluded_prev(m))
                    .collect();
                if pool.is_empty() {
                    return None;
                }
                let pool_set: HashSet<&str> = pool.iter().map(|m| m.agent.id.as_str()).collect();
                let filtered: Vec<&RoomMember> = decision
                    .next_ids
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied())
                    .filter(|m| pool_set.contains(m.agent.id.as_str()))
                    .collect();
                let final_targets = if filtered.is_empty() { pool } else { filtered };
                apply_targets(decision, &final_targets, "intent=others")
            }
            "confirm_handoff" => {
                if !input.prior_ctx.has_pending_handoff() {
                    return None;
                }
                let targets: Vec<&RoomMember> = input
                    .prior_ctx
                    .pending_handoff_ids
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied())
                    .collect();
                if targets.is_empty() {
                    return None;
                }
                apply_targets(decision, &targets, "intent=confirm_handoff")
            }
            "follow_up" => {
                if input.prior_ctx.has_prior_speaker() {
                    // Strictly orthogonal to `confirm_handoff`: when the model explicitly picks
                    // `follow_up` (rejecting the adjacent `confirm_handoff`), stay deterministically
                    // on `[Prior Speaker]` so pushback/questions are never hijacked to pending handoff.
                    let Some(prior) = by_id.get(input.prior_ctx.prior_speaker_id.as_str()).copied()
                    else {
                        return None;
                    };
                    return apply_targets(decision, &[prior], "intent=follow_up");
                }
                if input.prior_ctx.has_prior_turn_steps() {
                    let step_ids: HashSet<&str> = input
                        .prior_ctx
                        .prior_turn_steps
                        .iter()
                        .map(|s| s.agent_id.as_str())
                        .collect();
                    let in_steps: Vec<&RoomMember> = decision
                        .next_ids
                        .iter()
                        .filter_map(|id| by_id.get(id.as_str()).copied())
                        .filter(|m| step_ids.contains(m.agent.id.as_str()))
                        .collect();
                    if !in_steps.is_empty() {
                        return apply_targets(decision, &in_steps, "intent=follow_up(prior_steps)");
                    }
                    if let Some(primary_id) = input.prior_ctx.primary_step_agent_id() {
                        if let Some(primary) = by_id.get(primary_id).copied() {
                            return apply_targets(
                                decision,
                                &[primary],
                                "intent=follow_up(prior_primary)",
                            );
                        }
                    }
                }
                None
            }
            rk if is_canonical_worker_role(rk) => {
                let role_matches: Vec<&RoomMember> = input
                    .all_eligible
                    .iter()
                    .filter(|m| normalize_role_key(&m.agent.title) == rk)
                    .collect();
                if role_matches.is_empty() {
                    return None;
                }
                let role_set: HashSet<&str> =
                    role_matches.iter().map(|m| m.agent.id.as_str()).collect();
                let in_role: Vec<&RoomMember> = decision
                    .next_ids
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied())
                    .filter(|m| role_set.contains(m.agent.id.as_str()))
                    .collect();
                let final_targets = if !in_role.is_empty() {
                    in_role
                } else if !input.room.is_huddle() && role_matches.iter().any(|m| m.is_role_lead) {
                    role_matches
                        .into_iter()
                        .filter(|m| m.is_role_lead)
                        .collect()
                } else {
                    role_matches
                };
                apply_targets(decision, &final_targets, &format!("intent={rk}"))
            }
            _ => None,
        }
    }
}

struct MandatoryMentionGuardRule;
impl AdminPostRule for MandatoryMentionGuardRule {
    fn name(&self) -> &'static str {
        "MandatoryMentionGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if decision.intervene || !decision.next_ids.is_empty() || input.required_ids.is_empty() {
            return None;
        }
        let id_to_name: HashMap<&str, String> = input
            .room
            .members
            .iter()
            .map(|m| (m.agent.id.as_str(), m.effective_name().to_string()))
            .collect();
        decision.next_ids = input.required_ids.to_vec();
        decision.next_names = input
            .required_ids
            .iter()
            .filter_map(|id| id_to_name.get(id.as_str()).cloned())
            .collect();
        decision.done = false;
        decision.reason = format!("保障用户点名的 {} 必答", decision.next_names.join("、"));
        Some(format!("enforced=[{}]", decision.next_ids.join(",")))
    }
}

struct RerouteFallbackGuardRule;
impl AdminPostRule for RerouteFallbackGuardRule {
    fn name(&self) -> &'static str {
        "RerouteFallbackGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if input.reroute_hints.is_empty()
            || !decision.next_ids.is_empty()
            || decision.intervene
            || !decision.raw_error.is_empty()
        {
            return None;
        }
        let suggested_role = input
            .reroute_hints
            .iter()
            .rev()
            .find(|r| !r.suggested_role.is_empty())
            .map(|r| r.suggested_role.as_str())
            .unwrap_or("");
        let picked = if !suggested_role.is_empty() {
            input
                .all_eligible
                .iter()
                .find(|m| normalize_role_key(&m.agent.title) == suggested_role)
        } else {
            None
        }
        .or_else(|| input.all_eligible.iter().find(|m| !is_companion_member(m)))
        .or_else(|| input.all_eligible.first())?;

        decision.next_ids = vec![picked.agent.id.clone()];
        decision.next_names = vec![picked.effective_name().to_string()];
        decision.done = false;
        if decision.reason.is_empty() {
            decision.reason = "职责不符快速改派其他成员回答".to_string();
        }
        Some(format!("fallback -> {}", picked.agent.id))
    }
}

/// Deterministic single-responder selector for 1-on-1 Chief (`chat_mode == "chief"`) chats
/// when the semantic router returns silence (`no_reply` / empty `next_ids`) or an unsolicited
/// group-style `broadcast` fan-out. Zero hardcoded agent IDs or names:
/// 1. Active `prior_speaker` (or primary producer in `prior_turn_steps`) for 1-on-1 continuity;
/// 2. `planning` lead -> `planning` (Chief Strategist / front-desk lead);
/// 3. `general` lead -> `general`;
/// 4. Any non-`companion` role lead -> any non-`companion` member -> first eligible member.
pub(super) fn pick_chief_fallback_responder<'a>(
    all_eligible: &'a [RoomMember],
    prior_ctx: &Hop1PriorContext,
) -> Option<&'a RoomMember> {
    if prior_ctx.has_prior_speaker() {
        if let Some(m) = all_eligible
            .iter()
            .find(|m| m.agent.id == prior_ctx.prior_speaker_id)
        {
            return Some(m);
        }
    }
    if let Some(primary_id) = prior_ctx.primary_step_agent_id() {
        if let Some(m) = all_eligible.iter().find(|m| m.agent.id == primary_id) {
            return Some(m);
        }
    }
    let find_role = |rk: &str| -> Option<&'a RoomMember> {
        all_eligible
            .iter()
            .find(|m| normalize_role_key(&m.agent.title) == rk && m.is_role_lead)
            .or_else(|| {
                all_eligible
                    .iter()
                    .find(|m| normalize_role_key(&m.agent.title) == rk)
            })
    };
    find_role("planning")
        .or_else(|| find_role("general"))
        .or_else(|| {
            all_eligible
                .iter()
                .find(|m| m.is_role_lead && !is_companion_member(m))
        })
        .or_else(|| all_eligible.iter().find(|m| !is_companion_member(m)))
        .or_else(|| all_eligible.first())
}

/// Deterministic Hop-1 single-entry guardrail for `chat_mode == "chief"` ("My Chief") rooms:
/// - Never leave a direct user message to "My Chief" unanswered (`no_reply` / empty `next_ids`),
///   preventing short/ambiguous/casual messages (e.g. typos, emotions, greetings) from silently
///   collapsing into a hidden `"群管理员收尾"` trace with zero visible reply;
/// - Collapse unsolicited `broadcast` fan-outs on greetings/ambiguous inputs into a single Chief
///   responder instead of waking every specialist in parallel and hiding N-1 replies inside Details.
/// Complete no-op for normal multi-agent group chats, Role Huddles, Hop 2+, errors, and interventions.
struct ChiefSingleEntryGuardRule;
impl AdminPostRule for ChiefSingleEntryGuardRule {
    fn name(&self) -> &'static str {
        "ChiefSingleEntryGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if !input.room.is_chief_mode()
            || input.room.is_huddle()
            || input.hop != 1
            || decision.intervene
            || !decision.raw_error.is_empty()
            || input.all_eligible.is_empty()
        {
            return None;
        }

        if decision.next_ids.is_empty() {
            let picked = pick_chief_fallback_responder(input.all_eligible, input.prior_ctx)?;
            decision.next_ids = vec![picked.agent.id.clone()];
            decision.next_names = vec![picked.effective_name().to_string()];
            decision.done = false;
            if decision.reason.is_empty() {
                decision.reason = format!("主管单入口自动承接，由 {} 响应", picked.effective_name());
            }
            return Some(format!("chief_no_reply_fallback -> {}", picked.agent.id));
        }

        if decision.declared_intent.eq_ignore_ascii_case("broadcast") && decision.next_ids.len() > 1
        {
            let explicit_all = input.round_root_text.contains("@所有人")
                || input.round_root_text.to_ascii_lowercase().contains("@all");
            let literal_named_count = input
                .all_eligible
                .iter()
                .filter(|m| {
                    member_literally_named_in_text(m, input.all_eligible, input.round_root_text)
                })
                .count();
            if !explicit_all && literal_named_count < 2 && input.required_ids.len() < 2 {
                let picked = pick_chief_fallback_responder(input.all_eligible, input.prior_ctx)?;
                let prev = decision.next_ids.join(",");
                decision.next_ids = vec![picked.agent.id.clone()];
                decision.next_names = vec![picked.effective_name().to_string()];
                decision.done = false;
                decision.reason = format!("主管单入口收敛响应，由 {} 承接", picked.effective_name());
                return Some(format!(
                    "chief_collapse_broadcast, [{prev}] -> [{}]",
                    picked.agent.id
                ));
            }
        }

        None
    }
}

const ADMIN_POST_RULES: &[&dyn AdminPostRule] = &[
    &ExplicitRelayGuardRule,
    &IntentResolutionGuardRule,
    &MandatoryMentionGuardRule,
    &RerouteFallbackGuardRule,
    &ChiefSingleEntryGuardRule,
];

/// Run all post-LLM guard & fallback rules, updating `decision` and attaching the full rule trace.
pub fn run_admin_post_pipeline(
    input: &AdminPostInput<'_>,
    decision: &mut AdminDecision,
    trace: &mut RoutingTrace,
) {
    for rule in ADMIN_POST_RULES {
        if let Some(detail) = rule.apply(input, decision) {
            trace.record(rule.name(), "admin_post", "overridden", detail);
        } else {
            trace.record(rule.name(), "admin_post", "pass", "");
        }
    }
    decision.matched_rule = trace.matched_rule.clone();
    decision.trace_steps = trace.steps.clone();
}

#[cfg(test)]
#[path = "admin_guards_tests.rs"]
mod tests;
