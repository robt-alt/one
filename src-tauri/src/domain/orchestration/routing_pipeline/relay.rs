use std::collections::{HashMap, HashSet};

use crate::domain::message::Message;
use crate::domain::orchestration::directives::is_waiting_for_user_hint_for;
use crate::domain::orchestration::loop_detector::{assess_relay_loop, TurnTraceNode};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::routing_rules::RerouteHint;
use crate::domain::room::Room;

use super::RoutingTrace;

// ============================================================================
// Pipeline 3: Wave-Completion Relay Routing Chain
// ============================================================================

pub struct RelayContext<'a> {
    pub room: &'a Room,
    pub hop: i32,
    pub wave_complete: bool,
    pub wave_speakers: &'a [String],
    pub wave_hints: &'a [(String, String)],
    pub wave_reroutes: &'a [RerouteHint],
    pub wave_all_done: bool,
    pub handoff_status: &'a str,
    pub mentioned_ids: &'a [String],
    pub next_hint: &'a str,
    pub admin_managed: bool,
    pub pending_required_left: bool,
    pub pending_human_gate: bool,
    pub member_names: &'a HashMap<String, String>,
    pub trace_nodes: &'a [TurnTraceNode],
}

/// Pure structural check (zero keyword matching): returns `true` when any message in the current
/// `trace_id` has raised a `meta.write_permission_request` awaiting human UI approval and that
/// message has not yet been launched into a non-cancelled WorkOrder.
pub fn trace_has_unapproved_write_permission(
    topic_messages: &[Message],
    launched_source_msg_ids: &HashSet<i64>,
) -> bool {
    topic_messages.iter().any(|m| {
        m.sender_type == "agent"
            && m.meta.get("write_permission_request").is_some()
            && !launched_source_msg_ids.contains(&m.id)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayAction {
    Stop,
    DispatchWave {
        target_ids: Vec<String>,
        next_hop: i32,
        admin_managed: bool,
    },
    HopLimitReached {
        max_hops: i32,
    },
    ContinueWithAdmin {
        next_hop: i32,
        trigger_context: String,
    },
}

#[derive(Debug, Clone)]
pub struct RelayOutcome {
    pub action: RelayAction,
    pub trace: RoutingTrace,
}

trait RelayRule: Sync {
    fn name(&self) -> &'static str;
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)>;
}

struct PausedOrNonGroupRule;
impl RelayRule for PausedOrNonGroupRule {
    fn name(&self) -> &'static str {
        "PausedOrNonGroupRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        if ctx.room.paused || ctx.room.kind != "group" {
            Some((
                RelayAction::Stop,
                format!("paused={}, kind={}", ctx.room.paused, ctx.room.kind),
            ))
        } else {
            None
        }
    }
}

struct WaitingForHumanRule;
impl RelayRule for WaitingForHumanRule {
    fn name(&self) -> &'static str {
        "WaitingForHumanRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        if ctx.handoff_status == "NEED_HUMAN" {
            return Some((RelayAction::Stop, "handoff=NEED_HUMAN".to_string()));
        }
        if ctx.pending_human_gate {
            return Some((RelayAction::Stop, "pending_human_gate".to_string()));
        }
        let user_label = ctx.room.effective_user_label("用户");
        if is_waiting_for_user_hint_for(ctx.next_hint, user_label) {
            return Some((RelayAction::Stop, "waiting_for_user_hint".to_string()));
        }
        None
    }
}

struct ExplicitHandoffFastPathRule;
impl RelayRule for ExplicitHandoffFastPathRule {
    fn name(&self) -> &'static str {
        "ExplicitHandoffFastPathRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        let user_label = ctx.room.effective_user_label("用户");
        if ctx.mentioned_ids.is_empty()
            || !ctx.room.auto_relay
            || ctx.wave_all_done
            || is_waiting_for_user_hint_for(ctx.next_hint, user_label)
        {
            return None;
        }
        if ctx.room.max_hops > 0 && ctx.hop >= ctx.room.max_hops {
            return Some((
                RelayAction::Stop,
                format!("handoff_hop_limit={}", ctx.room.max_hops),
            ));
        }
        let siblings: HashSet<&str> = ctx.wave_speakers.iter().map(String::as_str).collect();
        let filtered_targets: Vec<String> = ctx
            .mentioned_ids
            .iter()
            .filter(|mid| {
                ctx.member_names
                    .get(mid.as_str())
                    .map(|nm| !siblings.contains(nm.as_str()))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        if filtered_targets.is_empty() {
            return None;
        }
        // Dynamic topological-cycle × information-novelty check (zero hardcoded hop ceiling):
        // if a stagnant loop or safety fuse is detected and Group Admin is enabled, yield to
        // AdminContinuationRule so Group Admin intervenes with concrete loop diagnostics.
        if ctx.room.admin_enabled {
            let assessment = assess_relay_loop(ctx.trace_nodes, &filtered_targets, ctx.member_names);
            if assessment.signal.is_loop() {
                return None;
            }
        }
        let detail = format!("targets=[{}], next_hop={}", filtered_targets.join(","), ctx.hop + 1);
        Some((
            RelayAction::DispatchWave {
                target_ids: filtered_targets,
                next_hop: ctx.hop + 1,
                admin_managed: ctx.admin_managed,
            },
            detail,
        ))
    }
}

struct WaveIncompleteOrUnmanagedRule;
impl RelayRule for WaveIncompleteOrUnmanagedRule {
    fn name(&self) -> &'static str {
        "WaveIncompleteOrUnmanagedRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        let has_reroute = !ctx.wave_reroutes.is_empty();
        if !ctx.wave_complete || (!ctx.admin_managed && !has_reroute) || !ctx.room.admin_enabled {
            Some((
                RelayAction::Stop,
                format!(
                    "complete={}, managed={}, reroute={}, admin={}",
                    ctx.wave_complete, ctx.admin_managed, has_reroute, ctx.room.admin_enabled
                ),
            ))
        } else {
            None
        }
    }
}

struct AllDoneStopRule;
impl RelayRule for AllDoneStopRule {
    fn name(&self) -> &'static str {
        "AllDoneStopRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        let has_reroute = !ctx.wave_reroutes.is_empty();
        if ctx.wave_all_done && !has_reroute && !ctx.pending_required_left {
            Some((RelayAction::Stop, "all_done".to_string()))
        } else {
            None
        }
    }
}

struct HopLimitGuardRule;
impl RelayRule for HopLimitGuardRule {
    fn name(&self) -> &'static str {
        "HopLimitGuardRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        let has_reroute = !ctx.wave_reroutes.is_empty();
        let reroute_ceiling = ctx.room.members.len() as i32 + 2;
        let hit_limit = if has_reroute {
            ctx.hop >= reroute_ceiling
        } else {
            ctx.room.max_hops > 0 && ctx.hop >= ctx.room.max_hops
        };
        if hit_limit {
            Some((
                RelayAction::HopLimitReached {
                    max_hops: ctx.room.max_hops,
                },
                format!("hop={}, max_hops={}", ctx.hop, ctx.room.max_hops),
            ))
        } else {
            None
        }
    }
}

struct AdminContinuationRule;
impl RelayRule for AdminContinuationRule {
    fn name(&self) -> &'static str {
        "AdminContinuationRule"
    }
    fn evaluate(&self, ctx: &RelayContext<'_>) -> Option<(RelayAction, String)> {
        let has_reroute = !ctx.wave_reroutes.is_empty();
        let assessment = assess_relay_loop(ctx.trace_nodes, ctx.mentioned_ids, ctx.member_names);
        let trigger_context = if has_reroute {
            format!(
                "第 {} 轮（{}）因职责不符快速退回，请立即改派合适成员回答",
                ctx.hop,
                ctx.wave_speakers.join("、")
            )
        } else if assessment.signal.is_loop() {
            format!(
                "第 {} 轮（{}）检测到环路/停滞预警：{}",
                ctx.hop,
                ctx.wave_speakers.join("、"),
                assessment.signal.format_warning(PromptLocale::ZhCn)
            )
        } else if !ctx.wave_hints.is_empty() {
            format!(
                "第 {} 轮（{}）已发言完毕并给出了可选推进方向",
                ctx.hop,
                ctx.wave_speakers.join("、")
            )
        } else {
            format!("第 {} 轮（{}）已发言完毕", ctx.hop, ctx.wave_speakers.join("、"))
        };
        let detail = if has_reroute {
            format!("reroute -> hop {}", ctx.hop + 1)
        } else if assessment.signal.is_loop() {
            format!("loop_alert({}) -> hop {}", assessment.signal.trace_detail(), ctx.hop + 1)
        } else {
            format!("continue -> hop {}", ctx.hop + 1)
        };
        Some((
            RelayAction::ContinueWithAdmin {
                next_hop: ctx.hop + 1,
                trigger_context,
            },
            detail,
        ))
    }
}

const RELAY_RULES: &[&dyn RelayRule] = &[
    &PausedOrNonGroupRule,
    &WaitingForHumanRule,
    &ExplicitHandoffFastPathRule,
    &WaveIncompleteOrUnmanagedRule,
    &AllDoneStopRule,
    &HopLimitGuardRule,
    &AdminContinuationRule,
];

/// Evaluate the post-wave relay Chain of Responsibility.
pub fn evaluate_relay_routing(ctx: &RelayContext<'_>) -> RelayOutcome {
    let mut trace = RoutingTrace::default();
    for rule in RELAY_RULES {
        if let Some((action, detail)) = rule.evaluate(ctx) {
            trace.record(rule.name(), "relay", "matched", detail);
            return RelayOutcome { action, trace };
        }
        trace.record(rule.name(), "relay", "pass", "");
    }
    trace.record("NoOpRelayRule", "relay", "matched", "");
    RelayOutcome {
        action: RelayAction::Stop,
        trace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map};

    fn mk_agent_msg(id: i64, has_write_perm: bool) -> Message {
        let mut meta = Map::new();
        if has_write_perm {
            meta.insert(
                "write_permission_request".to_string(),
                json!({ "title": "M1 国密拦截层", "target_cwd": "/tmp/repo" }),
            );
        }
        Message {
            id,
            room_id: "r1".to_string(),
            sender_type: "agent".to_string(),
            sender_id: "ag_5".to_string(),
            sender_name: "开发老王".to_string(),
            content: "已提交写入工单".to_string(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            meta,
            created_at: 1.0,
        }
    }

    #[test]
    fn unapproved_write_permission_in_same_trace_triggers_pending_human_gate() {
        let msgs = vec![mk_agent_msg(128, true), mk_agent_msg(129, false)];
        let none_launched = HashSet::new();
        assert!(trace_has_unapproved_write_permission(&msgs, &none_launched));

        let mut launched = HashSet::new();
        launched.insert(128);
        assert!(!trace_has_unapproved_write_permission(&msgs, &launched));
    }

    #[test]
    fn waiting_for_user_next_hint_stops_cleanly_even_when_group_admin_is_enabled() {
        let room = Room {
            id: "rm_test".to_string(),
            name: "Test".to_string(),
            kind: "group".to_string(),
            cwd: String::new(),
            workspace_id: String::new(),
            auto_relay: true,
            max_hops: 0,
            pinned: false,
            blackboard: String::new(),
            active_goal: String::new(),
            active_goal_since_msg_id: 0,
            user_nickname: String::new(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            avatar_url: String::new(),
            admin_enabled: true,
            admin_agent_id: "ag_1".to_string(),
            admin_provider: String::new(),
            admin_model: String::new(),
            admin_effort: String::new(),
            source_kind: String::new(),
            source_session_id: String::new(),
            last_read_msg_id: 0,
            unread_count: 0,
            dissolved_at: None,
            parent_room_id: String::new(),
            parent_msg_id: None,
            huddle_role_key: String::new(),
            huddle_lead_agent_id: String::new(),
            huddle_status: String::new(),
            huddle_context_scope: Default::default(),
            paused: false,
            message_count: 0,
            created_at: 0.0,
            updated_at: 0.0,
            members: Vec::new(),
            admin_agent: None,
            last_message: None,
        };
        let member_names = HashMap::new();
        let outcome = evaluate_relay_routing(&RelayContext {
            room: &room,
            hop: 1,
            wave_complete: true,
            wave_speakers: &["开发专家".to_string()],
            wave_hints: &[(
                "开发专家".to_string(),
                "待用户完成浏览器插件连接后由@开发专家 继续".to_string(),
            )],
            wave_reroutes: &[],
            wave_all_done: false,
            handoff_status: "",
            mentioned_ids: &[],
            next_hint: "待用户完成浏览器插件连接后由@开发专家 继续",
            admin_managed: true,
            pending_required_left: false,
            pending_human_gate: false,
            member_names: &member_names,
            trace_nodes: &[],
        });
        assert_eq!(outcome.action, RelayAction::Stop);
        assert_eq!(outcome.trace.matched_rule, "WaitingForHumanRule");
    }
}
