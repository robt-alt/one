//! Outcome-based Role Lead collaboration calibration helpers:
//! - Deterministic eligibility check ("did this Role Lead have same-role peers and skip opening a huddle?")
//! - Gentle short-term reminder rendering with automatic 2-approval decay
//! - Rule-based fallback lesson builder for gated promotion into personal (`scope = "agent"`) experiences

use crate::domain::agent::normalize_role_key;
use crate::domain::orchestration::prompt_builder::format_agent_calibration_section;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::room::Room;
use crate::domain::vault::DistilledLesson;
use crate::infra::sqlite::{
    calibration_repo::{
        select_active_calibration_misses, AgentCalibrationEvent, CalibrationRepo,
        CALIBRATION_SHORT_WINDOW_SECS,
    },
    room_repo::RoomRepo,
    Database,
};
use crate::shared::text::{clean_short, take_chars};
use crate::shared::time::now_epoch;

/// Minimum single-order rework depth that immediately qualifies for personal Experience promotion.
pub const CALIBRATION_DEEP_REWORK_THRESHOLD: i32 = 2;
/// Minimum recurring unpromoted `solo_miss` count within 30 days to promote into a personal Experience.
pub const CALIBRATION_RECURRING_MISS_THRESHOLD: usize = 2;

/// Verify deterministically that `lead_agent_id` is a main-group Role Lead who had `>= 1`
/// same-role teammate available AND did NOT conclude a Role Huddle for that role at or after
/// `huddle_window_since_epoch`.
///
/// Returns `Some((room, canonical_role_key))` only when the Lead genuinely operated solo despite
/// having same-role peers available—so agents are never blamed when no peers exist or when they
/// already convened a huddle.
pub fn lead_skipped_available_huddle(
    room_repo: &RoomRepo,
    room_id: &str,
    lead_agent_id: &str,
    huddle_window_since_epoch: f64,
) -> Option<(Room, String)> {
    let room = room_repo.get(room_id).ok().flatten()?;
    if room.kind != "group" || room.is_huddle() {
        return None;
    }
    let me = room.members.iter().find(|m| m.agent.id == lead_agent_id)?;
    if !me.is_role_lead {
        return None;
    }
    if room.same_role_peers_for(lead_agent_id).is_empty() {
        return None;
    }
    let role_key = normalize_role_key(&me.agent.title).to_string();
    if let Ok(Some(latest_huddle)) = room_repo.find_latest_huddle_for_role(&room.id, &role_key) {
        let huddle_concluded = latest_huddle.huddle_status == "concluded";
        let huddle_recent = latest_huddle.updated_at >= huddle_window_since_epoch
            || latest_huddle.created_at >= huddle_window_since_epoch;
        if huddle_concluded && huddle_recent {
            return None;
        }
    }
    Some((room, role_key))
}

/// Build the gentle 1–2 line personal calibration reminder for `agent_id` across all projects
/// (returns `None` when no recent misses exist or after 2 consecutive clean `solo_ok` approvals).
pub fn build_active_calibration_prompt(
    db: &Database,
    agent_id: &str,
    locale: PromptLocale,
) -> Option<String> {
    let repo = CalibrationRepo::new(db.clone());
    let since = (now_epoch() - CALIBRATION_SHORT_WINDOW_SECS).max(0.0);
    let recent = repo.list_recent_for_agent(agent_id, since, 16).ok()?;
    let active = select_active_calibration_misses(&recent);
    let latest = *active.first()?;
    format_agent_calibration_section(active.len(), &latest.defect_summary, locale)
}

/// Check whether an agent's unpromoted `solo_miss` records meet the high-signal promotion gate
/// (either a single deep rework `>= 2` rounds, or `>= 2` recurring solo misses in the window).
pub fn should_promote_calibration_misses(unpromoted_misses: &[AgentCalibrationEvent]) -> bool {
    if unpromoted_misses.is_empty() {
        return false;
    }
    if unpromoted_misses.len() >= CALIBRATION_RECURRING_MISS_THRESHOLD {
        return true;
    }
    unpromoted_misses
        .iter()
        .any(|m| m.rework_rounds >= CALIBRATION_DEEP_REWORK_THRESHOLD)
}

/// Deterministic fallback lesson builder used when no LLM distiller is available (or in unit tests).
pub fn build_rule_based_calibration_lesson(
    role_label: &str,
    misses: &[AgentCalibrationEvent],
    locale: PromptLocale,
) -> Option<DistilledLesson> {
    let snippets: Vec<String> = misses
        .iter()
        .map(|m| clean_short(m.defect_summary.trim(), 120, ""))
        .filter(|s| !s.is_empty())
        .take(2)
        .collect();
    if snippets.is_empty() {
        return None;
    }
    let joined = snippets.join("；");
    match locale {
        PromptLocale::ZhCn => Some(DistilledLesson {
            title: take_chars(
                &format!("{role_label}涉及高风险选型与方案定稿前先拉同职责小群"),
                72,
            ),
            content: take_chars(
                &format!(
                    "近期单兵交付在以下方面暴露盲区：{joined}。后续遇跨模块接口、技术选型、合规/并发边界或正式方案定稿时，有同职责队友应先开小群背靠背校验再定论。"
                ),
                420,
            ),
            tags: vec!["协作校准".to_string(), role_label.to_string()],
        }),
        PromptLocale::EnUs => Some(DistilledLesson {
            title: take_chars(
                &format!("Convene same-role huddle before high-risk {role_label} decisions"),
                72,
            ),
            content: take_chars(
                &format!(
                    "Recent solo deliveries surfaced blind spots: {}. For cross-cutting contracts, tech choices, concurrency/license boundaries, or formal specs, convene available same-role peers before finalizing.",
                    snippets.join("; ")
                ),
                420,
            ),
            tags: vec!["calibration".to_string(), role_label.to_string()],
        }),
    }
}
