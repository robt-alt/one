use crate::domain::orchestration::routing_rules::Hop1PriorContext;
use crate::domain::room::Room;

use super::admin_guards::pick_chief_fallback_responder;
use super::RoutingTrace;

// ============================================================================
// Pipeline 1: User-Message Ingress Routing Chain
// ============================================================================

pub struct IngressContext<'a> {
    pub room: &'a Room,
    pub content: &'a str,
    pub explicit_mentions: &'a [String],
    pub trigger_all: bool,
}

impl<'a> IngressContext<'a> {
    pub fn is_all(&self) -> bool {
        self.trigger_all
            || self.content.contains("@所有人")
            || self.content.to_ascii_lowercase().contains("@all")
    }

    pub fn is_mixed_group(&self) -> bool {
        !self.explicit_mentions.is_empty() && self.is_all()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngressAction {
    Dispatch {
        target_ids: Vec<String>,
        admin_managed: bool,
    },
    DelegateToAdmin {
        required_ids: Vec<String>,
        trigger_context: String,
    },
    NoAction,
}

#[derive(Debug, Clone)]
pub struct IngressOutcome {
    pub action: IngressAction,
    pub trace: RoutingTrace,
}

trait IngressRule: Sync {
    fn name(&self) -> &'static str;
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)>;
}

struct SelfMemoExplicitMentionRule;
impl IngressRule for SelfMemoExplicitMentionRule {
    fn name(&self) -> &'static str {
        "SelfMemoExplicitMentionRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if !ctx.room.is_self_memo() {
            return None;
        }
        // Personal Memo ("self") has NO Group Admin and NO auto-relay:
        // invited assistants act purely on explicit `@` mentions.
        if !ctx.explicit_mentions.is_empty() {
            Some((
                IngressAction::Dispatch {
                    target_ids: ctx.explicit_mentions.to_vec(),
                    admin_managed: false,
                },
                format!("self_memo_mentions=[{}]", ctx.explicit_mentions.join(",")),
            ))
        } else if ctx.is_all() {
            let targets: Vec<String> = ctx.room.members.iter().map(|m| m.agent.id.clone()).collect();
            Some((
                IngressAction::Dispatch {
                    target_ids: targets,
                    admin_managed: false,
                },
                format!("self_memo_all={}", ctx.room.members.len()),
            ))
        } else {
            Some((
                IngressAction::NoAction,
                "self_memo_silent_note".to_string(),
            ))
        }
    }
}

struct DmDirectRule;
impl IngressRule for DmDirectRule {
    fn name(&self) -> &'static str {
        "DmDirectRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if ctx.room.kind == "dm" {
            let target = ctx.room.members[0].agent.id.clone();
            Some((
                IngressAction::Dispatch {
                    target_ids: vec![target.clone()],
                    admin_managed: false,
                },
                format!("dm -> {target}"),
            ))
        } else {
            None
        }
    }
}

struct PureMentionBypassRule;
impl IngressRule for PureMentionBypassRule {
    fn name(&self) -> &'static str {
        "PureMentionBypassRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if !ctx.explicit_mentions.is_empty() && !ctx.is_mixed_group() {
            let admin_managed = ctx.room.admin_enabled && ctx.room.auto_relay;
            Some((
                IngressAction::Dispatch {
                    target_ids: ctx.explicit_mentions.to_vec(),
                    admin_managed,
                },
                format!(
                    "targets=[{}], admin_managed={admin_managed}",
                    ctx.explicit_mentions.join(",")
                ),
            ))
        } else {
            None
        }
    }
}

struct AdminSemanticRoutingRule;
impl IngressRule for AdminSemanticRoutingRule {
    fn name(&self) -> &'static str {
        "AdminSemanticRoutingRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if !ctx.room.admin_enabled {
            return None;
        }
        let trigger_context = if !ctx.explicit_mentions.is_empty() {
            "混合指派：用户同时 @ 了指定成员并向大家提问，被 @ 成员为强制必答".to_string()
        } else {
            "刚收到用户新消息（未点名特定个人或发了 @所有人）".to_string()
        };
        let detail = if ctx.explicit_mentions.is_empty() {
            "delegate_hop_1".to_string()
        } else {
            format!("mixed_required=[{}]", ctx.explicit_mentions.join(","))
        };
        Some((
            IngressAction::DelegateToAdmin {
                required_ids: ctx.explicit_mentions.to_vec(),
                trigger_context,
            },
            detail,
        ))
    }
}

struct BroadcastAllRule;
impl IngressRule for BroadcastAllRule {
    fn name(&self) -> &'static str {
        "BroadcastAllRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if ctx.is_all() {
            let targets: Vec<String> = ctx.room.members.iter().map(|m| m.agent.id.clone()).collect();
            let count = targets.len();
            Some((
                IngressAction::Dispatch {
                    target_ids: targets,
                    admin_managed: false,
                },
                format!("all_members={count}"),
            ))
        } else {
            None
        }
    }
}

struct ExplicitMentionFallbackRule;
impl IngressRule for ExplicitMentionFallbackRule {
    fn name(&self) -> &'static str {
        "ExplicitMentionFallbackRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if !ctx.explicit_mentions.is_empty() {
            Some((
                IngressAction::Dispatch {
                    target_ids: ctx.explicit_mentions.to_vec(),
                    admin_managed: false,
                },
                format!("targets=[{}]", ctx.explicit_mentions.join(",")),
            ))
        } else {
            None
        }
    }
}

struct ChiefDirectFallbackRule;
impl IngressRule for ChiefDirectFallbackRule {
    fn name(&self) -> &'static str {
        "ChiefDirectFallbackRule"
    }
    fn evaluate(&self, ctx: &IngressContext<'_>) -> Option<(IngressAction, String)> {
        if !ctx.room.is_chief_mode() || ctx.room.is_huddle() {
            return None;
        }
        let admin_id = ctx.room.admin_agent_id.trim();
        let non_admin: Vec<_> = ctx
            .room
            .members
            .iter()
            .filter(|m| admin_id.is_empty() || m.agent.id != admin_id)
            .cloned()
            .collect();
        let pool = if non_admin.is_empty() {
            &ctx.room.members[..]
        } else {
            &non_admin[..]
        };
        let picked = pick_chief_fallback_responder(pool, &Hop1PriorContext::default())?;
        Some((
            IngressAction::Dispatch {
                target_ids: vec![picked.agent.id.clone()],
                admin_managed: false,
            },
            format!("chief_direct -> {}", picked.agent.id),
        ))
    }
}

const INGRESS_RULES: &[&dyn IngressRule] = &[
    &SelfMemoExplicitMentionRule,
    &DmDirectRule,
    &PureMentionBypassRule,
    &AdminSemanticRoutingRule,
    &BroadcastAllRule,
    &ExplicitMentionFallbackRule,
    &ChiefDirectFallbackRule,
];

/// Evaluate the initial user-message routing Chain of Responsibility.
pub fn evaluate_ingress_routing(ctx: &IngressContext<'_>) -> IngressOutcome {
    let mut trace = RoutingTrace::default();
    if ctx.room.members.is_empty() {
        trace.record("EmptyRoomGuardRule", "ingress", "matched", "members=0");
        return IngressOutcome {
            action: IngressAction::NoAction,
            trace,
        };
    }
    for rule in INGRESS_RULES {
        if let Some((action, detail)) = rule.evaluate(ctx) {
            trace.record(rule.name(), "ingress", "matched", detail);
            return IngressOutcome { action, trace };
        }
        trace.record(rule.name(), "ingress", "pass", "");
    }
    trace.record("NoActionFallbackRule", "ingress", "matched", "no_target");
    IngressOutcome {
        action: IngressAction::NoAction,
        trace,
    }
}
