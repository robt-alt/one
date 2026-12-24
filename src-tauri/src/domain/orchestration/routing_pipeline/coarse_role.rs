use serde_json::{Map, Value};
use std::collections::HashSet;

use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::orchestration::routing_rules::{
    extract_canonical_route_and_subject, is_companion_member, AdminDecision,
};
use crate::domain::room::RoomMember;
use crate::shared::text::take_chars;

use super::admin_guards::{
    is_explicit_no_reply_text, is_stop_subject_token, match_grounded_subject_members,
    match_members_by_subject, match_members_in_text, should_promote_all_subject,
    should_promote_others_subject,
};
use super::TWO_STAGE_CANDIDATE_THRESHOLD;

// ============================================================================
// Stage-1 Coarse Role Narrowing (Large-Group Two-Stage Admin Routing)
// ============================================================================

/// Returns true when the candidate pool is large enough (and spans >= 2 roles)
/// to benefit from Stage-1 coarse role narrowing before Stage-2 fine member selection.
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
    /// Stage 1 completely resolved routing (none/done/stop/all or 0ms single-member per role).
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
    wave_hints: &[(String, String)],
    last_speakers: &[String],
    prev_convo_partner: &str,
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

    // Hop 1 pure 2-axis classification (`subject` + `work_type`, backwards-compatible with SVO & v1)
    let (mut route, declared_subject_owned) = extract_canonical_route_and_subject(payload);
    let declared_subject = declared_subject_owned.as_str();

    if should_promote_all_subject(
        declared_subject,
        &route,
        round_root_text,
        prev_convo_partner,
        &[],
        candidates,
    ) {
        route = "all".to_string();
    } else if is_stop_subject_token(declared_subject)
        && is_explicit_no_reply_text(round_root_text)
    {
        return CoarseRoleOutcome::Handled(
            AdminDecision {
                done: true,
                session_id: session_id.to_string(),
                ..Default::default()
            },
            format!("stop_subject={declared_subject}"),
        );
    } else if should_promote_others_subject(declared_subject, &route, round_root_text) {
        route = "others".to_string();
    }

    if route == "follow_up" {
        let grounded = match_grounded_subject_members(candidates, declared_subject, round_root_text);
        let target: Vec<&RoomMember> = if !grounded.is_empty() {
            grounded
        } else if !prev_convo_partner.trim().is_empty() {
            match_members_in_text(candidates, prev_convo_partner)
                .into_iter()
                .take(1)
                .collect()
        } else {
            match_members_by_subject(candidates, declared_subject, round_root_text)
        };
        if !target.is_empty() {
            let ids: Vec<String> = target.iter().map(|m| m.agent.id.clone()).collect();
            return CoarseRoleOutcome::Handled(
                make_direct_pick_decision(
                    &target,
                    format!("延续上轮与「{}」的上下文对话", target[0].effective_name()),
                    session_id,
                ),
                format!("verb_role=follow_up -> direct_pick=[{}]", ids.join(",")),
            );
        }
        return CoarseRoleOutcome::Pass("verb_role=follow_up_no_partner".to_string());
    }

    match route.as_str() {
        "none" => {
            if !is_explicit_no_reply_text(round_root_text) {
                let grounded =
                    match_grounded_subject_members(candidates, declared_subject, round_root_text);
                if !grounded.is_empty() {
                    let ids: Vec<String> = grounded.iter().map(|m| m.agent.id.clone()).collect();
                    return CoarseRoleOutcome::Handled(
                        make_direct_pick_decision(
                            &grounded,
                            format!("直接点名「{}」", grounded[0].effective_name()),
                            session_id,
                        ),
                        format!("grounded_subject_over_stop={declared_subject} -> [{}]", ids.join(",")),
                    );
                }
            }
            CoarseRoleOutcome::Handled(
                AdminDecision {
                    done: true,
                    session_id: session_id.to_string(),
                    ..Default::default()
                },
                "verb_role=none".to_string(),
            )
        }
        "all" => {
            let refs: Vec<&RoomMember> = candidates.iter().collect();
            CoarseRoleOutcome::Handled(
                make_direct_pick_decision(&refs, "全员点名/全体成员回复".to_string(), session_id),
                format!("verb_role=all ({})", candidates.len()),
            )
        }
        "others" => {
            let matched: Vec<RoomMember> = candidates
                .iter()
                .filter(|m| {
                    if is_companion_member(m) {
                        return false;
                    }
                    let disp = m.effective_name();
                    let is_last = last_speakers
                        .iter()
                        .any(|s| s == disp || s == &m.agent.name)
                        || (!prev_convo_partner.is_empty()
                            && (prev_convo_partner == disp || prev_convo_partner == m.agent.name));
                    !is_last
                })
                .cloned()
                .collect();
            if matched.len() == 1 {
                let refs = vec![&matched[0]];
                CoarseRoleOutcome::Handled(
                    make_direct_pick_decision(&refs, "征询其他专业成员意见".to_string(), session_id),
                    format!("verb_role=others -> direct_pick={}", matched[0].agent.id),
                )
            } else if !matched.is_empty() && matched.len() < candidates.len() {
                let detail = format!("verb_role=others, {} -> {}", candidates.len(), matched.len());
                CoarseRoleOutcome::Narrowed {
                    candidates: matched,
                    detail,
                }
            } else {
                CoarseRoleOutcome::Pass("verb_role=others_no_narrow".to_string())
            }
        }
        "by_subject" | "direct_name" => {
            let subj_matches =
                match_members_by_subject(candidates, declared_subject, round_root_text);
            let matched: Vec<RoomMember> = if !subj_matches.is_empty() {
                subj_matches.into_iter().cloned().collect()
            } else {
                let mut search_haystack = round_root_text.to_lowercase();
                for (_, hint) in wave_hints {
                    search_haystack.push(' ');
                    search_haystack.push_str(&hint.to_lowercase());
                }
                match_members_in_text(candidates, &search_haystack)
                    .into_iter()
                    .cloned()
                    .collect()
            };
            if matched.len() == 1 {
                let refs = vec![&matched[0]];
                CoarseRoleOutcome::Handled(
                    make_direct_pick_decision(
                        &refs,
                        format!("直接点名「{}」", matched[0].effective_name()),
                        session_id,
                    ),
                    format!("verb_role={route} -> direct_pick={}", matched[0].agent.id),
                )
            } else if !matched.is_empty() && matched.len() < candidates.len() {
                let detail = format!("verb_role={route}, {} -> {}", candidates.len(), matched.len());
                CoarseRoleOutcome::Narrowed {
                    candidates: matched,
                    detail,
                }
            } else {
                CoarseRoleOutcome::Pass(format!("verb_role={route}_no_alias_match"))
            }
        }
        rk if is_canonical_worker_role(rk) => {
            let grounded =
                match_grounded_subject_members(candidates, declared_subject, round_root_text);
            if !grounded.is_empty() {
                let ids: Vec<String> = grounded.iter().map(|m| m.agent.id.clone()).collect();
                return CoarseRoleOutcome::Handled(
                    make_direct_pick_decision(
                        &grounded,
                        format!("按主语「{declared_subject}」直接派单"),
                        session_id,
                    ),
                    format!("explicit_subject={declared_subject} -> [{}]", ids.join(",")),
                );
            }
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
                    format!("role={rk} -> direct_pick={}", matched[0].agent.id),
                )
            } else if !matched.is_empty() && matched.len() < candidates.len() {
                let detail = format!("role={rk}, {} -> {}", candidates.len(), matched.len());
                CoarseRoleOutcome::Narrowed {
                    candidates: matched,
                    detail,
                }
            } else {
                CoarseRoleOutcome::Pass(format!("role={rk}_no_narrow"))
            }
        }
        other => CoarseRoleOutcome::Pass(format!("unknown_verb_role={other}")),
    }
}
