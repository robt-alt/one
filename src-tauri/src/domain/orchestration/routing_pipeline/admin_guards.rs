use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::orchestration::directives::{extract_mentions, is_waiting_for_user_hint_for};
use crate::domain::orchestration::loop_detector::{assess_relay_loop, TurnTraceNode};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::routing_rules::{
    is_companion_member, member_short_aliases, AdminDecision, RerouteHint,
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
    pub prev_convo_partner: &'a str,
    pub wave_hints: &'a [(String, String)],
    pub reroute_hints: &'a [RerouteHint],
    pub required_ids: &'a [String],
    pub all_eligible: &'a [RoomMember],
    pub hop: i32,
    pub last_handoff_status: &'a str,
    pub trace_nodes: &'a [TurnTraceNode],
    pub locale: PromptLocale,
}

/// Deterministic control-plane guard protecting healthy explicit `@Member` internal handoffs
/// without any hardcoded global `hop` cutoff:
/// - Never overrides `NEED_HUMAN`, waiting-for-user `[NEXT]` hints, or substantive custom Admin
///   stops on non-`BLOCK` turns.
/// - Evaluates dynamic graph-topological cycle detection × DEFLATE compression progress
///   (`assess_relay_loop`):
///   * If a real stagnant ping-pong, multi-agent cycle, or safety fuse is detected, Admin's
///     `stop` is HONORED (and blank default notices are enriched with the concrete loop reason).
///   * If the discussion is still making healthy forward progress (`LoopSignal::None`), rescues
///     formal `BLOCK` false-stops/dones and unexplained blank-reason default stops on normal
///     explicit `@Member` handoffs (including `APPROVED` plan sign-offs handed off to `@Dev` for
///     implementation confirmation before write execution) back into `next`.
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
            // Genuine cycle + stagnation (or extreme safety fuse): honor Admin `stop` and surface
            // the concrete loop/stagnation diagnostic when Admin omitted a custom notice.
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

trait AdminPostRule: Sync {
    fn name(&self) -> &'static str;
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String>;
}

pub(super) fn match_members_in_text<'a>(members: &'a [RoomMember], text: &str) -> Vec<&'a RoomMember> {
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

pub(super) fn is_others_subject_token(subj: &str) -> bool {
    matches!(
        subj.trim().to_ascii_lowercase().as_str(),
        "其他专业成员" | "其他人" | "others" | "other specialists"
    )
}

pub(super) fn is_all_subject_token(subj: &str) -> bool {
    matches!(
        subj.trim().to_ascii_lowercase().as_str(),
        "全体" | "全员" | "所有人" | "各位" | "大家" | "各位大家" | "all" | "everyone" | "everybody" | "all members"
    )
}

/// True only when the user's message explicitly addresses the group as a whole
/// (e.g. "各位大家好", "大家怎么看", "hi everyone"), never triggered by 3rd-person
/// pronouns like "他们" or technical words like "一起加密 / 分别传参".
pub(super) fn text_addresses_all_members(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    const ZH_CUES: &[&str] = &[
        "各位",
        "大家",
        "所有人",
        "全体",
        "全员",
        "大伙",
        "你们",
        "每人",
        "每个人",
        "群里",
        "全群",
        "报个到",
        "报到",
        "自我介绍",
        "都说说",
        "都聊聊",
        "都来",
    ];
    if ZH_CUES.iter().any(|c| trimmed.contains(c)) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    const EN_CUES: &[&str] = &[
        "everyone",
        "everybody",
        "all of you",
        "each of you",
        "you all",
        "you guys",
        "hi all",
        "hello all",
        "hey all",
        "@all",
        "all members",
        "folks",
    ];
    EN_CUES.iter().any(|c| lower.contains(c))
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

/// Ensures structural consistency between the LLM's SVO extraction (`subject` + `verb_role`)
/// and the concrete `agents` keys it emitted on Hop 1, and aligns Hop 2+ `next` picks against
/// explicit `@member` syntax tokens in `wave_hints` while preserving Group Admin `stop`/`done` authority:
/// - `verb_role == "follow_up"`: resolves omitted-subject continuation via `subject` or `prev_convo_partner`
///   (while delegating canonical `"其他专业成员"`/`"全体"` subjects to `"others"`/`"all"`).
/// - `verb_role == "others"`: removes companion & previous speaker, and populates remaining specialists if empty.
/// - `verb_role == "by_subject"` / `"direct_name"`: aligns against members named in `subject` (fallback `round_root_text`).
/// - Multi-subject `subject` (e.g. `"开发工程师和审查官"`): aligns to all explicitly named acting subjects.
/// - Canonical worker `verb_role` (e.g. `"review"`, `"planning"`, `"execution"`, `"companion"`):
///   fixes hallucinated mismatched keys and trims single-owner spill into unrelated members.
/// - Hop 2+ explicit `@member` alignment: when Admin already chose `action="next"` and `wave_hints`
///   explicitly `@`-mentions candidate(s), trims unmentioned spilled members and ensures `@`-mentioned targets are kept.
struct RouteAlignmentGuardRule;
impl AdminPostRule for RouteAlignmentGuardRule {
    fn name(&self) -> &'static str {
        "RouteAlignmentGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if decision.intervene || !decision.raw_error.is_empty() {
            return None;
        }
        let mut route = decision.declared_route.trim().to_ascii_lowercase();
        let subj = decision.declared_subject.trim();
        if route.is_empty() && subj.is_empty() {
            // Hop 2+ structural `@member` alignment: only applies when Admin already chose `next`
            // (never overrides `stop` or `done`, preserving Group Admin's runaway-loop intervention).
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

        if route == "follow_up" {
            if is_others_subject_token(subj) {
                route = "others".to_string();
            } else if is_all_subject_token(subj)
                && (input.prev_convo_partner.is_empty()
                    || text_addresses_all_members(input.round_root_text))
            {
                route = "all".to_string();
            } else if input.all_eligible.len() > 1
                && !decision.done
                && input
                    .all_eligible
                    .iter()
                    .all(|m| decision.next_ids.contains(&m.agent.id))
                && match_members_in_text(input.all_eligible, input.round_root_text).is_empty()
                && text_addresses_all_members(input.round_root_text)
            {
                // Preserve an explicit unanimous all-member pick ONLY when the user's message
                // genuinely addresses the whole group (e.g. "各位大家好"), not when a small model
                // dumps every candidate key on an ordinary follow-up remark.
                return None;
            } else {
                let subj_matches = match_members_in_text(input.all_eligible, subj);
                let target_matches: Vec<&RoomMember> = if !subj_matches.is_empty() {
                    subj_matches
                } else {
                    match_members_in_text(input.all_eligible, input.prev_convo_partner)
                        .into_iter()
                        .take(1)
                        .collect()
                };
                if !target_matches.is_empty() {
                    let next_ids: Vec<String> =
                        target_matches.iter().map(|m| m.agent.id.clone()).collect();
                    if next_ids != decision.next_ids || decision.done {
                        let prev = decision.next_ids.join(",");
                        decision.next_ids = next_ids;
                        decision.next_names = target_matches
                            .iter()
                            .map(|m| m.effective_name().to_string())
                            .collect();
                        decision.done = false;
                        return Some(format!(
                            "verb_role=follow_up, subject={subj}, [{prev}] -> [{}]",
                            decision.next_ids.join(",")
                        ));
                    }
                }
                return None;
            }
        }

        if route == "none" {
            if !decision.next_ids.is_empty() || !decision.done {
                let prev = decision.next_ids.join(",");
                decision.next_ids.clear();
                decision.next_names.clear();
                decision.done = true;
                return Some(format!("verb_role=none, [{prev}] -> []"));
            }
            return None;
        }

        if route == "all" {
            if input.hop == 1
                && !input.prev_convo_partner.is_empty()
                && !text_addresses_all_members(input.round_root_text)
                && match_members_in_text(input.all_eligible, input.round_root_text).is_empty()
            {
                let prev_matches: Vec<&RoomMember> =
                    match_members_in_text(input.all_eligible, input.prev_convo_partner)
                        .into_iter()
                        .take(1)
                        .collect();
                if !prev_matches.is_empty() {
                    let next_ids: Vec<String> =
                        prev_matches.iter().map(|m| m.agent.id.clone()).collect();
                    if next_ids != decision.next_ids || decision.done {
                        let prev = decision.next_ids.join(",");
                        decision.next_ids = next_ids;
                        decision.next_names = prev_matches
                            .iter()
                            .map(|m| m.effective_name().to_string())
                            .collect();
                        decision.done = false;
                        return Some(format!(
                            "verb_role=all_followup_guard, partner={}, [{prev}] -> [{}]",
                            input.prev_convo_partner,
                            decision.next_ids.join(",")
                        ));
                    }
                    return None;
                }
            }
            if decision.next_ids.len() < input.all_eligible.len() && !input.all_eligible.is_empty() {
                let prev = decision.next_ids.join(",");
                decision.next_ids = input.all_eligible.iter().map(|m| m.agent.id.clone()).collect();
                decision.next_names = input
                    .all_eligible
                    .iter()
                    .map(|m| m.effective_name().to_string())
                    .collect();
                decision.done = false;
                return Some(format!(
                    "verb_role=all, [{prev}] -> [{}]",
                    decision.next_ids.join(",")
                ));
            }
            return None;
        }

        if route == "others" {
            // If the LLM explicitly extracted an exact single member name/alias as `subject`
            // (e.g. "老李聊聊这个方案你怎么看" -> subject="老李", verb_role="others"),
            // honor that concrete acting subject rather than excluding them as "others".
            let exact_subj: Vec<&RoomMember> = if subj.is_empty() {
                Vec::new()
            } else {
                input
                    .all_eligible
                    .iter()
                    .filter(|m| {
                        member_short_aliases(m)
                            .iter()
                            .any(|alias| alias.eq_ignore_ascii_case(subj))
                    })
                    .collect()
            };
            if exact_subj.len() == 1 {
                let target = exact_subj[0];
                let prev = decision.next_ids.join(",");
                decision.next_ids = vec![target.agent.id.clone()];
                decision.next_names = vec![target.effective_name().to_string()];
                decision.done = false;
                return Some(format!(
                    "verb_role=others, exact_subject={subj}, [{prev}] -> [{}]",
                    target.agent.id
                ));
            }
            let is_excluded_prev = |m: &RoomMember| -> bool {
                let disp = m.effective_name();
                input
                    .last_speakers
                    .iter()
                    .any(|s| s == disp || s == &m.agent.name)
                    || (!input.prev_convo_partner.is_empty()
                        && (input.prev_convo_partner == disp
                            || input.prev_convo_partner == m.agent.name))
            };
            let pool: Vec<&RoomMember> = if decision.next_ids.is_empty() {
                input
                    .all_eligible
                    .iter()
                    .filter(|m| !is_companion_member(m) && !is_excluded_prev(m))
                    .collect()
            } else {
                input
                    .all_eligible
                    .iter()
                    .filter(|m| {
                        decision.next_ids.contains(&m.agent.id)
                            && !is_companion_member(m)
                            && !is_excluded_prev(m)
                    })
                    .collect()
            };
            if pool.is_empty() {
                return None;
            }
            let next_ids: Vec<String> = pool.iter().map(|m| m.agent.id.clone()).collect();
            if next_ids != decision.next_ids {
                let prev = decision.next_ids.join(",");
                decision.next_ids = next_ids;
                decision.next_names = pool.iter().map(|m| m.effective_name().to_string()).collect();
                decision.done = false;
                return Some(format!(
                    "verb_role=others, [{prev}] -> [{}]",
                    decision.next_ids.join(",")
                ));
            }
            return None;
        }

        let subj_matches = match_members_in_text(input.all_eligible, subj);

        if route == "by_subject" || route == "direct_name" {
            let alias_matches = if !subj_matches.is_empty() {
                subj_matches
            } else {
                match_members_in_text(input.all_eligible, input.round_root_text)
            };
            if alias_matches.is_empty() {
                if input.hop == 1
                    && decision.next_ids.len() > 1
                    && !input.prev_convo_partner.is_empty()
                    && !text_addresses_all_members(input.round_root_text)
                {
                    let prev_matches: Vec<&RoomMember> =
                        match_members_in_text(input.all_eligible, input.prev_convo_partner)
                            .into_iter()
                            .take(1)
                            .collect();
                    if !prev_matches.is_empty() {
                        let prev = decision.next_ids.join(",");
                        decision.next_ids =
                            prev_matches.iter().map(|m| m.agent.id.clone()).collect();
                        decision.next_names = prev_matches
                            .iter()
                            .map(|m| m.effective_name().to_string())
                            .collect();
                        decision.done = false;
                        return Some(format!(
                            "verb_role={route}, unmatched_subject={subj}, partner={}, [{prev}] -> [{}]",
                            input.prev_convo_partner,
                            decision.next_ids.join(",")
                        ));
                    }
                }
                return None;
            }
            let matched_id_set: HashSet<&str> =
                alias_matches.iter().map(|m| m.agent.id.as_str()).collect();
            let has_overlap = decision
                .next_ids
                .iter()
                .any(|id| matched_id_set.contains(id.as_str()));
            if has_overlap && decision.next_ids.len() == alias_matches.len() {
                return None;
            }
            let prev = decision.next_ids.join(",");
            decision.next_ids = alias_matches.iter().map(|m| m.agent.id.clone()).collect();
            decision.next_names = alias_matches
                .iter()
                .map(|m| m.effective_name().to_string())
                .collect();
            decision.done = false;
            return Some(format!(
                "verb_role={route}, subject={subj}, [{prev}] -> [{}]",
                decision.next_ids.join(",")
            ));
        }

        // Explicit multi-subject extraction (e.g. subject="开发工程师和审查官") -> honor all named actors.
        if subj_matches.len() >= 2 {
            let next_ids: Vec<String> = subj_matches.iter().map(|m| m.agent.id.clone()).collect();
            if next_ids != decision.next_ids {
                let prev = decision.next_ids.join(",");
                decision.next_ids = next_ids;
                decision.next_names = subj_matches
                    .iter()
                    .map(|m| m.effective_name().to_string())
                    .collect();
                decision.done = false;
                return Some(format!(
                    "multi_subject={subj}, [{prev}] -> [{}]",
                    decision.next_ids.join(",")
                ));
            }
            return None;
        }

        if is_canonical_worker_role(&route) {
            let role_matches: Vec<&RoomMember> = input
                .all_eligible
                .iter()
                .filter(|m| normalize_role_key(&m.agent.title) == route.as_str())
                .collect();
            if role_matches.is_empty() {
                return None;
            }
            // If the LLM extracted a single concrete acting subject AND chose that same
            // member in `agents`, respect the 2-of-3 consensus (`subject` + `agents`)
            // rather than hijacking a direct request (e.g. "老李聊聊方案" -> subject=老李, agents=[老李]).
            if subj_matches.len() == 1
                && decision.next_ids.len() == 1
                && decision.next_ids[0] == subj_matches[0].agent.id
            {
                return None;
            }
            let role_id_set: HashSet<&str> =
                role_matches.iter().map(|m| m.agent.id.as_str()).collect();
            let has_overlap = decision
                .next_ids
                .iter()
                .any(|id| role_id_set.contains(id.as_str()));
            let single_owner_spill =
                role_matches.len() == 1 && has_overlap && decision.next_ids.len() > 1;
            if has_overlap && !single_owner_spill {
                return None;
            }
            let prev = decision.next_ids.join(",");
            decision.next_ids = role_matches.iter().map(|m| m.agent.id.clone()).collect();
            decision.next_names = role_matches
                .iter()
                .map(|m| m.effective_name().to_string())
                .collect();
            decision.done = false;
            return Some(format!(
                "verb_role={route}, [{prev}] -> [{}]",
                decision.next_ids.join(",")
            ));
        }

        None
    }
}

struct MandatoryMentionGuardRule;
impl AdminPostRule for MandatoryMentionGuardRule {
    fn name(&self) -> &'static str {
        "MandatoryMentionGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if decision.intervene
            || !decision.next_ids.is_empty()
            || input.required_ids.is_empty()
        {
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

/// Returns true only when a Hop-1 user message is an explicit pause/dismissal or bare
/// acknowledgement that genuinely expects no reply from any agent.
fn is_explicit_no_reply_text(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    // Any explicit question mark or open-ended help cue always expects a reply.
    if trimmed.contains('?') || trimmed.contains('？') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let stripped = lower
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '。' | '!' | '！' | ',' | '，' | '.' | '~' | '～'));

    const EXACT_ACKS: &[&str] = &[
        "ok",
        "okay",
        "k",
        "got it",
        "thanks",
        "thx",
        "ty",
        "noted",
        "stop",
        "pause",
        "never mind",
        "nevermind",
        "no reply",
        "好",
        "好的",
        "收到",
        "明白了",
        "知道了",
        "了解",
        "行",
        "嗯",
        "嗯嗯",
        "谢谢",
        "多谢",
        "算了",
        "没事了",
        "先这样",
        "先这样吧",
        "暂停",
        "停",
        "停一下",
    ];
    if EXACT_ACKS.contains(&stripped) {
        return true;
    }

    const DISMISS_SUBSTRS: &[&str] = &[
        "不用回复",
        "不需要回复",
        "不用回",
        "别回复",
        "别回",
        "别说了",
        "先不用",
        "先暂停",
        "先停一下",
        "先这样",
        "don't reply",
        "do not reply",
        "no need to reply",
    ];
    trimmed.chars().count() <= 24 && DISMISS_SUBSTRS.iter().any(|kw| lower.contains(kw))
}

/// Fail-safe guard on Hop 1: prevents small local router models from silently dropping a genuine
/// user question/request into `verb_role="none"` / `agents=[]` when no member has spoken yet.
struct Hop1SilentDropGuardRule;
impl AdminPostRule for Hop1SilentDropGuardRule {
    fn name(&self) -> &'static str {
        "Hop1SilentDropGuardRule"
    }
    fn apply(&self, input: &AdminPostInput<'_>, decision: &mut AdminDecision) -> Option<String> {
        if !input.last_speakers.is_empty()
            || !input.reroute_hints.is_empty()
            || !decision.next_ids.is_empty()
            || decision.intervene
            || !decision.raw_error.is_empty()
            || input.all_eligible.is_empty()
        {
            return None;
        }
        if is_explicit_no_reply_text(input.round_root_text) {
            return None;
        }

        // Prefer core specialist roles (`planning` / `research` / `execution` / `general`) over companion.
        let picked = ["planning", "research", "execution", "general", "review"]
            .iter()
            .find_map(|&rk| {
                input
                    .all_eligible
                    .iter()
                    .find(|m| normalize_role_key(&m.agent.title) == rk)
            })
            .or_else(|| input.all_eligible.iter().find(|m| !is_companion_member(m)))
            .or_else(|| input.all_eligible.first())?;

        decision.next_ids = vec![picked.agent.id.clone()];
        decision.next_names = vec![picked.effective_name().to_string()];
        decision.done = false;
        if decision.reason.is_empty() {
            decision.reason = "保障用户提问获得响应（自动兜底指派）".to_string();
        }
        Some(format!("rescued_hop1_silent_drop -> {}", picked.agent.id))
    }
}

const ADMIN_POST_RULES: &[&dyn AdminPostRule] = &[
    &ExplicitRelayGuardRule,
    &RouteAlignmentGuardRule,
    &MandatoryMentionGuardRule,
    &RerouteFallbackGuardRule,
    &Hop1SilentDropGuardRule,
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

