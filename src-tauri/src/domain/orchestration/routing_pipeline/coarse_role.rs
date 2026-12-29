use serde_json::{Map, Value};
use std::collections::HashSet;

use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::orchestration::routing_rules::{
    extract_declared_intent, is_companion_member, AdminDecision, Hop1PriorContext,
};
use crate::domain::room::RoomMember;
use crate::shared::text::take_chars;

use super::admin_guards::member_literally_named_in_text;
use super::TWO_STAGE_CANDIDATE_THRESHOLD;

// ============================================================================
// Stage-1 Coarse Role Narrowing (Large-Group Two-Stage Admin Routing)
// ============================================================================

/// Returns true when the candidate pool is large enough (and spans >= 2 roles)
/// to benefit from Stage-1 coarse intent/role narrowing before Stage-2 fine selection.
pub fn should_use_two_stage_routing(candidates: &[RoomMember]) -> bool {
    if candidates.len() <= TWO_STAGE_CANDIDATE_THRESHOLD {
        return false;
    }
    let roles: HashSet<&'static str> = candidates
        .iter()
        .map(|m| normalize_role_key(&m.agent.title))
        .filter(|&rk| rk != "coordination")
        .collect();
    roles.len() >= 2
}

#[derive(Debug, Clone)]
pub enum CoarseRoleOutcome {
    /// Stage 1 completely resolved routing (`no_reply`/done/stop/broadcast or 0ms unique match).
    Handled(AdminDecision, String),
    /// Stage 1 narrowed the candidate pool for Stage 2 fine member selection.
    Narrowed {
        candidates: Vec<RoomMember>,
        detail: String,
    },
    /// Stage 1 did not narrow; fall through cleanly to Stage 2 with existing candidates.
    Pass(String),
}

pub(super) fn is_canonical_worker_role(raw: &str) -> bool {
    matches!(
        raw,
        "planning" | "execution" | "review" | "research" | "creative" | "companion" | "general"
    )
}

fn make_direct_pick_decision(
    picked: &[&RoomMember],
    reason: String,
    session_id: &str,
) -> AdminDecision {
    AdminDecision {
        next_ids: picked.iter().map(|m| m.agent.id.clone()).collect(),
        next_names: picked
            .iter()
            .map(|m| m.effective_name().to_string())
            .collect(),
        done: picked.is_empty(),
        intervene: false,
        reason,
        session_id: session_id.to_string(),
        ..Default::default()
    }
}

/// Apply Stage-1 coarse JSON output to narrow candidates or short-circuit directly in 0ms.
#[allow(clippy::too_many_arguments)]
pub fn apply_coarse_role_decision(
    payload: &Map<String, Value>,
    candidates: &[RoomMember],
    round_root_text: &str,
    last_speakers: &[String],
    prior_ctx: &Hop1PriorContext,
    allow_stop: bool,
    session_id: &str,
) -> CoarseRoleOutcome {
    if allow_stop {
        let action = payload
            .get("action")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if action == "stop" {
            let mut notice = payload
                .get("msg")
                .or_else(|| payload.get("notice"))
                .and_then(|v| v.as_str())
                .map(|s| take_chars(s.trim(), 1000))
                .unwrap_or_default();
            let mut notice_code = String::new();
            let mut notice_params = Value::Null;
            if notice.is_empty() {
                notice_code = "admin_intervene_default".to_string();
                notice_params = serde_json::json!({});
                notice =
                    "本轮讨论已暂停：需要你介入拍板后再继续。请告诉我你的决定或下一步指示。"
                        .to_string();
            }
            return CoarseRoleOutcome::Handled(
                AdminDecision {
                    done: true,
                    intervene: true,
                    notice,
                    notice_code,
                    notice_params,
                    reason: "管理员强制叫停并向用户汇报".to_string(),
                    session_id: session_id.to_string(),
                    ..Default::default()
                },
                "action=stop".to_string(),
            );
        }
        if action == "done" {
            return CoarseRoleOutcome::Handled(
                AdminDecision {
                    done: true,
                    session_id: session_id.to_string(),
                    ..Default::default()
                },
                "action=done".to_string(),
            );
        }
        if action != "next" {
            return CoarseRoleOutcome::Pass(format!("unexpected_action={action}"));
        }

        let mut wanted_roles: Vec<String> = Vec::new();
        if let Some(arr) = payload.get("roles").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(raw) = item.as_str() {
                    let clean = raw.trim().to_ascii_lowercase();
                    if is_canonical_worker_role(&clean) && !wanted_roles.contains(&clean) {
                        wanted_roles.push(clean);
                    }
                }
            }
        }
        if wanted_roles.is_empty() {
            return CoarseRoleOutcome::Pass("empty_roles".to_string());
        }

        let mut all_unique_per_role = true;
        let mut matched: Vec<RoomMember> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        for rk in &wanted_roles {
            let role_members: Vec<&RoomMember> = candidates
                .iter()
                .filter(|m| normalize_role_key(&m.agent.title) == rk.as_str())
                .collect();
            if role_members.len() != 1 {
                all_unique_per_role = false;
            }
            for m in role_members {
                if seen_ids.insert(m.agent.id.clone()) {
                    matched.push(m.clone());
                }
            }
        }

        if matched.is_empty() {
            return CoarseRoleOutcome::Pass(format!("roles=[{}]_no_match", wanted_roles.join(",")));
        }
        if all_unique_per_role || matched.len() == 1 {
            let refs: Vec<&RoomMember> = matched.iter().collect();
            let picked_ids: Vec<String> = matched.iter().map(|m| m.agent.id.clone()).collect();
            let role_labels = wanted_roles
                .iter()
                .map(|r| role_label_zh(r))
                .collect::<Vec<_>>()
                .join("、");
            return CoarseRoleOutcome::Handled(
                make_direct_pick_decision(
                    &refs,
                    format!("按职责「{role_labels}」直派唯一匹配成员"),
                    session_id,
                ),
                format!(
                    "roles=[{}] -> direct_pick=[{}]",
                    wanted_roles.join(","),
                    picked_ids.join(",")
                ),
            );
        }
        if matched.len() < candidates.len() {
            let detail = format!(
                "roles=[{}], {} -> {}",
                wanted_roles.join(","),
                candidates.len(),
                matched.len()
            );
            return CoarseRoleOutcome::Narrowed {
                candidates: matched,
                detail,
            };
        }
        return CoarseRoleOutcome::Pass(format!("roles=[{}]_full_set", wanted_roles.join(",")));
    }

    // Hop 1 unified zero-free-text `intent` dispatch (zero keyword tables)
    let intent = extract_declared_intent(payload);
    if intent == "no_reply" {
        return CoarseRoleOutcome::Handled(
            AdminDecision {
                done: true,
                declared_intent: intent,
                session_id: session_id.to_string(),
                ..Default::default()
            },
            "intent=no_reply".to_string(),
        );
    }

    if intent == "broadcast" {
        let refs: Vec<&RoomMember> = candidates.iter().collect();
        let mut dec =
            make_direct_pick_decision(&refs, "全员点名/全体成员回复".to_string(), session_id);
        dec.declared_intent = intent;
        return CoarseRoleOutcome::Handled(
            dec,
            format!("intent=broadcast ({})", candidates.len()),
        );
    }

    // Pure metadata-derived literal member name match:
    // - 1 exact literal name in `round_root_text` -> 0ms direct pick;
    // - 2+ literal names (< full pool) -> narrow cleanly for Stage-2 subject vs excluded disambiguation.
    if intent != "others" {
        let named: Vec<RoomMember> = candidates
            .iter()
            .filter(|m| member_literally_named_in_text(m, candidates, round_root_text))
            .cloned()
            .collect();
        if named.len() == 1 {
            let refs = vec![&named[0]];
            return CoarseRoleOutcome::Handled(
                make_direct_pick_decision(
                    &refs,
                    format!("直接点名「{}」", named[0].effective_name()),
                    session_id,
                ),
                format!("literal_name -> direct_pick={}", named[0].agent.id),
            );
        }
        if named.len() >= 2 && named.len() < candidates.len() {
            let detail = format!("literal_names, {} -> {}", candidates.len(), named.len());
            return CoarseRoleOutcome::Narrowed {
                candidates: named,
                detail,
            };
        }
    }

    match intent.as_str() {
        "confirm_handoff" => {
            if prior_ctx.has_pending_handoff() {
                let targets: Vec<&RoomMember> = prior_ctx
                    .pending_handoff_ids
                    .iter()
                    .filter_map(|id| candidates.iter().find(|m| &m.agent.id == id))
                    .collect();
                if !targets.is_empty() {
                    let ids: Vec<String> = targets.iter().map(|m| m.agent.id.clone()).collect();
                    return CoarseRoleOutcome::Handled(
                        make_direct_pick_decision(
                            &targets,
                            format!(
                                "用户确认后交接给「{}」",
                                targets
                                    .iter()
                                    .map(|m| m.effective_name())
                                    .collect::<Vec<_>>()
                                    .join("、")
                            ),
                            session_id,
                        ),
                        format!("intent=confirm_handoff -> direct_pick=[{}]", ids.join(",")),
                    );
                }
            }
            CoarseRoleOutcome::Pass("intent=confirm_handoff_no_target".to_string())
        }
        "follow_up" => {
            if prior_ctx.has_prior_speaker() {
                if let Some(prior) = candidates
                    .iter()
                    .find(|m| m.agent.id == prior_ctx.prior_speaker_id)
                {
                    let refs = vec![prior];
                    return CoarseRoleOutcome::Handled(
                        make_direct_pick_decision(
                            &refs,
                            format!("延续上轮与「{}」的上下文对话", prior.effective_name()),
                            session_id,
                        ),
                        format!("intent=follow_up -> direct_pick={}", prior.agent.id),
                    );
                }
            } else if prior_ctx.has_prior_turn_steps() {
                let step_ids: HashSet<&str> = prior_ctx
                    .prior_turn_steps
                    .iter()
                    .map(|s| s.agent_id.as_str())
                    .collect();
                let matched: Vec<RoomMember> = candidates
                    .iter()
                    .filter(|m| step_ids.contains(m.agent.id.as_str()))
                    .cloned()
                    .collect();
                if matched.len() == 1 {
                    let refs = vec![&matched[0]];
                    return CoarseRoleOutcome::Handled(
                        make_direct_pick_decision(
                            &refs,
                            format!("延续上轮与「{}」的协作进展", matched[0].effective_name()),
                            session_id,
                        ),
                        format!("intent=follow_up -> direct_pick={}", matched[0].agent.id),
                    );
                }
                if matched.len() > 1 && matched.len() < candidates.len() {
                    let detail = format!(
                        "intent=follow_up(prior_steps), {} -> {}",
                        candidates.len(),
                        matched.len()
                    );
                    return CoarseRoleOutcome::Narrowed {
                        candidates: matched,
                        detail,
                    };
                }
            }
            CoarseRoleOutcome::Pass("intent=follow_up_no_prior".to_string())
        }
        "others" => {
            let prior_id = prior_ctx.prior_speaker_id.as_str();
            let matched: Vec<RoomMember> = candidates
                .iter()
                .filter(|m| {
                    if is_companion_member(m) {
                        return false;
                    }
                    let is_last = (!prior_id.is_empty() && m.agent.id == prior_id)
                        || last_speakers
                            .iter()
                            .any(|s| s == m.effective_name() || s == &m.agent.name);
                    !is_last
                })
                .cloned()
                .collect();
            if matched.len() == 1 {
                let refs = vec![&matched[0]];
                CoarseRoleOutcome::Handled(
                    make_direct_pick_decision(&refs, "征询其他专业成员意见".to_string(), session_id),
                    format!("intent=others -> direct_pick={}", matched[0].agent.id),
                )
            } else if !matched.is_empty() && matched.len() < candidates.len() {
                let detail = format!("intent=others, {} -> {}", candidates.len(), matched.len());
                CoarseRoleOutcome::Narrowed {
                    candidates: matched,
                    detail,
                }
            } else {
                CoarseRoleOutcome::Pass("intent=others_no_narrow".to_string())
            }
        }
        rk if is_canonical_worker_role(rk) => {
            let matched: Vec<RoomMember> = candidates
                .iter()
                .filter(|m| normalize_role_key(&m.agent.title) == rk)
                .cloned()
                .collect();
            if matched.len() == 1 {
                let refs = vec![&matched[0]];
                CoarseRoleOutcome::Handled(
                    make_direct_pick_decision(
                        &refs,
                        format!("按职责「{}」直派唯一匹配成员", role_label_zh(rk)),
                        session_id,
                    ),
                    format!("intent={rk} -> direct_pick={}", matched[0].agent.id),
                )
            } else if !matched.is_empty() && matched.len() < candidates.len() {
                let detail = format!("intent={rk}, {} -> {}", candidates.len(), matched.len());
                CoarseRoleOutcome::Narrowed {
                    candidates: matched,
                    detail,
                }
            } else {
                CoarseRoleOutcome::Pass(format!("intent={rk}_no_narrow"))
            }
        }
        other => CoarseRoleOutcome::Pass(format!("unknown_intent={other}")),
    }
}
