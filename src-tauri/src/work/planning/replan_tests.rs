use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use futures_util::future::BoxFuture;

use crate::execution::engine::ExecutionEngine;
use crate::execution::plan::{PlanEdit, PlanPatch};
use crate::execution::ports::{
    EngineAction, EngineCommand, ExecutorRegistry, NodeContext, NodeExecutor, NodeKind,
    NodeObservation, NodeOutcome, Probe, SystemClock,
};
use crate::execution::wire::{
    AttemptResult, ConfigSource, ExecutionNode, ExecutionPlan, InputRef, Inputs, MaterialVersion,
    NodeSpec, Observed, OutputOrigin, OutputSpec, PlanDecision, Recovery, RecoveryMode,
    Requirement, RunConfig, RunScope, ToolSpec, V1,
};
use crate::infra::sqlite::Database;
use crate::shared::error::AppResult;
use crate::work::planning::replan::{
    allocate_ephemeral_agent_key, apply_work_plan_patch, MAX_AUTO_PLAN_EDITS_PER_RUN,
};

struct PassToolExecutor;

impl NodeExecutor for PassToolExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let mut outputs = BTreeMap::new();
            outputs.insert(
                "result".to_string(),
                MaterialVersion {
                    resource_kind: "artifact".to_string(),
                    resource_id: format!("out:{}", ctx.node.node_id),
                    version: "v1".to_string(),
                    unit_id: None,
                    origin: Some(OutputOrigin {
                        run_id: ctx.key.run_id,
                        node_id: ctx.node.node_id,
                        generation: ctx.key.generation,
                        attempt_id: ctx.key.attempt_id,
                        output: "result".to_string(),
                    }),
                    verification_ids: vec![],
                },
            );
            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary: "ok".to_string(),
                evidence_ids: vec![],
                route_selection: None,
            }))
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::NotIssued,
                outcome: None,
                proof_refs: vec![],
            })
        })
    }
}

fn tool_node(id: &str, dep: Option<&str>) -> ExecutionNode {
    let mut prereqs = Vec::new();
    let mut inputs = BTreeMap::new();
    if let Some(d) = dep {
        prereqs.push(Requirement::Succeeded {
            node_id: d.to_string(),
        });
        inputs.insert(
            "in".to_string(),
            InputRef::Upstream {
                node_id: d.to_string(),
                output: "result".to_string(),
            },
        );
    }
    ExecutionNode {
        node_id: id.to_string(),
        title: format!("Step {id}"),
        prerequisites: prereqs,
        inputs,
        outputs: vec![OutputSpec {
            name: "result".to_string(),
            value_type: "text".to_string(),
        }],
        spec: NodeSpec::Tool(ToolSpec {
            capability_id: "demo".to_string(),
            operation: id.to_string(),
            contract_version: "1".to_string(),
        }),
    }
}

#[tokio::test]
async fn replan_enforces_max_auto_edits_cap_and_retains_completed_upstream_attempt() {
    let db = Database::open_block_a_only(None).unwrap();
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(PassToolExecutor));
    let engine = ExecutionEngine::new(db, Arc::new(reg), Arc::new(SystemClock::new()), "boot_r");

    let mut req_out = BTreeMap::new();
    req_out.insert(
        "final".to_string(),
        InputRef::Upstream {
            node_id: "b".to_string(),
            output: "result".to_string(),
        },
    );
    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![tool_node("a", None), tool_node("b", Some("a"))],
        required_outputs: req_out,
        completion_requirements: Vec::new(),
    };

    engine
        .execute_command(EngineCommand {
            request_id: "r0".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user".to_string(),
            run_id: "run_replan".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "wo_1".to_string(),
                plan,
                decision: PlanDecision {
                    v: V1,
                    actor_id: "user".to_string(),
                    source_ref: "init".to_string(),
                    reason: "init".to_string(),
                    changed_nodes: vec![],
                    invalidated_nodes: vec![],
                    retained_attempts: BTreeMap::new(),
                    approval_ref: None,
                },
                scope: RunScope {
                    v: V1,
                    start_nodes: vec![],
                    end_nodes: vec![],
                    allowed_nodes: BTreeSet::new(),
                    replacements: BTreeMap::new(),
                    approval_refs: vec![],
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: RunConfig {
                    v: V1,
                    recovery: Recovery {
                        source: ConfigSource::Global,
                        mode: RecoveryMode::SmartAuto,
                    },
                    workflow: None,
                    max_total_reopens: Some(6),
                    max_repairs_per_run: Some(3),
                },
            },
        })
        .unwrap();

    // Complete upstream node `a`
    assert_eq!(engine.step_once("sp_1", "run_replan").await.unwrap(), 1);

    // Apply 3 auto replan edits adding tail nodes; upstream `a` must be retained every time!
    for i in 1..=MAX_AUTO_PLAN_EDITS_PER_RUN {
        let new_id = format!("extra_{i}");
        let snap = engine.snapshot("sp_1", "run_replan").unwrap().unwrap();
        let patch = PlanPatch {
            base_version: snap.run.plan_version,
            edits: vec![PlanEdit::Add {
                node: tool_node(&new_id, Some("a")),
            }],
        };
        let res = apply_work_plan_patch(
            &engine,
            "sp_1",
            "run_replan",
            "chief",
            &format!("edit_{i}"),
            "add follow-up check",
            true,
            &patch,
        )
        .expect("auto edit within budget");
        assert_eq!(res.auto_edit_count, i);
        assert!(res.outcome.reusable_nodes.contains("a"));
    }

    // 4th auto edit MUST be rejected by MAX_AUTO_PLAN_EDITS_PER_RUN = 3!
    let snap = engine.snapshot("sp_1", "run_replan").unwrap().unwrap();
    let patch4 = PlanPatch {
        base_version: snap.run.plan_version,
        edits: vec![PlanEdit::Add {
            node: tool_node("extra_4", Some("a")),
        }],
    };
    let err = apply_work_plan_patch(
        &engine,
        "sp_1",
        "run_replan",
        "chief",
        "edit_4",
        "exceed cap",
        true,
        &patch4,
    )
    .expect_err("4th auto edit must be blocked");
    assert_eq!(err.code, "work.replan_budget_exhausted");

    // Manual user edit bypasses auto cap and succeeds cleanly
    let manual = apply_work_plan_patch(
        &engine,
        "sp_1",
        "run_replan",
        "user",
        "manual_edit",
        "user explicit edit",
        false,
        &patch4,
    )
    .expect("manual edit allowed");
    assert_eq!(manual.auto_edit_count, MAX_AUTO_PLAN_EDITS_PER_RUN);

    // Ephemeral specialist key stays collision-free and deterministic
    let key = allocate_ephemeral_agent_key("QA Bot", "wo_1234abcd", "stage1_qa");
    assert_eq!(key, "QA Bot [abcd-stage1]");
}
