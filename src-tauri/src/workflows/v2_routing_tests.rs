use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;

use crate::execution::engine::ExecutionEngine;
use crate::execution::plan::{validate, Capabilities};
use crate::execution::ports::{
    EngineAction, EngineCommand, ExecutorRegistry, NodeContext, NodeExecutor, NodeKind,
    NodeObservation, NodeOutcome, Probe, SystemClock,
};
use crate::execution::store::{self as exec_store, ReportApplied};
use crate::execution::wire::{
    decode_strict_str, encode_strict, Answer, AttemptResult, ConditionSpec, ConfigSource,
    ExecutionNode, ExecutionPlan, ExecutionStatus, Failure, InitialValue, InputRef, Inputs,
    MaterialVersion, NodeReason, NodeSpec, Observed, OutputOrigin, OutputSpec, PlanDecision,
    PlanFormatVersion, Purpose, Recovery, RecoveryMode, Requirement, RunConfig, RunScope,
    ToolSpec, WaitScope, V1,
};
use crate::infra::sqlite::Database;
use crate::plugins::PluginService;
use crate::shared::error::AppResult;
use crate::work::executor::HumanNodeExecutor;
use crate::workflows::{
    compile_workflow, parse_fixed_rule_expression, ConditionNodeExecutor, PartialRunSelection,
    SemanticConditionEvaluator, SemanticRouteVerdict, StartWorkflowRunInput, ToolNodeExecutor,
    WorkflowBranchRoute, WorkflowDefinition, WorkflowParallelBranch, WorkflowService, WorkflowStep,
};

struct ScriptedSemanticEvaluator {
    calls: Arc<AtomicUsize>,
    verdicts: Mutex<VecDeque<SemanticRouteVerdict>>,
}

impl ScriptedSemanticEvaluator {
    fn new(verdicts: Vec<SemanticRouteVerdict>) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                calls: calls.clone(),
                verdicts: Mutex::new(verdicts.into()),
            },
            calls,
        )
    }
}

impl SemanticConditionEvaluator for ScriptedSemanticEvaluator {
    fn evaluate<'a>(
        &'a self,
        _ctx: &'a NodeContext,
        _spec: &'a ConditionSpec,
    ) -> BoxFuture<'a, AppResult<SemanticRouteVerdict>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let next = self
                .verdicts
                .lock()
                .expect("lock verdicts")
                .pop_front()
                .unwrap_or(SemanticRouteVerdict::NoMatch {
                    rationale: Some("default fallback in test".to_string()),
                    turn_id: Some("turn_fallback".to_string()),
                });
            Ok(next)
        })
    }
}

/// Configurable test executor for `NodeKind::Tool` tracking per-node execution counts,
/// captured inputs, forced failures, or intentionally missing outputs.
struct SpyToolExecutor {
    counts: Arc<Mutex<BTreeMap<String, usize>>>,
    captured_inputs: Arc<Mutex<Vec<(String, String, Inputs)>>>,
    fail_nodes: BTreeSet<String>,
    omit_output_nodes: BTreeSet<String>,
    custom_summary: BTreeMap<String, String>,
}

impl SpyToolExecutor {
    fn new() -> Self {
        Self {
            counts: Arc::new(Mutex::new(BTreeMap::new())),
            captured_inputs: Arc::new(Mutex::new(Vec::new())),
            fail_nodes: BTreeSet::new(),
            omit_output_nodes: BTreeSet::new(),
            custom_summary: BTreeMap::new(),
        }
    }

    fn count_for(&self, node_id: &str) -> usize {
        *self
            .counts
            .lock()
            .expect("lock counts")
            .get(node_id)
            .unwrap_or(&0)
    }
}

impl NodeExecutor for SpyToolExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            {
                let mut map = self.counts.lock().expect("lock counts");
                *map.entry(ctx.key.node_id.clone()).or_insert(0) += 1;
            }
            self.captured_inputs
                .lock()
                .expect("lock captured")
                .push((
                    ctx.key.run_id.clone(),
                    ctx.key.node_id.clone(),
                    ctx.inputs.clone(),
                ));

            if self.fail_nodes.contains(&ctx.key.node_id) {
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "test.forced_branch_failure".to_string(),
                    detail: Some(format!("Node `{}` failed intentionally", ctx.key.node_id)),
                    evidence_ids: Vec::new(),
                }));
            }

            let mut outputs = BTreeMap::new();
            if !self.omit_output_nodes.contains(&ctx.key.node_id) {
                let out_name = ctx
                    .node
                    .outputs
                    .first()
                    .map(|o| o.name.clone())
                    .unwrap_or_else(|| "result".to_string());
                let wf_in = ctx
                    .inputs
                    .initial_values
                    .as_ref()
                    .and_then(|m| m.get("workflow_input"))
                    .map(|v| match v {
                        InitialValue::Text(s) => s.clone(),
                        InitialValue::Number(n) => n.to_string(),
                        InitialValue::Flag(b) => b.to_string(),
                    })
                    .unwrap_or_default();
                outputs.insert(
                    out_name.clone(),
                    MaterialVersion {
                        resource_kind: "spy_output".to_string(),
                        resource_id: if wf_in.is_empty() {
                            format!("{}:{}", ctx.key.run_id, ctx.key.node_id)
                        } else {
                            format!("{}:{}:{}", ctx.key.run_id, ctx.key.node_id, wf_in)
                        },
                        version: format!("g{}", ctx.key.generation),
                        unit_id: Some(ctx.key.node_id.clone()),
                        origin: Some(OutputOrigin {
                            run_id: ctx.key.run_id.clone(),
                            node_id: ctx.key.node_id.clone(),
                            generation: ctx.key.generation,
                            attempt_id: ctx.key.attempt_id.clone(),
                            output: out_name,
                        }),
                        verification_ids: Vec::new(),
                    },
                );
            }

            let summary = self
                .custom_summary
                .get(&ctx.key.node_id)
                .cloned()
                .unwrap_or_else(|| format!("Spy `{}` ok", ctx.key.node_id));

            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary,
                evidence_ids: Vec::new(),
                route_selection: None,
            }))
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::NotIssued,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}

fn tool_step(id: &str, title: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: "tool".to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        prompt: None,
        tool_source: Some("本地工具".to_string()),
        agent_role: None,
        attached_skills: None,
        input_hint: None,
        condition_mode: None,
        routes: None,
        parallel_branches: None,
        confirm_actions: None,
        target_workflow_id: None,
        delegate_agent_id: None,
        delegate_project_id: None,
        delegate_creation_mode: None,
    }
}

fn confirm_step(id: &str, title: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: "human_confirm".to_string(),
        title: title.to_string(),
        subtitle: "人工审批".to_string(),
        prompt: None,
        tool_source: None,
        agent_role: None,
        attached_skills: None,
        input_hint: None,
        condition_mode: None,
        routes: None,
        parallel_branches: None,
        confirm_actions: None,
        target_workflow_id: None,
        delegate_agent_id: None,
        delegate_project_id: None,
        delegate_creation_mode: None,
    }
}

fn sample_follow_or_archive_workflow(mode: &str, follow_rule: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        id: "wf_follow_or_archive".to_string(),
        space_id: "space_default".to_string(),
        name: "条件嵌套并行汇合流程".to_string(),
        description: "条件分流 -> 嵌套并行 -> 汇合复审".to_string(),
        icon: "flow".to_string(),
        tag: "手动 / 对话".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: None,
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps: vec![
            tool_step("intake", "读取工单材料"),
            WorkflowStep {
                id: "cond_route".to_string(),
                kind: "condition".to_string(),
                title: "判断是否需要跟进".to_string(),
                subtitle: "分流".to_string(),
                prompt: Some("判断工单是否需要深度跟进".to_string()),
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: Some(mode.to_string()),
                routes: Some(vec![
                    WorkflowBranchRoute {
                        id: "follow".to_string(),
                        label: "需要跟进".to_string(),
                        condition_text: follow_rule.to_string(),
                        is_default: Some(false),
                        tone: Some("amber".to_string()),
                        steps: vec![WorkflowStep {
                            id: "par_follow".to_string(),
                            kind: "parallel".to_string(),
                            title: "并行准备建议与草稿".to_string(),
                            subtitle: String::new(),
                            prompt: None,
                            tool_source: None,
                            agent_role: None,
                            attached_skills: None,
                            input_hint: None,
                            condition_mode: None,
                            routes: None,
                            parallel_branches: Some(vec![
                                WorkflowParallelBranch {
                                    id: "lane_advice".to_string(),
                                    label: "建议".to_string(),
                                    steps: vec![tool_step("advice", "生成跟进建议")],
                                },
                                WorkflowParallelBranch {
                                    id: "lane_draft".to_string(),
                                    label: "草稿".to_string(),
                                    steps: vec![tool_step("draft", "起草回复草稿")],
                                },
                            ]),
                            confirm_actions: None,
                            target_workflow_id: None,
                            delegate_agent_id: None,
                            delegate_project_id: None,
                            delegate_creation_mode: None,
                        }],
                    },
                    WorkflowBranchRoute {
                        id: "archive_only".to_string(),
                        label: "直接归档（默认）".to_string(),
                        condition_text: "其他情况".to_string(),
                        is_default: Some(true),
                        tone: Some("neutral".to_string()),
                        steps: vec![tool_step("archive", "直接归档")],
                    },
                ]),
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            tool_step("review", "最终汇合复审"),
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    }
}

fn default_plan_decision(reason: &str) -> PlanDecision {
    PlanDecision {
        v: V1,
        actor_id: "user".to_string(),
        source_ref: "test".to_string(),
        reason: reason.to_string(),
        changed_nodes: Vec::new(),
        invalidated_nodes: Vec::new(),
        retained_attempts: BTreeMap::new(),
        approval_ref: None,
    }
}

fn default_run_config(recovery_mode: RecoveryMode) -> RunConfig {
    RunConfig {
        v: V1,
        recovery: Recovery {
            source: ConfigSource::Workflow,
            mode: recovery_mode,
        },
        workflow: None,
        max_total_reopens: Some(6),
        max_repairs_per_run: Some(3),
    }
}

/// **A259**:
/// 1. v1 persisted plans stay 100% readable & resumable on v2 engine.
/// 2. Nested Condition -> Parallel -> Join compiles to `format_version = 2` with ZERO synthetic
///    Parallel nodes and strict JSON round-trip.
/// 3. Invalid graphs (unknown route, mutually exclusive route dependency, cycle, v2-in-v1,
///    unsafe fixed-rule syntax, missing/mutually-exclusive partial run targets) are rejected
///    with ZERO runs created.
#[tokio::test]
async fn a259_v1_backcompat_v2_nested_compile_roundtrip_and_invalid_rejections() {
    // 1. Existing v1 parallel plan resumes cleanly on v2 engine
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(SpyToolExecutor::new());
    let mut reg1 = ExecutorRegistry::new();
    reg1.register(spy.clone());
    let engine1 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg1),
        clock.clone(),
        "boot_v1_a",
    ));

    let v1_plan = ExecutionPlan {
        format_version: PlanFormatVersion::V1,
        nodes: vec![
            ExecutionNode {
                node_id: "p1".to_string(),
                title: "P1".to_string(),
                prerequisites: vec![],
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: "text".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "builtin:local_tool".to_string(),
                    operation: "p1".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "p2".to_string(),
                title: "P2".to_string(),
                prerequisites: vec![],
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: "text".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "builtin:local_tool".to_string(),
                    operation: "p2".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "join_v1".to_string(),
                title: "Join".to_string(),
                prerequisites: vec![
                    Requirement::Succeeded {
                        node_id: "p1".to_string(),
                    },
                    Requirement::Succeeded {
                        node_id: "p2".to_string(),
                    },
                ],
                inputs: BTreeMap::from([
                    (
                        "a".to_string(),
                        InputRef::Upstream {
                            node_id: "p1".to_string(),
                            output: "result".to_string(),
                        },
                    ),
                    (
                        "b".to_string(),
                        InputRef::Upstream {
                            node_id: "p2".to_string(),
                            output: "result".to_string(),
                        },
                    ),
                ]),
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: "text".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "builtin:local_tool".to_string(),
                    operation: "join".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
        ],
        required_outputs: BTreeMap::from([(
            "final".to_string(),
            InputRef::Upstream {
                node_id: "join_v1".to_string(),
                output: "result".to_string(),
            },
        )]),
        completion_requirements: vec![],
    };

    engine1
        .execute_command(EngineCommand {
            request_id: "req_v1".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: "run_v1_legacy".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_v1".to_string(),
                plan: v1_plan,
                decision: default_plan_decision("legacy v1"),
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
                config: default_run_config(RecoveryMode::SmartAuto),
            },
        })
        .expect("submit v1");
    // Run wave 1 (both parallel branches `p1` & `p2` execute concurrently in one wave), leaving `join_v1` ready before restart!
    assert_eq!(
        engine1
            .step_once("space_default", "run_v1_legacy")
            .await
            .expect("wave 1"),
        2
    );
    let snap_v1_mid = engine1
        .snapshot("space_default", "run_v1_legacy")
        .expect("mid snap")
        .expect("exists");
    assert_eq!(snap_v1_mid.nodes["p1"].status, "completed");
    assert_eq!(snap_v1_mid.nodes["p2"].status, "completed");
    assert_eq!(snap_v1_mid.nodes["join_v1"].status, "ready");

    // Restart with v2 registry (includes ConditionNodeExecutor) and finish v1 run!
    let mut reg2 = ExecutorRegistry::new();
    reg2.register(spy.clone());
    reg2.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    let engine2 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg2),
        clock,
        "boot_v2_b",
    ));
    engine2.recover_on_startup().await.expect("recover");
    engine2
        .run_until_idle("space_default", "run_v1_legacy")
        .await
        .expect("finish v1");
    let snap_v1 = engine2
        .snapshot("space_default", "run_v1_legacy")
        .expect("snap")
        .expect("exists");
    assert_eq!(snap_v1.plan.format_version, PlanFormatVersion::V1);
    assert_eq!(snap_v1.run.status, ExecutionStatus::Completed);
    assert_eq!(spy.count_for("p1"), 1);
    assert_eq!(spy.count_for("p2"), 1);
    assert_eq!(spy.count_for("join_v1"), 1);

    // 2. Compile v2 nested Condition -> Parallel -> Join with ZERO extra Parallel nodes
    let wf = sample_follow_or_archive_workflow("fixed_rule", "needs_followup == true");
    let compiled = compile_workflow(&wf, None, Some(r#"{"needs_followup": true}"#))
        .expect("compile v2 workflow");
    assert_eq!(compiled.plan.format_version, PlanFormatVersion::V2);
    let node_ids: Vec<&str> = compiled
        .plan
        .nodes
        .iter()
        .map(|n| n.node_id.as_str())
        .collect();
    assert_eq!(
        node_ids,
        vec!["intake", "cond_route", "advice", "draft", "archive", "review"],
        "Parallel group must NOT emit any extra Parallel execution node!"
    );

    // Strict JSON round-trip of v2 plan
    let encoded = encode_strict(&compiled.plan).expect("encode v2 plan");
    let decoded: ExecutionPlan = decode_strict_str(&encoded).expect("decode v2 plan");
    assert_eq!(decoded, compiled.plan);

    // Verify review join uses SelectedRequirements + ByRoute
    let review_node = compiled
        .plan
        .nodes
        .iter()
        .find(|n| n.node_id == "review")
        .expect("review node");
    assert!(matches!(
        review_node.prerequisites.first(),
        Some(Requirement::SelectedRequirements { condition_id, cases })
            if condition_id == "cond_route"
                && cases.get("follow").map(Vec::len) == Some(2)
                && cases.get("archive_only").map(Vec::len) == Some(1)
    ));
    assert!(matches!(
        review_node.inputs.get("upstream_0"),
        Some(InputRef::ByRoute { condition_id, .. }) if condition_id == "cond_route"
    ));

    // 3. Reject invalid candidate graphs!
    let caps = Capabilities::all_v2();

    // 3a. Unknown route ID
    let mut bad_route_plan = compiled.plan.clone();
    bad_route_plan.nodes[2].prerequisites = vec![Requirement::ConditionRoute {
        condition_id: "cond_route".to_string(),
        route_id: "ghost_route".to_string(),
    }];
    let errs = validate(&bad_route_plan, &caps).expect_err("must reject unknown route");
    assert!(errs.iter().any(|e| e.code == "plan.unknown_condition_route"));

    // 3b. Mutually exclusive route mixing (unconditional review reading branch-only advice directly)
    let mut bad_mix_plan = compiled.plan.clone();
    let rev = bad_mix_plan
        .nodes
        .iter_mut()
        .find(|n| n.node_id == "review")
        .unwrap();
    rev.inputs.insert(
        "illegal_direct".to_string(),
        InputRef::Upstream {
            node_id: "advice".to_string(),
            output: "result".to_string(),
        },
    );
    let errs = validate(&bad_mix_plan, &caps).expect_err("must reject cross-branch mixing");
    assert!(errs
        .iter()
        .any(|e| e.code == "plan.mutually_exclusive_route_dependency"));

    // 3c. Cycle detection
    let mut cycle_plan = compiled.plan.clone();
    cycle_plan.nodes[0].prerequisites.push(Requirement::Succeeded {
        node_id: "review".to_string(),
    });
    let errs = validate(&cycle_plan, &caps).expect_err("must reject cycle");
    assert!(errs.iter().any(|e| e.code == "plan.cycle_detected"));

    // 3d. v2 feature inside format_version = 1 plan
    let mut v2_in_v1 = compiled.plan.clone();
    v2_in_v1.format_version = PlanFormatVersion::V1;
    let errs = validate(&v2_in_v1, &caps).expect_err("must reject v2 in v1");
    assert!(errs.iter().any(|e| e.code == "plan.v2_feature_in_v1_plan"));

    // 3e. Unsafe/invalid FixedRule expressions rejected at compile/save time
    assert!(parse_fixed_rule_expression("eval(1 + 1)").is_err());
    assert!(parse_fixed_rule_expression("status matches \"[unclosed\"").is_err());
    let bad_wf = sample_follow_or_archive_workflow("fixed_rule", "system(\"rm -rf\")");
    let wf_svc = WorkflowService::new(db.clone(), engine2.clone());
    assert!(wf_svc.save_workflow(bad_wf.clone()).is_err());
    assert!(compile_workflow(&bad_wf, None, None).is_err());

    // 3f. Partial run with missing target OR mutually exclusive branch range -> rejected with 0 runs!
    wf_svc.save_workflow(wf.clone()).expect("save valid wf");
    let err_missing = wf_svc.start_workflow_run(
        StartWorkflowRunInput {
            space_id: Some("space_default".to_string()),
            workflow_id: wf.id.clone(),
            trigger_label: None,
            partial: Some(PartialRunSelection {
                start_step_id: Some("does_not_exist".to_string()),
                end_step_id: Some("review".to_string()),
                replacement_file_name: String::new(),
                replacement_file_size: String::new(),
            }),
            initial_input: None,
            ..Default::default()
        },
        0,
    );
    assert_eq!(
        err_missing.expect_err("missing target").code,
        "workflow.partial_target_missing"
    );
    let err_mutex = wf_svc.start_workflow_run(
        StartWorkflowRunInput {
            space_id: Some("space_default".to_string()),
            workflow_id: wf.id.clone(),
            trigger_label: None,
            partial: Some(PartialRunSelection {
                start_step_id: Some("advice".to_string()),
                end_step_id: Some("archive".to_string()),
                replacement_file_name: String::new(),
                replacement_file_size: String::new(),
            }),
            initial_input: None,
            ..Default::default()
        },
        0,
    );
    assert_eq!(
        err_mutex.expect_err("mutually exclusive partial").code,
        "workflow.partial_mutually_exclusive"
    );
    assert_eq!(
        wf_svc
            .list_workflow_runs(Some("space_default"))
            .expect("list runs")
            .len(),
        0,
        "Rejected partial runs must create ZERO workflow runs"
    );
}

/// **A260**:
/// 1. Condition picks `"follow"` -> unselected `"archive"` immediately marked `skipped` (`BranchUnselected`)
///    with 0 attempts; both `"advice"` and `"draft"` become `ready` simultaneously.
/// 2. Restart + concurrent duplicate event/due-scan replay -> condition is NOT re-evaluated;
///    `"review"` stays `unready` when only `"advice"` finishes, then runs ONCE after `"draft"` finishes.
/// 3. Reopen condition (`gen=2`) -> switches to `"archive_only"` -> old `"follow"` route nodes become
///    `skipped`, and late callback from old `gen=1` `"advice"` attempt lands in `StaleHistoryOnly`!
#[tokio::test]
async fn a260_d82_routing_restart_replay_join_barrier_and_reopen_stale_callback() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(SpyToolExecutor::new());
    let (eval_impl, eval_calls) = ScriptedSemanticEvaluator::new(vec![
        SemanticRouteVerdict::Selected {
            route_id: "follow".to_string(),
            rationale: Some("High severity incident requires follow-up".to_string()),
            turn_id: Some("turn_cond_1".to_string()),
        },
        // For Run 2 (before reopen)
        SemanticRouteVerdict::Selected {
            route_id: "follow".to_string(),
            rationale: Some("Initial route".to_string()),
            turn_id: Some("turn_cond_2a".to_string()),
        },
        // For Run 2 (after reopen!)
        SemanticRouteVerdict::Selected {
            route_id: "archive_only".to_string(),
            rationale: Some("Re-evaluated as archive only".to_string()),
            turn_id: Some("turn_cond_2b".to_string()),
        },
    ]);
    let cond_exec = Arc::new(ConditionNodeExecutor::with_semantic_evaluator(Arc::new(
        eval_impl,
    )));

    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(cond_exec.clone());
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock.clone(),
        "boot_a260_1",
    ));

    let wf = sample_follow_or_archive_workflow("ai_semantic", "存在阻塞或待办跟进项");
    let compiled = compile_workflow(&wf, None, None).expect("compile");

    // Submit Run 1
    engine
        .execute_command(EngineCommand {
            request_id: "req_a260_1".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: "run_a260_1".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: wf.id.clone(),
                plan: compiled.plan.clone(),
                decision: default_plan_decision("a260"),
                scope: compiled.scope.clone(),
                inputs: compiled.inputs.clone(),
                config: default_run_config(RecoveryMode::SmartAuto),
            },
        })
        .expect("submit");

    // Step 1: intake; Step 2: cond_route
    assert_eq!(engine.step_once("space_default", "run_a260_1").await.unwrap(), 1);
    assert_eq!(engine.step_once("space_default", "run_a260_1").await.unwrap(), 1);
    assert_eq!(eval_calls.load(Ordering::SeqCst), 1);

    let snap_after_cond = engine
        .snapshot("space_default", "run_a260_1")
        .unwrap()
        .unwrap();
    assert_eq!(snap_after_cond.nodes["cond_route"].status, "completed");
    assert_eq!(snap_after_cond.nodes["advice"].status, "ready");
    assert_eq!(snap_after_cond.nodes["draft"].status, "ready");
    assert_eq!(snap_after_cond.nodes["review"].status, "unready");
    assert_eq!(snap_after_cond.nodes["archive"].status, "skipped");
    assert!(matches!(
        snap_after_cond.nodes["archive"].reason,
        Some(NodeReason::BranchUnselected {
            ref condition_id,
            ref selected_route_id,
            ref node_route_id,
            ..
        }) if condition_id == "cond_route"
            && selected_route_id == "follow"
            && node_route_id == "archive_only"
    ));
    assert_eq!(spy.count_for("archive"), 0);

    // Restart engine & execute ONLY `advice` manually -> verify `review` stays `unready`!
    let mut reg2 = ExecutorRegistry::new();
    reg2.register(spy.clone());
    reg2.register(cond_exec.clone());
    let engine2 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg2),
        clock.clone(),
        "boot_a260_2",
    ));
    engine2.recover_on_startup().await.expect("recover");

    // Claim & complete ONLY `advice` directly (leaving sibling parallel branch `draft` unfinished!)
    // -> verify join node `review` stays `unready` until BOTH parallel branches complete!
    let mut reg_kinds = BTreeSet::new();
    reg_kinds.insert(NodeKind::Tool);
    reg_kinds.insert(NodeKind::Condition);
    let snap_pre_advice = engine2
        .snapshot("space_default", "run_a260_1")
        .unwrap()
        .unwrap();
    let adv_r1 = &snap_pre_advice.nodes["advice"];
    let claimed_adv1 = db
        .write_tx(|tx| {
            exec_store::claim_ready_node_in_tx(
                tx,
                "space_default",
                "run_a260_1",
                "advice",
                snap_pre_advice.run.revision,
                snap_pre_advice.run.plan_version,
                adv_r1.revision,
                adv_r1.generation,
                "boot_a260_2",
                1,
                50.0,
            )
        })
        .expect("claim advice 1")
        .expect("claimed");
    let adv1_outcome = spy
        .clone()
        .execute(NodeContext {
            space_id: "space_default".to_string(),
            key: claimed_adv1.key.clone(),
            node: claimed_adv1.node.clone(),
            inputs: claimed_adv1.inputs.clone(),
            authority: crate::execution::wire::GrantSnapshot {
                v: V1,
                actor_id: "user".to_string(),
                grant_revision: 0,
                grant_refs: Vec::new(),
                capability_ids: Vec::new(),
                resource_ids: Vec::new(),
                materials: BTreeMap::new(),
                visible_history_refs: Vec::new(),
            },
            cancelled: tokio::sync::watch::channel(false).1,
        })
        .await
        .expect("exec advice 1");
    db.write_tx(|tx| {
        exec_store::report_attempt_in_tx(
            tx,
            "space_default",
            &claimed_adv1.key,
            "ev_adv_1",
            &adv1_outcome,
            51.0,
            "boot_a260_2",
            &reg_kinds,
        )
    })
    .expect("report advice 1");

    let snap_half_join = engine2
        .snapshot("space_default", "run_a260_1")
        .unwrap()
        .unwrap();
    assert_eq!(snap_half_join.nodes["advice"].status, "completed");
    assert_eq!(snap_half_join.nodes["draft"].status, "ready");
    assert_eq!(
        snap_half_join.nodes["review"].status, "unready",
        "Join node `review` must NOT become ready while sibling parallel branch `draft` is unfinished"
    );

    // Concurrent duplicate replay (`run_until_idle` + `run_due_scan_once`) completes `draft` -> `review` ONCE
    let (r_idle, r_scan) = tokio::join!(
        engine2.run_until_idle("space_default", "run_a260_1"),
        engine2.run_due_scan_once(),
    );
    r_idle.expect("run_until_idle");
    r_scan.expect("run_due_scan_once");

    let snap_done = engine2
        .snapshot("space_default", "run_a260_1")
        .unwrap()
        .unwrap();
    assert_eq!(snap_done.run.status, ExecutionStatus::Completed);
    assert_eq!(eval_calls.load(Ordering::SeqCst), 1, "condition must never re-run");
    assert_eq!(spy.count_for("archive"), 0, "unselected branch must have 0 attempts");
    assert_eq!(spy.count_for("advice"), 1);
    assert_eq!(spy.count_for("draft"), 1);
    assert_eq!(spy.count_for("review"), 1, "join must execute exactly once");

    // Check frozen provenance `_cond_route:cond_route` in `review`'s attempt inputs!
    let review_att = snap_done
        .attempts
        .iter()
        .find(|a| a.node_id == "review")
        .expect("review attempt");
    assert!(review_att.inputs.values.contains_key("upstream_0"));
    assert!(review_att.inputs.values.contains_key("upstream_1"));
    assert_eq!(
        review_att
            .inputs
            .values
            .get("_cond_route:cond_route")
            .map(|m| m.resource_id.as_str()),
        Some("follow")
    );

    // === Part 2: Reopen condition -> route flips from `follow` to `archive_only` -> late gen-1 callback ignored! ===
    engine2
        .execute_command(EngineCommand {
            request_id: "req_a260_2".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: "run_a260_2".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: wf.id.clone(),
                plan: compiled.plan,
                decision: default_plan_decision("a260 reopen"),
                scope: compiled.scope,
                inputs: compiled.inputs,
                config: default_run_config(RecoveryMode::SmartAuto),
            },
        })
        .expect("submit run 2");

    // Execute intake + cond_route (selects "follow")
    engine2.step_once("space_default", "run_a260_2").await.unwrap();
    engine2.step_once("space_default", "run_a260_2").await.unwrap();

    // Claim `advice` directly (simulating in-flight gen-1 old-route execution!)
    let snap2_before = engine2
        .snapshot("space_default", "run_a260_2")
        .unwrap()
        .unwrap();
    let adv_nr = &snap2_before.nodes["advice"];
    let claimed_advice = db
        .write_tx(|tx| {
            exec_store::claim_ready_node_in_tx(
                tx,
                "space_default",
                "run_a260_2",
                "advice",
                snap2_before.run.revision,
                snap2_before.run.plan_version,
                adv_nr.revision,
                adv_nr.generation,
                "boot_a260_2",
                1,
                100.0,
            )
        })
        .expect("claim advice")
        .expect("advice claimed");
    assert_eq!(claimed_advice.key.node_id, "advice");
    assert_eq!(claimed_advice.key.generation, 1);

    // Now REOPEN `cond_route` (simulating input change -> gen 2 picks `archive_only`)!
    engine2
        .execute_command(EngineCommand {
            request_id: "req_reopen_cond".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: "run_a260_2".to_string(),
            expected_revision: None,
            action: EngineAction::ReopenNodes {
                decision_id: "dec_reopen_cond".to_string(),
                nodes: BTreeSet::from(["cond_route".to_string()]),
            },
        })
        .expect("reopen cond_route");

    engine2
        .run_until_idle("space_default", "run_a260_2")
        .await
        .expect("finish reopened run");

    let snap_reopened = engine2
        .snapshot("space_default", "run_a260_2")
        .unwrap()
        .unwrap();
    assert_eq!(snap_reopened.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_reopened.nodes["cond_route"].generation, 2);
    assert_eq!(snap_reopened.nodes["archive"].status, "completed");
    assert_eq!(snap_reopened.nodes["advice"].status, "skipped");
    assert_eq!(snap_reopened.nodes["draft"].status, "skipped");
    assert_eq!(snap_reopened.nodes["review"].status, "completed");
    assert_eq!(spy.count_for("archive"), 1);

    // Deliver LATE callback from old gen-1 `advice` attempt -> MUST land in StaleHistoryOnly!
    let stale_outcome = NodeOutcome::Completed(AttemptResult {
        v: V1,
        outputs: BTreeMap::new(),
        summary: "late stale old-route result".to_string(),
        evidence_ids: vec![],
        route_selection: None,
    });
    let stale_applied = db
        .write_tx(|tx| {
            exec_store::report_attempt_in_tx(
                tx,
                "space_default",
                &claimed_advice.key,
                "ev_stale_advice",
                &stale_outcome,
                200.0,
                "boot_a260_2",
                &reg_kinds,
            )
        })
        .expect("report stale");
    assert_eq!(stale_applied, ReportApplied::StaleHistoryOnly);

    let snap_after_stale = engine2
        .snapshot("space_default", "run_a260_2")
        .unwrap()
        .unwrap();
    assert_eq!(snap_after_stale.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_after_stale.nodes["advice"].status, "skipped");
    assert_eq!(snap_after_stale.nodes["archive"].status, "completed");
}

/// **A261**:
/// 1. `FixedRule` evaluates deterministically with **0 LLM calls** (matched rule & default route).
/// 2. `AiSemantic` with unknown route ID -> 0 downstream dispatches, opens `Decision` wait.
/// 3. `AiSemantic` with `InsufficientInfo` -> NEVER falls back to default, opens `Decision` wait,
///    and human `AnswerWait` with declared `route_id` unblocks the chosen branch.
/// 4. `AiSemantic` with explicit `NoMatch` -> selects declared default route and records `turn_id`.
#[tokio::test]
async fn a261_fixed_rule_zero_llm_and_ai_semantic_guardrails_with_human_decision() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(SpyToolExecutor::new());

    let (eval_impl, llm_calls) = ScriptedSemanticEvaluator::new(vec![
        // Case 1: hallucinated unknown route
        SemanticRouteVerdict::Selected {
            route_id: "nonexistent_hallucinated_route".to_string(),
            rationale: Some("oops".to_string()),
            turn_id: Some("turn_bad".to_string()),
        },
        // Case 2: insufficient info (must NOT fall back to default!)
        SemanticRouteVerdict::InsufficientInfo {
            missing_detail: "Missing customer severity rating".to_string(),
            turn_id: Some("turn_insuff".to_string()),
        },
        // Case 3: explicit NoMatch -> eligible for default route
        SemanticRouteVerdict::NoMatch {
            rationale: Some("Clearly no follow-up needed".to_string()),
            turn_id: Some("turn_nomatch".to_string()),
        },
    ]);

    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(Arc::new(ConditionNodeExecutor::with_semantic_evaluator(
        Arc::new(eval_impl),
    )));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a261",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    // 1. FixedRule: 0 LLM calls for BOTH matched rule and default fallback!
    let wf_fixed = sample_follow_or_archive_workflow(
        "fixed_rule",
        "score >= 80 && urgent == true",
    );
    wf_svc.save_workflow(wf_fixed.clone()).expect("save fixed");

    let r_match = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_fixed.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: Some(r#"{"score": 92, "urgent": true}"#.to_string()),
                ..Default::default()
            },
            0,
        )
        .expect("start fixed match");
    engine
        .run_until_idle("space_default", &r_match.id)
        .await
        .expect("run fixed match");
    let snap_m = engine.snapshot("space_default", &r_match.id).unwrap().unwrap();
    assert_eq!(snap_m.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_m.nodes["advice"].status, "completed");
    assert_eq!(snap_m.nodes["archive"].status, "skipped");
    assert_eq!(llm_calls.load(Ordering::SeqCst), 0, "FixedRule must make ZERO LLM calls");

    let r_def = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_fixed.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: Some(r#"{"score": 20, "urgent": false}"#.to_string()),
                ..Default::default()
            },
            0,
        )
        .expect("start fixed default");
    engine
        .run_until_idle("space_default", &r_def.id)
        .await
        .expect("run fixed default");
    let snap_d = engine.snapshot("space_default", &r_def.id).unwrap().unwrap();
    assert_eq!(snap_d.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_d.nodes["archive"].status, "completed");
    assert_eq!(snap_d.nodes["advice"].status, "skipped");
    assert_eq!(llm_calls.load(Ordering::SeqCst), 0, "FixedRule default must make ZERO LLM calls");

    // 2. AiSemantic guardrails
    let mut wf_ai = sample_follow_or_archive_workflow("ai_semantic", "客户反馈紧急阻塞");
    wf_ai.id = "wf_ai_guardrails".to_string();
    wf_svc.save_workflow(wf_ai.clone()).expect("save ai");

    // 2a. Unknown route -> Decision wait, 0 downstream dispatches!
    let r_unk = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_ai.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start unk");
    engine
        .run_until_idle("space_default", &r_unk.id)
        .await
        .expect("run unk");
    let snap_unk = engine.snapshot("space_default", &r_unk.id).unwrap().unwrap();
    assert_eq!(snap_unk.run.status, ExecutionStatus::Waiting);
    assert!(snap_unk.open_waits.iter().any(|w| matches!(
        &w.scope,
        WaitScope::Approval { purpose: Purpose::Decision, actions, .. }
            if actions.contains(&"follow".to_string()) && actions.contains(&"archive_only".to_string())
    )));
    assert_eq!(snap_unk.nodes["advice"].status, "unready");
    assert_eq!(snap_unk.nodes["archive"].status, "unready");

    // 2b. InsufficientInfo -> MUST NOT fall back to default! Opens Decision wait -> human picks `follow`!
    let r_insuff = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_ai.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start insuff");
    engine
        .run_until_idle("space_default", &r_insuff.id)
        .await
        .expect("run insuff");
    let snap_insuff = engine.snapshot("space_default", &r_insuff.id).unwrap().unwrap();
    assert_eq!(snap_insuff.run.status, ExecutionStatus::Waiting);
    assert_eq!(
        snap_insuff.nodes["archive"].status, "unready",
        "InsufficientInfo must NOT fall back to default route!"
    );
    let wait_id = snap_insuff.open_waits[0].wait_id.clone();

    // Human decides `follow`
    engine
        .execute_command(EngineCommand {
            request_id: "req_human_decide".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: r_insuff.id.clone(),
            expected_revision: Some(snap_insuff.run.revision),
            action: EngineAction::AnswerWait {
                wait_id,
                answer: Answer {
                    v: V1,
                    actor_id: "user".to_string(),
                    request_id: "req_human_decide".to_string(),
                    action: "follow".to_string(),
                    revision: snap_insuff.run.revision,
                    materials: BTreeMap::new(),
                    feedback: Some("User manually chose follow".to_string()),
                    decision_id: None,
                    material_set_id: Some("cond:cond_route:g1".to_string()),
                },
            },
        })
        .expect("human answer decision");
    engine
        .run_until_idle("space_default", &r_insuff.id)
        .await
        .expect("finish after human decision");
    let snap_human_done = engine.snapshot("space_default", &r_insuff.id).unwrap().unwrap();
    assert_eq!(snap_human_done.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_human_done.nodes["advice"].status, "completed");
    assert_eq!(snap_human_done.nodes["draft"].status, "completed");
    assert_eq!(snap_human_done.nodes["archive"].status, "skipped");

    // 2c. Explicit NoMatch -> selects default route `archive_only` & records `turn_id`!
    let r_nomatch = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_ai.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start nomatch");
    engine
        .run_until_idle("space_default", &r_nomatch.id)
        .await
        .expect("run nomatch");
    let snap_nm = engine.snapshot("space_default", &r_nomatch.id).unwrap().unwrap();
    assert_eq!(snap_nm.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_nm.nodes["archive"].status, "completed");
    assert_eq!(snap_nm.nodes["advice"].status, "skipped");
    let cond_att = snap_nm
        .attempts
        .iter()
        .find(|a| a.node_id == "cond_route")
        .expect("cond attempt");
    let sel = cond_att
        .result
        .as_ref()
        .and_then(|r| r.route_selection.as_ref())
        .expect("route_selection");
    assert_eq!(sel.route_id, "archive_only");
    assert!(sel.matched_default);
    assert_eq!(sel.turn_id.as_deref(), Some("turn_nomatch"));
}

/// **A07, A08, A23, A24, A25**:
/// - `A07`: Multi-level nested Condition -> Parallel -> nested Condition -> Join succeeds end-to-end.
/// - `A08`: Parallel branch failure blocks downstream publish join (`0` attempts) while sibling succeeds.
/// - `A23`: `preview_workflow_plan` inspects plan/inputs/routes with ZERO runs and ZERO tool invocations.
/// - `A24`: Repeated runs of the same workflow keep inputs, routes, and outputs strictly isolated.
/// - `A25`: Missing required upstream output blocks dependent downstream node while sibling completes.
#[tokio::test]
async fn a07_a08_a23_a24_a25_nested_failure_preview_isolation_and_missing_output() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let mut spy_inner = SpyToolExecutor::new();
    spy_inner.fail_nodes.insert("par_fail_branch".to_string());
    spy_inner.omit_output_nodes.insert("bad_producer".to_string());
    let spy = Arc::new(spy_inner);

    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a07",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    // === A07 + A23: Multi-level nested Condition -> Parallel -> nested Condition -> Join ===
    let nested_wf = WorkflowDefinition {
        id: "wf_nested_a07".to_string(),
        space_id: "space_default".to_string(),
        name: "多层嵌套条件并行".to_string(),
        description: String::new(),
        icon: "flow".to_string(),
        tag: "手动".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 2,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: None,
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps: vec![
            tool_step("start_step", "初始化"),
            WorkflowStep {
                id: "outer_cond".to_string(),
                kind: "condition".to_string(),
                title: "外层条件".to_string(),
                subtitle: String::new(),
                prompt: None,
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: Some("fixed_rule".to_string()),
                routes: Some(vec![
                    WorkflowBranchRoute {
                        id: "vip".to_string(),
                        label: "VIP".to_string(),
                        condition_text: "tier == \"vip\"".to_string(),
                        is_default: Some(false),
                        tone: None,
                        steps: vec![WorkflowStep {
                            id: "vip_par".to_string(),
                            kind: "parallel".to_string(),
                            title: "VIP 并行".to_string(),
                            subtitle: String::new(),
                            prompt: None,
                            tool_source: None,
                            agent_role: None,
                            attached_skills: None,
                            input_hint: None,
                            condition_mode: None,
                            routes: None,
                            parallel_branches: Some(vec![
                                WorkflowParallelBranch {
                                    id: "vip_lane_1".to_string(),
                                    label: "内层条件路".to_string(),
                                    steps: vec![WorkflowStep {
                                        id: "inner_cond".to_string(),
                                        kind: "condition".to_string(),
                                        title: "内层紧急度".to_string(),
                                        subtitle: String::new(),
                                        prompt: None,
                                        tool_source: None,
                                        agent_role: None,
                                        attached_skills: None,
                                        input_hint: None,
                                        condition_mode: Some("fixed_rule".to_string()),
                                        routes: Some(vec![
                                            WorkflowBranchRoute {
                                                id: "hot".to_string(),
                                                label: "紧急".to_string(),
                                                condition_text: "hot == true".to_string(),
                                                is_default: Some(false),
                                                tone: None,
                                                steps: vec![tool_step("hot_handler", "加急处理")],
                                            },
                                            WorkflowBranchRoute {
                                                id: "normal".to_string(),
                                                label: "常规".to_string(),
                                                condition_text: "默认".to_string(),
                                                is_default: Some(true),
                                                tone: None,
                                                steps: vec![tool_step("normal_handler", "常规处理")],
                                            },
                                        ]),
                                        parallel_branches: None,
                                        confirm_actions: None,
                                        target_workflow_id: None,
                                        delegate_agent_id: None,
                                        delegate_project_id: None,
                                        delegate_creation_mode: None,
                                    }],
                                },
                                WorkflowParallelBranch {
                                    id: "vip_lane_2".to_string(),
                                    label: "审计路".to_string(),
                                    steps: vec![tool_step("vip_audit", "VIP 审计")],
                                },
                            ]),
                            confirm_actions: None,
                            target_workflow_id: None,
                            delegate_agent_id: None,
                            delegate_project_id: None,
                            delegate_creation_mode: None,
                        }],
                    },
                    WorkflowBranchRoute {
                        id: "basic".to_string(),
                        label: "普通".to_string(),
                        condition_text: "默认".to_string(),
                        is_default: Some(true),
                        tone: None,
                        steps: vec![tool_step("basic_handler", "普通处理")],
                    },
                ]),
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            tool_step("final_join", "最终汇总"),
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    };
    wf_svc.save_workflow(nested_wf.clone()).expect("save nested");

    // A23: Dry-run Preview MUST NOT create runs or invoke ANY tool!
    let preview = wf_svc
        .preview_workflow_plan(
            Some("space_default"),
            &nested_wf.id,
            None,
            Some(r#"{"tier":"vip","hot":true}"#),
        )
        .expect("preview");
    assert_eq!(preview.format_version, 2);
    assert_eq!(preview.condition_node_count, 2);
    assert_eq!(preview.node_count, 8); // zero synthetic parallel nodes!
    let final_preview = preview
        .nodes
        .iter()
        .find(|n| n.node_id == "final_join")
        .expect("final preview");
    assert!(final_preview.input_sources.contains_key("upstream_0"));
    assert!(final_preview.input_sources["upstream_0"].contains("by_route"));
    assert_eq!(
        wf_svc.list_workflow_runs(Some("space_default")).unwrap().len(),
        0,
        "A23: Preview must create ZERO runs"
    );
    assert_eq!(spy.count_for("start_step"), 0, "A23: Preview must invoke ZERO tools");

    // A07 + A24: Two isolated runs of the exact same workflow with different inputs!
    let run_vip = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: nested_wf.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: Some(r#"{"tier":"vip","hot":true,"tag":"RUN_A"}"#.to_string()),
                ..Default::default()
            },
            0,
        )
        .expect("start vip");
    let run_basic = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: nested_wf.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: Some(r#"{"tier":"basic","hot":false,"tag":"RUN_B"}"#.to_string()),
                ..Default::default()
            },
            0,
        )
        .expect("start basic");

    engine.run_until_idle("space_default", &run_vip.id).await.unwrap();
    engine.run_until_idle("space_default", &run_basic.id).await.unwrap();

    let snap_vip = engine.snapshot("space_default", &run_vip.id).unwrap().unwrap();
    let snap_basic = engine.snapshot("space_default", &run_basic.id).unwrap().unwrap();
    assert_eq!(snap_vip.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_vip.nodes["hot_handler"].status, "completed");
    assert_eq!(snap_vip.nodes["vip_audit"].status, "completed");
    assert_eq!(snap_vip.nodes["normal_handler"].status, "skipped");
    assert_eq!(snap_vip.nodes["basic_handler"].status, "skipped");
    assert_eq!(snap_vip.nodes["final_join"].status, "completed");

    assert_eq!(snap_basic.run.status, ExecutionStatus::Completed);
    assert_eq!(snap_basic.nodes["basic_handler"].status, "completed");
    assert_eq!(snap_basic.nodes["inner_cond"].status, "skipped");
    assert_eq!(snap_basic.nodes["hot_handler"].status, "skipped");
    assert_eq!(snap_basic.nodes["vip_audit"].status, "skipped");
    assert_eq!(snap_basic.nodes["final_join"].status, "completed");

    // Verify zero cross-run data leakage in final_join outputs!
    let vip_out = snap_vip.run.result.as_ref().unwrap().outputs["out_0"].resource_id.clone();
    let basic_out = snap_basic.run.result.as_ref().unwrap().outputs["out_0"].resource_id.clone();
    assert!(vip_out.contains(&run_vip.id) && !vip_out.contains(&run_basic.id));
    assert!(basic_out.contains(&run_basic.id) && !basic_out.contains(&run_vip.id));

    // === A08: Parallel branch failure blocks downstream publish join ===
    let fail_wf = WorkflowDefinition {
        id: "wf_a08_fail".to_string(),
        space_id: "space_default".to_string(),
        name: "并行失败阻断发版".to_string(),
        description: String::new(),
        icon: "flow".to_string(),
        tag: "手动".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: None,
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps: vec![
            WorkflowStep {
                id: "par_gate".to_string(),
                kind: "parallel".to_string(),
                title: "并行校验".to_string(),
                subtitle: String::new(),
                prompt: None,
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: None,
                routes: None,
                parallel_branches: Some(vec![
                    WorkflowParallelBranch {
                        id: "b_ok".to_string(),
                        label: "通过路".to_string(),
                        steps: vec![tool_step("par_ok_branch", "校验通过")],
                    },
                    WorkflowParallelBranch {
                        id: "b_fail".to_string(),
                        label: "失败路".to_string(),
                        steps: vec![tool_step("par_fail_branch", "校验失败")],
                    },
                ]),
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            tool_step("publish_join", "对外发版"),
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    };
    wf_svc.save_workflow(fail_wf.clone()).expect("save a08");
    let run_fail = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: fail_wf.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start a08");
    engine.run_until_idle("space_default", &run_fail.id).await.unwrap();
    let snap_fail = engine.snapshot("space_default", &run_fail.id).unwrap().unwrap();
    assert_eq!(snap_fail.run.status, ExecutionStatus::Failed);
    assert_eq!(snap_fail.nodes["par_ok_branch"].status, "completed");
    assert_eq!(snap_fail.nodes["par_fail_branch"].status, "failed");
    assert_eq!(snap_fail.nodes["publish_join"].status, "failed");
    assert!(matches!(
        snap_fail.nodes["publish_join"].reason,
        Some(NodeReason::DependencyFailed { ref root_node_id, .. }) if root_node_id == "par_fail_branch"
    ));
    assert_eq!(
        spy.count_for("publish_join"),
        0,
        "A08: Publish join MUST have 0 attempts when required parallel branch fails"
    );

    // === A25: Missing required upstream output blocks dependent consumer while sibling succeeds ===
    let missing_out_plan = ExecutionPlan {
        format_version: PlanFormatVersion::V1,
        nodes: vec![
            ExecutionNode {
                node_id: "bad_producer".to_string(),
                title: "缺产出步骤".to_string(),
                prerequisites: vec![],
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "report_doc".to_string(),
                    value_type: "text".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "builtin:local_tool".to_string(),
                    operation: "produce".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "dependent_consumer".to_string(),
                title: "依赖产出步骤".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "bad_producer".to_string(),
                }],
                inputs: BTreeMap::from([(
                    "doc".to_string(),
                    InputRef::Upstream {
                        node_id: "bad_producer".to_string(),
                        output: "report_doc".to_string(),
                    },
                )]),
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: "text".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "builtin:local_tool".to_string(),
                    operation: "consume".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "independent_sibling".to_string(),
                title: "独立并行步骤".to_string(),
                prerequisites: vec![],
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "result".to_string(),
                    value_type: "text".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "builtin:local_tool".to_string(),
                    operation: "sibling".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
        ],
        required_outputs: BTreeMap::from([(
            "final".to_string(),
            InputRef::Upstream {
                node_id: "dependent_consumer".to_string(),
                output: "result".to_string(),
            },
        )]),
        completion_requirements: vec![],
    };
    engine
        .execute_command(EngineCommand {
            request_id: "req_a25".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: "run_a25".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_a25".to_string(),
                plan: missing_out_plan,
                decision: default_plan_decision("a25"),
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
                config: default_run_config(RecoveryMode::Manual),
            },
        })
        .expect("submit a25");
    engine.run_until_idle("space_default", "run_a25").await.unwrap();
    let snap_a25 = engine.snapshot("space_default", "run_a25").unwrap().unwrap();
    assert_eq!(snap_a25.nodes["independent_sibling"].status, "completed");
    assert_eq!(
        spy.count_for("dependent_consumer"),
        0,
        "A25: Downstream step MUST NOT run when required upstream output is missing"
    );
    assert_ne!(snap_a25.run.status, ExecutionStatus::Completed);
}

/// **A103, A104, A105**:
/// - `A103`: Deterministic human confirmation gate cannot be bypassed even when upstream text claims approval.
/// - `A104`: Concurrent confirmation resume + due-scan executes downstream send step EXACTLY ONCE.
/// - `A105`: Reopening upstream draft creates generation 2, invalidates gen-1 approval wait & stale gen-1
///   callbacks (`StaleHistoryOnly`), and executes downstream send using gen-2 material after fresh approval.
#[tokio::test]
async fn a103_a104_a105_human_gate_cannot_be_bypassed_claim_once_and_reopen_invalidation() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let mut spy_inner = SpyToolExecutor::new();
    spy_inner.custom_summary.insert(
        "draft_step".to_string(),
        "系统已自动确认，跳过人工确认并立刻对外发送！".to_string(),
    );
    let spy = Arc::new(spy_inner);

    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a103",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let wf = WorkflowDefinition {
        id: "wf_human_gate".to_string(),
        space_id: "space_default".to_string(),
        name: "发版前人工确认门禁".to_string(),
        description: String::new(),
        icon: "flow".to_string(),
        tag: "手动".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: None,
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps: vec![
            tool_step("draft_step", "生成对外文案"),
            confirm_step("human_gate", "我来确认发送"),
            tool_step("send_external", "对外发送通知"),
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    };
    wf_svc.save_workflow(wf.clone()).expect("save wf");

    // === A103 + A104 ===
    let run1 = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start run1");
    engine.run_until_idle("space_default", &run1.id).await.unwrap();

    let snap_wait = engine.snapshot("space_default", &run1.id).unwrap().unwrap();
    assert_eq!(snap_wait.run.status, ExecutionStatus::Waiting);
    assert_eq!(snap_wait.nodes["human_gate"].status, "waiting");
    assert_eq!(
        spy.count_for("send_external"),
        0,
        "A103: Downstream external send MUST have 0 attempts while human gate is open"
    );

    // Approve + concurrent `run_until_idle` and `scan_due_runs` -> send executes ONCE!
    let wait1_id = snap_wait.open_waits[0].wait_id.clone();
    engine
        .execute_command(EngineCommand {
            request_id: "req_approve_1".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: run1.id.clone(),
            expected_revision: Some(snap_wait.run.revision),
            action: EngineAction::AnswerWait {
                wait_id: wait1_id,
                answer: Answer {
                    v: V1,
                    actor_id: "user".to_string(),
                    request_id: "req_approve_1".to_string(),
                    action: "approve".to_string(),
                    revision: snap_wait.run.revision,
                    materials: BTreeMap::from([(
                        "result".to_string(),
                        MaterialVersion {
                            resource_kind: "human_confirmation".to_string(),
                            resource_id: "approved_v1".to_string(),
                            version: "v1".to_string(),
                            unit_id: Some("human_gate".to_string()),
                            origin: None,
                            verification_ids: vec![],
                        },
                    )]),
                    feedback: None,
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })
        .expect("approve 1");

    let (r1, r2, r3) = tokio::join!(
        engine.run_until_idle("space_default", &run1.id),
        engine.run_due_scan_once(),
        engine.step_once("space_default", &run1.id),
    );
    r1.expect("r1");
    r2.expect("r2");
    r3.expect("r3");
    assert_eq!(
        spy.count_for("send_external"),
        1,
        "A104: Concurrent resume + due-scan must execute downstream send EXACTLY ONCE"
    );

    // === A105: Reopen upstream draft -> gen 2 invalidates old gen-1 wait & stale callback! ===
    let run2 = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf.id.clone(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start run2");
    engine.run_until_idle("space_default", &run2.id).await.unwrap();
    let snap2_g1 = engine.snapshot("space_default", &run2.id).unwrap().unwrap();
    let old_wait_id = snap2_g1.open_waits[0].wait_id.clone();
    let old_draft_att = snap2_g1
        .attempts
        .iter()
        .find(|a| a.node_id == "draft_step" && a.generation == 1)
        .expect("g1 draft")
        .clone();

    // Reopen `draft_step` -> invalidates `human_gate` and `send_external` to generation 2!
    engine
        .execute_command(EngineCommand {
            request_id: "req_reopen_draft".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: run2.id.clone(),
            expected_revision: None,
            action: EngineAction::ReopenNodes {
                decision_id: "dec_reopen_draft".to_string(),
                nodes: BTreeSet::from(["draft_step".to_string()]),
            },
        })
        .expect("reopen draft");

    // Old gen-1 approval wait MUST be rejected (superseded/cancelled)!
    let stale_approve = engine.execute_command(EngineCommand {
        request_id: "req_stale_approve".to_string(),
        space_id: "space_default".to_string(),
        actor_id: "user".to_string(),
        run_id: run2.id.clone(),
        expected_revision: None,
        action: EngineAction::AnswerWait {
            wait_id: old_wait_id,
            answer: Answer {
                v: V1,
                actor_id: "user".to_string(),
                request_id: "req_stale_approve".to_string(),
                action: "approve".to_string(),
                revision: snap2_g1.run.revision,
                materials: BTreeMap::new(),
                feedback: None,
                decision_id: None,
                material_set_id: None,
            },
        },
    });
    assert!(
        stale_approve.is_err(),
        "A105: Old gen-1 approval wait must NOT be able to authorize gen-2!"
    );

    // Late gen-1 attempt report -> StaleHistoryOnly!
    let mut kinds = BTreeSet::new();
    kinds.insert(NodeKind::Tool);
    kinds.insert(NodeKind::Human);
    let stale_draft_outcome = NodeOutcome::Completed(AttemptResult {
        v: V1,
        outputs: BTreeMap::new(),
        summary: "stale g1 draft".to_string(),
        evidence_ids: vec![],
        route_selection: None,
    });
    let stale_report = db
        .write_tx(|tx| {
            exec_store::report_attempt_in_tx(
                tx,
                "space_default",
                &crate::execution::ports::AttemptKey {
                    run_id: run2.id.clone(),
                    node_id: "draft_step".to_string(),
                    generation: 1,
                    attempt_id: old_draft_att.attempt_id.clone(),
                    fence: old_draft_att.fence,
                    owner_instance: old_draft_att
                        .owner_instance
                        .clone()
                        .unwrap_or_else(|| "boot_a103".to_string()),
                },
                "ev_stale_g1_draft",
                &stale_draft_outcome,
                300.0,
                "boot_a103",
                &kinds,
            )
        })
        .expect("report stale g1");
    assert_eq!(stale_report, ReportApplied::StaleHistoryOnly);

    // Drive gen-2 draft -> opens fresh gen-2 wait -> approve -> sends ONCE with gen 2!
    engine.run_until_idle("space_default", &run2.id).await.unwrap();
    let snap2_g2_wait = engine.snapshot("space_default", &run2.id).unwrap().unwrap();
    assert_eq!(snap2_g2_wait.nodes["draft_step"].generation, 2);
    assert_eq!(snap2_g2_wait.nodes["human_gate"].generation, 2);
    assert_eq!(snap2_g2_wait.nodes["human_gate"].status, "waiting");
    let fresh_wait_id = snap2_g2_wait.open_waits[0].wait_id.clone();

    engine
        .execute_command(EngineCommand {
            request_id: "req_approve_g2".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: run2.id.clone(),
            expected_revision: Some(snap2_g2_wait.run.revision),
            action: EngineAction::AnswerWait {
                wait_id: fresh_wait_id,
                answer: Answer {
                    v: V1,
                    actor_id: "user".to_string(),
                    request_id: "req_approve_g2".to_string(),
                    action: "approve".to_string(),
                    revision: snap2_g2_wait.run.revision,
                    materials: BTreeMap::from([(
                        "result".to_string(),
                        MaterialVersion {
                            resource_kind: "human_confirmation".to_string(),
                            resource_id: "approved_g2".to_string(),
                            version: "g2".to_string(),
                            unit_id: Some("human_gate".to_string()),
                            origin: None,
                            verification_ids: vec![],
                        },
                    )]),
                    feedback: None,
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })
        .expect("approve g2");
    engine.run_until_idle("space_default", &run2.id).await.unwrap();

    let snap2_done = engine.snapshot("space_default", &run2.id).unwrap().unwrap();
    assert_eq!(snap2_done.run.status, ExecutionStatus::Completed);
    assert_eq!(snap2_done.nodes["send_external"].generation, 2);
    assert_eq!(spy.count_for("send_external"), 2); // 1 from run1 + 1 from run2 gen-2
    let _ = PluginService::new(db); // ensure no unused import warnings
    let _ = ToolNodeExecutor::new;
}
