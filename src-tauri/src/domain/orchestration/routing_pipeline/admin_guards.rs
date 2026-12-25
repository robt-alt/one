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
        // Main-group Role Lead filter: when multiple members share the same normalized role
        // in a top-level main group and a Role Lead is designated, only the Role Lead enters
        // the Group Admin candidate pool (non-lead teammates stay silent at 0 token cost unless
        // explicitly `@`-mentioned or pulled into a Role Huddle). Synthetic test rooms without
        // `is_role_lead` set keep all members for full backward compatibility.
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

/// Strict literal grounding check: returns true if any full alias of `member` appears verbatim
/// inside `root_text` (does NOT split multi-word role names like `"方案专家"` into generic
/// 2-char object nouns like `"方案"`, which caused false overrides on `"挑挑这个方案的漏洞"`).
fn is_member_alias_literally_in_msg(member: &RoomMember, root_text: &str) -> bool {
    let lower_root = root_text.to_lowercase();
    if lower_root.trim().is_empty() {
        return false;
    }
    member_short_aliases(member)
        .iter()
        .any(|alias| lower_root.contains(&alias.to_lowercase()))
}

/// Resolve an LLM-extracted grammatical `subject` against eligible room members while requiring
/// strict grounding in `root_text` so hallucinated/prior-turn names or generic object nouns
/// never hijack a role switch:
/// 1. Full/alias names inside `subj` that literally appear in `root_text`.
/// 2. Candidate key (`ag_x`) emitted in `subj` ONLY when that member's full alias appears in `root_text`.
/// 3. Exact unique >=2-char nickname token in `subj` literally present in `root_text` (e.g. `"老王"`).
pub(super) fn match_grounded_subject_members<'a>(
    members: &'a [RoomMember],
    subj: &str,
    root_text: &str,
) -> Vec<&'a RoomMember> {
    let clean = subj.trim().trim_start_matches('@').trim();
    if clean.is_empty()
        || is_all_subject_token(clean)
        || is_others_subject_token(clean)
        || is_stop_subject_token(clean)
        || matches!(
            clean.to_ascii_lowercase().as_str(),
            "无" | "没有" | "未点名" | "按职责" | "省略" | "用户" | "系统" | "none" | "unaddressed" | "user" | "nobody"
        )
    {
        return Vec::new();
    }
    let direct = match_members_in_text(members, clean);
    if !direct.is_empty() {
        let grounded: Vec<&RoomMember> = direct
            .into_iter()
            .filter(|m| is_member_alias_literally_in_msg(m, root_text))
            .collect();
        if !grounded.is_empty() {
            return grounded;
        }
    }
    if let Some(by_id) = members
        .iter()
        .find(|m| m.agent.id.eq_ignore_ascii_case(clean))
    {
        if is_member_alias_literally_in_msg(by_id, root_text) {
            return vec![by_id];
        }
    }
    if clean.chars().count() < 2 {
        return Vec::new();
    }
    let clean_lower = clean.to_lowercase();
    if !root_text.to_lowercase().contains(&clean_lower) {
        return Vec::new();
    }
    let unique_hits: Vec<&RoomMember> = members
        .iter()
        .filter(|m| {
            member_short_aliases(m)
                .iter()
                .any(|alias| alias.to_lowercase().contains(&clean_lower))
        })
        .collect();
    if unique_hits.len() == 1 {
        unique_hits
    } else {
        Vec::new()
    }
}

/// Resolve an LLM-extracted grammatical `subject` (e.g. `"开发老王"`, `"老王"`, `"开发专家和审查官"`)
/// against eligible room members:
/// 1. First matches any full member name/alias appearing inside `subj` (`match_members_in_text`).
/// 2. If empty and `subj` is a concrete 2+ char token literally present in `root_text`
///    (and not a collective/generic token like `"全体"` / `"其他人"` / `"无"`), resolves a
///    **unique** substring nickname match (e.g. `"老王"` -> `"开发老王"`). Ambiguous substrings
///    matching 2+ members (e.g. `"开发"` matching both `"开发专家"` and `"开发老王"`) return empty.
pub(super) fn match_members_by_subject<'a>(
    members: &'a [RoomMember],
    subj: &str,
    root_text: &str,
) -> Vec<&'a RoomMember> {
    let direct = match_members_in_text(members, subj);
    if !direct.is_empty() {
        return direct;
    }
    let clean = subj.trim().trim_start_matches('@').trim();
    if clean.chars().count() < 2
        || is_all_subject_token(clean)
        || is_others_subject_token(clean)
        || is_stop_subject_token(clean)
        || matches!(
            clean.to_ascii_lowercase().as_str(),
            "无" | "没有" | "未点名" | "按职责" | "省略" | "用户" | "系统" | "none" | "unaddressed" | "user" | "nobody"
        )
    {
        return Vec::new();
    }
    let clean_lower = clean.to_lowercase();
    if !root_text.to_lowercase().contains(&clean_lower) {
        return Vec::new();
    }
    let unique_hits: Vec<&RoomMember> = members
        .iter()
        .filter(|m| {
            member_short_aliases(m)
                .iter()
                .any(|alias| alias.to_lowercase().contains(&clean_lower))
        })
        .collect();
    if unique_hits.len() == 1 {
        unique_hits
    } else {
        Vec::new()
    }
}

pub(super) fn is_others_subject_token(subj: &str) -> bool {
    matches!(
        subj.trim().to_ascii_lowercase().as_str(),
        "其他专业成员"
            | "其他人"
            | "别的成员"
            | "别人"
            | "其余成员"
            | "其余人"
            | "others"
            | "other specialists"
            | "everyone else"
    )
}

const OTHERS_GROUNDING_TOKENS: &[&str] = &["其他", "别人", "其余", "别的", "other", "else"];

/// Structural grounding check for `"others"` subjects:
/// - Never overrides `route == "none"` (`work_type == "stop"`).
/// - Under non-specialist / non-continuation routes (`chat`, `others`, `""`), promotes cleanly.
/// - Under specialist worker roles and 1-on-1 `"follow_up"` continuations, requires an actual
///   `"others"` cue in `root_text` so a hallucinated `subject="其他人"` never hijacks the turn.
pub(super) fn should_promote_others_subject(subj: &str, route: &str, root_text: &str) -> bool {
    if !is_others_subject_token(subj) || route == "none" {
        return false;
    }
    if !is_canonical_worker_role(route) && route != "follow_up" {
        return true;
    }
    let lower_root = root_text.to_lowercase();
    OTHERS_GROUNDING_TOKENS
        .iter()
        .any(|tok| lower_root.contains(tok))
}

const COLLECTIVE_ALL_GROUNDING_TOKENS: &[&str] = &[
    "全体",
    "全员",
    "所有人",
    "各位",
    "大家",
    "全群",
    "everyone",
    "everybody",
    "all members",
];

/// Structural grounding check for collective `"all"` subjects:
/// - Never resurrects an explicit `route == "none"` (`work_type == "stop"`).
/// - Under pure social/broadcast routes (`chat`, `all`, `""`), promotes cleanly to whole-group
///   broadcast (e.g. greetings/check-ins without needing keywords).
/// - Under `"follow_up"` (1-on-1 continuation with `prev_convo_partner`), promotes ONLY when:
///   (a) `root_text` literally contains a collective addressing token, OR
///   (b) `picked_ids.len() != 1` (not contradicting a single-member pick) AND either there is no
///       active `prev_convo_partner` or the utterance is a brief social check-in (`<= 20` chars,
///       e.g. `"早安，今天都开工了吗"`).
/// - Under a concrete specialist worker role (`planning`, `execution`, `review`, etc.), ONLY
///   promote `"all"` if the message literally contains a collective addressing token OR (on a
///   fresh room with no active 1-on-1 `prev_convo_partner`, e.g. `"先各自介绍一下"`) the model's
///   own `agents` selection spans multiple distinct roles / full pool.
pub(super) fn should_promote_all_subject(
    subj: &str,
    route: &str,
    root_text: &str,
    prev_convo_partner: &str,
    picked_ids: &[String],
    all_eligible: &[RoomMember],
) -> bool {
    if !is_all_subject_token(subj) || route == "none" {
        return false;
    }
    if !is_canonical_worker_role(route) && route != "follow_up" {
        return true;
    }
    let lower_root = root_text.to_lowercase();
    if COLLECTIVE_ALL_GROUNDING_TOKENS
        .iter()
        .any(|tok| lower_root.contains(tok))
    {
        return true;
    }
    if route == "follow_up" {
        // If the model itself picked a single concrete member, that directly contradicts `"全体"`
        // on an ungrounded follow-up; keep 1-on-1 continuation with `prev_convo_partner`.
        if picked_ids.len() == 1 {
            return false;
        }
        if !prev_convo_partner.trim().is_empty() {
            // Only brief ungrounded check-in greetings (e.g. "早安，今天都开工了吗") broadcast
            // over an active 1-on-1 partner; substantive multi-clause follow-ups stay 1-on-1.
            return root_text.trim().chars().count() <= 20;
        }
    }
    if prev_convo_partner.trim().is_empty() {
        if picked_ids.is_empty() {
            return true;
        }
        if picked_ids.len() >= 2 {
            if all_eligible.len() >= 2 && picked_ids.len() >= all_eligible.len() {
                return true;
            }
            let distinct_roles: HashSet<&'static str> = all_eligible
                .iter()
                .filter(|m| picked_ids.contains(&m.agent.id))
                .map(|m| normalize_role_key(&m.agent.title))
                .collect();
            if distinct_roles.len() >= 2 {
                return true;
            }
        }
    }
    false
}

pub(super) fn is_all_subject_token(subj: &str) -> bool {
    matches!(
        subj.trim().to_ascii_lowercase().as_str(),
        "全体"
            | "全员"
            | "所有人"
            | "各位"
            | "大家"
            | "各位大家"
            | "大家好"
            | "各位好"
            | "各位大家好"
            | "全群"
            | "all"
            | "everyone"
            | "everybody"
            | "all members"
    )
}

/// Returns true only for explicit stop/no-reply subject tokens (never generic `"无"`,
/// which legacy SVO prompts use for omitted subjects).
pub(super) fn is_stop_subject_token(subj: &str) -> bool {
    matches!(
        subj.trim().to_ascii_lowercase().as_str(),
        "无需回复" | "不用回复" | "暂停" | "停下" | "stop" | "no reply" | "no_reply"
    )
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

        // Pure 2-axis subject precedence (Axis 1 collective/stop signals take priority cleanly,
        // with cross-field grounding preventing specialist tasks from accidentally broadcasting):
        if should_promote_all_subject(
            subj,
            &route,
            input.round_root_text,
            input.prev_convo_partner,
            &decision.next_ids,
            input.all_eligible,
        ) {
            route = "all".to_string();
        } else if is_stop_subject_token(subj) && is_explicit_no_reply_text(input.round_root_text) {
            if !decision.next_ids.is_empty() || !decision.done {
                let prev = decision.next_ids.join(",");
                decision.next_ids.clear();
                decision.next_names.clear();
                decision.done = true;
                return Some(format!("stop_subject={subj}, [{prev}] -> []"));
            }
            return None;
        } else if should_promote_others_subject(subj, &route, input.round_root_text) {
            route = "others".to_string();
        }

        if route == "follow_up" {
            let grounded =
                match_grounded_subject_members(input.all_eligible, subj, input.round_root_text);
            let target_matches: Vec<&RoomMember> = if !grounded.is_empty() {
                grounded
            } else if !input.prev_convo_partner.trim().is_empty() {
                match_members_in_text(input.all_eligible, input.prev_convo_partner)
                    .into_iter()
                    .take(1)
                    .collect()
            } else {
                match_members_by_subject(input.all_eligible, subj, input.round_root_text)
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

        if route == "none" {
            // If user explicitly addressed a concrete grounded member (e.g. "老王对方有没有给我接口档案")
            // and message is not an explicit dismissal, honor that named member instead of dropping.
            if !is_explicit_no_reply_text(input.round_root_text) {
                let grounded = match_grounded_subject_members(
                    input.all_eligible,
                    subj,
                    input.round_root_text,
                );
                if !grounded.is_empty() {
                    let prev = decision.next_ids.join(",");
                    decision.next_ids = grounded.iter().map(|m| m.agent.id.clone()).collect();
                    decision.next_names = grounded
                        .iter()
                        .map(|m| m.effective_name().to_string())
                        .collect();
                    decision.done = false;
                    return Some(format!(
                        "grounded_subject_over_stop={subj}, [{prev}] -> [{}]",
                        decision.next_ids.join(",")
                    ));
                }
            }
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
            // If the LLM explicitly extracted a concrete single member name/nickname as `subject`
            // (e.g. "老李聊聊这个方案你怎么看" -> subject="老李", verb_role="others"),
            // honor that concrete acting subject rather than excluding them as "others".
            let exact_subj = if subj.is_empty() || is_others_subject_token(subj) {
                Vec::new()
            } else {
                match_members_by_subject(input.all_eligible, subj, input.round_root_text)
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

        let subj_matches =
            match_members_by_subject(input.all_eligible, subj, input.round_root_text);
        let grounded_subj =
            match_grounded_subject_members(input.all_eligible, subj, input.round_root_text);

        if route == "by_subject" || route == "direct_name" {
            let alias_matches = if !subj_matches.is_empty() {
                subj_matches
            } else {
                match_members_in_text(input.all_eligible, input.round_root_text)
            };
            if alias_matches.is_empty() {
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

        // Explicit multi-subject extraction (e.g. subject="方案专家和审核专家") -> honor all named actors.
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
            // If the LLM extracted a concrete acting subject grounded in `round_root_text`
            // (full name, unique nickname like "老王" -> "开发老王", or grounded key) OR
            // consensus with `agents`, honor that directly addressed colleague over a guessed `work_type`.
            if !grounded_subj.is_empty() {
                let next_ids: Vec<String> =
                    grounded_subj.iter().map(|m| m.agent.id.clone()).collect();
                if next_ids == decision.next_ids && !decision.done {
                    return None;
                }
                let prev = decision.next_ids.join(",");
                decision.next_ids = next_ids;
                decision.next_names = grounded_subj
                    .iter()
                    .map(|m| m.effective_name().to_string())
                    .collect();
                decision.done = false;
                return Some(format!(
                    "explicit_subject={subj}, [{prev}] -> [{}]",
                    decision.next_ids.join(",")
                ));
            }
            if subj_matches.len() == 1 {
                let target = subj_matches[0];
                let consensus_with_agents =
                    decision.next_ids.len() == 1 && decision.next_ids[0] == target.agent.id;
                if consensus_with_agents {
                    return None;
                }
            }
            let role_id_set: HashSet<&str> =
                role_matches.iter().map(|m| m.agent.id.as_str()).collect();
            let in_role_picks: Vec<&RoomMember> = input
                .all_eligible
                .iter()
                .filter(|m| {
                    decision.next_ids.contains(&m.agent.id)
                        && role_id_set.contains(m.agent.id.as_str())
                })
                .collect();
            let has_non_role_spill = decision
                .next_ids
                .iter()
                .any(|id| !role_id_set.contains(id.as_str()));
            if !in_role_picks.is_empty() && !has_non_role_spill {
                return None;
            }
            let final_targets: Vec<&RoomMember> = if !in_role_picks.is_empty() {
                in_role_picks
            } else {
                role_matches
            };
            let prev = decision.next_ids.join(",");
            decision.next_ids = final_targets.iter().map(|m| m.agent.id.clone()).collect();
            decision.next_names = final_targets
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
pub(super) fn is_explicit_no_reply_text(raw: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn unique_short_nickname_subject_overrides_mismatched_verb_role_without_hardcoding() {
        let members = vec![
            mk_member("ag_2", "方案专家", "planning"),
            mk_member("ag_3", "审核专家", "review"),
            mk_member("ag_4", "开发专家", "execution"),
            mk_member("ag_5", "开发老王", "execution"),
        ];
        let room = mk_room(&members);

        // Real regression case: user wrote "老王对方有没有给我接口档案", 1.5B extracted subject="老王",
        // verb_role="planning", agents=["ag_4"] -> must resolve unique nickname "老王" to ag_5 ("开发老王").
        let mut decision = AdminDecision {
            next_ids: vec!["ag_4".to_string()],
            next_names: vec!["开发专家".to_string()],
            declared_route: "planning".to_string(),
            declared_subject: "老王".to_string(),
            ..Default::default()
        };
        let input = AdminPostInput {
            room: &room,
            round_root_text: "老王对方有没有给我接口档案",
            last_speakers: &[],
            prev_convo_partner: "",
            wave_hints: &[],
            reroute_hints: &[],
            required_ids: &[],
            all_eligible: &members,
            hop: 1,
            last_handoff_status: "",
            trace_nodes: &[],
            locale: PromptLocale::ZhCn,
        };
        let mut trace = RoutingTrace::default();
        run_admin_post_pipeline(&input, &mut decision, &mut trace);
        assert_eq!(decision.next_ids, vec!["ag_5".to_string()]);
        assert_eq!(decision.next_names, vec!["开发老王".to_string()]);

        // Ambiguous substring ("开发" matches BOTH 开发专家 and 开发老王) must NOT force a random pick.
        assert!(match_members_by_subject(&members, "开发", "开发看看接口").is_empty());
        // Hallucinated subject not present in user's message must NOT match via substring.
        assert!(match_members_by_subject(&members, "老王", "对方有没有给我接口档案").is_empty());
    }

    #[test]
    fn orthogonal_addressing_and_work_type_resolve_deterministically_and_trim_multi_role_spill() {
        use crate::domain::orchestration::routing_rules::{
            extract_json_object, parse_admin_decision,
        };

        let members = vec![
            mk_member("ag_2", "方案专家", "planning"),
            mk_member("ag_3", "审核专家", "review"),
            mk_member("ag_4", "开发专家", "execution"),
            mk_member("ag_5", "开发老王", "execution"),
        ];
        let room = mk_room(&members);

        // 1. by_work + execution with spilled all-4 agents -> trims strictly to [ag_4, ag_5]
        let p_exec = extract_json_object(
            r#"{"addressing":"by_work","target":"","work_type":"execution","agents":["ag_2","ag_3","ag_4","ag_5"]}"#,
        )
        .unwrap();
        let mut dec = parse_admin_decision(&p_exec, &members, String::new(), false);
        let mut trace = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "刚才讨论的写成一个脚本代码吧",
                last_speakers: &[],
                prev_convo_partner: "开发老王",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec,
            &mut trace,
        );
        assert_eq!(dec.next_ids, vec!["ag_4".to_string(), "ag_5".to_string()]);

        // 2. by_work + execution with focused specialty pick [ag_4] -> preserves [ag_4]
        let p_focused = extract_json_object(
            r#"{"addressing":"by_work","target":"","work_type":"execution","agents":["ag_4"]}"#,
        )
        .unwrap();
        let mut dec_focused = parse_admin_decision(&p_focused, &members, String::new(), false);
        let mut trace2 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "把这个 Word 导出模块写出来",
                last_speakers: &[],
                prev_convo_partner: "",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_focused,
            &mut trace2,
        );
        assert_eq!(dec_focused.next_ids, vec!["ag_4".to_string()]);

        // 3. named + target="老王" with wrong agents=["ag_4"] -> deterministically fixes to ag_5
        let p_named = extract_json_object(
            r#"{"addressing":"named","target":"老王","work_type":"none","agents":["ag_4"]}"#,
        )
        .unwrap();
        let mut dec_named = parse_admin_decision(&p_named, &members, String::new(), false);
        let mut trace3 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "老王对方有没有给我接口档案",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_named,
            &mut trace3,
        );
        assert_eq!(dec_named.next_ids, vec!["ag_5".to_string()]);

        // 4. continue -> routes deterministically to prev_convo_partner without spilling
        let p_cont = extract_json_object(
            r#"{"addressing":"continue","target":"","work_type":"none","agents":["ag_2","ag_3","ag_4"]}"#,
        )
        .unwrap();
        let mut dec_cont = parse_admin_decision(&p_cont, &members, String::new(), false);
        let mut trace4 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "而且他们这个名字也有意思叫做北极熊计划",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_cont,
            &mut trace4,
        );
        assert_eq!(dec_cont.next_ids, vec!["ag_2".to_string()]);

        // 5. all -> greeting populates all 4 members even if prev_convo_partner exists
        let p_all = extract_json_object(
            r#"{"addressing":"all","target":"","work_type":"none","agents":[]}"#,
        )
        .unwrap();
        let mut dec_all = parse_admin_decision(&p_all, &members, String::new(), false);
        let mut trace5 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "各位大家好",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_all,
            &mut trace5,
        );
        assert_eq!(dec_all.next_ids.len(), 4);

        // 6. Pure 3-field 2-axis schema: ungrounded prior-turn speaker in `subject` falls through
        //    to `work_type="execution"` (does NOT hijack to prior speaker when not named in user_msg).
        let p_2axis_exec = extract_json_object(
            r#"{"subject":"方案专家","work_type":"execution","agents":[]}"#,
        )
        .unwrap();
        let mut dec_2axis_exec = parse_admin_decision(&p_2axis_exec, &members, String::new(), false);
        let mut trace6 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "帮我把登录接口 500 报错那个 bug 修一下",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_2axis_exec,
            &mut trace6,
        );
        assert_eq!(dec_2axis_exec.next_ids, vec!["ag_4".to_string(), "ag_5".to_string()]);

        // 7. Grounded explicit short nickname ("老王") beats accidental `work_type="stop"`,
        //    while explicit stop subject ("无需回复") cleanly stops.
        let p_laowang = extract_json_object(
            r#"{"subject":"老王","work_type":"stop","agents":[]}"#,
        )
        .unwrap();
        let mut dec_laowang = parse_admin_decision(&p_laowang, &members, String::new(), false);
        let mut trace7 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "老王对方有没有给我接口档案",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_laowang,
            &mut trace7,
        );
        assert_eq!(dec_laowang.next_ids, vec!["ag_5".to_string()]);

        let p_stop = extract_json_object(
            r#"{"subject":"无需回复","work_type":"follow_up","agents":[]}"#,
        )
        .unwrap();
        let mut dec_stop = parse_admin_decision(&p_stop, &members, String::new(), false);
        let mut trace8 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "先这样吧，今天不用回复了",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_stop,
            &mut trace8,
        );
        assert!(dec_stop.next_ids.is_empty() && dec_stop.done);

        // 8. Pure 2-axis follow_up continuation: omitted subject + work_type="follow_up" -> prev_convo_partner
        let p_fu = extract_json_object(
            r#"{"subject":"未点名","work_type":"follow_up","agents":[]}"#,
        )
        .unwrap();
        let mut dec_fu = parse_admin_decision(&p_fu, &members, String::new(), false);
        let mut trace9 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "对了，内网端口是 8080 不是 80",
                last_speakers: &[],
                prev_convo_partner: "开发老王",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_fu,
            &mut trace9,
        );
        assert_eq!(dec_fu.next_ids, vec!["ag_5".to_string()]);
    }

    #[test]
    fn ungrounded_all_subject_on_specialist_work_type_does_not_broadcast() {
        use crate::domain::orchestration::routing_rules::{
            extract_json_object, parse_admin_decision,
        };

        let members = vec![
            mk_member("ag_2", "方案专家", "planning"),
            mk_member("ag_3", "审核专家", "review"),
            mk_member("ag_4", "开发专家", "execution"),
            mk_member("ag_5", "开发老王", "execution"),
        ];
        let room = mk_room(&members);

        // Real regression (#123/#124 on Qwen 3B): unaddressed 3-point confirmation produced
        // subject="全体" + work_type="planning" + agents=["ag_3"]. Must NOT broadcast to all 4;
        // instead honors work_type="planning" -> ag_2 (方案专家).
        let p_conflict = extract_json_object(
            r#"{"subject":"全体","work_type":"planning","agents":["ag_3"]}"#,
        )
        .unwrap();
        let mut dec_conflict = parse_admin_decision(&p_conflict, &members, String::new(), false);
        let mut trace1 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "1. 对方政府单位已确认配合部署该国密协议；\n2. 加密模式统一采用 SM4-GCM；\n3. nonce 防重放先按单机有界 TTL 缓存落地。",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_conflict,
            &mut trace1,
        );
        assert_eq!(dec_conflict.next_ids, vec!["ag_2".to_string()]);
        assert_eq!(dec_conflict.next_names, vec!["方案专家".to_string()]);

        // Legitimate collective addressing ("大家一起讨论下方案") still broadcasts cleanly.
        let mut dec_legit = parse_admin_decision(&p_conflict, &members, String::new(), false);
        let mut trace2 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "大家一起讨论下这个方案架构",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_legit,
            &mut trace2,
        );
        assert_eq!(dec_legit.next_ids.len(), 4);

        // 3B real-machine regression: work_type="stop" with subject="全体" must stay stopped (never broadcast).
        let p_stop_all = extract_json_object(
            r#"{"subject":"全体","work_type":"stop","agents":[]}"#,
        )
        .unwrap();
        let mut dec_stop_all = parse_admin_decision(&p_stop_all, &members, String::new(), false);
        let mut trace3 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "先这样吧，今天不用回复了",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_stop_all,
            &mut trace3,
        );
        assert!(dec_stop_all.next_ids.is_empty() && dec_stop_all.done);

        // 3B real-machine regression: generic object noun "方案" inside "挑挑这个方案的漏洞"
        // must NOT ground a leaked subject="方案专家" over work_type="review".
        let p_rev = extract_json_object(
            r#"{"subject":"方案专家","work_type":"review","agents":["ag_3"]}"#,
        )
        .unwrap();
        let mut dec_rev = parse_admin_decision(&p_rev, &members, String::new(), false);
        let mut trace4 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "帮忙挑挑这个方案有没有并发漏洞和边界风险",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_rev,
            &mut trace4,
        );
        assert_eq!(dec_rev.next_ids, vec!["ag_3".to_string()]);

        // 1.5B real-machine regression: ungrounded subject="无需回复" on a real question/review
        // must NOT drop the turn; preserves work_type="review" / "follow_up".
        let p_false_stop = extract_json_object(
            r#"{"subject":"无需回复","work_type":"review","agents":[]}"#,
        )
        .unwrap();
        let mut dec_false_stop =
            parse_admin_decision(&p_false_stop, &members, String::new(), false);
        let mut trace5 = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "帮忙看看这个重构方案有没有回归风险",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_false_stop,
            &mut trace5,
        );
        assert_eq!(dec_false_stop.next_ids, vec!["ag_3".to_string()]);

        // Real regression (#274 on Qwen 3B): ungrounded subject="全体" + work_type="follow_up"
        // with active prev_convo_partner must NOT broadcast to all 4 — keeps 1-on-1 continuation
        // with prev_convo_partner (whether 3B picked 1 agent or autoregressively spilled all 4).
        for raw_json in [
            r#"{"subject":"全体","work_type":"follow_up","agents":["ag_4"]}"#,
            r#"{"subject":"全体","work_type":"follow_up","agents":["ag_2","ag_3","ag_4","ag_5"]}"#,
        ] {
            let p_fu_all = extract_json_object(raw_json).unwrap();
            let mut dec_fu_all = parse_admin_decision(&p_fu_all, &members, String::new(), false);
            let mut trace_fu = RoutingTrace::default();
            run_admin_post_pipeline(
                &AdminPostInput {
                    room: &room,
                    round_root_text: "我后面可能还要加一个观测层，这样我知道我本次给管家说下去了，管家是怎么派活的，哪些问题干活的智能体不知道打回了，管家帮我解决了哪些问题",
                    last_speakers: &[],
                    prev_convo_partner: "方案专家",
                    wave_hints: &[],
                    reroute_hints: &[],
                    required_ids: &[],
                    all_eligible: &members,
                    hop: 1,
                    last_handoff_status: "",
                    trace_nodes: &[],
                    locale: PromptLocale::ZhCn,
                },
                &mut dec_fu_all,
                &mut trace_fu,
            );
            assert_eq!(
                dec_fu_all.next_ids,
                vec!["ag_2".to_string()],
                "ungrounded all-subject follow_up must stay 1-on-1 with prev_convo_partner (raw={raw_json})"
            );
        }

        // Legitimate explicit collective follow-up ("大家觉得这个观测层怎么样") still broadcasts.
        let p_fu_explicit = extract_json_object(
            r#"{"subject":"全体","work_type":"follow_up","agents":["ag_2"]}"#,
        )
        .unwrap();
        let mut dec_fu_explicit =
            parse_admin_decision(&p_fu_explicit, &members, String::new(), false);
        let mut trace_fu_exp = RoutingTrace::default();
        run_admin_post_pipeline(
            &AdminPostInput {
                room: &room,
                round_root_text: "大家觉得这个观测层怎么样",
                last_speakers: &[],
                prev_convo_partner: "方案专家",
                wave_hints: &[],
                reroute_hints: &[],
                required_ids: &[],
                all_eligible: &members,
                hop: 1,
                last_handoff_status: "",
                trace_nodes: &[],
                locale: PromptLocale::ZhCn,
            },
            &mut dec_fu_explicit,
            &mut trace_fu_exp,
        );
        assert_eq!(dec_fu_explicit.next_ids.len(), 4);
    }
}

