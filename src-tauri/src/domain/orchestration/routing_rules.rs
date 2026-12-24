use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::domain::agent::normalize_role_key;
use crate::domain::message::Message;
use crate::domain::orchestration::directives::{extract_mentions, is_waiting_for_user_hint_for};
use crate::domain::orchestration::routing_pipeline::RuleTraceEntry;
use crate::domain::room::{Room, RoomMember};
use crate::shared::text::take_chars;

static FENCE_STRIP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)^```(?:json)?\s*|\s*```$").unwrap());
static JSON_OBJ_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\{.*\}").unwrap());

#[derive(Debug, Clone, Default)]
pub struct RerouteHint {
    pub from_name: String,
    pub suggested_role: String,
    pub reason: String,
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
    /// Raw grammatical `subject` extracted by the Admin LLM (SVO Hop 1 routing).
    pub declared_subject: String,
    /// Raw `verb_role` / `route` classification declared by the Admin LLM.
    pub declared_route: String,
    /// Name of the final rule in the routing chain that produced or overrode this decision.
    pub matched_rule: String,
    /// Ordered step-by-step evaluation trace of every rule node run for this hop.
    pub trace_steps: Vec<RuleTraceEntry>,
}

/// Returns true if the member's role enum is `companion`.
pub fn is_companion_member(m: &RoomMember) -> bool {
    normalize_role_key(&m.agent.title) == "companion"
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

/// Detect the single 1-on-1 agent partner from the immediately preceding user turn
/// (never sticks after multi-agent broadcasts, skips reroutes/errors/admin pause notices).
pub fn detect_prev_convo_partner(
    recent_messages: &[Message],
    hop: i32,
    last_speakers: &[String],
) -> String {
    if hop != 1 || !last_speakers.is_empty() {
        return String::new();
    }
    let Some(last_non_sys_idx) = recent_messages
        .iter()
        .rposition(|m| m.sender_type != "system")
    else {
        return String::new();
    };
    if recent_messages[last_non_sys_idx].sender_type != "user" {
        return String::new();
    }
    let mut prev_agents = Vec::new();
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
            break;
        }
        if m.sender_type == "agent" {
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
            let is_admin_pause = m
                .meta
                .get("is_admin_intervention")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_reroute || is_error || is_admin_pause {
                continue;
            }
            let name = m.sender_name.trim();
            if !name.is_empty() && !prev_agents.iter().any(|x| x == name) {
                prev_agents.push(name.to_string());
            }
        }
    }
    if prev_agents.len() == 1 {
        prev_agents.remove(0)
    } else {
        String::new()
    }
}

/// Resolve the grammatical continuation Subject for an elliptical Hop-1 user reply:
/// - If the immediately preceding round ended waiting for the user (admin pause, `NEED_HUMAN`,
///   or a waiting-for-user `[NEXT]` hint) AND its `[NEXT]` hint designates a concrete next
///   collaborator (via explicit `@Member` or unique member alias), return that handoff Subject
///   (e.g. Reviewer paused with `确认后请@鲁班定稿` -> continuation Subject is `鲁班`, not `审查官`).
/// - Otherwise fall back to the single collaborator from a 1-on-1 preceding turn.
pub fn detect_hop1_continuation_subject(
    recent_messages: &[Message],
    room: &Room,
    hop: i32,
    last_speakers: &[String],
) -> String {
    if hop != 1 || !last_speakers.is_empty() {
        return String::new();
    }
    let Some(last_non_sys_idx) = recent_messages
        .iter()
        .rposition(|m| m.sender_type != "system")
    else {
        return String::new();
    };
    if recent_messages[last_non_sys_idx].sender_type != "user" {
        return String::new();
    }

    let admin_id = room.admin_agent_id.trim();
    let mut saw_admin_pause = false;
    let mut latest_agent_msg: Option<&Message> = None;
    let mut prev_agents: Vec<String> = Vec::new();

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
            let name = m.sender_name.trim();
            if !name.is_empty() && !prev_agents.iter().any(|x| x == name) {
                prev_agents.push(name.to_string());
            }
        }
    }

    if let Some(last_ag) = latest_agent_msg {
        let next_hint = last_ag
            .meta
            .get("next_hint")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let handoff_status = last_ag
            .meta
            .get("handoff_status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let user_label = room.effective_user_label("用户");
        let awaiting_user = saw_admin_pause
            || handoff_status == "NEED_HUMAN"
            || is_waiting_for_user_hint_for(next_hint, user_label);

        if awaiting_user && !next_hint.is_empty() {
            let collaborators: Vec<RoomMember> = room
                .members
                .iter()
                .filter(|m| admin_id.is_empty() || m.agent.id != admin_id)
                .cloned()
                .collect();
            let id_to_name: HashMap<&str, &str> = collaborators
                .iter()
                .map(|m| (m.agent.id.as_str(), m.effective_name()))
                .collect();

            // 1. Prefer explicit `@Member` syntax inside the pending waiting-for-user hint.
            let at_ids = extract_mentions(next_hint, &collaborators, "", false);
            if !at_ids.is_empty() {
                let names: Vec<&str> = at_ids
                    .iter()
                    .filter_map(|id| id_to_name.get(id.as_str()).copied())
                    .collect();
                if !names.is_empty() {
                    return names.join("和");
                }
            }

            // 2. Fallback: unambiguous collaborator name mentioned in the pending hint (without `@`).
            let lower_hint = next_hint.to_lowercase();
            let named: Vec<&RoomMember> = collaborators
                .iter()
                .filter(|m| {
                    member_short_aliases(m)
                        .iter()
                        .any(|alias| lower_hint.contains(&alias.to_lowercase()))
                })
                .collect();
            if !named.is_empty() {
                return named
                    .iter()
                    .map(|m| m.effective_name())
                    .collect::<Vec<_>>()
                    .join("和");
            }
        }
    }

    if prev_agents.len() == 1 {
        prev_agents.remove(0)
    } else {
        String::new()
    }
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

/// Normalize Hop-1 routing JSON (supporting the pure 2-axis `subject` + `work_type` schema,
/// legacy `addressing` + `target` + `work_type` schema, and legacy SVO `subject` + `verb_role`/`route`
/// schema) into canonical `(route, subject)`.
pub fn extract_canonical_route_and_subject(payload: &Map<String, Value>) -> (String, String) {
    if let Some(addr_raw) = payload.get("addressing").and_then(|v| v.as_str()) {
        let addr = addr_raw.trim().to_ascii_lowercase();
        let target = payload
            .get("target")
            .or_else(|| payload.get("subject"))
            .and_then(|v| v.as_str())
            .map(|s| take_chars(s.trim(), 40))
            .unwrap_or_default();
        let work_type = payload
            .get("work_type")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        return match addr.as_str() {
            "none" => ("none".to_string(), String::new()),
            "named" => ("by_subject".to_string(), target),
            "continue" => ("follow_up".to_string(), target),
            "all" => ("all".to_string(), String::new()),
            "others" => ("others".to_string(), target),
            "by_work" => (
                if work_type.is_empty() || work_type == "none" {
                    String::new()
                } else {
                    work_type
                },
                target,
            ),
            _ => (
                if work_type.is_empty() || work_type == "none" {
                    addr
                } else {
                    work_type
                },
                target,
            ),
        };
    }

    if let Some(wt_raw) = payload.get("work_type").and_then(|v| v.as_str()) {
        let wt = wt_raw.trim().to_ascii_lowercase();
        let subject = payload
            .get("subject")
            .and_then(|v| v.as_str())
            .map(|s| take_chars(s.trim(), 40))
            .unwrap_or_default();
        let route = match wt.as_str() {
            "stop" | "none" => "none".to_string(),
            "chat" | "follow_up" => "follow_up".to_string(),
            other => other.to_string(),
        };
        return (route, subject);
    }

    let route = payload
        .get("verb_role")
        .or_else(|| payload.get("route"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let declared_subject = payload
        .get("subject")
        .and_then(|v| v.as_str())
        .map(|s| take_chars(s.trim(), 40))
        .unwrap_or_default();
    (route, declared_subject)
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
    let (route, declared_subject) = extract_canonical_route_and_subject(payload);
    let mut done = action == "done"
        || route == "none"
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

    let mut next_ids = Vec::new();
    let mut next_names = Vec::new();
    let mut seen = HashSet::new();
    if action != "done" && route != "none" {
        let selected_arr = payload
            .get("agents")
            .or_else(|| payload.get("next"))
            .and_then(|v| v.as_array());
        if let Some(arr) = selected_arr {
            for item in arr {
                if let Some(raw) = item.as_str() {
                    let trimmed = raw.trim().trim_start_matches('@');
                    let matched = by_key_or_name.get(trimmed).or_else(|| {
                        let stripped = trimmed.trim_matches(['[', ']', '(', ')', '（', '）']);
                        by_key_or_name.get(stripped)
                    });
                    if let Some(aid) = matched {
                        if seen.insert(aid.clone()) {
                            next_ids.push(aid.clone());
                            if let Some(disp) = name_display.get(aid) {
                                next_names.push(disp.clone());
                            }
                        }
                    }
                }
            }
        }
        if route == "all" && next_ids.is_empty() {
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
        declared_subject,
        declared_route: route,
        ..Default::default()
    }
}
