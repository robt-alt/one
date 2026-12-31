use futures_util::future::BoxFuture;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    Clock, EngineAction, EngineCommand, ExecutorRegistry, NodeContext, NodeExecutor, NodeKind,
    NodeObservation, NodeOutcome, Probe,
};
use crate::execution::store;
use crate::execution::wire::{
    AgentSpec, Answer, Assignment, AttemptResult, ConfigSource, ExecutionNode, ExecutionPlan,
    ExecutionStatus, Failure, HumanSpec, InputRef, Inputs, MaterialVersion, NodeSpec, Observed,
    OutputOrigin, OutputSpec, PauseMode, PauseSource, PauseTarget, PlanDecision, Purpose, Recovery,
    RecoveryMode, Requirement, RunConfig, RunScope, ToolSpec, WaitScope, V1,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;

struct FakeClock {
    secs: Mutex<f64>,
}

impl FakeClock {
    fn new(start: f64) -> Self {
        Self {
            secs: Mutex::new(start),
        }
    }

    fn advance(&self, delta: f64) {
        *self.secs.lock().unwrap() += delta;
    }
}

impl Clock for FakeClock {
    fn unix_seconds(&self) -> f64 {
        *self.secs.lock().unwrap()
    }

    fn elapsed(&self) -> Duration {
        Duration::from_secs(0)
    }
}

struct MockToolExecutor {
    calls: Arc<AtomicUsize>,
    fail_nodes: BTreeSet<String>,
}

impl MockToolExecutor {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            fail_nodes: BTreeSet::new(),
        }
    }

    fn failing(nodes: &[&str]) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            fail_nodes: nodes.iter().map(|s| s.to_string()).collect(),
        }
    }
}

impl NodeExecutor for MockToolExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_nodes.contains(&ctx.node.node_id) {
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "mock.tool_failed".to_string(),
                    detail: Some(format!("forced failure on {}", ctx.node.node_id)),
                    evidence_ids: Vec::new(),
                }));
            }
            let mut outputs = BTreeMap::new();
            for spec in &ctx.node.outputs {
                outputs.insert(
                    spec.name.clone(),
                    MaterialVersion {
                        resource_kind: "artifact".to_string(),
                        resource_id: format!("{}:{}", ctx.node.node_id, spec.name),
                        version: format!("g{}:{}", ctx.key.generation, ctx.key.attempt_id),
                        unit_id: None,
                        origin: Some(OutputOrigin {
                            run_id: ctx.key.run_id.clone(),
                            node_id: ctx.node.node_id.clone(),
                            generation: ctx.key.generation,
                            attempt_id: ctx.key.attempt_id.clone(),
                            output: spec.name.clone(),
                        }),
                        verification_ids: Vec::new(),
                    },
                );
            }
            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary: format!("tool {} ok", ctx.node.node_id),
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

struct MockHumanExecutor;

impl NodeExecutor for MockHumanExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Human
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let actions = match &ctx.node.spec {
                NodeSpec::Human(h) => h.actions.clone(),
                _ => vec!["approve".to_string(), "reject".to_string()],
            };
            Ok(NodeOutcome::Waiting(WaitScope::Approval {
                v: V1,
                purpose: Purpose::Decision,
                actor_ids: vec!["user_1".to_string()],
                actions,
                node_ids: vec![ctx.node.node_id.clone()],
                materials: ctx.inputs.values.clone(),
                round_id: None,
                material_set_id: Some("ms_1".to_string()),
            }))
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::InFlight,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}

fn tool_node(
    id: &str,
    prereqs: Vec<Requirement>,
    inputs: BTreeMap<String, InputRef>,
    out_name: &str,
) -> ExecutionNode {
    ExecutionNode {
        node_id: id.to_string(),
        title: format!("Tool {id}"),
        prerequisites: prereqs,
        inputs,
        outputs: vec![OutputSpec {
            name: out_name.to_string(),
            value_type: "text".to_string(),
        }],
        spec: NodeSpec::Tool(ToolSpec {
            capability_id: "cap.demo".to_string(),
            operation: "run".to_string(),
            contract_version: "1".to_string(),
        }),
    }
}

fn human_node(id: &str, prereqs: Vec<Requirement>) -> ExecutionNode {
    ExecutionNode {
        node_id: id.to_string(),
        title: format!("Human {id}"),
        prerequisites: prereqs,
        inputs: BTreeMap::new(),
        outputs: vec![OutputSpec {
            name: "approval".to_string(),
            value_type: "decision".to_string(),
        }],
        spec: NodeSpec::Human(HumanSpec {
            purpose: Purpose::Decision,
            assignee: "user_1".to_string(),
            actions: vec!["approve".to_string(), "reject".to_string()],
            material_scope: vec!["approval".to_string()],
        }),
    }
}

fn agent_node(id: &str) -> ExecutionNode {
    ExecutionNode {
        node_id: id.to_string(),
        title: format!("Agent {id}"),
        prerequisites: Vec::new(),
        inputs: BTreeMap::new(),
        outputs: vec![OutputSpec {
            name: "report".to_string(),
            value_type: "markdown".to_string(),
        }],
        spec: NodeSpec::Agent(AgentSpec {
            assignment: Assignment::Existing {
                agent_id: "ag_1".to_string(),
            },
            responsibility: "analyze".to_string(),
            brief: "Analyze inputs".to_string(),
            material_scope: Vec::new(),
            capabilities: Vec::new(),
        }),
    }
}

fn base_decision() -> PlanDecision {
    PlanDecision {
        v: V1,
        actor_id: "user_1".to_string(),
        source_ref: "test:1".to_string(),
        reason: "initial".to_string(),
        changed_nodes: Vec::new(),
        invalidated_nodes: Vec::new(),
        retained_attempts: BTreeMap::new(),
        approval_ref: None,
    }
}

fn base_scope() -> RunScope {
    RunScope {
        v: V1,
        start_nodes: Vec::new(),
        end_nodes: Vec::new(),
        allowed_nodes: BTreeSet::new(),
        replacements: BTreeMap::new(),
        approval_refs: Vec::new(),
    }
}

fn base_inputs() -> Inputs {
    Inputs {
        v: V1,
        values: BTreeMap::new(),
        initial_values: None,
    }
}

fn config_with_mode(mode: RecoveryMode) -> RunConfig {
    RunConfig {
        v: V1,
        recovery: Recovery {
            source: ConfigSource::Global,
            mode,
        },
        workflow: None,
        max_total_reopens: Some(6),
        max_repairs_per_run: Some(3),
    }
}

#[tokio::test]
async fn a214_block_a_parallel_join_and_human_gate_with_zero_work_tables() {
    // Standalone Block A database with ZERO work_orders / work_units tables!
    let db = Database::open_block_a_only(None).unwrap();
    let clock = Arc::new(FakeClock::new(1000.0));
    let tool = Arc::new(MockToolExecutor::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(tool.clone());
    reg.register(Arc::new(MockHumanExecutor));
    let engine = ExecutionEngine::new(db, Arc::new(reg), clock.clone(), "boot_1");

    // DAG: A (Human) || B (Tool) -> C (Tool needing both A.approval & B.out_b)
    let mut c_inputs = BTreeMap::new();
    c_inputs.insert(
        "from_b".to_string(),
        InputRef::Upstream {
            node_id: "B".to_string(),
            output: "out_b".to_string(),
        },
    );
    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![
            human_node("A", vec![]),
            tool_node("B", vec![], BTreeMap::new(), "out_b"),
            tool_node(
                "C",
                vec![
                    Requirement::Approved {
                        node_id: "A".to_string(),
                        material_scope: vec!["approval".to_string()],
                    },
                    Requirement::Succeeded {
                        node_id: "B".to_string(),
                    },
                ],
                c_inputs,
                "out_c",
            ),
        ],
        required_outputs: BTreeMap::from([(
            "final".to_string(),
            InputRef::Upstream {
                node_id: "C".to_string(),
                output: "out_c".to_string(),
            },
        )]),
        completion_requirements: Vec::new(),
    };

    engine
        .execute_command(EngineCommand {
            request_id: "req_submit".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_1".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_1".to_string(),
                plan,
                decision: base_decision(),
                scope: base_scope(),
                inputs: base_inputs(),
                config: config_with_mode(RecoveryMode::SmartAuto),
            },
        })
        .unwrap();

    // First wave: B completes independently while A enters waiting (human approval), C stays unready.
    let snap = engine.run_until_idle("sp_1", "run_1").await.unwrap();
    assert_eq!(snap.run.status, ExecutionStatus::Waiting);
    assert_eq!(snap.nodes["A"].status, "waiting");
    assert_eq!(snap.nodes["B"].status, "completed");
    assert_eq!(snap.nodes["C"].status, "unready");
    assert_eq!(snap.open_waits.len(), 1);
    let wait_id = snap.open_waits[0].wait_id.clone();

    // A270: Cross-space snapshot and answer_wait are invisible / rejected!
    assert!(engine.snapshot("sp_other", "run_1").unwrap().is_none());
    assert!(engine
        .execute_command(EngineCommand {
            request_id: "req_cross_space".to_string(),
            space_id: "sp_other".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_1".to_string(),
            expected_revision: None,
            action: EngineAction::AnswerWait {
                wait_id: wait_id.clone(),
                answer: Answer {
                    v: V1,
                    actor_id: "user_1".to_string(),
                    request_id: "req_cross_space".to_string(),
                    action: "approve".to_string(),
                    revision: 1,
                    materials: BTreeMap::new(),
                    feedback: None,
                    decision_id: None,
                    material_set_id: Some("ms_1".to_string()),
                },
            },
        })
        .is_err());

    // A249: Pause then resume while A is waiting for approval -> A MUST remain waiting!
    engine
        .execute_command(EngineCommand {
            request_id: "req_pause".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_1".to_string(),
            expected_revision: None,
            action: EngineAction::Pause(PauseSource {
                v: V1,
                pause_id: "p_1".to_string(),
                target: PauseTarget::Run {
                    run_id: "run_1".to_string(),
                },
                mode: PauseMode::Graceful,
            }),
        })
        .unwrap();
    assert_eq!(
        engine.snapshot("sp_1", "run_1").unwrap().unwrap().run.status,
        ExecutionStatus::Paused
    );
    engine
        .execute_command(EngineCommand {
            request_id: "req_resume".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_1".to_string(),
            expected_revision: None,
            action: EngineAction::Resume {
                pause_id: "p_1".to_string(),
            },
        })
        .unwrap();
    let resumed = engine.snapshot("sp_1", "run_1").unwrap().unwrap();
    assert_eq!(resumed.run.status, ExecutionStatus::Waiting);
    assert_eq!(resumed.open_waits.len(), 1);

    // Approve A -> C becomes ready and runs ONCE -> Run reaches Completed with required output!
    engine
        .execute_command(EngineCommand {
            request_id: "req_approve".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_1".to_string(),
            expected_revision: None,
            action: EngineAction::AnswerWait {
                wait_id,
                answer: Answer {
                    v: V1,
                    actor_id: "user_1".to_string(),
                    request_id: "req_approve".to_string(),
                    action: "approve".to_string(),
                    revision: 1,
                    materials: BTreeMap::new(),
                    feedback: Some("looks good".to_string()),
                    decision_id: None,
                    material_set_id: Some("ms_1".to_string()),
                },
            },
        })
        .unwrap();

    let done = engine.run_until_idle("sp_1", "run_1").await.unwrap();
    assert_eq!(done.run.status, ExecutionStatus::Completed);
    assert_eq!(done.nodes["C"].status, "completed");
    assert!(done.run.result.as_ref().unwrap().outputs.contains_key("final"));
    assert_eq!(tool.calls.load(Ordering::SeqCst), 2, "B and C each executed once");
}

#[tokio::test]
async fn t_p0_01_repeated_crash_manual_recovery_reopens_fresh_wait_id() {
    let db = Database::open_block_a_only(None).unwrap();
    let clock = Arc::new(FakeClock::new(2000.0));
    let tool = Arc::new(MockToolExecutor::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(tool.clone());
    let reg = Arc::new(reg);

    // Boot 1 submits a Manual-recovery plan and "crashes" BEFORE claiming node A!
    let engine_b1 = ExecutionEngine::new(db.clone(), reg.clone(), clock.clone(), "boot_1");
    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![tool_node("A", vec![], BTreeMap::new(), "out_a")],
        required_outputs: BTreeMap::new(),
        completion_requirements: Vec::new(),
    };
    engine_b1
        .execute_command(EngineCommand {
            request_id: "req_manual".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_manual".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_m".to_string(),
                plan,
                decision: base_decision(),
                scope: base_scope(),
                inputs: base_inputs(),
                config: config_with_mode(RecoveryMode::Manual),
            },
        })
        .unwrap();

    // Boot 2 starts up and detects boot_1's between-step ready node -> opens interruption wait #1
    clock.advance(5.0);
    let engine_b2 = ExecutionEngine::new(db.clone(), reg.clone(), clock.clone(), "boot_2");
    let rec1 = engine_b2.recover_on_startup().await.unwrap();
    assert_eq!(rec1.manual_interruption_waits.len(), 1);
    let wait_1 = rec1.manual_interruption_waits[0].clone();

    // While manual wait #1 is open, step_once MUST claim 0 nodes!
    assert_eq!(engine_b2.step_once("sp_1", "run_manual").await.unwrap(), 0);
    assert_eq!(tool.calls.load(Ordering::SeqCst), 0);

    // User clicks "continue_run" on wait #1 -> hands over dispatch_boot to boot_2
    engine_b2
        .execute_command(EngineCommand {
            request_id: "req_cont_1".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_manual".to_string(),
            expected_revision: None,
            action: EngineAction::AnswerWait {
                wait_id: wait_1.clone(),
                answer: Answer {
                    v: V1,
                    actor_id: "user_1".to_string(),
                    request_id: "req_cont_1".to_string(),
                    action: "continue_run".to_string(),
                    revision: 1,
                    materials: BTreeMap::new(),
                    feedback: None,
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })
        .unwrap();

    // Boot 2 ALSO crashes BEFORE claiming node A! Boot 3 starts up (T-P0-01 repeated crash!).
    clock.advance(5.0);
    let engine_b3 = ExecutionEngine::new(db.clone(), reg.clone(), clock.clone(), "boot_3");
    let rec2 = engine_b3.recover_on_startup().await.unwrap();
    assert_eq!(rec2.manual_interruption_waits.len(), 1);
    let wait_2 = rec2.manual_interruption_waits[0].clone();
    assert_ne!(wait_1, wait_2, "second crash must produce a fresh wait_id");

    // Stale answer on wait_1 fails; answering wait_2 unblocks and finishes run cleanly!
    assert_eq!(engine_b3.step_once("sp_1", "run_manual").await.unwrap(), 0);
    engine_b3
        .execute_command(EngineCommand {
            request_id: "req_cont_2".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_manual".to_string(),
            expected_revision: None,
            action: EngineAction::AnswerWait {
                wait_id: wait_2,
                answer: Answer {
                    v: V1,
                    actor_id: "user_1".to_string(),
                    request_id: "req_cont_2".to_string(),
                    action: "continue_run".to_string(),
                    revision: 2,
                    materials: BTreeMap::new(),
                    feedback: None,
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })
        .unwrap();

    let done = engine_b3.run_until_idle("sp_1", "run_manual").await.unwrap();
    assert_eq!(done.run.status, ExecutionStatus::Completed);
    assert_eq!(tool.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a218_missing_executor_isolates_only_missing_branch_and_failure_propagates_to_succeeded_not_ended()
{
    let db = Database::open_block_a_only(None).unwrap();
    let clock = Arc::new(FakeClock::new(3000.0));
    // Register Tool executor ONLY (Agent executor intentionally missing -> A218)
    let tool = Arc::new(MockToolExecutor::failing(&["fail_src"]));
    let mut reg = ExecutorRegistry::new();
    reg.register(tool.clone());
    let engine = ExecutionEngine::new(db, Arc::new(reg), clock, "boot_1");

    // Graph:
    // - ok_tool (Tool) -> succeeds independently despite missing Agent executor!
    // - missing_agent (Agent) -> isolated into waiting(missing_executor)
    // - fail_src (Tool, forced fail) -> dep_succeeded (Succeeded) fails without running;
    //                                -> dep_ended (Ended) STILL runs and completes!
    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![
            tool_node("ok_tool", vec![], BTreeMap::new(), "out"),
            agent_node("missing_agent"),
            tool_node("fail_src", vec![], BTreeMap::new(), "out"),
            tool_node(
                "dep_succeeded",
                vec![Requirement::Succeeded {
                    node_id: "fail_src".to_string(),
                }],
                BTreeMap::new(),
                "out",
            ),
            tool_node(
                "dep_ended",
                vec![Requirement::Ended {
                    node_id: "fail_src".to_string(),
                }],
                BTreeMap::new(),
                "out",
            ),
        ],
        required_outputs: BTreeMap::new(),
        completion_requirements: Vec::new(),
    };

    engine
        .execute_command(EngineCommand {
            request_id: "req_a218".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_a218".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_a218".to_string(),
                plan,
                decision: base_decision(),
                scope: base_scope(),
                inputs: base_inputs(),
                config: config_with_mode(RecoveryMode::SmartAuto),
            },
        })
        .unwrap();

    let snap = engine.run_until_idle("sp_1", "run_a218").await.unwrap();
    assert_eq!(snap.nodes["ok_tool"].status, "completed");
    assert_eq!(snap.nodes["missing_agent"].status, "waiting");
    assert_eq!(snap.nodes["fail_src"].status, "failed");
    assert_eq!(snap.nodes["dep_succeeded"].status, "failed");
    assert_eq!(snap.nodes["dep_ended"].status, "completed");
    // dep_succeeded had ZERO attempts (0 wasted execution)!
    assert!(
        snap.attempts.iter().all(|a| a.node_id != "dep_succeeded"),
        "dep_succeeded must fail via DependencyFailed with 0 attempts"
    );
}

#[tokio::test]
async fn t_p0_03_reopen_settles_pure_waiting_attempt_and_blocks_dual_claim() {
    let db = Database::open_block_a_only(None).unwrap();
    let clock = Arc::new(FakeClock::new(4000.0));
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(MockHumanExecutor));
    let engine = ExecutionEngine::new(db.clone(), Arc::new(reg), clock.clone(), "boot_1");

    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![human_node("H", vec![])],
        required_outputs: BTreeMap::new(),
        completion_requirements: Vec::new(),
    };
    engine
        .execute_command(EngineCommand {
            request_id: "req_h".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_h".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_h".to_string(),
                plan,
                decision: base_decision(),
                scope: base_scope(),
                inputs: base_inputs(),
                config: config_with_mode(RecoveryMode::SmartAuto),
            },
        })
        .unwrap();

    // H enters waiting (no processes, no write targets, no pending ops)
    let snap1 = engine.run_until_idle("sp_1", "run_h").await.unwrap();
    assert_eq!(snap1.nodes["H"].status, "waiting");
    assert_eq!(snap1.nodes["H"].generation, 1);

    // Reopen H -> #settle-superseded MUST immediately settle the pure waiting attempt so gen 2 is ready!
    engine
        .execute_command(EngineCommand {
            request_id: "req_reopen_h".to_string(),
            space_id: "sp_1".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_h".to_string(),
            expected_revision: None,
            action: EngineAction::ReopenNodes {
                decision_id: "dec_1".to_string(),
                nodes: BTreeSet::from(["H".to_string()]),
            },
        })
        .unwrap();

    let snap2 = engine.snapshot("sp_1", "run_h").unwrap().unwrap();
    assert_eq!(snap2.nodes["H"].generation, 2);
    assert_eq!(snap2.nodes["H"].status, "ready");
    assert_eq!(snap2.attempts[0].phase, "settled");

    // Dual-claim CAS race on H (same expected revisions): exactly ONE wins!
    let r_rev = snap2.run.revision;
    let n_rev = snap2.nodes["H"].revision;
    let claim1 = db
        .write_tx(|tx| {
            store::claim_ready_node_in_tx(
                tx, "sp_1", "run_h", "H", r_rev, 1, n_rev, 2, "boot_1", 10, 4005.0,
            )
        })
        .unwrap();
    let claim2 = db
        .write_tx(|tx| {
            store::claim_ready_node_in_tx(
                tx, "sp_1", "run_h", "H", r_rev, 1, n_rev, 2, "boot_1", 11, 4005.0,
            )
        })
        .unwrap();
    assert!(claim1.is_some());
    assert!(claim2.is_none(), "second concurrent claim on same node must lose CAS");
}
