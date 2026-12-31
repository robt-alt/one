use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::BoxFuture;
use rusqlite::params;

use crate::domain::work::{
    ApprovalPolicy, EffectLevel, IsolationMode, WorkOrderStatus, WorkStageKind,
};
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    Clock, EngineAction, EngineCommand, ExecutorRegistry, NodeContext, NodeKind,
};
use crate::execution::wire::{
    AgentSpec, Assignment, Baseline, ConfigSource, DeliveryProof, Destination, ExecutionNode,
    ExecutionPlan, ExecutionStatus, FileChange, HumanSpec, Inputs, MaterialVersion, NodeSpec,
    OperationInput, OutputSpec, PauseMode, PlanDecision, ProviderEnvironment, Purpose, Recovery,
    RecoveryMode, Requirement, RunConfig, RunScope, WriteTarget, V1,
};
use crate::infra::sqlite::db::Database;
use crate::infra::sqlite::work_repo::{
    NewWorkOrderRecord, NewWorkStageRecord, NewWorkUnitRecord, WorkRepo,
};
use crate::sessions::{CapacityLimits, SessionManager};
use crate::shared::error::AppResult;
use crate::work::control::{
    check_restore_checkpoint_conflicts_in_tx, pause_order_tree_in_tx, resume_order_pause_in_tx,
};
use crate::work::delivery::{
    compute_file_sha256, DeliveryAdapter, DeliveryIntent, DeliveryObservation,
    FileAssetDeliveryAdapter,
};
use crate::work::executor::{
    AgentNodeExecutor, AgentTurnDriver, AgentTurnOutput, AgentTurnParams, HumanNodeExecutor,
    TaskNodeExecutor,
};
use crate::work::query::WorkQueryService;

struct FixedClock(f64);
impl Clock for FixedClock {
    fn unix_seconds(&self) -> f64 {
        self.0
    }
    fn elapsed(&self) -> Duration {
        Duration::from_secs(0)
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "one_slice1c_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn t_p0_04_ten_file_delivery_interrupted_at_four_resumes_only_remaining_six_and_detects_user_edit()
{
    let root = temp_dir("partial_files");
    let src_dir = root.join("snapshot");
    let dst_dir = root.join("target");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    let mut manifest = Vec::new();
    for i in 1..=10 {
        let rel = format!("file_{i:02}.txt");
        let content = format!("authoritative payload #{i}");
        let src_path = src_dir.join(&rel);
        fs::write(&src_path, &content).unwrap();
        let digest = compute_file_sha256(&src_path).unwrap();
        manifest.push(FileChange {
            relative_path: rel,
            expected_base: Baseline::Absent {},
            digest,
        });
    }

    let intent = DeliveryIntent {
        operation_id: "op_deliv_10".to_string(),
        input: OperationInput::Deliver {
            v: V1,
            decision_id: "dec_1".to_string(),
            order_id: "wo_1".to_string(),
            unit_id: Some("wu_1".to_string()),
            checkpoint_id: Some("cp_1".to_string()),
            output: MaterialVersion {
                resource_kind: "files".to_string(),
                resource_id: "wu_1".to_string(),
                version: "v1".to_string(),
                unit_id: Some("wu_1".to_string()),
                origin: None,
                verification_ids: Vec::new(),
            },
            content_digest: "bundle_digest".to_string(),
            driver_id: "file_asset".to_string(),
            options_ref: None,
            options: None,
            destination: Destination::Files {
                directory: WriteTarget::Directory {
                    root_id: "ws_1".to_string(),
                    parent_identity: "p_1".to_string(),
                    relative_path: ".".to_string(),
                    existing_identity: None,
                },
                manifest,
            },
            expected_base: Baseline::Absent {},
            previous_operation_id: None,
        },
        prior_proof: None,
    };

    // 1. First attempt crashes cleanly after writing 4 / 10 files!
    let crash_adapter =
        FileAssetDeliveryAdapter::new(src_dir.clone(), dst_dir.clone()).with_stop_after(4);
    let obs1 = crash_adapter.apply(&intent).unwrap();
    let DeliveryObservation::PartiallyApplied(DeliveryProof::Files {
        applied,
        outstanding,
    }) = obs1
    else {
        panic!("expected PartiallyApplied after 4/10, got {:?}", obs1);
    };
    assert_eq!(applied.len(), 4);
    assert_eq!(outstanding.len(), 6);

    // 2. Restart inspect verifies exactly 4 applied + 6 outstanding
    let normal_adapter = FileAssetDeliveryAdapter::new(src_dir.clone(), dst_dir.clone());
    let inspected = normal_adapter.inspect(&intent).unwrap();
    match &inspected {
        DeliveryObservation::PartiallyApplied(DeliveryProof::Files {
            applied: ins_app,
            outstanding: ins_out,
        }) => {
            assert_eq!(ins_app.len(), 4);
            assert_eq!(ins_out.len(), 6);
        }
        other => panic!("expected PartiallyApplied on inspect, got {:?}", other),
    }

    // 3. Resume writes ONLY the remaining 6 files and reaches Applied (10/10)
    let resumed_intent = DeliveryIntent {
        prior_proof: Some(DeliveryProof::Files {
            applied,
            outstanding,
        }),
        ..intent.clone()
    };
    let obs2 = normal_adapter.apply(&resumed_intent).unwrap();
    match obs2 {
        DeliveryObservation::Applied(DeliveryProof::Files {
            applied: final_app,
            outstanding: final_out,
        }) => {
            assert_eq!(final_app.len(), 10);
            assert!(final_out.is_empty());
        }
        other => panic!("expected Applied after resume, got {:?}", other),
    }

    // 4. If user edits file_07.txt after delivery, inspect MUST report Conflict (never clobber!)
    fs::write(dst_dir.join("file_07.txt"), "user manual edits").unwrap();
    let conflict = normal_adapter.inspect(&intent).unwrap();
    assert_eq!(
        conflict,
        DeliveryObservation::Conflict {
            paths: vec!["file_07.txt".to_string()]
        }
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn n_p0_03_recursive_pause_cascades_to_unplanned_child_and_preserves_independent_child_pause() {
    let db = Database::open_in_memory().unwrap();
    let repo = WorkRepo::new(db.clone());
    let query = WorkQueryService::new(db.clone());

    let parent = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Parent Order".to_string(),
            brief: "Parent brief".to_string(),
            status: WorkOrderStatus::PendingApproval,
            ..Default::default()
        })
        .unwrap();

    // Child order is UNPLANNED (`current_run_id IS NULL`)
    let child = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Unplanned Child".to_string(),
            brief: "Child brief".to_string(),
            parent_order_id: parent.id.clone(),
            status: WorkOrderStatus::PendingApproval,
            ..Default::default()
        })
        .unwrap();

    // 1. Independently pause child first, then pause parent
    let child_pause_id = db
        .write_tx(|tx| {
            pause_order_tree_in_tx(
                tx,
                "space_default",
                &child.id,
                "user_1",
                PauseMode::Graceful,
                100.0,
            )
        })
        .unwrap();

    let parent_pause_id = db
        .write_tx(|tx| {
            pause_order_tree_in_tx(
                tx,
                "space_default",
                &parent.id,
                "user_1",
                PauseMode::Immediate,
                101.0,
            )
        })
        .unwrap();

    assert_eq!(
        query
            .get_order_snapshot("space_default", &parent.id)
            .unwrap()
            .unwrap()
            .1
            .order
            .status,
        WorkOrderStatus::Paused
    );
    assert_eq!(
        query
            .get_order_snapshot("space_default", &child.id)
            .unwrap()
            .unwrap()
            .1
            .order
            .status,
        WorkOrderStatus::Paused
    );

    // 2. Resume ONLY parent -> parent resumes, child MUST stay paused because child_pause_id is still open (A255)!
    let reg = BTreeSet::from([NodeKind::Agent]);
    db.write_tx(|tx| {
        resume_order_pause_in_tx(
            tx,
            "space_default",
            &parent.id,
            &parent_pause_id,
            102.0,
            "boot_1",
            &reg,
        )
    })
    .unwrap();

    assert_eq!(
        query
            .get_order_snapshot("space_default", &parent.id)
            .unwrap()
            .unwrap()
            .1
            .order
            .status,
        WorkOrderStatus::PendingApproval
    );
    assert_eq!(
        query
            .get_order_snapshot("space_default", &child.id)
            .unwrap()
            .unwrap()
            .1
            .order
            .status,
        WorkOrderStatus::Paused,
        "child with independent pause must remain paused when parent resumes"
    );

    // 3. Releasing child_pause_id now unpauses child
    db.write_tx(|tx| {
        resume_order_pause_in_tx(
            tx,
            "space_default",
            &child.id,
            &child_pause_id,
            103.0,
            "boot_1",
            &reg,
        )
    })
    .unwrap();
    assert_eq!(
        query
            .get_order_snapshot("space_default", &child.id)
            .unwrap()
            .unwrap()
            .1
            .order
            .status,
        WorkOrderStatus::PendingApproval
    );
}

struct MockAgentDriver;
impl AgentTurnDriver for MockAgentDriver {
    fn resolve_environment(
        &self,
        _ctx: &NodeContext,
        _agent_id: &str,
    ) -> AppResult<ProviderEnvironment> {
        Ok(ProviderEnvironment {
            v: V1,
            provider_id: "claude".to_string(),
            account_ref: "acct_mock".to_string(),
            harness: "claude".to_string(),
            model: "sonnet".to_string(),
            reasoning_effort: None,
            cwd_identity: "/tmp/mock".to_string(),
            sandbox_mode: "safe".to_string(),
            isolation_ref: "iso_mock".to_string(),
            startup_fingerprint: "fp_mock".to_string(),
        })
    }

    fn run_turn(
        self: Arc<Self>,
        params: AgentTurnParams,
        _cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>> {
        Box::pin(async move {
            Ok(AgentTurnOutput {
                summary: format!("completed {}", params.node_id),
                text: format!("role={} dynamic={}", params.agent_id, params.is_dynamic_role),
                native_session_id: Some(format!("ns_{}", params.turn_id)),
                native_turn_id: Some(format!("nt_{}", params.turn_id)),
            })
        })
    }
}

#[tokio::test]
async fn agent_human_task_executors_and_restore_checkpoint_approval_fence_work_together() {
    let db = Database::open_in_memory().unwrap();
    let repo = WorkRepo::new(db.clone());
    let clock = Arc::new(FixedClock(5000.0));
    let sessions = SessionManager::new(
        db.clone(),
        clock.clone(),
        "boot_1",
        CapacityLimits::default(),
    );

    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(AgentNodeExecutor::new(
        sessions.clone(),
        Arc::new(MockAgentDriver),
    )));
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(Arc::new(TaskNodeExecutor::new(db.clone())));
    let engine = ExecutionEngine::new(db.clone(), Arc::new(reg), clock, "boot_1");

    // Create an order with one unit so we can test N-P1-07 restore-vs-approval mutual exclusion!
    let order = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Guarded Order".to_string(),
            brief: "Run agent then require human approval".to_string(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::Mutating,
            status: WorkOrderStatus::PendingApproval,
            stages: vec![NewWorkStageRecord {
                title: "Build".to_string(),
                role_key: "dev".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![NewWorkUnitRecord {
                    title: "Core unit".to_string(),
                    brief_override: String::new(),
                    workspace_id: String::new(),
                    target_cwd: String::new(),
                    driver_id: "file_asset".to_string(),
                    agent_id: "ag_1".to_string(),
                }],
            }],
            ..Default::default()
        })
        .unwrap();
    let unit_id = order.stages[0].units[0].id.clone();

    // Plan: Dynamic Agent node (zero writes to `agents` table!) -> Human approval gate
    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![
            ExecutionNode {
                node_id: "dyn_step".to_string(),
                title: "Dynamic Analyst".to_string(),
                prerequisites: Vec::new(),
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "draft".to_string(),
                    value_type: "markdown".to_string(),
                }],
                spec: NodeSpec::Agent(AgentSpec {
                    assignment: Assignment::Dynamic {
                        role_key: "analyst".to_string(),
                        name: "Temp Analyst".to_string(),
                        specialty: "data".to_string(),
                        template_id: None,
                        extra_prompt: None,
                        skills: vec![],
                    },
                    responsibility: "analyze".to_string(),
                    brief: "Produce draft".to_string(),
                    material_scope: Vec::new(),
                    capabilities: Vec::new(),
                }),
            },
            ExecutionNode {
                node_id: "gate_1".to_string(),
                title: "User Confirm".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "dyn_step".to_string(),
                }],
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "approval".to_string(),
                    value_type: "decision".to_string(),
                }],
                spec: NodeSpec::Human(HumanSpec {
                    purpose: Purpose::Acceptance,
                    assignee: "user_1".to_string(),
                    actions: vec!["approve".to_string(), "reject".to_string()],
                    material_scope: vec!["draft".to_string()],
                }),
            },
        ],
        required_outputs: BTreeMap::new(),
        completion_requirements: Vec::new(),
    };

    engine
        .execute_command(EngineCommand {
            request_id: "req_dyn_gate".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user_1".to_string(),
            run_id: "run_guarded".to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: order.id.clone(),
                plan,
                decision: PlanDecision {
                    v: V1,
                    actor_id: "user_1".to_string(),
                    source_ref: "test".to_string(),
                    reason: "init".to_string(),
                    changed_nodes: Vec::new(),
                    invalidated_nodes: Vec::new(),
                    retained_attempts: BTreeMap::new(),
                    approval_ref: None,
                },
                scope: RunScope {
                    v: V1,
                    start_nodes: Vec::new(),
                    end_nodes: Vec::new(),
                    allowed_nodes: BTreeSet::new(),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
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

    db.write_tx(|tx| {
        tx.execute(
            "UPDATE work_orders SET current_run_id='run_guarded' WHERE id=?1",
            params![order.id],
        )?;
        Ok(())
    })
    .unwrap();

    let snap = engine
        .run_until_idle("space_default", "run_guarded")
        .await
        .unwrap();
    assert_eq!(snap.nodes["dyn_step"].status, "completed");
    assert_eq!(snap.nodes["gate_1"].status, "waiting");
    assert_eq!(snap.run.status, ExecutionStatus::Waiting);
    // Dynamic workflow/agent role MUST NOT have inserted any rows into `agents` table!
    let agent_count: i64 = db
        .read_snapshot(|tx| Ok(tx.query_row("SELECT COUNT(1) FROM agents", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(agent_count, 0, "Dynamic runtime role must not pollute agents table");
    // SessionManager released lease cleanly after turn completion!
    assert_eq!(sessions.coordinator().active_count(), 0);

    // N-P1-07: While `gate_1` approval wait is open, restore_checkpoint MUST be blocked!
    let restore_err = db
        .read_snapshot(|tx| {
            check_restore_checkpoint_conflicts_in_tx(tx, "space_default", &order.id, &unit_id)
        })
        .unwrap_err();
    assert_eq!(restore_err.code, "work.restore_blocked_by_active_decision");
}
