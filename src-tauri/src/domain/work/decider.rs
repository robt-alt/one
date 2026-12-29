use crate::domain::agent::role_label;
use crate::domain::orchestration::directives::{extract_handoff_status, extract_next_hint};
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::work::models::{
    ApprovalPolicy, CreateWorkOrderInput, EffectLevel, IsolationMode, WorkOrder, WorkOrderStatus,
    WorkStage, WorkStageKind,
};

/// Pure outcome decided after all units in stage `stage_idx` complete successfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageAdvanceDecision {
    AdvanceToStage(usize),
    PauseForStageGate(usize),
    ReadyToDeliver,
    AutoDeliver,
}

/// Pure outcome decided after a Review stage produces a verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewAdvanceDecision {
    Advance(StageAdvanceDecision),
    ReworkProduceStage {
        stage_idx: usize,
        target_unit_ids: Vec<String>,
    },
    /// Downstream unit stopped honestly due to an upstream deliverable/environment prerequisite
    /// outside its own defect scope: pause cleanly without penalizing rework budget or implementer,
    /// and route recovery directly to `blocker_role` (when specified) in group chat.
    BlockedUpstream {
        blocker_role: String,
    },
    PauseForHumanDecision,
}

/// Locate the most recent `Produce` stage strictly before `stage_idx`.
pub fn find_preceding_produce_stage_index(stages: &[WorkStage], stage_idx: usize) -> Option<usize> {
    (0..stage_idx.min(stages.len()))
        .rev()
        .find(|&i| stages[i].stage_kind == WorkStageKind::Produce)
}

/// Resolve which `Produce` stage should receive a manual rework request:
/// 1. If `target_unit_ids` explicitly names unit(s), pick the `Produce` stage owning them;
/// 2. Otherwise pick the most recent `Produce` stage at or before `current_stage_index`;
/// 3. Fallback to the latest `Produce` stage in the order.
pub fn resolve_rework_produce_stage_index(
    stages: &[WorkStage],
    current_stage_index: i32,
    target_unit_ids: &[String],
) -> Option<usize> {
    if stages.is_empty() {
        return None;
    }
    if !target_unit_ids.is_empty() {
        if let Some(idx) = stages.iter().position(|st| {
            st.stage_kind == WorkStageKind::Produce
                && st
                    .units
                    .iter()
                    .any(|u| target_unit_ids.iter().any(|tid| tid == &u.id))
        }) {
            return Some(idx);
        }
    }
    let cur = (current_stage_index.max(0) as usize).min(stages.len().saturating_sub(1));
    if let Some(idx) = (0..=cur)
        .rev()
        .find(|&i| stages[i].stage_kind == WorkStageKind::Produce)
    {
        return Some(idx);
    }
    stages
        .iter()
        .rposition(|s| s.stage_kind == WorkStageKind::Produce)
}

/// Validate a WorkOrder creation request before touching SQLite or disk.
pub fn validate_create_input(input: &CreateWorkOrderInput) -> Result<(), (&'static str, String)> {
    if input.title.trim().is_empty() {
        return Err(("work.title_required", "WorkOrder title is required".to_string()));
    }
    let allows_empty_stages = matches!(
        input.execution_mode.trim().to_ascii_lowercase().as_str(),
        "human_member" | "chief_auto" | "squad"
    );
    if input.stages.is_empty() {
        if allows_empty_stages {
            return Ok(());
        }
        return Err(("work.stages_required", "At least one stage is required".to_string()));
    }
    let mut seen_produce = false;
    for (idx, st) in input.stages.iter().enumerate() {
        if st.units.is_empty() {
            return Err((
                "work.stage_units_required",
                format!("Stage #{} must contain at least one unit", idx + 1),
            ));
        }
        if st.stage_kind == WorkStageKind::Produce {
            seen_produce = true;
        } else if !seen_produce {
            return Err((
                "work.review_requires_prior_produce",
                format!("Review stage #{} must follow at least one produce stage", idx + 1),
            ));
        }
        for unit in &st.units {
            let has_spawn = unit
                .spawn_spec
                .as_ref()
                .map(|sp| !sp.name.trim().is_empty())
                .unwrap_or(false);
            if unit.agent_id.trim().is_empty() && !has_spawn {
                return Err((
                    "work.unit_agent_required",
                    format!("Unit '{}' must specify an agent or dynamic spawn spec", unit.title),
                ));
            }
        }
    }
    Ok(())
}

/// Decide initial order status based on approval policy (legacy helper assuming mutating work).
pub fn initial_order_status(policy: &ApprovalPolicy) -> WorkOrderStatus {
    initial_order_status_for_order(policy, true, false)
}

/// Effect-level-aware initial order status:
/// - `FullAuto` & `SandboxAuto`: always launch immediately;
/// - `GateStartAndDeliver`: `ReadOnly` (R0), `Additive` (W1), and `Action` (W2) launch immediately
///   without a pre-launch confirmation card (none modify existing project source files); `Mutating`
///   (W3) launches immediately only on explicit user approval (`explicit_launch == true`) and
///   otherwise pauses at `PendingApproval`;
/// - `PerStage` & `Supervised`: always pause at `PendingApproval`.
pub fn initial_order_status_for_effect(
    policy: &ApprovalPolicy,
    effect: &EffectLevel,
    explicit_launch: bool,
) -> WorkOrderStatus {
    match policy {
        ApprovalPolicy::FullAuto | ApprovalPolicy::SandboxAuto => WorkOrderStatus::Running,
        ApprovalPolicy::GateStartAndDeliver => match effect {
            EffectLevel::ReadOnly | EffectLevel::Additive | EffectLevel::Action => {
                WorkOrderStatus::Running
            }
            EffectLevel::Mutating => {
                if explicit_launch {
                    WorkOrderStatus::Running
                } else {
                    WorkOrderStatus::PendingApproval
                }
            }
        },
        ApprovalPolicy::PerStage | ApprovalPolicy::Supervised => WorkOrderStatus::PendingApproval,
    }
}

/// Risk-aware initial status (legacy bool wrapper kept for existing call sites).
pub fn initial_order_status_for_order(
    policy: &ApprovalPolicy,
    has_mutating: bool,
    explicit_launch: bool,
) -> WorkOrderStatus {
    let effect = if has_mutating {
        EffectLevel::Mutating
    } else {
        EffectLevel::ReadOnly
    };
    initial_order_status_for_effect(policy, &effect, explicit_launch)
}

/// Compute effective CLI sandbox mode passed to the underlying `ProviderAdapter` for a unit.
pub fn effective_cli_sandbox_mode(
    policy: &ApprovalPolicy,
    isolation: &IsolationMode,
    stage_kind: &WorkStageKind,
) -> &'static str {
    effective_cli_sandbox_mode_for_unit(policy, isolation, stage_kind, "")
}

/// Driver-aware CLI runtime permission mode mapped directly from One's `ApprovalPolicy`:
/// - `knowledge_doc` units and `Review` stages against an `InPlace` directory remain strictly `"readonly"`;
/// - `Supervised` (Sandbox or InPlace) and non-`FullAuto` `InPlace` produce stages enforce `"supervised"`
///   (step-by-step approval for commands, file changes, escalations, and 3rd-party MCP);
/// - `GateStartAndDeliver`, `PerStage`, and `SandboxAuto` inside an isolated `Sandbox` run `"safe"`
///   (`SandboxAskEscalation`: routine in-sandbox writes/commands run smoothly, while out-of-sandbox
///   access, network escalation, or 3rd-party MCP prompt the user via One's interactive approval card);
/// - `FullAuto` grants `"auto"` (`FullAuto`: zero approval prompts even in-place).
pub fn effective_cli_sandbox_mode_for_unit(
    policy: &ApprovalPolicy,
    isolation: &IsolationMode,
    stage_kind: &WorkStageKind,
    driver_id: &str,
) -> &'static str {
    if driver_id.eq_ignore_ascii_case("knowledge_doc") {
        return "readonly";
    }
    if driver_id.eq_ignore_ascii_case("direct_action") {
        return match policy {
            ApprovalPolicy::FullAuto => "auto",
            ApprovalPolicy::Supervised => "supervised",
            _ => "safe",
        };
    }
    if *stage_kind == WorkStageKind::Review {
        return match (policy, isolation) {
            (_, IsolationMode::InPlace) => "readonly",
            (ApprovalPolicy::FullAuto, IsolationMode::Sandbox) => "auto",
            (ApprovalPolicy::Supervised, IsolationMode::Sandbox) => "supervised",
            (_, IsolationMode::Sandbox) => "safe",
        };
    }
    match (policy, isolation) {
        (ApprovalPolicy::FullAuto, _) => "auto",
        (ApprovalPolicy::Supervised, _) => "supervised",
        (_, IsolationMode::InPlace) => "supervised",
        (
            ApprovalPolicy::GateStartAndDeliver
            | ApprovalPolicy::PerStage
            | ApprovalPolicy::SandboxAuto,
            IsolationMode::Sandbox,
        ) => "safe",
    }
}

/// Pure transition after a produce or approved review stage finishes.
pub fn decide_after_stage_complete(order: &WorkOrder, stage_idx: usize) -> StageAdvanceDecision {
    let next_idx = stage_idx + 1;
    if next_idx >= order.stages.len() {
        return match order.approval_policy {
            ApprovalPolicy::FullAuto => StageAdvanceDecision::AutoDeliver,
            ApprovalPolicy::GateStartAndDeliver | ApprovalPolicy::SandboxAuto
                if order.is_knowledge_only() || order.is_direct_action_only() =>
            {
                StageAdvanceDecision::AutoDeliver
            }
            _ => StageAdvanceDecision::ReadyToDeliver,
        };
    }
    match order.approval_policy {
        ApprovalPolicy::PerStage | ApprovalPolicy::Supervised => {
            StageAdvanceDecision::PauseForStageGate(next_idx)
        }
        ApprovalPolicy::GateStartAndDeliver
        | ApprovalPolicy::SandboxAuto
        | ApprovalPolicy::FullAuto => StageAdvanceDecision::AdvanceToStage(next_idx),
    }
}

/// Pure transition after a Review stage emits a parsed verdict (backward-compatible 4-arg wrapper).
pub fn decide_after_review(
    order: &WorkOrder,
    review_stage_idx: usize,
    verdict: Option<&str>,
    requested_targets: &[String],
) -> ReviewAdvanceDecision {
    decide_after_review_with_blocker(order, review_stage_idx, verdict, requested_targets, "")
}

/// Pure transition after a Review stage emits a parsed 3-state orthogonal verdict
/// (`approved` | `changes_requested` | `blocked_upstream`).
pub fn decide_after_review_with_blocker(
    order: &WorkOrder,
    review_stage_idx: usize,
    verdict: Option<&str>,
    requested_targets: &[String],
    blocker_role: &str,
) -> ReviewAdvanceDecision {
    match verdict {
        Some("approved") => {
            ReviewAdvanceDecision::Advance(decide_after_stage_complete(order, review_stage_idx))
        }
        Some("blocked_upstream") => ReviewAdvanceDecision::BlockedUpstream {
            blocker_role: blocker_role.trim().to_string(),
        },
        Some("changes_requested") => {
            if order.rework_count >= order.max_rework_rounds {
                return ReviewAdvanceDecision::PauseForHumanDecision;
            }
            // Locate the most recent preceding Produce stage to target for rework.
            let Some(prod_idx) = find_preceding_produce_stage_index(&order.stages, review_stage_idx)
            else {
                return ReviewAdvanceDecision::PauseForHumanDecision;
            };
            let valid_ids: Vec<String> = order.stages[prod_idx]
                .units
                .iter()
                .map(|u| u.id.clone())
                .collect();
            let filtered: Vec<String> = requested_targets
                .iter()
                .filter(|id| valid_ids.contains(id))
                .cloned()
                .collect();
            let target_unit_ids = if filtered.is_empty() {
                valid_ids
            } else {
                filtered
            };
            ReviewAdvanceDecision::ReworkProduceStage {
                stage_idx: prod_idx,
                target_unit_ids,
            }
        }
        // Fail-safe: ambiguous or unparseable review verdicts NEVER auto-approve!
        _ => ReviewAdvanceDecision::PauseForHumanDecision,
    }
}

/// Pure completion decision for a Parent-Agent-initiated scoped single-step WorkOrder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopedOrderCompletion {
    /// Read-only order (R0): finalize as `Delivered`, post parent summary to chat, and optionally
    /// hand off `next_role` back to Group Admin so it selects the concrete next agent in chat.
    DeliverKnowledgeAndHandoff { next_role: String },
    /// Lightweight direct execution (W1 Additive / W2 Action): no worktree merge or delivery gate;
    /// finalize as `Delivered`, post parent report to chat, and hand off `next_role` unless waiting
    /// on human input.
    DeliverDirectAndHandoff { next_role: String },
    /// Mutating sandbox order (W3) with dedicated `review`-role member(s) in the room: automatically
    /// append & run a real sandbox `WorkStageKind::Review` stage before delivery.
    RunSandboxReview,
    /// Mutating sandbox order (W3) without a room reviewer: follow user delivery policy.
    ReadyToDeliver,
    AutoDeliver,
}

/// Decide how a scoped single-step WorkOrder completes after its stage & parent synthesis finish.
pub fn decide_scoped_order_completion(
    order: &WorkOrder,
    room_has_reviewer: bool,
) -> ScopedOrderCompletion {
    if order.is_knowledge_only() {
        return ScopedOrderCompletion::DeliverKnowledgeAndHandoff {
            next_role: order.next_role.trim().to_string(),
        };
    }
    if order.is_direct_action_only() {
        return ScopedOrderCompletion::DeliverDirectAndHandoff {
            next_role: order.next_role.trim().to_string(),
        };
    }
    let wants_review = order.next_role.trim().is_empty() || order.next_role.trim() == "review";
    if room_has_reviewer && wants_review {
        return ScopedOrderCompletion::RunSandboxReview;
    }
    match order.approval_policy {
        ApprovalPolicy::FullAuto => ScopedOrderCompletion::AutoDeliver,
        _ => ScopedOrderCompletion::ReadyToDeliver,
    }
}

/// Resolved post-completion chat handoff for a scoped single-step WorkOrder (R0 / W1 / W2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedHandoffPlan {
    /// Target role key for Group Admin (`""` when routing dynamically from `next_hint`).
    pub next_role: String,
    /// Human- and Group-Admin-readable handoff hint shown in chat and passed to Admin routing.
    pub next_hint: String,
}

/// Pure decision for whether a completed scoped R0 / W1 / W2 WorkOrder should wake Group Admin
/// for an automatic teammate handoff, or finish quietly for the user.
///
/// Rules (100% structured protocol, zero natural-language wordlists):
/// 1. Explicit `NEED_HUMAN` / `[WAIT_USER]` always pauses for the user (`None`).
/// 2. If `parent_report` emits an explicit non-empty `[NEXT: ...]` hint:
///    - Triggers Group Admin handoff even when `preset_next_role` was empty
///      (enabling self-healing upstream blocker recovery, e.g. `[NEXT: @ag_4 ...]`).
///    - When the dynamic hint explicitly `@`-mentions a teammate/role, clear any stale
///      `preset_next_role` so Group Admin routes strictly to that named recovery target.
/// 3. Otherwise fall back to `preset_next_role` when non-empty; if empty, finish quietly (`None`).
pub fn resolve_post_scoped_handoff(
    preset_next_role: &str,
    parent_report: &str,
    locale: PromptLocale,
    is_direct_action: bool,
) -> Option<ScopedHandoffPlan> {
    if extract_handoff_status(parent_report) == "NEED_HUMAN" {
        return None;
    }

    let preset = preset_next_role.trim();
    let raw_dynamic = extract_next_hint(parent_report);
    let dynamic = raw_dynamic.trim();
    let dynamic_is_noop = dynamic.is_empty()
        || matches!(dynamic.to_ascii_lowercase().as_str(), "none" | "null" | "-");

    if !dynamic_is_noop {
        let target_role = if dynamic.contains('@') {
            String::new()
        } else {
            preset.to_string()
        };
        return Some(ScopedHandoffPlan {
            next_role: target_role,
            next_hint: dynamic.to_string(),
        });
    }

    if !preset.is_empty() {
        let rl = role_label(preset, locale);
        let default_hint = match (is_direct_action, locale) {
            (true, PromptLocale::ZhCn) => {
                format!("本步执行已完成，请交由「{rl}」职责承接下一步")
            }
            (true, PromptLocale::EnUs) => {
                format!("Action completed; hand off next step to \"{rl}\" role")
            }
            (false, PromptLocale::ZhCn) => {
                format!("本步协作已完成，请交由「{rl}」职责承接下一步")
            }
            (false, PromptLocale::EnUs) => {
                format!("Step completed; hand off next step to \"{rl}\" role")
            }
        };
        return Some(ScopedHandoffPlan {
            next_role: preset.to_string(),
            next_hint: default_hint,
        });
    }

    None
}

pub fn can_approve_or_resume(status: &WorkOrderStatus) -> bool {
    matches!(
        status,
        WorkOrderStatus::PendingApproval
            | WorkOrderStatus::Paused
            | WorkOrderStatus::AwaitingStageGate
            | WorkOrderStatus::Failed
    )
}

pub fn can_deliver(status: &WorkOrderStatus) -> bool {
    matches!(
        status,
        WorkOrderStatus::ReadyToDeliver
            | WorkOrderStatus::AwaitingStageGate
            | WorkOrderStatus::AwaitingReview
    )
}

pub fn can_rework(status: &WorkOrderStatus) -> bool {
    matches!(
        status,
        WorkOrderStatus::ReadyToDeliver
            | WorkOrderStatus::Paused
            | WorkOrderStatus::AwaitingStageGate
            | WorkOrderStatus::AwaitingReview
            | WorkOrderStatus::AwaitingRework
            | WorkOrderStatus::Failed
    )
}

#[cfg(test)]
#[path = "decider_tests.rs"]
mod tests;
