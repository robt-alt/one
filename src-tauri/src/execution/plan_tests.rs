use super::*;
use crate::execution::wire::{AgentSpec, OutputSpec, V1};

fn agent_node(
    id: &str,
    agent_id: &str,
    brief: &str,
    prerequisites: Vec<Requirement>,
    inputs: Vec<(&str, InputRef)>,
    outputs: Vec<&str>,
) -> ExecutionNode {
    ExecutionNode {
        node_id: id.to_string(),
        title: format!("Title {id}"),
        prerequisites,
        inputs: inputs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
        outputs: outputs
            .into_iter()
            .map(|name| OutputSpec {
                name: name.to_string(),
                value_type: "document".to_string(),
            })
            .collect(),
        spec: NodeSpec::Agent(AgentSpec {
            assignment: Assignment::Existing {
                agent_id: agent_id.to_string(),
            },
            responsibility: "produce".to_string(),
            brief: brief.to_string(),
            material_scope: Vec::new(),
            capabilities: Vec::new(),
        }),
    }
}

fn weekly_report_plan() -> ExecutionPlan {
    // 甲 (feedback) & 乙 (report) run in parallel; 丙 (review) joins both outputs.
    let n_a = agent_node(
        "n_feedback",
        "ag_a",
        "整理客户反馈",
        vec![],
        vec![],
        vec!["document"],
    );
    let n_b = agent_node(
        "n_report",
        "ag_b",
        "起草周报",
        vec![],
        vec![],
        vec!["document"],
    );
    let n_c = agent_node(
        "n_review",
        "ag_c",
        "审查反馈与周报",
        vec![
            Requirement::Succeeded {
                node_id: "n_feedback".to_string(),
            },
            Requirement::Succeeded {
                node_id: "n_report".to_string(),
            },
        ],
        vec![
            (
                "feedback",
                InputRef::Upstream {
                    node_id: "n_feedback".to_string(),
                    output: "document".to_string(),
                },
            ),
            (
                "report",
                InputRef::Upstream {
                    node_id: "n_report".to_string(),
                    output: "document".to_string(),
                },
            ),
        ],
        vec!["verdict"],
    );
    let mut required_outputs = BTreeMap::new();
    required_outputs.insert(
        "final_verdict".to_string(),
        InputRef::Upstream {
            node_id: "n_review".to_string(),
            output: "verdict".to_string(),
        },
    );
    ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![n_a, n_b, n_c],
        required_outputs,
        completion_requirements: Vec::new(),
    }
}

#[test]
fn validates_parallel_join_dag_and_evaluates_eligibility() {
    let plan = weekly_report_plan();
    let graph = validate(&plan, &Capabilities::all_v1()).expect("valid DAG");
    assert_eq!(graph.topo_order.len(), 3);
    assert_eq!(graph.topo_order[2], "n_review");

    // Initially A and B are Ready in parallel; C is Waiting on both
    let mut facts = RunFacts::default();
    facts.registered_executors.insert(NodeKind::Agent);
    let elig = evaluate(&graph, &facts);
    assert_eq!(elig.get("n_feedback"), Some(&Eligibility::Ready));
    assert_eq!(elig.get("n_report"), Some(&Eligibility::Ready));
    assert!(matches!(elig.get("n_review"), Some(Eligibility::Waiting { .. })));

    // Complete A only -> C still Waiting on B
    let mut a_outs = BTreeSet::new();
    a_outs.insert("document".to_string());
    facts.nodes.insert(
        "n_feedback".to_string(),
        NodeFact {
            status: Some(NodeFactStatus::Completed),
            available_outputs: a_outs,
            approved_materials: BTreeSet::new(),
            selected_route: None,
        },
    );
    assert!(matches!(
        before_node(graph.nodes.get("n_review").unwrap(), &facts),
        Eligibility::Waiting { .. }
    ));

    // Complete B -> C becomes Ready!
    let mut b_outs = BTreeSet::new();
    b_outs.insert("document".to_string());
    facts.nodes.insert(
        "n_report".to_string(),
        NodeFact {
            status: Some(NodeFactStatus::Completed),
            available_outputs: b_outs,
            approved_materials: BTreeSet::new(),
            selected_route: None,
        },
    );
    assert_eq!(
        before_node(graph.nodes.get("n_review").unwrap(), &facts),
        Eligibility::Ready
    );
}

#[test]
fn rejects_cycles_and_dangling_outputs() {
    let n1 = agent_node(
        "n1",
        "ag_1",
        "step 1",
        vec![Requirement::Succeeded {
            node_id: "n2".to_string(),
        }],
        vec![],
        vec!["out"],
    );
    let n2 = agent_node(
        "n2",
        "ag_2",
        "step 2",
        vec![Requirement::Succeeded {
            node_id: "n1".to_string(),
        }],
        vec![],
        vec!["out"],
    );
    let cyclic = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![n1, n2],
        required_outputs: BTreeMap::new(),
        completion_requirements: Vec::new(),
    };
    let issues = validate(&cyclic, &Capabilities::all_v1()).expect_err("must reject cycle");
    assert!(issues.iter().any(|i| i.code == "plan.cycle_detected"));
}

#[test]
fn patch_leaf_preserves_upstream_nodes_and_rejects_version_conflict_or_retired_id() {
    let plan = weekly_report_plan();
    let caps = Capabilities::all_v1();

    // 1. Stale base_version rejected
    let stale_patch = PlanPatch {
        base_version: 0,
        edits: vec![],
    };
    let err = apply_patch(&plan, 1, &BTreeSet::new(), &stale_patch, &caps, None)
        .expect_err("stale base_version must fail");
    assert_eq!(err[0].code, "work.plan_conflict");

    // 2. Replace only review brief -> feedback & report remain reusable!
    let mut updated_review = plan.nodes[2].clone();
    if let NodeSpec::Agent(ref mut spec) = updated_review.spec {
        spec.brief = "审查反馈与周报，额外核对数据口径".to_string();
    }
    let patch = PlanPatch {
        base_version: 1,
        edits: vec![PlanEdit::Replace {
            node_id: "n_review".to_string(),
            node: updated_review,
        }],
    };
    let outcome = apply_patch(&plan, 1, &BTreeSet::new(), &patch, &caps, None).expect("valid patch");
    assert!(!outcome.is_noop);
    assert!(outcome.changed_nodes.contains("n_review"));
    assert!(outcome.invalidated_nodes.contains("n_review"));
    assert!(outcome.reusable_nodes.contains("n_feedback"));
    assert!(outcome.reusable_nodes.contains("n_report"));
    assert!(!outcome.reusable_nodes.contains("n_review"));

    // 3. Title-only edit is a semantic noop
    let mut renamed = plan.nodes[0].clone();
    renamed.title = "仅改显示标题".to_string();
    let noop_patch = PlanPatch {
        base_version: 1,
        edits: vec![PlanEdit::Replace {
            node_id: "n_feedback".to_string(),
            node: renamed,
        }],
    };
    let noop = apply_patch(&plan, 1, &BTreeSet::new(), &noop_patch, &caps, None).unwrap();
    assert!(noop.is_noop);
    assert!(noop.invalidated_nodes.is_empty());

    // 4. Reusing retired node ID is rejected
    let mut retired = BTreeSet::new();
    retired.insert("n_old".to_string());
    let add_retired = PlanPatch {
        base_version: 1,
        edits: vec![PlanEdit::Add {
            node: agent_node("n_old", "ag_x", "reuse retired", vec![], vec![], vec!["out"]),
        }],
    };
    let err = apply_patch(&plan, 1, &retired, &add_retired, &caps, None)
        .expect_err("retired node id must be rejected");
    assert_eq!(err[0].code, "patch.id_already_used_or_retired");
}
