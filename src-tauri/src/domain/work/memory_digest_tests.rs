use super::*;
use crate::domain::activity::{ExecutionStep, StepKind, StepStatus};
use crate::domain::work::{
    ApprovalPolicy, EffectLevel, IsolationMode, WorkArtifact, WorkOrderStatus, WorkStage,
    WorkStageStatus, WorkUnit, WorkUnitStatus,
};

fn sample_step(id: &str, kind: StepKind, title: &str, file_path: &str) -> ExecutionStep {
    ExecutionStep {
        id: id.to_string(),
        kind,
        status: StepStatus::Done,
        title: title.to_string(),
        file_path: file_path.to_string(),
        line_range: String::new(),
        added_lines: None,
        removed_lines: None,
        exit_code: Some(0),
        command: String::new(),
        detail: String::new(),
        started_at_ms: 1000,
        finished_at_ms: Some(1200),
    }
}

fn sample_order_with_unit(unit: WorkUnit) -> WorkOrder {
    WorkOrder {
        id: "wo_1".to_string(),
        space_id: String::new(),
        title: "Draw One v3 Prototype".to_string(),
        brief: "Draw boards in Penpot".to_string(),
        root_workspace_id: String::new(),
        source_room_id: "rm_1".to_string(),
        source_msg_id: None,
        card_msg_id: None,
        source_doc_ids: Vec::new(),
        isolation_mode: IsolationMode::Sandbox,
        approval_policy: ApprovalPolicy::GateStartAndDeliver,
        effect_level: EffectLevel::Action,
        status: WorkOrderStatus::Delivered,
        current_stage_index: 0,
        max_rework_rounds: 2,
        rework_count: 0,
        delivery_summary: String::new(),
        parent_agent_id: "ag_7".to_string(),
        next_role: String::new(),
        parent_summary: String::new(),
        target_order_id: String::new(),
        parent_order_id: String::new(),
        depends_on_order_ids: Vec::new(),
        execution_mode: String::new(),
        raw_input: String::new(),
        task_meta: serde_json::Map::new(),
        created_at: 100.0,
        updated_at: 200.0,
        stages: vec![WorkStage {
            id: "ws_1".to_string(),
            order_id: "wo_1".to_string(),
            stage_index: 0,
            title: "Design".to_string(),
            role_key: "design".to_string(),
            stage_kind: WorkStageKind::Produce,
            status: WorkStageStatus::Completed,
            join_summary: String::new(),
            created_at: 100.0,
            updated_at: 200.0,
            units: vec![unit],
            reviews: Vec::new(),
        }],
    }
}

#[test]
fn build_work_self_digest_captures_direct_action_footprint_and_bounds_length() {
    let unit = WorkUnit {
        id: "wu_1".to_string(),
        order_id: "wo_1".to_string(),
        stage_id: "ws_1".to_string(),
        title: "Penpot prototype".to_string(),
        brief_override: String::new(),
        workspace_id: String::new(),
        target_cwd: "/tmp/one-penpot-v3".to_string(),
        driver_id: "direct_action".to_string(),
        agent_id: "ag_7".to_string(),
        provider_session_id: "sess_work_1".to_string(),
        sandbox_path: String::new(),
        sandbox_meta: serde_json::Map::new(),
        status: WorkUnitStatus::Delivered,
        current_round: 1,
        retry_count: 0,
        summary: "完成 3 页 9 张高保真画板绘制并导出 PNG 自检，脚本在 /tmp/one-penpot-v3/probe.mjs。".to_string(),
        error: String::new(),
        activity_steps: vec![
            sample_step("phase:1", StepKind::Phase, "Prepare", ""),
            sample_step("r1:s1", StepKind::Edit, "mcp-client.mjs", "/tmp/one-penpot-v3/mcp-client.mjs"),
            sample_step("r1:s2", StepKind::Edit, "probe.mjs", "/tmp/one-penpot-v3/probe.mjs"),
            sample_step("r1:s3", StepKind::Command, "node probe.mjs", ""),
            sample_step("r1:s4", StepKind::Mcp, "penpot/execute_code", ""),
        ],
        created_at: 100.0,
        updated_at: 200.0,
        checkpoints: Vec::new(),
        latest_artifacts: Vec::new(),
        latest_verification: None,
    };
    let order = sample_order_with_unit(unit);

    let out = build_work_self_digest(
        &order,
        "已完成 9 张画板绘制并导出至 /tmp/one-penpot-v3/exports。\n[SUMMARY: 完成 9 张画板绘制]",
        PromptLocale::ZhCn,
    );
    assert_eq!(out.executor_agent_ids, vec!["ag_7".to_string()]);
    assert!(out.digest.contains("/tmp/one-penpot-v3/exports"));
    assert!(out.digest.contains("执行步骤 4 步"));
    assert!(out.digest.contains("/tmp/one-penpot-v3/mcp-client.mjs"));
    assert!(out.digest.contains("penpot/execute_code"));
    assert!(!out.digest.contains("[SUMMARY:"));
    assert!(out.digest.chars().count() <= MAX_WORK_SELF_DIGEST_CHARS);
}

#[test]
fn build_work_self_digest_prefers_disk_artifacts_and_review_digest_lists_reviewers() {
    let unit = WorkUnit {
        id: "wu_2".to_string(),
        order_id: "wo_1".to_string(),
        stage_id: "ws_1".to_string(),
        title: "Refactor auth".to_string(),
        brief_override: String::new(),
        workspace_id: String::new(),
        target_cwd: "/repo".to_string(),
        driver_id: "git_worktree".to_string(),
        agent_id: "ag_4".to_string(),
        provider_session_id: String::new(),
        sandbox_path: String::new(),
        sandbox_meta: serde_json::Map::new(),
        status: WorkUnitStatus::Delivered,
        current_round: 1,
        retry_count: 0,
        summary: "Added refresh token rotation and unit tests.".to_string(),
        error: String::new(),
        activity_steps: vec![sample_step("r1:1", StepKind::Command, "cargo test", "")],
        created_at: 100.0,
        updated_at: 200.0,
        checkpoints: Vec::new(),
        latest_artifacts: vec![WorkArtifact {
            id: 1,
            unit_id: "wu_2".to_string(),
            checkpoint_id: "wcp_1".to_string(),
            relative_path: "src/auth/token.rs".to_string(),
            change_kind: "modified".to_string(),
            artifact_kind: "code".to_string(),
            size_bytes: 1200,
            meta: serde_json::Map::new(),
        }],
        latest_verification: None,
    };
    let mut order = sample_order_with_unit(unit);
    order.delivery_summary = "Squashed into main".to_string();

    let out = build_work_self_digest(&order, "", PromptLocale::EnUs);
    assert_eq!(out.executor_agent_ids, vec!["ag_7".to_string(), "ag_4".to_string()]);
    assert!(out.digest.contains("[modified] src/auth/token.rs"));
    assert!(out.digest.contains("Delivery: Squashed into main"));
    assert!(out.digest.chars().count() <= MAX_WORK_SELF_DIGEST_CHARS);

    let rev = build_review_self_digest(
        &order,
        &[(
            "ag_3".to_string(),
            "Reviewer".to_string(),
            ParsedReviewVerdict {
                verdict: Some("approved".to_string()),
                summary: "All 168 tests pass with zero warnings.".to_string(),
                target_unit_ids: Vec::new(),
                raw_target_ids: Vec::new(),
                blocker_role: String::new(),
            },
        )],
        PromptLocale::EnUs,
    );
    assert_eq!(rev.executor_agent_ids, vec!["ag_3".to_string()]);
    assert!(rev.digest.contains("Reviewer [approved]"));
    assert!(rev.digest.contains("168 tests pass"));
}
