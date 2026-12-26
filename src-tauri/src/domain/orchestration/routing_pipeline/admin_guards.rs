use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, role_label, role_label_zh};
use crate::domain::orchestration::directives::{extract_mentions, is_waiting_for_user_hint_for};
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
        // explicitly `@`-mentioned or pulled into a Role Huddle).
        if !input.room.is_huddle() {
            let mut roles_with_lead: HashSet<&'static str> = HashSet::new();
            for m in &eligible {
                if m.is_role_lead {
                    roles_with_lead.insert(normalize_role_key(&m.agent.title));
                }
            }
            if !roles_with_lead.is_empty() {
                eligible.retain(|m| {
                    let rk = normalize_role_key(&m.agent.title);
                    !roles_with_lead.contains(rk) || m.is_role_lead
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

fn ascii_whole_word_in(token: &str, haystack: &str) -> bool {
    if token.is_empty() || haystack.len() < token.len() {
        return false;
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
            return true;
        }
        start = abs + token.len().max(1);
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

/// Pure metadata-derived check: returns true if `member` is literally named in `root_text`
/// via any full alias OR a unique non-role-label trailing nickname suffix (e.g. `"老王"` from
/// `"开发老王"`, `"Alex"` from `"Dev Alex"`). Uses whole-word matching for ASCII tokens so
/// single-word ASCII names never collide with unrelated words.
pub(super) fn member_literally_named_in_text(
    member: &RoomMember,
    all_members: &[RoomMember],
    root_text: &str,
) -> bool {
    let lower_root = root_text.to_lowercase();
    if lower_root.trim().is_empty() {
        return false;
    }

    for alias in member_short_aliases(member) {
        let lower_alias = alias.to_lowercase();
        let hit = if contains_cjk(&lower_alias) {
            lower_root.contains(&lower_alias)
        } else {
            ascii_whole_word_in(&lower_alias, &lower_root)
        };
        if hit {
            return true;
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
        let present = if is_cjk {
            lower_root.contains(&suf)
        } else {
            ascii_whole_word_in(&suf, &lower_root)
        };
        if !present {
            continue;
        }
        let match_count = all_members
            .iter()
            .filter(|m| {
                let eff = m.effective_name().to_lowercase();
                let raw = m.agent.name.to_lowercase();
                eff.ends_with(&suf) || raw.ends_with(&suf)
            })
            .count();
        if match_count == 1 {
            return true;
        }
    }
    false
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
        let user_label = input.room.effective_user_label("用户");
        if is_waiting_for_user_hint_for(&hints_joined, user_label) {
            return None;
        }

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

        // 1. Explicit silence (`no_reply`) -> honor cleanly with zero keyword override
        if intent == "no_reply" {
            return apply_targets(decision, &[], "intent=no_reply");
        }

        let by_id: HashMap<&str, &RoomMember> = input
            .all_eligible
            .iter()
            .map(|m| (m.agent.id.as_str(), m))
            .collect();

        // 2. Grounded literal member names present in the model's selected `agents`
        let named_in_agents: Vec<&RoomMember> = decision
            .next_ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .filter(|m| {
                member_literally_named_in_text(m, input.all_eligible, input.round_root_text)
            })
            .collect();
        if !named_in_agents.is_empty() {
            return apply_targets(decision, &named_in_agents, "grounded_named_agents");
        }

        // 3. Pure structural intent resolution
        match intent.as_str() {
            "broadcast" => {
                if input.all_eligible.is_empty() {
                    return None;
                }
                let all_refs: Vec<&RoomMember> = input.all_eligible.iter().collect();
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
                    // Honor pending handoff if the model pointed `agents` directly at the pending
                    // handoff target set; otherwise deterministically continue 1-on-1 with prior speaker.
                    if input.prior_ctx.has_pending_handoff() && !decision.next_ids.is_empty() {
                        let handoff_targets: Vec<&RoomMember> = input
                            .prior_ctx
                            .pending_handoff_ids
                            .iter()
                            .filter_map(|id| by_id.get(id.as_str()).copied())
                            .collect();
                        let handoff_set: HashSet<&str> =
                            handoff_targets.iter().map(|m| m.agent.id.as_str()).collect();
                        let matches_handoff = !handoff_targets.is_empty()
                            && decision.next_ids.len() == handoff_set.len()
                            && decision
                                .next_ids
                                .iter()
                                .all(|id| handoff_set.contains(id.as_str()));
                        if matches_handoff {
                            return apply_targets(
                                decision,
                                &handoff_targets,
                                "intent=follow_up(pending_handoff)",
                            );
                        }
                    }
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
                let final_targets = if in_role.is_empty() {
                    role_matches
                } else {
                    in_role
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

const ADMIN_POST_RULES: &[&dyn AdminPostRule] = &[
    &ExplicitRelayGuardRule,
    &IntentResolutionGuardRule,
    &MandatoryMentionGuardRule,
    &RerouteFallbackGuardRule,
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
mod tests {
    use super::*;
    use crate::domain::orchestration::routing_rules::{extract_json_object, parse_admin_decision};
    use serde_json::json;

    fn mk_member(id: &str, name: &str, title: &str) -> RoomMember {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "title": title,
            "personality": "",
            "avatar_emoji": "🤖",
            "avatar_color": "#1456f0",
            "provider": "codex",
            "model": "",
            "reasoning_effort": "",
            "role_prompt": "",
            "default_cwd": "",
            "sandbox_mode": "readonly",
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
        .unwrap()
    }

    fn mk_room(members: &[RoomMember]) -> Room {
        serde_json::from_value(json!({
            "id": "r1",
            "name": "测试群",
            "kind": "group",
            "cwd": "",
            "auto_relay": true,
            "max_hops": 6,
            "blackboard": "",
            "user_nickname": "",
            "avatar_emoji": "",
            "avatar_color": "",
            "avatar_url": "",
            "admin_enabled": true,
            "admin_agent_id": "ag_1",
            "admin_agent": null,
            "admin_provider": "builtin",
            "admin_model": "",
            "admin_effort": "",
            "source_kind": "",
            "source_session_id": "",
            "workspace_id": "ws_default",
            "pinned": false,
            "paused": false,
            "last_read_msg_id": 0,
            "unread_count": 0,
            "dissolved_at": null,
            "created_at": 0.0,
            "updated_at": 0.0,
            "members": members,
            "message_count": 0,
            "last_message": null
        }))
        .unwrap()
    }

    fn run_hop1(
        room: &Room,
        members: &[RoomMember],
        raw_json: &str,
        root_text: &str,
        prior_ctx: &Hop1PriorContext,
    ) -> AdminDecision {
        let payload = extract_json_object(raw_json).unwrap();
        let mut dec = parse_admin_decision(&payload, members, String::new(), false);
        let mut trace = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room,
                round_root_text: root_text,
                last_speakers: &[],
                prior_ctx,
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec,
            &mut trace,
        );
        dec
    }

    #[test]
    fn literal_metadata_name_matching_handles_cjk_suffixes_and_ascii_word_boundaries() {
        let zh_members = vec![
            mk_member("ag_2", "方案专家", "planning"),
            mk_member("ag_3", "审核专家", "review"),
            mk_member("ag_4", "开发专家", "execution"),
            mk_member("ag_5", "开发老王", "execution"),
        ];
        // Unique CJK 2-char suffix ("老王") matches 开发老王; ambiguous ("专家") or role noun ("方案") does not
        assert!(member_literally_named_in_text(&zh_members[3], &zh_members, "老王对方有没有给我接口档案"));
        assert!(!member_literally_named_in_text(&zh_members[0], &zh_members, "挑挑这个方案的漏洞"));
        assert!(!member_literally_named_in_text(&zh_members[0], &zh_members, "专家帮忙看下"));

        // Single-word ASCII names must require whole-word match (never slice "er" into "everyone"!)
        let en_members = vec![
            mk_member("ag_2", "Architect", "planning"),
            mk_member("ag_3", "Reviewer", "review"),
            mk_member("ag_4", "Dev Alex", "execution"),
            mk_member("ag_7", "Designer Mia", "creative"),
        ];
        assert!(!member_literally_named_in_text(&en_members[1], &en_members, "Good morning everyone, ready?"));
        assert!(member_literally_named_in_text(&en_members[2], &en_members, "Alex, did the build finish cleanly?"));
        assert!(!member_literally_named_in_text(&en_members[2], &en_members, "The alexander theorem applies"));
        assert!(member_literally_named_in_text(&en_members[3], &en_members, "Mia please polish this button"));
    }

    #[test]
    fn zero_wordlist_intent_resolution_covers_all_orthogonal_intents_and_regressions() {
        let members = vec![
            mk_member("ag_2", "方案专家", "planning"),
            mk_member("ag_7", "设计小芳", "creative"),
            mk_member("ag_4", "开发老王", "execution"),
            mk_member("ag_3", "审核专家", "review"),
            mk_member("ag_9", "开心果", "companion"),
        ];
        let room = mk_room(&members);

        let prior_plan_with_design_handoff = Hop1PriorContext {
            prior_speaker_id: "ag_2".into(),
            prior_speaker_name: "方案专家".into(),
            prior_summary: "推荐路线B，待用户拍板".into(),
            pending_handoff_ids: vec!["ag_7".into()],
            pending_handoff_names: vec!["设计小芳".into()],
            pending_handoff_hint: "待用户选定路线后交@设计小芳细化".into(),
            ..Default::default()
        };

        // 1. #281 regression: questioning Route B -> `follow_up` stays strictly on prior speaker `ag_2` (NOT `ag_7`)
        let dec_q = run_hop1(
            &room,
            &members,
            r#"{"intent":"follow_up","agents":["ag_2"]}"#,
            "按照你的b感觉和现在的harness的交互是不是一样了",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_q.next_ids, vec!["ag_2".to_string()]);

        // 2. #280 confirmation: explicit approval -> `confirm_handoff` hands off cleanly to `ag_7`
        let dec_confirm = run_hop1(
            &room,
            &members,
            r#"{"intent":"confirm_handoff","agents":[]}"#,
            "主形态就选路线B，可以推进了",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_confirm.next_ids, vec!["ag_7".to_string()]);

        // 3. Follow-up where model points directly at pending handoff target (e.g. "go语言吧") honors handoff
        let dec_fu_handoff = run_hop1(
            &room,
            &members,
            r#"{"intent":"follow_up","agents":["ag_7"]}"#,
            "路线B吧",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_fu_handoff.next_ids, vec!["ag_7".to_string()]);

        // 4. #273 regression: follow_up with spilled multi-agent keys clamps back to 1-on-1 prior speaker
        let dec_spill = run_hop1(
            &room,
            &members,
            r#"{"intent":"follow_up","agents":["ag_2","ag_7","ag_4","ag_3"]}"#,
            "我后面可能还要加一个观测层",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_spill.next_ids, vec!["ag_2".to_string()]);

        // 5. Role spill trim: `execution` with wrong/extra keys trims cleanly to `ag_4`
        let dec_exec = run_hop1(
            &room,
            &members,
            r#"{"intent":"execution","agents":["ag_2","ag_4","ag_3"]}"#,
            "帮我把登录接口 500 报错那个 bug 修一下",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_exec.next_ids, vec!["ag_4".to_string()]);

        // 6. Grounded literal named members (single nickname + multi-member) beat mismatched intent
        let dec_nick = run_hop1(
            &room,
            &members,
            r#"{"intent":"planning","agents":["ag_4"]}"#,
            "老王对方有没有给我接口档案",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_nick.next_ids, vec!["ag_4".to_string()]);

        let dec_multi = run_hop1(
            &room,
            &members,
            r#"{"intent":"planning","agents":["ag_2","ag_3"]}"#,
            "方案专家和审核专家一起评估下这个需求",
            &Hop1PriorContext::default(),
        );
        assert_eq!(dec_multi.next_ids, vec!["ag_2".to_string(), "ag_3".to_string()]);

        // 7. Broadcast fills all eligible members; Others excludes prior speaker & companion
        let dec_bcast = run_hop1(
            &room,
            &members,
            r#"{"intent":"broadcast","agents":[]}"#,
            "早安各位，今天都开工了吗",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_bcast.next_ids.len(), 5);

        let dec_others = run_hop1(
            &room,
            &members,
            r#"{"intent":"others","agents":[]}"#,
            "你们其他人对这个方案有不同意见吗",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(
            dec_others.next_ids,
            vec!["ag_7".to_string(), "ag_4".to_string(), "ag_3".to_string()]
        );

        // 8. Pure zero-wordlist `no_reply` is honored directly without resurrecting via keyword lists
        let dec_stop = run_hop1(
            &room,
            &members,
            r#"{"intent":"no_reply","agents":[]}"#,
            "收到，谢谢",
            &prior_plan_with_design_handoff,
        );
        assert!(dec_stop.next_ids.is_empty() && dec_stop.done);

        // 9. Strong non-schema CLI admin (`declared_intent == ""`) on Hop 1 is NEVER overridden
        let dec_cli = run_hop1(
            &room,
            &members,
            r#"{"next":["审核专家"],"done":false,"intervene":false,"notice":"","reason":"review"}"#,
            "先看看风险",
            &prior_plan_with_design_handoff,
        );
        assert_eq!(dec_cli.next_ids, vec!["ag_3".to_string()]);
        assert_ne!(dec_cli.matched_rule, "IntentResolutionGuardRule");
    }
}
