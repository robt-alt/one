use super::*;
use crate::domain::work::models::{
    ApprovalPolicy, IsolationMode, WorkOrderStatus, WorkStage, WorkStageStatus, WorkUnit,
    WorkUnitStatus,
};

fn make_unit(id: &str, stage_id: &str, agent_id: &str) -> WorkUnit {
    WorkUnit {
        id: id.to_string(),
        order_id: "ord_weekly".to_string(),
        stage_id: stage_id.to_string(),
        title: format!("Unit {id}"),
        brief_override: String::new(),
        workspace_id: "ws_1".to_string(),
        target_cwd: "/tmp/ws".to_string(),
        driver_id: "knowledge_doc".to_string(),
        agent_id: agent_id.to_string(),
        provider_session_id: String::new(),
        sandbox_path: String::new(),
        sandbox_meta: serde_json::Map::new(),
        status: WorkUnitStatus::Completed,
        current_round: 1,
        retry_count: 0,
        summary: String::new(),
        error: String::new(),
        created_at: 1.0,
        updated_at: 1.0,
        checkpoints: vec![],
        latest_artifacts: vec![],
        latest_verification: None,
        activity_steps: vec![],
    }
}

fn make_weekly_order(policy: ApprovalPolicy, rework_count: i32, max_rework: i32) -> WorkOrder {
    WorkOrder {
        id: "ord_weekly".to_string(),
        space_id: "sp_1".to_string(),
        title: "周报".to_string(),
        brief: "整理客户反馈并出周报".to_string(),
        approval_policy: policy,
        isolation_mode: IsolationMode::Sandbox,
        status: WorkOrderStatus::Running,
        current_stage_index: 1,
        max_rework_rounds: max_rework,
        rework_count,
        stages: vec![
            WorkStage {
                id: "st_produce".to_string(),
                order_id: "ord_weekly".to_string(),
                stage_index: 0,
                title: "生产阶段".to_string(),
                role_key: "execution".to_string(),
                stage_kind: WorkStageKind::Produce,
                status: WorkStageStatus::Completed,
                join_summary: String::new(),
                created_at: 1.0,
                updated_at: 1.0,
                units: vec![
                    make_unit("u_a", "st_produce", "ag_a"),
                    make_unit("u_b", "st_produce", "ag_b"),
                ],
                reviews: vec![],
            },
            WorkStage {
                id: "st_review".to_string(),
                order_id: "ord_weekly".to_string(),
                stage_index: 1,
                title: "审查阶段".to_string(),
                role_key: "review".to_string(),
                stage_kind: WorkStageKind::Review,
                status: WorkStageStatus::Running,
                join_summary: String::new(),
                created_at: 1.0,
                updated_at: 1.0,
                units: vec![make_unit("u_c", "st_review", "ag_c")],
                reviews: vec![],
            },
        ],
        ..Default::default()
    }
}

fn mat(unit_id: &str, version: &str) -> MaterialVersion {
    MaterialVersion {
        resource_kind: "checkpoint".to_string(),
        resource_id: format!("cp_{unit_id}_{version}"),
        version: version.to_string(),
        unit_id: Some(unit_id.to_string()),
        origin: None,
        verification_ids: vec![],
    }
}

fn make_round(reviewers: &[&str], b_version: &str) -> ReviewRound {
    let required_reviewers: BTreeSet<String> = reviewers.iter().map(|s| s.to_string()).collect();
    let mut materials = BTreeMap::new();
    materials.insert("u_a".to_string(), mat("u_a", "F1"));
    materials.insert("u_b".to_string(), mat("u_b", b_version));
    let mut affected_reviews = BTreeMap::new();
    let mut revs = BTreeSet::new();
    revs.insert("u_c".to_string());
    affected_reviews.insert("u_a".to_string(), revs.clone());
    affected_reviews.insert("u_b".to_string(), revs);
    let id = encode_review_round_id(
        "sp_1",
        "ord_weekly",
        Some("run_1"),
        "st_review",
        "act_1",
        &format!("mset_F1_{b_version}"),
        &required_reviewers,
    );
    ReviewRound {
        id,
        stage_id: "st_review".to_string(),
        required_reviewers,
        materials,
        affected_reviews,
    }
}

#[test]
fn directional_rework_returns_only_b_keeps_a_and_charges_one_rework() {
    let order = make_weekly_order(ApprovalPolicy::FullAuto, 0, 3);
    let round = make_round(&["ag_c"], "T1");
    let mut target_b = BTreeSet::new();
    target_b.insert("u_b".to_string());

    let report = ReviewReport {
        source_ref: "msg:100".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("changes_requested".to_string()),
        raw_scope: TargetScope::Units(target_b.clone()),
        raw_target_ids: vec!["u_b".to_string()],
        blocker_role: String::new(),
        summary: "乙的周报口径有误，甲的客户反馈没问题".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: Some("att_c1".to_string()),
    };

    let dec = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[report],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: DEFAULT_MAX_TOTAL_REOPENS,
    })
    .unwrap();

    assert_eq!(dec.action, ReviewAction::Rework);
    assert_eq!(dec.rework_units, target_b);
    assert!(dec.reopen_reviews.contains("u_c"));
    assert!(dec.keep.contains_key("u_a"));
    assert!(!dec.keep.contains_key("u_b"));
    assert!(dec.charge_rework);
}

#[test]
fn chat_review_with_handoff_awaits_handoff_with_zero_rework_charge() {
    let order = make_weekly_order(ApprovalPolicy::FullAuto, 0, 3);
    let round = make_round(&["ag_c"], "T1");
    let mut target_b = BTreeSet::new();
    target_b.insert("u_b".to_string());

    let report = ReviewReport {
        source_ref: "msg:101".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("changes_requested".to_string()),
        raw_scope: TargetScope::Units(target_b),
        raw_target_ids: vec!["u_b".to_string()],
        blocker_role: String::new(),
        summary: "群里退回乙".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };

    let dec = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[report],
        source: ReviewSource::ChatReview,
        handoff_available: true,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: DEFAULT_MAX_TOTAL_REOPENS,
    })
    .unwrap();

    assert_eq!(dec.action, ReviewAction::AwaitHandoff);
    assert!(!dec.charge_rework);
}

#[test]
fn blocked_upstream_beats_changes_requested_and_respects_max_total_reopens() {
    let order = make_weekly_order(ApprovalPolicy::FullAuto, 0, 3);
    let round = make_round(&["ag_c", "ag_d"], "T1");
    let mut target_b = BTreeSet::new();
    target_b.insert("u_b".to_string());

    let r_d = ReviewReport {
        source_ref: "msg:201".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_d".to_string(),
        reviewer_name: "丁".to_string(),
        verdict: Some("changes_requested".to_string()),
        raw_scope: TargetScope::Units(target_b),
        raw_target_ids: vec!["u_b".to_string()],
        blocker_role: String::new(),
        summary: "退乙".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };
    let r_c = ReviewReport {
        source_ref: "msg:202".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("blocked_upstream".to_string()),
        raw_scope: TargetScope::Unspecified,
        raw_target_ids: vec![],
        blocker_role: "research".to_string(),
        summary: "上游缺原始数据".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };

    // Under cap -> BlockedUpstream wins with 0 rework charge
    let dec = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[r_d.clone(), r_c.clone()],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 2,
        max_total_reopens: 6,
    })
    .unwrap();
    assert_eq!(
        dec.action,
        ReviewAction::BlockedUpstream {
            role: "research".to_string()
        }
    );
    assert!(!dec.charge_rework);

    // At cap (6/6) -> RequireDecision stops infinite upstream ping-pong
    let capped = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[r_d, r_c],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 6,
        max_total_reopens: 6,
    })
    .unwrap();
    assert_eq!(
        capped.action,
        ReviewAction::RequireDecision {
            reason: "max_total_reopens_reached".to_string()
        }
    );
    assert!(!capped.charge_rework);
}

#[test]
fn missing_reviewer_collects_and_invalid_mixed_targets_require_decision_never_whole_stage() {
    let order = make_weekly_order(ApprovalPolicy::FullAuto, 0, 3);
    let round = make_round(&["ag_c", "ag_d"], "T1");
    let mut bad_targets = BTreeSet::new();
    bad_targets.insert("u_b".to_string());
    bad_targets.insert("u_nonexistent".to_string());

    let r_c = ReviewReport {
        source_ref: "msg:301".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("changes_requested".to_string()),
        raw_scope: TargetScope::Units(bad_targets),
        raw_target_ids: vec!["u_b".to_string(), "u_nonexistent".to_string()],
        blocker_role: String::new(),
        summary: "混杂了不存在目标".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };

    // Only C submitted -> Collect
    let wait = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[r_c.clone()],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: 6,
    })
    .unwrap();
    assert_eq!(wait.action, ReviewAction::Collect);

    // D approves -> invalid target in C forces RequireDecision (0 rework, never whole stage!)
    let r_d = ReviewReport {
        source_ref: "msg:302".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_d".to_string(),
        reviewer_name: "丁".to_string(),
        verdict: Some("approved".to_string()),
        raw_scope: TargetScope::Unspecified,
        raw_target_ids: vec![],
        blocker_role: String::new(),
        summary: "LGTM".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };
    let dec = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[r_c, r_d],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: 6,
    })
    .unwrap();
    assert!(matches!(dec.action, ReviewAction::RequireDecision { .. }));
    assert!(dec.rework_units.is_empty());
    assert!(!dec.charge_rework);
}

#[test]
fn stale_material_version_goes_to_history_only_and_exhausted_budget_requires_decision() {
    let order = make_weekly_order(ApprovalPolicy::FullAuto, 3, 3);
    let round_t2 = make_round(&["ag_c"], "T2");
    let mut old_mats = BTreeMap::new();
    old_mats.insert("u_a".to_string(), mat("u_a", "F1"));
    old_mats.insert("u_b".to_string(), mat("u_b", "T1")); // stale T1 vs active T2

    let stale_report = ReviewReport {
        source_ref: "msg:401".to_string(),
        round_id: round_t2.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("changes_requested".to_string()),
        raw_scope: TargetScope::WholeStage,
        raw_target_ids: vec![],
        blocker_role: String::new(),
        summary: "针对旧版 T1".to_string(),
        materials: old_mats,
        replaces_source_ref: None,
        attempt_id: None,
    };
    let dec = decide_review(ReviewInput {
        order: &order,
        round: &round_t2,
        reports: &[stale_report],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: 6,
    })
    .unwrap();
    assert_eq!(dec.action, ReviewAction::HistoryOnly);
    assert_eq!(dec.history_only, vec!["msg:401".to_string()]);

    // Fresh T2 rework when budget 3/3 exhausted -> RequireDecision
    let fresh_report = ReviewReport {
        source_ref: "msg:402".to_string(),
        round_id: round_t2.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("changes_requested".to_string()),
        raw_scope: TargetScope::WholeStage,
        raw_target_ids: vec![],
        blocker_role: String::new(),
        summary: "预算已满".to_string(),
        materials: round_t2.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };
    let dec2 = decide_review(ReviewInput {
        order: &order,
        round: &round_t2,
        reports: &[fresh_report],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: 6,
    })
    .unwrap();
    assert_eq!(
        dec2.action,
        ReviewAction::RequireDecision {
            reason: "rework_budget_exhausted".to_string()
        }
    );
}

#[test]
fn unanimous_approval_advances_and_parallel_round_id_is_order_independent() {
    let mut r1 = BTreeSet::new();
    r1.insert("ag_d".to_string());
    r1.insert("ag_c".to_string());
    let mut r2 = BTreeSet::new();
    r2.insert("ag_c".to_string());
    r2.insert("ag_d".to_string());
    assert_eq!(
        encode_review_round_id("sp_1", "ord_1", Some("run_1"), "st_1", "act_1", "m_1", &r1),
        encode_review_round_id("sp_1", "ord_1", Some("run_1"), "st_1", "act_1", "m_1", &r2),
    );

    let order = make_weekly_order(ApprovalPolicy::FullAuto, 0, 3);
    let round = make_round(&["ag_c"], "T2");
    let ok_report = ReviewReport {
        source_ref: "msg:501".to_string(),
        round_id: round.id.clone(),
        reviewer_id: "ag_c".to_string(),
        reviewer_name: "丙".to_string(),
        verdict: Some("approved".to_string()),
        raw_scope: TargetScope::Unspecified,
        raw_target_ids: vec![],
        blocker_role: String::new(),
        summary: "全部达标".to_string(),
        materials: round.materials.clone(),
        replaces_source_ref: None,
        attempt_id: None,
    };
    let dec = decide_review(ReviewInput {
        order: &order,
        round: &round,
        reports: &[ok_report],
        source: ReviewSource::StageReview,
        handoff_available: false,
        consumed_decisions: &BTreeSet::new(),
        auto_reopens_used: 0,
        max_total_reopens: 6,
    })
    .unwrap();
    assert_eq!(dec.action, ReviewAction::Advance(StageAdvance::AutoDeliver));
}
