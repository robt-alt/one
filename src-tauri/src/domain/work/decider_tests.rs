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
    assert_eq!(
        initial_order_status_for_effect(
            &ApprovalPolicy::GateStartAndDeliver,
            &EffectLevel::Action,
            false
        ),
        WorkOrderStatus::Running
    );
    assert_eq!(
        initial_order_status_for_effect(
            &ApprovalPolicy::Supervised,
            &EffectLevel::Action,
            false
        ),
        WorkOrderStatus::PendingApproval
    );
    assert_eq!(
        initial_order_status_for_effect(
            &ApprovalPolicy::GateStartAndDeliver,
            &EffectLevel::Mutating,
            false
        ),
        WorkOrderStatus::PendingApproval
    );
    assert_eq!(
        initial_order_status_for_effect(
            &ApprovalPolicy::GateStartAndDeliver,
            &EffectLevel::Mutating,
            true
        ),
        WorkOrderStatus::Running
    );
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
        space_id: String::new(),
        title: "Start local service".into(),
        brief: "Boot service runtime".into(),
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
        parent_order_id: String::new(),
        depends_on_order_ids: Vec::new(),
        execution_mode: String::new(),
        raw_input: String::new(),
        task_meta: serde_json::Map::new(),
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
                title: "Service".into(),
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
    let mut maxed_order = direct_order.clone();
    maxed_order.rework_count = maxed_order.max_rework_rounds;
    assert_eq!(
        decide_after_review_with_blocker(
            &maxed_order,
            0,
            Some("blocked_upstream"),
            &[],
            "execution",
        ),
        ReviewAdvanceDecision::BlockedUpstream {
            blocker_role: "execution".into(),
        }
    );
}

#[test]
fn resolve_post_scoped_handoff_supports_self_healing_dynamic_next_and_human_pause() {
    assert_eq!(
        resolve_post_scoped_handoff("", "服务已就绪。\n[SUMMARY: 完成]", PromptLocale::ZhCn, true),
        None
    );

    let preset_plan = resolve_post_scoped_handoff(
        "creative",
        "服务已启动并通过验证。\n[SUMMARY: 服务就绪]",
        PromptLocale::ZhCn,
        true,
    )
    .expect("preset role should produce handoff plan");
    assert_eq!(preset_plan.next_role, "creative");
    assert!(preset_plan.next_hint.contains("内容与创意"));

    let self_heal = resolve_post_scoped_handoff(
        "",
        "预检发现本地依赖服务不可达。\n[NEXT: @ag_4 修复常驻服务并验证存活]",
        PromptLocale::ZhCn,
        true,
    )
    .expect("dynamic agent-directed [NEXT] should trigger self-healing handoff");
    assert_eq!(self_heal.next_role, "");
    assert_eq!(self_heal.next_hint, "@ag_4 修复常驻服务并验证存活");

    let override_stale = resolve_post_scoped_handoff(
        "review",
        "上游服务未监听。\n[NEXT: @ag_4 拉起常驻进程]",
        PromptLocale::ZhCn,
        true,
    )
    .expect("explicit recovery mention should override stale preset");
    assert_eq!(override_stale.next_role, "");
    assert_eq!(override_stale.next_hint, "@ag_4 拉起常驻进程");

    let enriched = resolve_post_scoped_handoff(
        "creative",
        "前置环境已就绪。\n[NEXT: 请开始绘制原型]",
        PromptLocale::ZhCn,
        true,
    )
    .expect("non-@ dynamic hint should enrich preset handoff");
    assert_eq!(enriched.next_role, "creative");
    assert_eq!(enriched.next_hint, "请开始绘制原型");

    assert_eq!(
        resolve_post_scoped_handoff(
            "creative",
            "需要你在浏览器点击连接。\n【结论: NEED_HUMAN】\n[NEXT: @ag_7 继续]",
            PromptLocale::ZhCn,
            true,
        ),
        None
    );

    assert_eq!(
        resolve_post_scoped_handoff(
            "creative",
            "需要你在浏览器登录授权。\n[WAIT_USER]",
            PromptLocale::ZhCn,
            true,
        ),
        None
    );

    assert_eq!(
        resolve_post_scoped_handoff("", "Done.\n[NEXT: none]", PromptLocale::EnUs, true),
        None
    );
}
