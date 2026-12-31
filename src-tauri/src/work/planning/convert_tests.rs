use super::*;
use crate::domain::work::models::{
    ApprovalPolicy, IsolationMode, WorkOrderStatus, WorkStage, WorkStageStatus, WorkUnit,
    WorkUnitStatus,
};
use crate::domain::work::planner::{DynamicSpawnSpec, PlannedUnitSpec};

#[test]
fn converts_parallel_market_research_draft_with_dynamic_spawn_into_valid_dag() {
    let draft = WorkPlanDraft {
        goal_summary: "双线调研并汇总".to_string(),
        complexity: "multi".to_string(),
        units: vec![
            PlannedUnitSpec {
                title: "竞品数据收集".to_string(),
                brief: "收集竞品定价与功能".to_string(),
                target_subdir: "research/competitors".to_string(),
                role_key: "research".to_string(),
                match_reason: "existing".to_string(),
                assignee_id: "ag_researcher".to_string(),
                spawn_spec: None,
                depends_on_indices: vec![],
            },
            PlannedUnitSpec {
                title: "客户访谈整理".to_string(),
                brief: "提炼客户痛点".to_string(),
                target_subdir: "research/customers".to_string(),
                role_key: "analyst".to_string(),
                match_reason: "dynamic".to_string(),
                assignee_id: String::new(),
                spawn_spec: Some(DynamicSpawnSpec {
                    name: "访谈分析师".to_string(),
                    role_key: "analyst".to_string(),
                    specialty: "客户访谈分析".to_string(),
                    template_id: String::new(),
                    extra_prompt: String::new(),
                    skills: vec!["interview-synthesis".to_string()],
                }),
                depends_on_indices: vec![],
            },
            PlannedUnitSpec {
                title: "汇总研究报告".to_string(),
                brief: "融合两份材料输出最终简报".to_string(),
                target_subdir: "report".to_string(),
                role_key: "writer".to_string(),
                match_reason: "existing".to_string(),
                assignee_id: "ag_writer".to_string(),
                spawn_spec: None,
                depends_on_indices: vec![0, 1],
            },
        ],
    };

    let candidate = convert_draft_to_plan(&draft, "st_1").expect("valid candidate");
    assert_eq!(candidate.plan.nodes.len(), 3);
    assert!(candidate.missing.is_empty());
    assert_eq!(candidate.plan.required_outputs.len(), 1);
    assert_eq!(
        candidate.plan.required_outputs.get("output_3"),
        Some(&InputRef::Upstream {
            node_id: "n_draft_3".to_string(),
            output: "result".to_string(),
        })
    );

    // Verify dynamic spawn converted to Assignment::Dynamic
    match &candidate.plan.nodes[1].spec {
        NodeSpec::Agent(spec) => match &spec.assignment {
            Assignment::Dynamic { name, skills, .. } => {
                assert_eq!(name, "访谈分析师");
                assert_eq!(skills, &vec!["interview-synthesis".to_string()]);
            }
            _ => panic!("expected Dynamic assignment"),
        },
        _ => panic!("expected Agent spec"),
    }

    // Verify join node depends on both parallel upstream nodes
    assert_eq!(candidate.plan.nodes[2].prerequisites.len(), 2);
    assert_eq!(candidate.plan.nodes[2].inputs.len(), 2);
}

#[test]
fn converts_staged_work_order_preserving_unit_ids_and_stage_dependencies() {
    let make_u = |id: &str, stage_id: &str, agent: &str| WorkUnit {
        id: id.to_string(),
        order_id: "ord_1".to_string(),
        stage_id: stage_id.to_string(),
        title: format!("Unit {id}"),
        brief_override: format!("Do {id}"),
        workspace_id: "ws_1".to_string(),
        target_cwd: "/tmp/ws".to_string(),
        driver_id: "knowledge_doc".to_string(),
        agent_id: agent.to_string(),
        provider_session_id: String::new(),
        sandbox_path: String::new(),
        sandbox_meta: serde_json::Map::new(),
        status: WorkUnitStatus::Pending,
        current_round: 0,
        retry_count: 0,
        summary: String::new(),
        error: String::new(),
        created_at: 1.0,
        updated_at: 1.0,
        checkpoints: vec![],
        latest_artifacts: vec![],
        latest_verification: None,
        activity_steps: vec![],
    };

    let order = WorkOrder {
        id: "ord_1".to_string(),
        space_id: "sp_1".to_string(),
        title: "周报".to_string(),
        brief: "完成周报并审查".to_string(),
        approval_policy: ApprovalPolicy::FullAuto,
        isolation_mode: IsolationMode::Sandbox,
        status: WorkOrderStatus::Running,
        stages: vec![
            WorkStage {
                id: "st_prod".to_string(),
                order_id: "ord_1".to_string(),
                stage_index: 0,
                title: "生产".to_string(),
                role_key: "produce".to_string(),
                stage_kind: WorkStageKind::Produce,
                status: WorkStageStatus::Pending,
                join_summary: String::new(),
                created_at: 1.0,
                updated_at: 1.0,
                units: vec![
                    make_u("u_a", "st_prod", "ag_a"),
                    make_u("u_b", "st_prod", "ag_b"),
                ],
                reviews: vec![],
            },
            WorkStage {
                id: "st_rev".to_string(),
                order_id: "ord_1".to_string(),
                stage_index: 1,
                title: "审查".to_string(),
                role_key: "review".to_string(),
                stage_kind: WorkStageKind::Review,
                status: WorkStageStatus::Pending,
                join_summary: String::new(),
                created_at: 1.0,
                updated_at: 1.0,
                units: vec![make_u("u_c", "st_rev", "ag_c")],
                reviews: vec![],
            },
        ],
        ..Default::default()
    };

    let cand = convert_order_to_plan(&order).expect("valid order plan");
    assert_eq!(cand.plan.nodes.len(), 3);
    assert_eq!(cand.plan.nodes[0].node_id, "unit:u_a");
    assert_eq!(cand.plan.nodes[1].node_id, "unit:u_b");
    assert_eq!(cand.plan.nodes[2].node_id, "unit:u_c");
    assert_eq!(cand.plan.nodes[2].prerequisites.len(), 2);
    assert_eq!(
        cand.bindings.get("unit:u_c"),
        Some(&BindingIntent::Unit {
            stage_id: "st_rev".to_string(),
            existing_unit_id: Some("u_c".to_string()),
        })
    );
}
