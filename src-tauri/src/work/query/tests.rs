use super::*;
use crate::execution::ports::{EngineAction, EngineCommand, NodeKind};
use crate::execution::wire::{
    AgentSpec, Assignment, AttemptResult, ConfigSource, ExecutionNode, ExecutionPlan, Inputs,
    NodeSpec, OutputSpec, PlanDecision, Recovery, RecoveryMode, RunConfig, RunScope, V1,
};
use crate::infra::sqlite::db::Database;
use crate::infra::sqlite::work_repo::{
    NewWorkOrderRecord, NewWorkStageRecord, NewWorkUnitRecord, WorkRepo,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn a278_query_projects_strictly_from_execution_tables_immune_to_legacy_work_unit_columns() {
    let db = Database::open_in_memory().unwrap();
    let repo = WorkRepo::new(db.clone());
    let query = WorkQueryService::new(db.clone());

    let order = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Build Feature X".to_string(),
            brief: "Implement feature X".to_string(),
            isolation_mode: IsolationMode::Sandbox,
            approval_policy: ApprovalPolicy::GateStartAndDeliver,
            effect_level: EffectLevel::Mutating,
            status: WorkOrderStatus::PendingApproval,
            stages: vec![NewWorkStageRecord {
                title: "Implement".to_string(),
                role_key: "dev".to_string(),
                stage_kind: WorkStageKind::Produce,
                units: vec![NewWorkUnitRecord {
                    title: "Legacy Old Title".to_string(),
                    brief_override: "Legacy Old Brief".to_string(),
                    workspace_id: String::new(),
                    target_cwd: String::new(),
                    driver_id: "git_worktree".to_string(),
                    agent_id: "legacy_agent".to_string(),
                }],
            }],
            ..Default::default()
        })
        .unwrap();

    let unit_id = order.stages[0].units[0].id.clone();
    let node_id = format!("unit:{unit_id}");

    // Submit a P0 execution plan with NEW title/brief/agent and bind to this order & unit
    let plan = ExecutionPlan {
        format_version: V1.into(),
        nodes: vec![ExecutionNode {
            node_id: node_id.clone(),
            title: "Authoritative Plan Title".to_string(),
            prerequisites: Vec::new(),
            inputs: BTreeMap::new(),
            outputs: vec![OutputSpec {
                name: "report".to_string(),
                value_type: "markdown".to_string(),
            }],
            spec: NodeSpec::Agent(AgentSpec {
                assignment: Assignment::Existing {
                    agent_id: "ag_authoritative".to_string(),
                },
                responsibility: "dev".to_string(),
                brief: "Authoritative Plan Brief".to_string(),
                material_scope: Vec::new(),
                capabilities: Vec::new(),
            }),
        }],
        required_outputs: BTreeMap::new(),
        completion_requirements: Vec::new(),
    };

    let registered = BTreeSet::from([NodeKind::Agent]);
    db.write_tx(|tx| {
        store::apply_command_in_tx(
            tx,
            &EngineCommand {
                request_id: "req_bind".to_string(),
                space_id: "space_default".to_string(),
                actor_id: "user_1".to_string(),
                run_id: "run_wo_1".to_string(),
                expected_revision: None,
                action: EngineAction::SubmitPlan {
                    source_kind: "work".to_string(),
                    source_id: order.id.clone(),
                    plan: plan.clone(),
                    decision: PlanDecision {
                        v: V1,
                        actor_id: "user_1".to_string(),
                        source_ref: "test".to_string(),
                        reason: "start".to_string(),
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
            },
            1000.0,
            "boot_1",
            &registered,
        )?;
        tx.execute(
            "UPDATE work_orders SET current_run_id='run_wo_1' WHERE id=?1",
            params![order.id],
        )?;
        tx.execute(
            "INSERT INTO work_node_bindings(run_id,node_id,order_id,kind,unit_id,assignment_key,binding_json)
             VALUES('run_wo_1',?1,?2,'unit',?3,'unit:1','{}')",
            params![node_id, order.id, unit_id],
        )?;

        // Claim and complete the node with authoritative summary
        let claimed = store::claim_ready_node_in_tx(
            tx, "space_default", "run_wo_1", &node_id, 1, 1, 2, 1, "boot_1", 1, 1001.0,
        )?
        .expect("claim must succeed");
        assert!(store::mark_attempt_started_in_tx(tx, "space_default", &claimed.key, 1002.0)?);
        store::report_attempt_in_tx(
            tx,
            "space_default",
            &claimed.key,
            "ev_done",
            &crate::execution::ports::NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs: BTreeMap::new(),
                summary: "Authoritative Attempt Summary".to_string(),
                evidence_ids: Vec::new(),
                route_selection: None,
            }),
            1003.0,
            "boot_1",
            &registered,
        )?;

        // Deliberately poison ALL legacy work_units columns to prove A278 immunity!
        tx.execute(
            "UPDATE work_units
             SET title='POISONED_TITLE', brief_override='POISONED_BRIEF', agent_id='POISONED_AGENT',
                 status='failed', retry_count=99, summary='POISONED_SUMMARY', error='POISONED_ERROR'
             WHERE id=?1",
            params![unit_id],
        )?;

        sync_order_projection_in_tx(tx, "space_default", &order.id, 1004.0)?;
        Ok(())
    })
    .unwrap();

    // Query snapshot MUST reflect authoritative execution data and completely ignore poisoned legacy cols!
    let snap = query.list_snapshot("space_default").unwrap();
    assert!(snap.snapshot_revision > 0);
    assert_eq!(snap.orders.len(), 1);
    let projected = &snap.orders[0];
    assert_eq!(projected.order.status, WorkOrderStatus::ReadyToDeliver);
    assert!(projected
        .execution
        .available_actions
        .contains(&"deliver".to_string()));
    let u = &projected.order.stages[0].units[0];
    assert_eq!(u.title, "Authoritative Plan Title");
    assert_eq!(u.brief_override, "Authoritative Plan Brief");
    assert_eq!(u.agent_id, "ag_authoritative");
    assert_eq!(u.status, WorkUnitStatus::Completed);
    assert_eq!(u.retry_count, 0);
    assert_eq!(u.summary, "Authoritative Attempt Summary");
    assert_eq!(u.error, "");
}

#[test]
fn direct_pause_before_run_exists_projects_order_pause_target_and_resume_action() {
    let db = Database::open_in_memory().unwrap();
    let repo = WorkRepo::new(db.clone());
    let query = WorkQueryService::new(db.clone());

    let order = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Unplanned Order".to_string(),
            brief: "Wait before planning".to_string(),
            status: WorkOrderStatus::PendingApproval,
            ..Default::default()
        })
        .unwrap();

    // Register a direct pause while current_run_id is still NULL (N-P0-03)
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO work_pause_requests(pause_id,order_id,mode,actor_id,created_at)
             VALUES('pause_direct_1',?1,'graceful','user_1',100.0)",
            params![order.id],
        )?;
        sync_order_projection_in_tx(tx, "space_default", &order.id, 101.0)?;
        Ok(())
    })
    .unwrap();

    let (_, projected) = query
        .get_order_snapshot("space_default", &order.id)
        .unwrap()
        .unwrap();
    assert_eq!(projected.order.status, WorkOrderStatus::Paused);
    assert_eq!(projected.execution.run_id, None);
    assert_eq!(projected.execution.pause_sources.len(), 1);
    assert_eq!(
        projected.execution.pause_sources[0].target,
        PauseTarget::Order {
            order_id: order.id.clone()
        }
    );
    assert!(projected
        .execution
        .available_actions
        .contains(&"resume".to_string()));
}

#[test]
fn awaiting_stage_gate_never_exposes_deliver_action() {
    let actions = compute_available_actions(
        &WorkOrderStatus::AwaitingStageGate,
        &[],
        &[],
        Some(ExecutionStatus::Waiting),
    );
    assert!(actions.contains(&"approve_stage_gate".to_string()));
    assert!(
        !actions.contains(&"deliver".to_string()),
        "awaiting_stage_gate must NOT route straight to deliver"
    );
}

#[test]
fn n_p1_03_compute_work_unblock_facts_extracts_missing_upstream_dependency_and_child_bindings() {
    use crate::execution::wire::{
        encode_strict, Binding, InputRef, RequirementKind, StartRequirement, VersionChoice,
        WaitScope, V1,
    };

    let db = Database::open_in_memory().unwrap();
    let repo = WorkRepo::new(db.clone());
    let parent = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Parent".to_string(),
            brief: "Parent brief".to_string(),
            status: WorkOrderStatus::Running,
            ..Default::default()
        })
        .unwrap();
    let child = repo
        .create_order(&NewWorkOrderRecord {
            space_id: "space_default".to_string(),
            title: "Child".to_string(),
            brief: "Child brief".to_string(),
            status: WorkOrderStatus::PendingApproval,
            parent_order_id: parent.id.clone(),
            ..Default::default()
        })
        .unwrap();

    db.write_tx(|tx| {
        tx.execute("PRAGMA defer_foreign_keys = ON", [])?;
        tx.execute(
            "INSERT INTO execution_runs
                (run_id, space_id, source_kind, source_id, request_id, plan_version, status,
                 revision, scope_json, inputs_json, config_json, pause_sources_json, created_at, updated_at)
             VALUES ('r_parent', 'space_default', 'work', ?1, 'req_p', 1, 'running',
                     1, '{}', '{}', '{}', '[]', 10.0, 10.0)",
            params![parent.id],
        )?;
        tx.execute(
            "INSERT INTO execution_plans(run_id, plan_version, format_version, plan_json, decision_json, created_at)
             VALUES ('r_parent', 1, 1, '{}', '{}', 10.0)",
            [],
        )?;
        tx.execute(
            "INSERT INTO execution_node_runs(run_id, node_id, generation, revision, status, updated_at)
             VALUES ('r_parent', 'node_spec', 1, 1, 'ready', 10.0),
                    ('r_parent', 'node_child', 1, 1, 'waiting', 10.0)",
            [],
        )?;
        let dep_scope = encode_strict(&WaitScope::Dependency {
            v: V1,
            required: vec![InputRef::Upstream {
                node_id: "node_spec".to_string(),
                output: "api_contract".to_string(),
            }],
            source_ids: vec![parent.id.clone()],
        })?;
        tx.execute(
            "INSERT INTO execution_waits
                (wait_id, run_id, node_id, reason, request_key, target_kind, target_id, scope_json, status, created_at)
             VALUES ('w_dep1', 'r_parent', 'node_child', 'dependency', 'dep:1', 'node', 'node_spec', ?1, 'open', 10.0)",
            params![dep_scope],
        )?;
        let binding_json = encode_strict(&Binding {
            format_version: V1,
            plan_version: 2,
            start_requirements: vec![StartRequirement {
                node_id: "node_spec".to_string(),
                choice: VersionChoice::Effective {},
                kind: RequirementKind::Succeeded,
                output: Some("design_doc".to_string()),
                material_scope: None,
            }],
            stage_id: None,
            decision_key: None,
        })?;
        tx.execute(
            "INSERT INTO work_node_bindings
                (run_id, node_id, order_id, kind, child_order_id, assignment_key, binding_json)
             VALUES ('r_parent', 'node_child', ?1, 'owned', ?2, 'child_1', ?3)",
            params![parent.id, child.id, binding_json],
        )?;
        Ok(())
    })
    .unwrap();

    let map = db
        .read_snapshot(|tx| super::unblocks::compute_work_unblock_facts_in_tx(tx, "space_default"))
        .unwrap();
    let facts = map
        .get(&("r_parent".to_string(), "node_spec".to_string()))
        .expect("producer node_spec should have unblock facts");
    assert!(
        facts.iter().any(|f| f.missing_output == "api_contract"),
        "expected dependency wait unblock fact"
    );
    assert!(
        facts
            .iter()
            .any(|f| f.blocked_target_id == format!("work/{}", child.id)
                && f.missing_output == "design_doc"
                && f.binding_revision == 2),
        "expected child binding unblock fact"
    );
}
