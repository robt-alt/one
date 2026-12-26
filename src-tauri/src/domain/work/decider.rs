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
    if input.stages.is_empty() {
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
            if unit.agent_id.trim().is_empty() {
                return Err((
                    "work.unit_agent_required",
                    format!("Unit '{}' must specify an agent", unit.title),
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
/// - `GateStartAndDeliver`: `ReadOnly` (R0) and `Additive` (W1) launch immediately without start
///   sign-off, while `Action` (W2) and `Mutating` (W3) launch immediately only on explicit user
///   approval (`explicit_launch == true`) and otherwise pause at `PendingApproval`;
/// - `PerStage` & `Supervised`: always pause at `PendingApproval`.
pub fn initial_order_status_for_effect(
    policy: &ApprovalPolicy,
    effect: &EffectLevel,
    explicit_launch: bool,
) -> WorkOrderStatus {
    match policy {
        ApprovalPolicy::FullAuto | ApprovalPolicy::SandboxAuto => WorkOrderStatus::Running,
        ApprovalPolicy::GateStartAndDeliver => match effect {
            EffectLevel::ReadOnly | EffectLevel::Additive => WorkOrderStatus::Running,
            EffectLevel::Action | EffectLevel::Mutating => {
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

/// Pure transition after a Review stage emits a parsed verdict.
pub fn decide_after_review(
    order: &WorkOrder,
    review_stage_idx: usize,
    verdict: Option<&str>,
    requested_targets: &[String],
) -> ReviewAdvanceDecision {
    match verdict {
        Some("approved") => {
            ReviewAdvanceDecision::Advance(decide_after_stage_complete(order, review_stage_idx))
        }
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
mod tests {
    use super::*;

    #[test]
    fn paused_order_supports_resume_and_rework_but_not_direct_delivery() {
        assert_eq!(WorkOrderStatus::Paused.as_str(), "paused");
        assert_eq!(WorkOrderStatus::from_str_lossy("paused"), WorkOrderStatus::Paused);
        assert!(can_approve_or_resume(&WorkOrderStatus::Paused));
        assert!(can_rework(&WorkOrderStatus::Paused));
        assert!(!can_deliver(&WorkOrderStatus::Paused));
    }

    #[test]
    fn effect_level_initial_status_and_sandbox_modes_follow_r0_w1_w2_w3_contract() {
        // R0 (ReadOnly) & W1 (Additive) launch immediately under standard GateStartAndDeliver.
        assert_eq!(
            initial_order_status_for_effect(
                &ApprovalPolicy::GateStartAndDeliver,
                &EffectLevel::ReadOnly,
                false
            ),
            WorkOrderStatus::Running
        );
        assert_eq!(
            initial_order_status_for_effect(
                &ApprovalPolicy::GateStartAndDeliver,
                &EffectLevel::Additive,
                false
            ),
            WorkOrderStatus::Running
        );
        // W2 (Action) & W3 (Mutating) require explicit approval under GateStartAndDeliver (Option 1),
        // then run immediately once approved (`explicit_launch = true`).
        assert_eq!(
            initial_order_status_for_effect(
                &ApprovalPolicy::GateStartAndDeliver,
                &EffectLevel::Action,
                false
            ),
            WorkOrderStatus::PendingApproval
        );
        assert_eq!(
            initial_order_status_for_effect(
                &ApprovalPolicy::GateStartAndDeliver,
                &EffectLevel::Action,
                true
            ),
            WorkOrderStatus::Running
        );
        // `direct_action` runs in `"safe"` mode under standard policy (NOT `"supervised"` spam!)
        // while preserving `"supervised"` under Supervised and `"auto"` under FullAuto.
        assert_eq!(
            effective_cli_sandbox_mode_for_unit(
                &ApprovalPolicy::GateStartAndDeliver,
                &IsolationMode::InPlace,
                &WorkStageKind::Produce,
                "direct_action",
            ),
            "safe"
        );
        assert_eq!(
            effective_cli_sandbox_mode_for_unit(
                &ApprovalPolicy::Supervised,
                &IsolationMode::InPlace,
                &WorkStageKind::Produce,
                "direct_action",
            ),
            "supervised"
        );
        assert_eq!(
            effective_cli_sandbox_mode_for_unit(
                &ApprovalPolicy::FullAuto,
                &IsolationMode::InPlace,
                &WorkStageKind::Produce,
                "direct_action",
            ),
            "auto"
        );
    }

    #[test]
    fn direct_action_orders_auto_deliver_and_handoff_without_sandbox_review_or_delivery_gate() {
        let direct_order = WorkOrder {
            id: "wo_direct".into(),
            title: "Start local Penpot".into(),
            brief: "Boot docker + MCP".into(),
            root_workspace_id: "ws_1".into(),
            source_room_id: "rm_1".into(),
            source_msg_id: Some(10),
            card_msg_id: None,
            source_doc_ids: vec![],
            isolation_mode: IsolationMode::InPlace,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::Action,
            status: WorkOrderStatus::Running,
            current_stage_index: 0,
            max_rework_rounds: 2,
            rework_count: 0,
            delivery_summary: String::new(),
            parent_agent_id: "ag_dev".into(),
            next_role: "creative".into(),
            parent_summary: String::new(),
            target_order_id: String::new(),
            created_at: 0.0,
            updated_at: 0.0,
            stages: vec![WorkStage {
                id: "ws_1".into(),
                order_id: "wo_direct".into(),
                stage_index: 0,
                title: "执行".into(),
                role_key: "execution".into(),
                stage_kind: WorkStageKind::Produce,
                status: crate::domain::work::WorkStageStatus::Completed,
                join_summary: String::new(),
                created_at: 0.0,
                updated_at: 0.0,
                units: vec![crate::domain::work::WorkUnit {
                    id: "wu_1".into(),
                    order_id: "wo_direct".into(),
                    stage_id: "ws_1".into(),
                    title: "Penpot".into(),
                    brief_override: String::new(),
                    workspace_id: "ws_1".into(),
                    target_cwd: "/tmp".into(),
                    driver_id: "direct_action".into(),
                    agent_id: "ag_dev".into(),
                    provider_session_id: String::new(),
                    sandbox_path: "/tmp".into(),
                    sandbox_meta: serde_json::Map::new(),
                    status: crate::domain::work::WorkUnitStatus::Completed,
                    current_round: 1,
                    retry_count: 0,
                    summary: String::new(),
                    error: String::new(),
                    created_at: 0.0,
                    updated_at: 0.0,
                    checkpoints: vec![],
                    latest_artifacts: vec![],
                    latest_verification: None,
                    activity_steps: vec![],
                }],
                reviews: vec![],
            }],
        };
        assert!(direct_order.is_direct_action_only());
        assert!(!direct_order.is_knowledge_only());
        assert!(!direct_order.has_mutating_produce_stage());
        assert_eq!(
            decide_scoped_order_completion(&direct_order, true),
            ScopedOrderCompletion::DeliverDirectAndHandoff {
                next_role: "creative".into()
            }
        );
        assert_eq!(
            decide_after_stage_complete(&direct_order, 0),
            StageAdvanceDecision::AutoDeliver
        );
    }
}
