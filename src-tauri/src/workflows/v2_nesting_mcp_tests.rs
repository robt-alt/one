//! Slice 2C-4 Acceptance Suite:
//! Workflow Toolization (`D11` + `listChanged`), Bidirectional Task ↔ Workflow Deep Nesting,
//! Restricted Sub-Workflows (`A41`), Runtime Task Delegation Approval (`A35`), Parallel State
//! Semantics & Selective Rework (`A129`–`A130`, `A140`), D52 Cross-Run Artifact Lease (`A144`),
//! D53 Post-Delivery On-Demand Follow-Up (`A145`–`A148`, `A156`), Partial Restart (`A152`),
//! Version Freeze & CLI Switch Continuity (`A166`, `A174`), Deep Pause Cascade (`A258`),
//! Recursion / `MAX_EVENT_HOPS` Guard, and Single-Slot Zero-Deadlock Verification.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use futures_util::future::BoxFuture;
use rusqlite::params;
use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    EngineAction, EngineCommand, ExecutorRegistry, NodeContext, NodeExecutor, NodeKind,
    NodeObservation, NodeOutcome, Probe, SystemClock,
};
use crate::execution::wire::{
    AttemptResult, Completion, ConfigSource, ExecutionNode, ExecutionPlan, ExecutionStatus,
    HumanSpec, InputRef, Inputs, MaterialVersion, NodeSpec, Observed, OutputOrigin, OutputSpec,
    PauseMode, PlanDecision, PlanFormatVersion, ProviderEnvironment, Purpose, Recovery,
    RecoveryMode, Requirement, RunConfig, RunScope, TaskSpec, ToolSpec, VersionChoice, WaitScope,
    WorkflowSpec, V1,
};
use crate::infra::mcp::{McpTurnScope, OnePlatformMcpServer};
use crate::infra::sqlite::Database;
use crate::sessions::{CapacityLimits, SessionManager};
use crate::shared::error::AppResult;
use crate::shared::time::now_epoch;
use crate::triggers::{SaveScheduleRuleInput, TriggerService};
use crate::work::control::{pause_order_tree_in_tx, resume_order_pause_in_tx};
use crate::work::executor::{
    AgentNodeExecutor, AgentTurnDriver, AgentTurnOutput, AgentTurnParams, HumanNodeExecutor,
    TaskNodeExecutor,
};
use crate::workflows::{
    control::sweep_expired_artifacts,
    dynamic_workflow_tool_name,
    followup::{FollowUpActionKind, WorkflowFollowUpInput},
    model::{
        PartialRunSelection, StartWorkflowRunInput, SubmitWorkflowConfirmInput,
        WorkflowArtifactRecord, WorkflowConfirmAction, WorkflowDefinition,
        WorkflowInvocationRestriction, WorkflowParallelBranch, WorkflowRunConfirmAction,
        WorkflowStep,
    },
    store as wf_store,
    subworkflow_executor::{wake_parent_for_child_source, WorkflowNodeExecutor},
    ConditionNodeExecutor, WorkflowPlatformToolGroup, WorkflowService, MAX_EVENT_HOPS,
};

// ============================================================================
// Shared Test Doubles & Helpers
// ============================================================================

struct RecordingToolExecutor {
    counts: StdMutex<BTreeMap<String, usize>>,
    observed_inputs: StdMutex<Vec<(String, String, String)>>, // (run_id, node_id, serialized_inputs)
    gated_node_id: Option<String>,
    entered_gate: Option<Arc<Notify>>,
    release_gate: Option<Arc<Notify>>,
}

impl RecordingToolExecutor {
    fn new() -> Self {
        Self {
            counts: StdMutex::new(BTreeMap::new()),
            observed_inputs: StdMutex::new(Vec::new()),
            gated_node_id: None,
            entered_gate: None,
            release_gate: None,
        }
    }

    fn with_gate(node_id: &str, entered: Arc<Notify>, release: Arc<Notify>) -> Self {
        Self {
            counts: StdMutex::new(BTreeMap::new()),
            observed_inputs: StdMutex::new(Vec::new()),
            gated_node_id: Some(node_id.to_string()),
            entered_gate: Some(entered),
            release_gate: Some(release),
        }
    }

    fn count_for(&self, node_id: &str) -> usize {
        self.counts
            .lock()
            .unwrap()
            .get(node_id)
            .copied()
            .unwrap_or(0)
    }

    fn inputs_for(&self, node_id: &str) -> Vec<String> {
        self.observed_inputs
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, nid, _)| nid == node_id)
            .map(|(_, _, s)| s.clone())
            .collect()
    }
}

impl NodeExecutor for RecordingToolExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let nid = ctx.node.node_id.clone();
            if self.gated_node_id.as_deref() == Some(nid.as_str()) {
                if let Some(ref entered) = self.entered_gate {
                    entered.notify_waiters();
                }
                if let Some(ref release) = self.release_gate {
                    release.notified().await;
                }
            }
            let c = {
                let mut map = self.counts.lock().unwrap();
                let entry = map.entry(nid.clone()).or_insert(0);
                *entry += 1;
                *entry
            };
            let serialized_inputs =
                serde_json::to_string(&ctx.inputs).unwrap_or_else(|_| "{}".to_string());
            self.observed_inputs.lock().unwrap().push((
                ctx.key.run_id.clone(),
                nid.clone(),
                serialized_inputs.clone(),
            ));

            let mut outputs = BTreeMap::new();
            let res_id = if let Some(first_val) = ctx.inputs.values.values().next() {
                format!("{nid}:v{c}:from={}", first_val.resource_id)
            } else {
                format!("{nid}:v{c}")
            };
            outputs.insert(
                "result".to_string(),
                MaterialVersion {
                    resource_kind: "tool_output".to_string(),
                    resource_id: res_id,
                    version: format!("g{}_c{c}", ctx.key.generation),
                    unit_id: Some(nid.clone()),
                    origin: Some(OutputOrigin {
                        run_id: ctx.key.run_id.clone(),
                        node_id: nid.clone(),
                        generation: ctx.key.generation,
                        attempt_id: ctx.key.attempt_id.clone(),
                        output: "result".to_string(),
                    }),
                    verification_ids: vec![format!("tool:{nid}:{c}")],
                },
            );
            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary: format!("Executed {nid} #{c} (inputs={serialized_inputs})"),
                evidence_ids: vec![format!("tool:{nid}:{c}")],
                route_selection: None,
            }))
        })
    }

    fn reconcile(self: Arc<Self>, _probe: Probe) -> BoxFuture<'static, AppResult<NodeObservation>> {
        Box::pin(async move {
            Ok(NodeObservation {
                state: Observed::Succeeded,
                outcome: None,
                proof_refs: Vec::new(),
            })
        })
    }
}

struct RecordingAgentDriver {
    calls: AtomicUsize,
    briefs: StdMutex<Vec<String>>,
}

impl RecordingAgentDriver {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            briefs: StdMutex::new(Vec::new()),
        }
    }

    fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn briefs(&self) -> Vec<String> {
        self.briefs.lock().unwrap().clone()
    }
}

impl AgentTurnDriver for RecordingAgentDriver {
    fn resolve_environment(
        &self,
        _ctx: &NodeContext,
        _agent_id: &str,
    ) -> AppResult<ProviderEnvironment> {
        Ok(ProviderEnvironment {
            v: V1,
            provider_id: "claude_code".to_string(),
            account_ref: "acct_default".to_string(),
            harness: "claude_code".to_string(),
            model: "claude-test".to_string(),
            reasoning_effort: None,
            cwd_identity: "/tmp/test".to_string(),
            sandbox_mode: "default".to_string(),
            isolation_ref: "iso_default".to_string(),
            startup_fingerprint: "fp_test".to_string(),
        })
    }

    fn run_turn(
        self: Arc<Self>,
        params: AgentTurnParams,
        _cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            self.briefs.lock().unwrap().push(params.brief.clone());
            Ok(AgentTurnOutput {
                summary: format!("Agent output #{n} for {} ({})", params.node_id, params.brief),
                text: format!("Agent output #{n}"),
                native_session_id: Some(format!("nsess_{n}")),
                native_turn_id: Some(format!("nturn_{n}")),
            })
        })
    }
}

struct NestingStack {
    engine: Arc<ExecutionEngine>,
    workflows: WorkflowService,
    triggers: TriggerService,
    mcp: Arc<OnePlatformMcpServer>,
    tool_spy: Arc<RecordingToolExecutor>,
    agent_driver: Arc<RecordingAgentDriver>,
}

fn build_stack(
    db: Database,
    boot: &str,
    limits: CapacityLimits,
    tool_spy: Arc<RecordingToolExecutor>,
    agent_driver: Arc<RecordingAgentDriver>,
) -> NestingStack {
    let clock = Arc::new(SystemClock::new());
    let sessions = SessionManager::new(db.clone(), clock.clone(), boot.to_string(), limits);
    let wf_exec = Arc::new(WorkflowNodeExecutor::new(db.clone()));

    let mut reg = ExecutorRegistry::new();
    reg.register(tool_spy.clone());
    reg.register(Arc::new(AgentNodeExecutor::new(sessions, agent_driver.clone())));
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    reg.register(Arc::new(TaskNodeExecutor::new(db.clone())));
    reg.register(wf_exec.clone());

    let engine = Arc::new(ExecutionEngine::new(db.clone(), Arc::new(reg), clock, boot));
    wf_exec.set_engine(Arc::downgrade(&engine));

    let mcp = Arc::new(OnePlatformMcpServer::new_in_memory(Vec::new()));
    let workflows = WorkflowService::new(db.clone(), engine.clone())
        .with_mcp_server(Arc::downgrade(&mcp));
    let triggers = TriggerService::new(db.clone(), workflows.clone());
    mcp.register_group(Arc::new(WorkflowPlatformToolGroup::new(
        workflows.clone(),
        triggers.clone(),
    )));

    NestingStack {
        engine,
        workflows,
        triggers,
        mcp,
        tool_spy,
        agent_driver,
    }
}

fn make_step(id: &str, kind: &str, title: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        prompt: Some(format!("Execute {title}")),
        tool_source: if kind == "tool" {
            Some(format!("local.tool:{id}"))
        } else {
            None
        },
        agent_role: if kind == "dynamic_agent" {
            Some("临时分析专员".to_string())
        } else {
            None
        },
        attached_skills: None,
        input_hint: None,
        condition_mode: None,
        routes: None,
        parallel_branches: None,
        confirm_actions: if kind == "human_confirm" {
            Some(vec![WorkflowConfirmAction {
                id: "act_confirm".to_string(),
                label: "放行继续".to_string(),
                hint: "确认执行下一步".to_string(),
                default_checked: true,
                external: Some(false),
            }])
        } else {
            None
        },
        target_workflow_id: None,
        delegate_agent_id: None,
        delegate_project_id: None,
        delegate_creation_mode: None,
    }
}

fn make_wf(id: &str, name: &str, lifecycle: &str, steps: Vec<WorkflowStep>) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        space_id: "space_default".to_string(),
        name: name.to_string(),
        description: format!("{name} 自动流程"),
        icon: "flow".to_string(),
        tag: "工作流".to_string(),
        lifecycle: Some(lifecycle.to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: Some("manual".to_string()),
        invocation_restriction: None,
        account_bindings: Default::default(),
        source_template_id: None,
        steps,
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    }
}

fn default_chat_scope() -> McpTurnScope {
    McpTurnScope {
        space_id: "space_default".to_string(),
        room_id: "room_chat_1".to_string(),
        agent_id: "ag_chief".to_string(),
        ..Default::default()
    }
}

fn default_work_plan_config() -> RunConfig {
    RunConfig {
        v: V1,
        recovery: Recovery {
            source: ConfigSource::Global,
            mode: RecoveryMode::Manual,
        },
        workflow: None,
        max_total_reopens: Some(6),
        max_repairs_per_run: Some(3),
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

fn insert_work_order(db: &Database, order_id: &str, title: &str, parent_order_id: &str) {
    let now = now_epoch();
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO work_orders (
                id, space_id, title, brief, root_workspace_id, source_room_id,
                status, parent_agent_id, parent_order_id, current_run_id,
                created_at, updated_at
             ) VALUES (?1, 'space_default', ?2, ?2, '', '', 'executing', 'ag_chief', ?3, NULL, ?4, ?4)",
            params![order_id, title, parent_order_id, now],
        )?;
        Ok(())
    })
    .expect("insert work order");
}

fn link_work_order_run(db: &Database, order_id: &str, run_id: &str) {
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE work_orders SET current_run_id = ?1 WHERE id = ?2",
            params![run_id, order_id],
        )?;
        Ok(())
    })
    .expect("link work order current_run_id");
}

fn mcp_tool_names(mcp: &OnePlatformMcpServer, scope: &McpTurnScope) -> Vec<String> {
    let (_, resp, _) = mcp.dispatch_rpc_for_test(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        scope,
    );
    resp.unwrap()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

// ============================================================================
// Test 1: A10–A11 + D11 Dynamic Workflow Toolization & `listChanged`
// ============================================================================

#[tokio::test]
async fn a10_a11_dynamic_workflow_toolization_list_changed_and_mcp_visibility() {
    let db = Database::open_in_memory().expect("db");
    let stack = build_stack(
        db,
        "boot_mcp",
        CapacityLimits::default(),
        Arc::new(RecordingToolExecutor::new()),
        Arc::new(RecordingAgentDriver::new()),
    );
    let scope = default_chat_scope();

    // 1. `initialize` MUST advertise `capabilities.tools.listChanged = true`!
    let (rev0, init_resp, _) = stack.mcp.dispatch_rpc_for_test(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        &scope,
    );
    let init_val = init_resp.expect("init resp");
    assert_eq!(init_val["result"]["capabilities"]["tools"]["listChanged"], json!(true));
    assert_eq!(
        OnePlatformMcpServer::tools_list_changed_notification()["method"],
        json!("notifications/tools/list_changed")
    );

    // 2. Draft workflow MUST NOT appear as a dynamic MCP tool!
    let draft_wf = make_wf(
        "wf_weekly-report",
        "每周周报",
        "draft",
        vec![make_step("s1", "tool", "整理周报")],
    );
    stack.workflows.save_workflow(draft_wf).expect("save draft");
    let rev_after_draft = stack.mcp.tools_list_revision();
    assert!(rev_after_draft > rev0);
    let dyn_name = dynamic_workflow_tool_name("wf_weekly-report");
    assert_eq!(dyn_name, "one_wf_wf_weekly_report");
    assert!(
        !mcp_tool_names(&stack.mcp, &scope).contains(&dyn_name),
        "Draft workflow must NOT be exposed as a callable MCP tool"
    );

    // 3. Publish workflow -> bumps `tools_list_revision` & exposes `one_wf_<sanitized_id>`!
    stack
        .workflows
        .publish_workflow(Some("space_default"), "wf_weekly-report")
        .expect("publish");
    let rev_after_pub = stack.mcp.tools_list_revision();
    assert!(rev_after_pub > rev_after_draft);
    assert!(mcp_tool_names(&stack.mcp, &scope).contains(&dyn_name));

    // 4. Direct MCP call to dynamic tool `one_wf_wf_weekly_report` launches run & returns `run_id`!
    let (_, call_resp, _) = stack.mcp.dispatch_rpc_for_test(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": dyn_name,
                "arguments": { "initial_input": "week-42 highlights" }
            }
        }),
        &scope,
    );
    let call_val = call_resp.expect("call resp");
    assert_ne!(call_val["result"]["isError"], json!(true));
    let payload_text = call_val["result"]["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(payload_text).expect("json result");
    let run_id = parsed["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(parsed["workflow_id"], json!("wf_weekly-report"));
    stack
        .engine
        .run_until_idle("space_default", &run_id)
        .await
        .expect("run");
    assert_eq!(stack.tool_spy.count_for("s1"), 1);

    // 5. Restricted sub-workflow (`invocation_restriction: Some(...)`) MUST NOT appear in `tools/list`
    //    AND `one_run_workflow` MUST reject direct chat invocation!
    let mut restricted = make_wf(
        "wf_secret_sub",
        "受限发送子流",
        "ready",
        vec![make_step("sub_s1", "tool", "敏感外发")],
    );
    restricted.invocation_restriction = Some(WorkflowInvocationRestriction {
        allowed_parent_workflow_id: "wf_parent_only".to_string(),
        allowed_parent_node_id: "n_call".to_string(),
        require_preceding_human_confirm: true,
    });
    stack.workflows.save_workflow(restricted).expect("save restricted");
    assert!(
        !mcp_tool_names(&stack.mcp, &scope).contains(&dynamic_workflow_tool_name("wf_secret_sub")),
        "Restricted sub-workflow must NOT be exposed in MCP tools/list"
    );
    let (_, bad_call, _) = stack.mcp.dispatch_rpc_for_test(
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "one_run_workflow",
                "arguments": { "workflow_id": "wf_secret_sub" }
            }
        }),
        &scope,
    );
    assert_eq!(bad_call.unwrap()["result"]["isError"], json!(true));

    // 6. Disabling `chat_callable = false` bumps revision & removes dynamic tool cleanly!
    let mut disabled = stack
        .workflows
        .list_workflows(Some("space_default"))
        .unwrap()
        .into_iter()
        .find(|w| w.id == "wf_weekly-report")
        .unwrap();
    disabled.chat_callable = false;
    let rev_before_disable = stack.mcp.tools_list_revision();
    stack.workflows.save_workflow(disabled).expect("disable");
    assert!(stack.mcp.tools_list_revision() > rev_before_disable);
    assert!(!mcp_tool_names(&stack.mcp, &scope).contains(&dyn_name));

    // 7. Re-enable & delete -> bumps revision & disappears!
    let rev_before_del = stack.mcp.tools_list_revision();
    assert!(stack
        .workflows
        .delete_workflow(Some("space_default"), "wf_weekly-report")
        .expect("delete"));
    assert!(stack.mcp.tools_list_revision() > rev_before_del);
}

// ============================================================================
// Test 2: A26, A29, A90, A119, A204 — Three Entries (Chat / Task / Schedule)
// ============================================================================

#[tokio::test]
async fn a26_a29_a90_a119_a204_three_entry_unified_execution_and_zero_pollution() {
    let db = Database::open_in_memory().expect("db");
    let stack = build_stack(
        db.clone(),
        "boot_three",
        CapacityLimits::default(),
        Arc::new(RecordingToolExecutor::new()),
        Arc::new(RecordingAgentDriver::new()),
    );

    let wf = make_wf(
        "wf_multi_entry",
        "统一复核流程",
        "ready",
        vec![
            make_step("fetch_data", "tool", "采集数据"),
            make_step("analyze_dyn", "dynamic_agent", "动态整理"),
        ],
    );
    stack.workflows.save_workflow(wf).expect("save wf");

    // Entry 1: Chat MCP dynamic tool
    let scope = default_chat_scope();
    let (_, chat_resp, _) = stack.mcp.dispatch_rpc_for_test(
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": dynamic_workflow_tool_name("wf_multi_entry"),
                "arguments": { "initial_input": "from_chat_alpha" }
            }
        }),
        &scope,
    );
    let chat_run_id: String = serde_json::from_str::<Value>(
        chat_resp.unwrap()["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    stack
        .engine
        .run_until_idle("space_default", &chat_run_id)
        .await
        .unwrap();

    // Entry 2: Local Schedule trigger
    let rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            id: None,
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            weekdays: vec![],
            day_of_month: 1,
            time: "09:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_multi_entry".to_string()),
            workflow_name: Some("统一复核流程".to_string()),
            delivery_note: String::new(),
            miss_policy: "skip_and_notify".to_string(),
            created_by: Some("manual".to_string()),
            ..Default::default()
        })
        .expect("save schedule");
    let sched_res = stack
        .triggers
        .trigger_once(Some("space_default"), &rule.id, false)
        .expect("trigger schedule");
    let sched_run_id = sched_res.workflow_run_id.expect("schedule run_id");
    stack
        .engine
        .run_until_idle("space_default", &sched_run_id)
        .await
        .unwrap();

    // Verify A90/A119/A204 BEFORE creating the Task order: 0 work_orders, 0 work_units, 0 agents!
    let (orders_cnt, units_cnt, agents_cnt): (i64, i64, i64) = db
        .read_snapshot(|c| {
            let o: i64 = c.query_row("SELECT COUNT(1) FROM work_orders", [], |r| r.get(0))?;
            let u: i64 = c.query_row("SELECT COUNT(1) FROM work_units", [], |r| r.get(0))?;
            let a: i64 = c.query_row("SELECT COUNT(1) FROM agents", [], |r| r.get(0))?;
            Ok((o, u, a))
        })
        .unwrap();
    assert_eq!((orders_cnt, units_cnt, agents_cnt), (0, 0, 0));

    // Entry 3: Task ExecutionPlan (`NodeSpec::Workflow`)!
    let task_run_id = "run_task_calls_wf".to_string();
    insert_work_order(&db, "ord_parent_1", "父任务调用流程", "");
    let mut task_wf_inputs = BTreeMap::new();
    task_wf_inputs.insert(
        "payload".to_string(),
        InputRef::Initial {
            input_key: "from_task_gamma".to_string(),
        },
    );
    let mut init_vals = BTreeMap::new();
    init_vals.insert(
        "from_task_gamma".to_string(),
        MaterialVersion {
            resource_kind: "text".to_string(),
            resource_id: "task_gamma_material".to_string(),
            version: "v1".to_string(),
            unit_id: None,
            origin: None,
            verification_ids: Vec::new(),
        },
    );
    stack
        .engine
        .execute_command(EngineCommand {
            request_id: "req_task_plan".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: task_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "ord_parent_1".to_string(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![ExecutionNode {
                        node_id: "n_call_wf".to_string(),
                        title: "执行复核工作流".to_string(),
                        prerequisites: Vec::new(),
                        inputs: task_wf_inputs,
                        outputs: vec![OutputSpec {
                            name: "result".to_string(),
                            value_type: "workflow_run".to_string(),
                        }],
                        spec: NodeSpec::Workflow(WorkflowSpec {
                            workflow_id: "wf_multi_entry".to_string(),
                            version: VersionChoice::Effective {},
                            required_outputs: Vec::new(),
                        }),
                    }],
                    required_outputs: BTreeMap::from([(
                        "wf_out".to_string(),
                        InputRef::Upstream {
                            node_id: "n_call_wf".to_string(),
                            output: "result".to_string(),
                        },
                    )]),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("call workflow"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["n_call_wf".to_string()],
                    end_nodes: vec!["n_call_wf".to_string()],
                    allowed_nodes: BTreeSet::from(["n_call_wf".to_string()]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: init_vals,
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .expect("submit task plan");
    link_work_order_run(&db, "ord_parent_1", &task_run_id);

    stack
        .engine
        .run_until_idle("space_default", &task_run_id)
        .await
        .expect("drive task");

    let task_snap = stack
        .engine
        .snapshot("space_default", &task_run_id)
        .unwrap()
        .unwrap();
    assert_eq!(task_snap.run.status, ExecutionStatus::Completed);
    let task_outs = &task_snap.run.result.as_ref().unwrap().outputs;
    let child_ref_mat = task_outs
        .get("n_call_wf.result")
        .or_else(|| task_outs.get("wf_out"))
        .expect("task child workflow output");
    let task_child_run_id = child_ref_mat.unit_id.clone().expect("child run_id ref");

    // All 3 runs are distinct, completed, traced to version 1, and ZERO agents polluted!
    let distinct_runs: BTreeSet<String> = [chat_run_id, sched_run_id, task_child_run_id]
        .into_iter()
        .collect();
    assert_eq!(distinct_runs.len(), 3);
    for rid in &distinct_runs {
        let r = stack
            .workflows
            .get_workflow_run(Some("space_default"), rid)
            .unwrap()
            .unwrap();
        assert_eq!(r.status, "completed");
        assert_eq!(r.definition_version, 1);
    }
    assert_eq!(stack.tool_spy.count_for("fetch_data"), 3);
    assert_eq!(stack.agent_driver.count(), 3);
    let agents_after: i64 = db
        .read_snapshot(|c| {
            c.query_row("SELECT COUNT(1) FROM agents", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(agents_after, 0, "Dynamic roles across all 3 entries must create 0 agents rows");
}

// ============================================================================
// Test 3: A27, A30, A123, A132, A141, A166, A174
// Deep Nesting + Restart Idempotency + Multi-Run + Strict Scoping + CLI Switch
// ============================================================================

#[tokio::test]
async fn a27_a30_a123_a132_a141_a166_a174_bidirectional_nesting_restart_scoping_and_cli_switch() {
    let db = Database::open_in_memory().expect("db");
    let tool_spy = Arc::new(RecordingToolExecutor::new());
    let agent_driver = Arc::new(RecordingAgentDriver::new());
    let stack1 = build_stack(
        db.clone(),
        "boot_nest_1",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver.clone(),
    );

    // --- Part A (A27, A123): Task -> Child Workflow -> Delegated Order -> Core Restart -> Wakeup ---
    let mut del_step = make_step("wf_delegate", "task", "委派验收子任务");
    del_step.delegate_agent_id = Some("ag_backend".to_string());
    del_step.delegate_creation_mode = Some("auto".to_string());
    let child_wf = make_wf(
        "wf_nested_delegate",
        "带委派子流",
        "ready",
        vec![
            make_step("wf_prep", "tool", "准备材料"),
            del_step,
            make_step("wf_finish", "tool", "汇总发布"),
        ],
    );
    stack1.workflows.save_workflow(child_wf).unwrap();

    let parent_task_run = "run_parent_nest".to_string();
    insert_work_order(&db, "ord_top_nest", "顶层协调任务", "");

    // Also include a sibling node producing a secret token (`A141`) NOT wired into `n_sub_wf`!
    stack1
        .engine
        .execute_command(EngineCommand {
            request_id: "req_nest_plan".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: parent_task_run.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "ord_top_nest".to_string(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![
                        ExecutionNode {
                            node_id: "n_secret_sibling".to_string(),
                            title: "私有兄弟步骤".to_string(),
                            prerequisites: Vec::new(),
                            inputs: BTreeMap::from([(
                                "secret".to_string(),
                                InputRef::Initial {
                                    input_key: "secret_sibling_token".to_string(),
                                },
                            )]),
                            outputs: vec![OutputSpec {
                                name: "result".to_string(),
                                value_type: "tool_output".to_string(),
                            }],
                            spec: NodeSpec::Tool(ToolSpec {
                                capability_id: "local.secret".to_string(),
                                operation: "read".to_string(),
                                contract_version: "1".to_string(),
                            }),
                        },
                        ExecutionNode {
                            node_id: "n_sub_wf".to_string(),
                            title: "调用子工作流".to_string(),
                            prerequisites: vec![Requirement::Succeeded {
                                node_id: "n_secret_sibling".to_string(),
                            }],
                            // A141: ONLY `public_brief` is wired — NEVER `secret_sibling_token`!
                            inputs: BTreeMap::from([(
                                "brief".to_string(),
                                InputRef::Initial {
                                    input_key: "public_brief".to_string(),
                                },
                            )]),
                            outputs: vec![OutputSpec {
                                name: "result".to_string(),
                                value_type: "workflow_run".to_string(),
                            }],
                            spec: NodeSpec::Workflow(WorkflowSpec {
                                workflow_id: "wf_nested_delegate".to_string(),
                                version: VersionChoice::Effective {},
                                required_outputs: Vec::new(),
                            }),
                        },
                    ],
                    required_outputs: BTreeMap::from([(
                        "final".to_string(),
                        InputRef::Upstream {
                            node_id: "n_sub_wf".to_string(),
                            output: "result".to_string(),
                        },
                    )]),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("deep nesting"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["n_secret_sibling".to_string()],
                    end_nodes: vec!["n_sub_wf".to_string()],
                    allowed_nodes: BTreeSet::from([
                        "n_secret_sibling".to_string(),
                        "n_sub_wf".to_string(),
                    ]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::from([
                        (
                            "secret_sibling_token".to_string(),
                            MaterialVersion {
                                resource_kind: "secret".to_string(),
                                resource_id: "TOP_SECRET_DO_NOT_LEAK".to_string(),
                                version: "v1".to_string(),
                                unit_id: None,
                                origin: None,
                                verification_ids: Vec::new(),
                            },
                        ),
                        (
                            "public_brief".to_string(),
                            MaterialVersion {
                                resource_kind: "brief".to_string(),
                                resource_id: "PUBLIC_SCOPED_BRIEF".to_string(),
                                version: "v1".to_string(),
                                unit_id: None,
                                origin: None,
                                verification_ids: Vec::new(),
                            },
                        ),
                    ]),
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .unwrap();

    link_work_order_run(&db, "ord_top_nest", &parent_task_run);

    stack1
        .engine
        .run_until_idle("space_default", &parent_task_run)
        .await
        .unwrap();

    // Verify child workflow & delegated order created ONCE each, both Waiting on dependencies!
    let link_wf = db
        .read_snapshot(|c| wf_store::get_nested_link_in_tx(c, &parent_task_run, "n_sub_wf", 1))
        .unwrap()
        .expect("parent->child workflow link");
    let child_wf_run_id = link_wf.child_run_id.clone().expect("child wf run_id");
    let link_ord = db
        .read_snapshot(|c| wf_store::get_nested_link_in_tx(c, &child_wf_run_id, "wf_delegate", 1))
        .unwrap()
        .expect("child wf->delegated order link");
    let delegated_order_id = link_ord.child_order_id.clone().expect("delegated order_id");

    // A141 check: `wf_prep` inside child workflow received ONLY `PUBLIC_SCOPED_BRIEF` and ZERO `TOP_SECRET_DO_NOT_LEAK`!
    let child_inputs = tool_spy.inputs_for("wf_prep");
    assert_eq!(child_inputs.len(), 1);
    assert!(child_inputs[0].contains("PUBLIC_SCOPED_BRIEF"));
    assert!(
        !child_inputs[0].contains("TOP_SECRET_DO_NOT_LEAK"),
        "A141 violation: sibling secret leaked into child workflow!"
    );

    // Simulate Core restart (`boot_nest_2`) mid-wait!
    drop(stack1);
    let stack2 = build_stack(
        db.clone(),
        "boot_nest_2",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver.clone(),
    );

    // Premature / concurrent recheck before child order settles MUST NOT duplicate order or advance parent!
    let _ = wake_parent_for_child_source(&db, &stack2.engine, "space_default", &delegated_order_id);
    stack2
        .engine
        .run_until_idle("space_default", &child_wf_run_id)
        .await
        .unwrap();
    let order_cnt_mid: i64 = db
        .read_snapshot(|c| {
            c.query_row("SELECT COUNT(1) FROM work_orders", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(order_cnt_mid, 2, "Must have ONLY ord_top_nest + 1 delegated order (zero dupes)");

    // Mark delegated child order `"delivered"` & send DUPLICATE wakeups -> child & parent finish ONCE!
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE work_orders SET status = 'delivered' WHERE id = ?1",
            params![delegated_order_id],
        )?;
        Ok(())
    })
    .unwrap();
    let w1 = wake_parent_for_child_source(&db, &stack2.engine, "space_default", &delegated_order_id)
        .unwrap();
    let w2 = wake_parent_for_child_source(&db, &stack2.engine, "space_default", &delegated_order_id)
        .unwrap();
    assert_eq!(w1, 1);
    assert_eq!(w2, 0, "Duplicate wakeup must be idempotent no-op");

    stack2
        .engine
        .run_until_idle("space_default", &child_wf_run_id)
        .await
        .unwrap();
    assert_eq!(
        stack2
            .engine
            .snapshot("space_default", &child_wf_run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        ExecutionStatus::Completed
    );
    assert_eq!(tool_spy.count_for("wf_finish"), 1);

    let pw1 = wake_parent_for_child_source(&db, &stack2.engine, "space_default", &child_wf_run_id)
        .unwrap();
    assert_eq!(pw1, 1);
    stack2
        .engine
        .run_until_idle("space_default", &parent_task_run)
        .await
        .unwrap();
    assert_eq!(
        stack2
            .engine
            .snapshot("space_default", &parent_task_run)
            .unwrap()
            .unwrap()
            .run
            .status,
        ExecutionStatus::Completed
    );

    // --- Part A2: Cancelling a required child order surfaces exact blocking reason (`A27`) ---
    let cancel_wf_run = stack2
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_nested_delegate".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &cancel_wf_run.id)
        .await
        .unwrap();
    let del_link_2 = db
        .read_snapshot(|c| wf_store::get_nested_link_in_tx(c, &cancel_wf_run.id, "wf_delegate", 1))
        .unwrap()
        .unwrap();
    let del_ord_2 = del_link_2.child_order_id.unwrap();
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE work_orders SET status = 'cancelled' WHERE id = ?1",
            params![del_ord_2],
        )?;
        Ok(())
    })
    .unwrap();
    wake_parent_for_child_source(&db, &stack2.engine, "space_default", &del_ord_2).unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &cancel_wf_run.id)
        .await
        .unwrap();
    let failed_wf = stack2
        .workflows
        .get_workflow_run(Some("space_default"), &cancel_wf_run.id)
        .unwrap()
        .unwrap();
    assert_eq!(failed_wf.status, "failed");
    assert_eq!(tool_spy.count_for("wf_finish"), 1, "Downstream finish must remain blocked on cancel");

    // --- Part B (A30, A132): Task tracking 2 child workflow runs + explicit final confirmation ---
    let wf_simple = make_wf(
        "wf_quick_check",
        "快速核验流",
        "ready",
        vec![make_step("q_step", "tool", "核验")],
    );
    stack2.workflows.save_workflow(wf_simple).unwrap();
    let multi_run_id = "run_multi_wf_task".to_string();
    insert_work_order(&db, "ord_multi_wf", "双子流交付任务", "");
    stack2
        .engine
        .execute_command(EngineCommand {
            request_id: "req_multi_wf".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: multi_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "ord_multi_wf".to_string(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![
                        ExecutionNode {
                            node_id: "call_a".to_string(),
                            title: "子流 A".to_string(),
                            prerequisites: Vec::new(),
                            inputs: BTreeMap::new(),
                            outputs: vec![OutputSpec {
                                name: "result".to_string(),
                                value_type: "workflow_run".to_string(),
                            }],
                            spec: NodeSpec::Workflow(WorkflowSpec {
                                workflow_id: "wf_quick_check".to_string(),
                                version: VersionChoice::Effective {},
                                required_outputs: Vec::new(),
                            }),
                        },
                        ExecutionNode {
                            node_id: "call_b".to_string(),
                            title: "子流 B".to_string(),
                            prerequisites: Vec::new(),
                            inputs: BTreeMap::new(),
                            outputs: vec![OutputSpec {
                                name: "result".to_string(),
                                value_type: "workflow_run".to_string(),
                            }],
                            spec: NodeSpec::Workflow(WorkflowSpec {
                                workflow_id: "wf_quick_check".to_string(),
                                version: VersionChoice::Effective {},
                                required_outputs: Vec::new(),
                            }),
                        },
                        ExecutionNode {
                            node_id: "final_accept".to_string(),
                            title: "最终人工确认交付".to_string(),
                            prerequisites: vec![
                                Requirement::Succeeded {
                                    node_id: "call_a".to_string(),
                                },
                                Requirement::Succeeded {
                                    node_id: "call_b".to_string(),
                                },
                            ],
                            inputs: BTreeMap::new(),
                            outputs: vec![OutputSpec {
                                name: "approval".to_string(),
                                value_type: "human_decision".to_string(),
                            }],
                            spec: NodeSpec::Human(HumanSpec {
                                purpose: Purpose::Acceptance,
                                assignee: "user".to_string(),
                                actions: vec!["approve".to_string(), "reject".to_string()],
                                material_scope: vec!["call_a".to_string(), "call_b".to_string()],
                            }),
                        },
                    ],
                    required_outputs: BTreeMap::from([(
                        "delivered".to_string(),
                        InputRef::Upstream {
                            node_id: "final_accept".to_string(),
                            output: "approval".to_string(),
                        },
                    )]),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("multi-wf"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["call_a".to_string(), "call_b".to_string()],
                    end_nodes: vec!["final_accept".to_string()],
                    allowed_nodes: BTreeSet::from([
                        "call_a".to_string(),
                        "call_b".to_string(),
                        "final_accept".to_string(),
                    ]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .unwrap();
    link_work_order_run(&db, "ord_multi_wf", &multi_run_id);
    stack2
        .engine
        .run_until_idle("space_default", &multi_run_id)
        .await
        .unwrap();
    let multi_snap = stack2
        .engine
        .snapshot("space_default", &multi_run_id)
        .unwrap()
        .unwrap();
    assert_eq!(multi_snap.run.status, ExecutionStatus::Waiting, "Must wait for final confirmation");
    let child_links = db
        .read_snapshot(|c| wf_store::list_child_links_for_parent_in_tx(c, "space_default", &multi_run_id))
        .unwrap();
    assert_eq!(child_links.len(), 2, "Task must track BOTH child workflow runs independently");
    assert_ne!(child_links[0].child_run_id, child_links[1].child_run_id);

    // --- Part C (A166, A174): Frozen Start Version + CLI Switch + Core Restart + `one_get_workflow_run` ---
    let mut wf_ppt = make_wf(
        "wf_ppt_maker",
        "汇报 PPT 生成",
        "ready",
        vec![
            make_step("ppt_draft", "tool", "生成 PPT 草稿"),
            make_step("ppt_confirm", "human_confirm", "审阅 PPT"),
            make_step("ppt_export", "tool", "导出 PPTX"),
        ],
    );
    stack2.workflows.save_workflow(wf_ppt.clone()).unwrap();
    let run_v1 = stack2
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_ppt_maker".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &run_v1.id)
        .await
        .unwrap();
    assert_eq!(
        stack2
            .workflows
            .get_workflow_run(Some("space_default"), &run_v1.id)
            .unwrap()
            .unwrap()
            .status,
        "awaiting_confirm"
    );

    // Edit workflow to v2 (`version = 2`) & switch harness (`codex`) WHILE v1 run is waiting!
    wf_ppt.version = 2;
    wf_ppt.harness_policy = "codex".to_string();
    wf_ppt.steps.push(make_step("ppt_v2_extra", "tool", "v2 新增步骤"));
    stack2.workflows.save_workflow(wf_ppt).unwrap();

    // Simulate Core restart + CLI switch (`boot_nest_3`)!
    drop(stack2);
    let stack3 = build_stack(
        db.clone(),
        "boot_nest_3",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver,
    );

    // Confirm & finish v1 run -> MUST keep frozen `definition_version == 1` & NEVER run `ppt_v2_extra`!
    stack3
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &run_v1.id,
            SubmitWorkflowConfirmInput {
                draft_title: "Q4 汇报".to_string(),
                draft_body: "已核对".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_confirm".to_string(),
                    label: "放行继续".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    stack3
        .engine
        .run_until_idle("space_default", &run_v1.id)
        .await
        .unwrap();
    assert_eq!(tool_spy.count_for("ppt_v2_extra"), 0, "A166: resumed v1 run must NOT run v2 steps");

    // Persist delivered PPT artifact & query via `one_get_workflow_run` after CLI switch (`A174`)!
    let now = now_epoch();
    db.write_tx(|tx| {
        wf_store::insert_artifact_in_tx(
            tx,
            &WorkflowArtifactRecord {
                artifact_id: "art_ppt_q4".to_string(),
                space_id: "space_default".to_string(),
                run_id: run_v1.id.clone(),
                node_id: "ppt_export".to_string(),
                generation: 1,
                kind: "final_deliverable".to_string(),
                label: "Q4_Report.pptx".to_string(),
                content_text: Some("PPTX binary summary".to_string()),
                storage_path: Some("/sandbox/Q4_Report.pptx".to_string()),
                status: "active".to_string(),
                expires_at: None,
                created_at: now,
                updated_at: now,
                purged_at: None,
                active_ref_count: 0,
            },
        )
    })
    .unwrap();

    let scope = default_chat_scope();
    let (_, get_resp, _) = stack3.mcp.dispatch_rpc_for_test(
        &json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "one_get_workflow_run",
                "arguments": { "run_id": run_v1.id }
            }
        }),
        &scope,
    );
    let get_val: Value = serde_json::from_str(
        get_resp.unwrap()["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(get_val["run"]["id"], json!(run_v1.id));
    assert_eq!(get_val["run"]["definitionVersion"], json!(1));
    assert_eq!(get_val["run"]["status"], json!("completed"));
    assert_eq!(get_val["artifacts"][0]["label"], json!("Q4_Report.pptx"));
}

// ============================================================================
// Test 4: A35 — Workflow `task` Step `ask_at_runtime` Restart + Reject + Approve
// ============================================================================

#[tokio::test]
async fn a35_workflow_delegated_task_ask_at_runtime_restart_reject_and_approve() {
    let db = Database::open_in_memory().expect("db");
    let tool_spy = Arc::new(RecordingToolExecutor::new());
    let agent_driver = Arc::new(RecordingAgentDriver::new());
    let stack1 = build_stack(
        db.clone(),
        "boot_a35_1",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver.clone(),
    );

    let mut del_step = make_step("step_delegate", "task", "设计封面图任务");
    del_step.prompt = Some("交付 1080p 宣传封面图".to_string());
    del_step.delegate_agent_id = Some("ag_designer".to_string());
    del_step.delegate_creation_mode = Some("ask_at_runtime".to_string());

    let wf = make_wf(
        "wf_ask_delegate",
        "发版前先问我再委派",
        "ready",
        vec![
            make_step("step_prep", "tool", "准备素材"),
            del_step,
            make_step("step_release", "tool", "对外发布"),
        ],
    );
    stack1.workflows.save_workflow(wf).unwrap();

    // --- Run 1: Restart mid-wait + Reject -> 0 work_orders created, downstream blocked! ---
    let run_rej = stack1
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_ask_delegate".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack1
        .engine
        .run_until_idle("space_default", &run_rej.id)
        .await
        .unwrap();

    let count_orders = |db: &Database| -> i64 {
        db.read_snapshot(|c| {
            c.query_row("SELECT COUNT(1) FROM work_orders", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap()
    };
    assert_eq!(count_orders(&db), 0, "Before user decision, 0 work_orders may be created");

    // Simulate Core restart (`boot_a35_2`) & verify persisted goal/assignee/deliverable!
    drop(stack1);
    let stack2 = build_stack(
        db.clone(),
        "boot_a35_2",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver,
    );
    let snap_after_restart = stack2
        .engine
        .snapshot("space_default", &run_rej.id)
        .unwrap()
        .unwrap();
    assert_eq!(snap_after_restart.run.status, ExecutionStatus::Waiting);
    let wait = snap_after_restart
        .open_waits
        .iter()
        .find(|w| w.node_id.as_deref() == Some("step_delegate"))
        .expect("persisted ask_at_runtime wait");
    match &wait.scope {
        WaitScope::Approval { materials, .. } => {
            assert_eq!(materials["goal"].resource_id, "设计封面图任务");
            assert_eq!(materials["assignee"].resource_id, "ag_designer");
            assert_eq!(materials["deliverable"].resource_id, "交付 1080p 宣传封面图");
        }
        other => panic!("Expected Approval wait, got {other:?}"),
    }

    // Reject delegation -> 0 work_orders, downstream `step_release` NEVER runs!
    stack2
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &run_rej.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(wait.wait_id.clone()),
                decision: Some("reject".to_string()),
                draft_title: "拒绝委派".to_string(),
                draft_body: "暂不创建".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &run_rej.id)
        .await
        .unwrap();
    assert_eq!(count_orders(&db), 0);
    assert_eq!(tool_spy.count_for("step_release"), 0);
    assert_eq!(
        stack2
            .workflows
            .get_workflow_run(Some("space_default"), &run_rej.id)
            .unwrap()
            .unwrap()
            .status,
        "failed"
    );

    // --- Run 2: Approve -> creates EXACTLY 1 work_orders row -> deliver -> release runs ONCE! ---
    let run_ok = stack2
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_ask_delegate".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &run_ok.id)
        .await
        .unwrap();
    assert_eq!(count_orders(&db), 0);

    stack2
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &run_ok.id,
            SubmitWorkflowConfirmInput {
                decision: Some("approve".to_string()),
                draft_title: "同意委派".to_string(),
                draft_body: "创建封面任务".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &run_ok.id)
        .await
        .unwrap();
    assert_eq!(count_orders(&db), 1, "Approval must create EXACTLY 1 delegated work order");

    let link = db
        .read_snapshot(|c| wf_store::get_nested_link_in_tx(c, &run_ok.id, "step_delegate", 1))
        .unwrap()
        .expect("bound delegated order");
    let order_id = link.child_order_id.unwrap();
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE work_orders SET status = 'delivered' WHERE id = ?1",
            params![order_id],
        )?;
        Ok(())
    })
    .unwrap();
    wake_parent_for_child_source(&db, &stack2.engine, "space_default", &order_id).unwrap();
    stack2
        .engine
        .run_until_idle("space_default", &run_ok.id)
        .await
        .unwrap();
    assert_eq!(tool_spy.count_for("step_release"), 1);
    assert_eq!(
        stack2
            .workflows
            .get_workflow_run(Some("space_default"), &run_ok.id)
            .unwrap()
            .unwrap()
            .status,
        "completed"
    );
}

// ============================================================================
// Test 5: A41 — Restricted Sub-Workflow Binding & Required Preceding Confirm
// ============================================================================

#[tokio::test]
async fn a41_restricted_subworkflow_binding_and_preceding_confirm_guard() {
    let db = Database::open_in_memory().expect("db");
    let tool_spy = Arc::new(RecordingToolExecutor::new());
    let stack = build_stack(
        db,
        "boot_a41",
        CapacityLimits::default(),
        tool_spy.clone(),
        Arc::new(RecordingAgentDriver::new()),
    );

    let mut restricted_sub = make_wf(
        "wf_prod_deploy_sub",
        "生产环境发布子流",
        "ready",
        vec![make_step("deploy_exec", "tool", "执行生产发版")],
    );
    restricted_sub.invocation_restriction = Some(WorkflowInvocationRestriction {
        allowed_parent_workflow_id: "wf_release_parent".to_string(),
        allowed_parent_node_id: "step_call_deploy".to_string(),
        require_preceding_human_confirm: true,
    });
    stack.workflows.save_workflow(restricted_sub).unwrap();

    // Case 1: Direct launch -> REJECTED!
    let direct_err = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_prod_deploy_sub".to_string(),
                ..Default::default()
            },
            0,
        )
        .expect_err("direct launch must be forbidden");
    assert!(
        direct_err.code.contains("restricted_subworkflow_forbidden")
            || direct_err.detail.contains("restricted_subworkflow_forbidden"),
        "unexpected err: {direct_err:?}"
    );

    // Helper for calling step
    let mut call_step = make_step("step_call_deploy", "workflow", "调用生产发布子流");
    call_step.target_workflow_id = Some("wf_prod_deploy_sub".to_string());

    // Case 2: Copied parent workflow (different workflow_id) with identical steps -> REJECTED!
    let copied_parent = make_wf(
        "wf_release_parent_COPY",
        "复制的父流",
        "ready",
        vec![
            make_step("step_confirm", "human_confirm", "审批"),
            call_step.clone(),
        ],
    );
    stack.workflows.save_workflow(copied_parent).unwrap();
    let r_copy = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_release_parent_COPY".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_copy.id).await.unwrap();
    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &r_copy.id,
            SubmitWorkflowConfirmInput {
                draft_title: "审批".to_string(),
                draft_body: "放行".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_confirm".to_string(),
                    label: "放行继续".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_copy.id).await.unwrap();
    assert_eq!(
        stack
            .workflows
            .get_workflow_run(Some("space_default"), &r_copy.id)
            .unwrap()
            .unwrap()
            .status,
        "failed"
    );
    assert_eq!(tool_spy.count_for("deploy_exec"), 0);

    // Case 3: Legit parent workflow edited to REMOVE preceding confirmation -> REJECTED!
    let stripped_parent = make_wf(
        "wf_release_parent",
        "合法父流（误删确认步）",
        "ready",
        vec![call_step.clone()],
    );
    stack.workflows.save_workflow(stripped_parent).unwrap();
    let r_stripped = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_release_parent".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack
        .engine
        .run_until_idle("space_default", &r_stripped.id)
        .await
        .unwrap();
    assert_eq!(
        stack
            .workflows
            .get_workflow_run(Some("space_default"), &r_stripped.id)
            .unwrap()
            .unwrap()
            .status,
        "failed"
    );
    assert_eq!(tool_spy.count_for("deploy_exec"), 0);

    // Case 4: Legit parent workflow WITH preceding Human confirm -> approved -> SUCCEEDS!
    let legit_parent = make_wf(
        "wf_release_parent",
        "合法父流",
        "ready",
        vec![make_step("step_confirm", "human_confirm", "发版人工审批"), call_step],
    );
    stack.workflows.save_workflow(legit_parent).unwrap();
    let r_legit = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_release_parent".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_legit.id).await.unwrap();
    assert_eq!(tool_spy.count_for("deploy_exec"), 0, "Must not deploy before confirm");
    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &r_legit.id,
            SubmitWorkflowConfirmInput {
                draft_title: "审批通过".to_string(),
                draft_body: "允许发版".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_confirm".to_string(),
                    label: "放行继续".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_legit.id).await.unwrap();
    assert_eq!(tool_spy.count_for("deploy_exec"), 1);
    assert_eq!(
        stack
            .workflows
            .get_workflow_run(Some("space_default"), &r_legit.id)
            .unwrap()
            .unwrap()
            .status,
        "completed"
    );
}

// ============================================================================
// Test 6: Direct/Indirect Cycle, MAX_EVENT_HOPS, and Single-Slot Zero Deadlock
// ============================================================================

#[tokio::test]
async fn recursion_cycle_max_hops_and_single_slot_zero_deadlock() {
    let db = Database::open_in_memory().expect("db");
    // Enforce global_max = 1, default_per_agent_max = 1 to prove zero parent-child slot deadlock!
    let stack = build_stack(
        db.clone(),
        "boot_guard",
        CapacityLimits {
            global_max: 1,
            default_per_agent_max: 1,
            direct_reply_reservation: 0,
            ..CapacityLimits::default()
        },
        Arc::new(RecordingToolExecutor::new()),
        Arc::new(RecordingAgentDriver::new()),
    );

    // 1. Direct cycle: `wf_self -> wf_self`
    let mut self_call = make_step("call_self", "workflow", "自调用");
    self_call.target_workflow_id = Some("wf_self".to_string());
    stack
        .workflows
        .save_workflow(make_wf("wf_self", "直接自环", "ready", vec![self_call]))
        .unwrap();
    let r_self = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_self".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_self.id).await.unwrap();
    let snap_self = stack.engine.snapshot("space_default", &r_self.id).unwrap().unwrap();
    assert_eq!(snap_self.run.status, ExecutionStatus::Failed);
    assert!(
        snap_self
            .attempts
            .iter()
            .any(|a| a.error.as_ref().map(|e| e.code.as_str()) == Some("workflow.recursion_cycle_detected")),
        "Expected node attempt failure code workflow.recursion_cycle_detected, got {:?}",
        snap_self.attempts
    );

    // 2. Indirect cycle: `wf_ind -> delegated task ord_ind -> wf_ind`
    let mut ind_task_step = make_step("del_ind", "task", "委派间接环");
    ind_task_step.delegate_creation_mode = Some("auto".to_string());
    stack
        .workflows
        .save_workflow(make_wf("wf_ind", "间接环流", "ready", vec![ind_task_step]))
        .unwrap();
    let r_ind = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_ind".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_ind.id).await.unwrap();
    let ind_link = db
        .read_snapshot(|c| wf_store::get_nested_link_in_tx(c, &r_ind.id, "del_ind", 1))
        .unwrap()
        .unwrap();
    let ord_ind_id = ind_link.child_order_id.unwrap();
    let ord_ind_run = "run_ord_ind_back_to_wf".to_string();
    stack
        .engine
        .execute_command(EngineCommand {
            request_id: "req_ind_back".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: ord_ind_run.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: ord_ind_id.clone(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![ExecutionNode {
                        node_id: "n_back".to_string(),
                        title: "回调 wf_ind".to_string(),
                        prerequisites: Vec::new(),
                        inputs: BTreeMap::new(),
                        outputs: vec![OutputSpec {
                            name: "result".to_string(),
                            value_type: "workflow_run".to_string(),
                        }],
                        spec: NodeSpec::Workflow(WorkflowSpec {
                            workflow_id: "wf_ind".to_string(),
                            version: VersionChoice::Effective {},
                            required_outputs: Vec::new(),
                        }),
                    }],
                    required_outputs: BTreeMap::new(),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("indirect cycle"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["n_back".to_string()],
                    end_nodes: vec!["n_back".to_string()],
                    allowed_nodes: BTreeSet::from(["n_back".to_string()]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .unwrap();
    link_work_order_run(&db, &ord_ind_id, &ord_ind_run);
    stack
        .engine
        .run_until_idle("space_default", &ord_ind_run)
        .await
        .unwrap();
    let snap_ind = stack.engine.snapshot("space_default", &ord_ind_run).unwrap().unwrap();
    assert_eq!(snap_ind.run.status, ExecutionStatus::Failed);
    assert!(
        snap_ind
            .attempts
            .iter()
            .any(|a| a.error.as_ref().map(|e| e.code.as_str()) == Some("workflow.recursion_cycle_detected")),
        "Expected indirect cycle failure code workflow.recursion_cycle_detected, got {:?}",
        snap_ind.attempts
    );

    // 3. Chain depth > MAX_EVENT_HOPS (8) -> blocked with `workflow.max_hops_exceeded`!
    let leaf_wf = make_wf("wf_hop_9", "Hop 9", "ready", vec![make_step("h9", "tool", "leaf")]);
    stack.workflows.save_workflow(leaf_wf).unwrap();
    for i in (1..=MAX_EVENT_HOPS).rev() {
        let mut s = make_step(&format!("call_{}", i + 1), "workflow", &format!("Hop {i}"));
        s.target_workflow_id = Some(format!("wf_hop_{}", i + 1));
        stack
            .workflows
            .save_workflow(make_wf(&format!("wf_hop_{i}"), &format!("Hop {i}"), "ready", vec![s]))
            .unwrap();
    }
    let r_hop = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_hop_1".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_hop.id).await.unwrap();
    assert_eq!(
        stack
            .engine
            .snapshot("space_default", &r_hop.id)
            .unwrap()
            .unwrap()
            .run
            .status,
        ExecutionStatus::Failed
    );
    assert_eq!(stack.tool_spy.count_for("h9"), 0, "Depth 9 leaf must never execute");

    // 4. Single-slot (`global_max = 1`) Parent Workflow -> Child Workflow with Dynamic Agent -> ZERO deadlock!
    let child_agent_wf = make_wf(
        "wf_child_agent_1slot",
        "单槽位子代理流",
        "ready",
        vec![make_step("child_agent", "dynamic_agent", "单槽位分析")],
    );
    let mut call_child_agent = make_step("p_call_child", "workflow", "调用子代理流");
    call_child_agent.target_workflow_id = Some("wf_child_agent_1slot".to_string());
    let parent_agent_wf = make_wf(
        "wf_parent_1slot",
        "单槽位父流",
        "ready",
        vec![
            make_step("p_agent_before", "dynamic_agent", "父前步"),
            call_child_agent,
            make_step("p_agent_after", "dynamic_agent", "父后步"),
        ],
    );
    stack.workflows.save_workflow(child_agent_wf).unwrap();
    stack.workflows.save_workflow(parent_agent_wf).unwrap();
    let r_1slot = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_parent_1slot".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &r_1slot.id).await.unwrap();
    assert_eq!(
        stack
            .workflows
            .get_workflow_run(Some("space_default"), &r_1slot.id)
            .unwrap()
            .unwrap()
            .status,
        "completed"
    );
    assert_eq!(stack.agent_driver.count(), 3);
}

// ============================================================================
// Test 7: A129, A130, A140 — Parallel Running->Waiting & Selective Rework + Stale Guard
// ============================================================================

#[tokio::test]
async fn a129_a130_a140_parallel_running_to_waiting_and_selective_rework_with_stale_guard() {
    let db = Database::open_in_memory().expect("db");
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let tool_spy = Arc::new(RecordingToolExecutor::with_gate(
        "gather_feedback",
        entered.clone(),
        release.clone(),
    ));
    let stack = build_stack(
        db,
        "boot_a129",
        CapacityLimits::default(),
        tool_spy.clone(),
        Arc::new(RecordingAgentDriver::new()),
    );

    let mut par_step = make_step("par_root", "parallel", "并行周报与客户反馈");
    par_step.parallel_branches = Some(vec![
        WorkflowParallelBranch {
            id: "lane_weekly".to_string(),
            label: "周报线".to_string(),
            steps: vec![
                make_step("draft_weekly", "tool", "起草周报"),
                make_step("confirm_weekly", "human_confirm", "确认周报"),
            ],
        },
        WorkflowParallelBranch {
            id: "lane_feedback".to_string(),
            label: "客户反馈线".to_string(),
            steps: vec![make_step("gather_feedback", "tool", "汇总客户反馈")],
        },
    ]);
    let wf = make_wf(
        "wf_parallel_a129",
        "并行周报与反馈",
        "ready",
        vec![par_step, make_step("final_merge", "tool", "总汇合")],
    );
    stack.workflows.save_workflow(wf).unwrap();
    let run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_parallel_a129".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();

    // `start_workflow_run` already spawns background `run_until_idle` on the active Tokio runtime!
    // Wait until `gather_feedback` has started running AND `confirm_weekly` has opened its wait!
    entered.notified().await;
    for _ in 0..100 {
        let snap = stack.engine.snapshot("space_default", &run.id).unwrap().unwrap();
        if snap
            .open_waits
            .iter()
            .any(|w| w.node_id.as_deref() == Some("confirm_weekly"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    // A129: While `gather_feedback` is still Running, parent run MUST stay `Running` (even though
    // `confirm_weekly` has an open approval wait)!
    let mid_snap = stack.engine.snapshot("space_default", &run.id).unwrap().unwrap();
    assert_eq!(mid_snap.run.status, ExecutionStatus::Running);
    let mid_view = stack
        .workflows
        .get_workflow_run(Some("space_default"), &run.id)
        .unwrap()
        .unwrap();
    assert_eq!(mid_view.status, "running");
    assert_eq!(mid_view.waits.len(), 1);

    // Release `gather_feedback` -> once it completes, run MUST transition to `Waiting` / `awaiting_confirm`!
    release.notify_waiters();
    for _ in 0..100 {
        let snap = stack.engine.snapshot("space_default", &run.id).unwrap().unwrap();
        if snap.run.status == ExecutionStatus::Waiting {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let settled_snap = stack.engine.snapshot("space_default", &run.id).unwrap().unwrap();
    assert_eq!(settled_snap.run.status, ExecutionStatus::Waiting);
    assert_eq!(tool_spy.count_for("gather_feedback"), 1);
    let settled_view = stack
        .workflows
        .get_workflow_run(Some("space_default"), &run.id)
        .unwrap()
        .unwrap();
    assert_eq!(settled_view.status, "awaiting_confirm");
    let gen1_wait = settled_view.waits[0].clone();

    // A130 / A140: Targeted rework of ONLY `draft_weekly` keeps `gather_feedback` Completed!
    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &run.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(gen1_wait.wait_id.clone()),
                material_set_id: gen1_wait.material_set_id.clone(),
                decision: Some("rework".to_string()),
                rework_target_node_ids: Some(vec!["draft_weekly".to_string()]),
                draft_title: "请补充风险项".to_string(),
                draft_body: "重写周报".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &run.id).await.unwrap();

    assert_eq!(tool_spy.count_for("draft_weekly"), 2, "Weekly draft must re-run on gen 2");
    assert_eq!(
        tool_spy.count_for("gather_feedback"),
        1,
        "A130: Completed sibling `gather_feedback` MUST NOT be re-run!"
    );

    // Stale gen-1 approval submission MUST be rejected!
    let stale_err = stack.workflows.submit_run_confirmation(
        Some("space_default"),
        &run.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(gen1_wait.wait_id),
            material_set_id: gen1_wait.material_set_id,
            decision: Some("approve".to_string()),
            draft_title: "过期审批".to_string(),
            draft_body: "旧草稿".to_string(),
            actions: vec![WorkflowRunConfirmAction {
                id: "act_confirm".to_string(),
                label: "放行继续".to_string(),
                hint: String::new(),
                checked: true,
                external: Some(false),
            }],
            ..Default::default()
        },
    );
    assert!(stale_err.is_err(), "A140: Stale gen-1 approval MUST be rejected");

    // Fresh gen-2 approval completes cleanly!
    let gen2_view = stack
        .workflows
        .get_workflow_run(Some("space_default"), &run.id)
        .unwrap()
        .unwrap();
    let gen2_wait = &gen2_view.waits[0];
    assert_eq!(gen2_wait.generation, Some(2));
    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &run.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(gen2_wait.wait_id.clone()),
                material_set_id: gen2_wait.material_set_id.clone(),
                decision: Some("approve".to_string()),
                draft_title: "周报 v2".to_string(),
                draft_body: "已补充风险项".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_confirm".to_string(),
                    label: "放行继续".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &run.id).await.unwrap();
    assert_eq!(tool_spy.count_for("final_merge"), 1);
    assert_eq!(tool_spy.count_for("gather_feedback"), 1);
}

// ============================================================================
// Test 8: A144, A145, A146, A147, A148, A152, A156
// Cross-Run Artifact Lease + D53 Follow-Up Suite + Partial Restart
// ============================================================================

#[tokio::test]
async fn a144_a145_a146_a147_a148_a152_a156_followup_cross_run_lease_and_partial_restart() {
    let db = Database::open_in_memory().expect("db");
    let tool_spy = Arc::new(RecordingToolExecutor::new());
    let agent_driver = Arc::new(RecordingAgentDriver::new());
    let stack = build_stack(
        db.clone(),
        "boot_d53",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver.clone(),
    );

    // 3-step PDF workflow: `gen_pdf` (tool) -> `draft_agent` (dynamic_agent) -> `confirm_send` (human_confirm) -> `send_email` (tool)
    let wf = make_wf(
        "wf_pdf_report",
        "月度 PDF 报告",
        "ready",
        vec![
            make_step("gen_pdf", "tool", "生成 PDF 报告"),
            make_step("draft_agent", "dynamic_agent", "撰写邮件导语"),
            make_step("confirm_send", "human_confirm", "确认收件人与附件"),
            make_step("send_email", "tool", "发送邮件"),
        ],
    );
    stack.workflows.save_workflow(wf).unwrap();

    // Run 1: Full run to completion (PDF count = 1, Send count = 1)
    let run1 = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_pdf_report".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &run1.id).await.unwrap();
    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &run1.id,
            SubmitWorkflowConfirmInput {
                draft_title: "月报 PDF".to_string(),
                draft_body: "确认发送".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_confirm".to_string(),
                    label: "放行继续".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &run1.id).await.unwrap();
    assert_eq!(tool_spy.count_for("gen_pdf"), 1);
    assert_eq!(tool_spy.count_for("send_email"), 1);

    // Record final deliverable PDF + expired shared_temp file on disk (`A144`)
    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let temp_file = tmp_dir.path().join("child_tmp_render.bin");
    std::fs::write(&temp_file, b"temp-data").unwrap();
    let now = now_epoch();
    db.write_tx(|tx| {
        wf_store::insert_artifact_in_tx(
            tx,
            &WorkflowArtifactRecord {
                artifact_id: "art_pdf_v1".to_string(),
                space_id: "space_default".to_string(),
                run_id: run1.id.clone(),
                node_id: "gen_pdf".to_string(),
                generation: 1,
                kind: "final_deliverable".to_string(),
                label: "Monthly_Report.pdf".to_string(),
                content_text: Some("PDF body v1".to_string()),
                storage_path: None,
                status: "active".to_string(),
                expires_at: None,
                created_at: now,
                updated_at: now,
                purged_at: None,
                active_ref_count: 0,
            },
        )?;
        wf_store::insert_artifact_in_tx(
            tx,
            &WorkflowArtifactRecord {
                artifact_id: "art_receipt_v1".to_string(),
                space_id: "space_default".to_string(),
                run_id: run1.id.clone(),
                node_id: "send_email".to_string(),
                generation: 1,
                kind: "execution_record".to_string(),
                label: "初始发送回执".to_string(),
                content_text: Some("Sent to team".to_string()),
                storage_path: None,
                status: "active".to_string(),
                expires_at: None,
                created_at: now,
                updated_at: now,
                purged_at: None,
                active_ref_count: 0,
            },
        )?;
        wf_store::insert_artifact_in_tx(
            tx,
            &WorkflowArtifactRecord {
                artifact_id: "art_shared_tmp".to_string(),
                space_id: "space_default".to_string(),
                run_id: run1.id.clone(),
                node_id: "gen_pdf".to_string(),
                generation: 1,
                kind: "shared_temp".to_string(),
                label: "临时渲染缓存".to_string(),
                content_text: None,
                storage_path: Some(temp_file.to_string_lossy().to_string()),
                status: "active".to_string(),
                expires_at: Some(now - 60.0), // already expired!
                created_at: now - 120.0,
                updated_at: now - 120.0,
                purged_at: None,
                active_ref_count: 0,
            },
        )?;
        // Parent run acquires cross-run lease on `art_shared_tmp`!
        wf_store::acquire_artifact_ref_in_tx(tx, "art_shared_tmp", "workflow_run", "parent_run_holder", now)
    })
    .unwrap();

    // A144: Sweep while parent holds lease -> MUST skip expired temp file!
    let sweep1 = sweep_expired_artifacts(&db, "space_default", now, Some(tmp_dir.path())).unwrap();
    assert_eq!(sweep1.purged_count, 0);
    assert_eq!(sweep1.skipped_active_ref_count, 1);
    assert!(temp_file.exists(), "Leased temp file MUST remain on disk");

    // Release lease & re-sweep -> deletes temp file ONCE while final PDF & receipt stay queryable!
    db.write_tx(|tx| {
        wf_store::release_artifact_ref_in_tx(tx, "art_shared_tmp", "workflow_run", "parent_run_holder", now)
    })
    .unwrap();
    let sweep2 = sweep_expired_artifacts(&db, "space_default", now, Some(tmp_dir.path())).unwrap();
    assert_eq!(sweep2.purged_count, 1);
    assert!(!temp_file.exists());
    let run1_arts = db
        .read_snapshot(|c| wf_store::list_run_artifacts_in_tx(c, "space_default", &run1.id))
        .unwrap();
    assert!(run1_arts.iter().any(|a| a.artifact_id == "art_pdf_v1" && a.status == "active"));
    assert!(run1_arts.iter().any(|a| a.artifact_id == "art_receipt_v1" && a.status == "active"));

    // --- A145: Inline preview (0 runs, 0 writes) + SaveRevisedArtifact (0 runs, 1 new traceable artifact) ---
    let preview_res = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::InlinePreview),
            source_run_id: Some(run1.id.clone()),
            source_artifact_id: Some("art_pdf_v1".to_string()),
            revised_text: Some("更简洁的导语预览".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(preview_res.workflow_runs_started, 0);
    assert_eq!(preview_res.artifacts_written, 0);

    let save_rev_res = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::SaveRevisedArtifact),
            source_run_id: Some(run1.id.clone()),
            source_artifact_id: Some("art_pdf_v1".to_string()),
            revised_text: Some("PDF body v2 revised".to_string()),
            revised_label: Some("Monthly_Report_v2.pdf".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(save_rev_res.workflow_runs_started, 0);
    assert_eq!(save_rev_res.artifacts_written, 1);
    assert_eq!(save_rev_res.derived_from_run_id.as_deref(), Some(run1.id.as_str()));
    assert_eq!(save_rev_res.derived_from_artifact_id.as_deref(), Some("art_pdf_v1"));

    // --- A146 (Direct send) + A156 (Workflow-routed forward reusing delivered PDF) ---
    let dir_preview = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::ForwardDeliveredArtifact),
            source_run_id: Some(run1.id.clone()),
            source_artifact_id: Some("art_pdf_v1".to_string()),
            recipient: Some("alice@example.com".to_string()),
            direct_send_authorized: true,
            confirmed: false,
            ..Default::default()
        })
        .unwrap();
    assert!(dir_preview.requires_confirmation);
    assert_eq!(dir_preview.external_sends_executed, 0);

    let dir_sent = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::ForwardDeliveredArtifact),
            source_run_id: Some(run1.id.clone()),
            source_artifact_id: Some("art_pdf_v1".to_string()),
            recipient: Some("alice@example.com".to_string()),
            direct_send_authorized: true,
            confirmed: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dir_sent.workflow_runs_started, 0);
    assert_eq!(dir_sent.external_sends_executed, 1);
    assert_eq!(tool_spy.count_for("gen_pdf"), 1);

    // A156: Route forward via workflow starting at `confirm_send` reusing `art_pdf_v1`!
    let wf_fwd = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::ForwardDeliveredArtifact),
            workflow_id: Some("wf_pdf_report".to_string()),
            source_run_id: Some(run1.id.clone()),
            source_artifact_id: Some("art_pdf_v1".to_string()),
            recipient: Some("bob@example.com".to_string()),
            forward_start_step_id: Some("confirm_send".to_string()),
            forward_end_step_id: Some("send_email".to_string()),
            direct_send_authorized: false,
            ..Default::default()
        })
        .unwrap();
    let fwd_run = wf_fwd.launched_run.expect("forwarded run");
    stack.engine.run_until_idle("space_default", &fwd_run.id).await.unwrap();
    // Before user confirmation: PDF count STILL 1, send_email count STILL 1 (0 new sends)!
    assert_eq!(tool_spy.count_for("gen_pdf"), 1, "A156: PDF MUST NOT be regenerated");
    assert_eq!(tool_spy.count_for("send_email"), 1, "A156: 0 sends before confirmation");

    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &fwd_run.id,
            SubmitWorkflowConfirmInput {
                draft_title: "转发给 Bob".to_string(),
                draft_body: "复用 art_pdf_v1".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_confirm".to_string(),
                    label: "放行继续".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &fwd_run.id).await.unwrap();
    assert_eq!(tool_spy.count_for("gen_pdf"), 1, "Total PDF generations MUST remain 1!");
    assert_eq!(tool_spy.count_for("send_email"), 2, "Forward send executed ONCE after confirm!");

    // --- A147: StartNewPeriodRun with request_id idempotency ---
    let p1 = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::StartNewPeriodRun),
            workflow_id: Some("wf_pdf_report".to_string()),
            source_run_id: Some(run1.id.clone()),
            request_id: Some("req_period_nov".to_string()),
            initial_input: Some("2026-11 data".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(p1.workflow_runs_started, 1);
    let p1_id = p1.launched_run.unwrap().id;
    assert_ne!(p1_id, run1.id);

    let p2_dup = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::StartNewPeriodRun),
            workflow_id: Some("wf_pdf_report".to_string()),
            source_run_id: Some(run1.id.clone()),
            request_id: Some("req_period_nov".to_string()),
            initial_input: Some("2026-11 data".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(p2_dup.workflow_runs_started, 0);
    assert_eq!(p2_dup.launched_run.unwrap().id, p1_id, "A147: Duplicate request_id must return exact same run_id");

    // --- A148: UpdateWorkflowDefaults (preview -> commit -> 0 runs -> next run uses new prompt!) ---
    let rev_before_upd = stack.mcp.tools_list_revision();
    let upd_preview = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::UpdateWorkflowDefaults),
            workflow_id: Some("wf_pdf_report".to_string()),
            target_step_id: Some("draft_agent".to_string()),
            default_instruction: Some("始终使用三段式 bullet 摘要".to_string()),
            confirmed: false,
            ..Default::default()
        })
        .unwrap();
    assert!(upd_preview.requires_confirmation);
    assert_eq!(upd_preview.workflow_runs_started, 0);

    let upd_commit = stack
        .workflows
        .execute_followup(WorkflowFollowUpInput {
            space_id: Some("space_default".to_string()),
            action: Some(FollowUpActionKind::UpdateWorkflowDefaults),
            workflow_id: Some("wf_pdf_report".to_string()),
            target_step_id: Some("draft_agent".to_string()),
            default_instruction: Some("始终使用三段式 bullet 摘要".to_string()),
            confirmed: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(upd_commit.workflow_runs_started, 0);
    assert_eq!(upd_commit.updated_workflow.unwrap().version, 2);
    assert!(stack.mcp.tools_list_revision() > rev_before_upd);

    let next_run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_pdf_report".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &next_run.id).await.unwrap();
    assert!(
        agent_driver
            .briefs()
            .last()
            .unwrap()
            .contains("始终使用三段式 bullet 摘要"),
        "A148: Next run must inherit updated default prompt!"
    );

    // --- A152: Partial run restarts during human confirm -> restores exact run_id/replacement/wait -> double-answer sends ONCE -> full run works ---
    let sends_before_a152 = tool_spy.count_for("send_email");
    let partial_run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_pdf_report".to_string(),
                partial: Some(PartialRunSelection {
                    start_step_id: Some("confirm_send".to_string()),
                    end_step_id: Some("send_email".to_string()),
                    replacement_file_name: "manual_override_deck.pdf".to_string(),
                    replacement_file_size: "42 KB".to_string(),
                }),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack.engine.run_until_idle("space_default", &partial_run.id).await.unwrap();
    let w_before_restart = stack
        .workflows
        .get_workflow_run(Some("space_default"), &partial_run.id)
        .unwrap()
        .unwrap();
    assert_eq!(w_before_restart.status, "awaiting_confirm");
    let wait_id_152 = w_before_restart.waits[0].wait_id.clone();

    // Restart Core (`boot_d53_2`)!
    drop(stack);
    let stack_r = build_stack(
        db,
        "boot_d53_2",
        CapacityLimits::default(),
        tool_spy.clone(),
        agent_driver,
    );
    let restored = stack_r
        .engine
        .snapshot("space_default", &partial_run.id)
        .unwrap()
        .unwrap();
    assert_eq!(restored.run.run_id, partial_run.id);
    assert_eq!(restored.open_waits[0].wait_id, wait_id_152);
    assert!(restored
        .run
        .scope
        .replacements
        .values()
        .any(|m| m.resource_id == "manual_override_deck.pdf"));

    // Double-answer: first succeeds, second rejected; send_email executes ONCE!
    let confirm_payload = SubmitWorkflowConfirmInput {
        wait_id: Some(wait_id_152),
        draft_title: "局部试跑放行".to_string(),
        draft_body: "确认发送".to_string(),
        actions: vec![WorkflowRunConfirmAction {
            id: "act_confirm".to_string(),
            label: "放行继续".to_string(),
            hint: String::new(),
            checked: true,
            external: Some(false),
        }],
        ..Default::default()
    };
    stack_r
        .workflows
        .submit_run_confirmation(Some("space_default"), &partial_run.id, confirm_payload.clone())
        .unwrap();
    assert!(stack_r
        .workflows
        .submit_run_confirmation(Some("space_default"), &partial_run.id, confirm_payload)
        .is_err());
    stack_r
        .engine
        .run_until_idle("space_default", &partial_run.id)
        .await
        .unwrap();
    assert_eq!(tool_spy.count_for("send_email"), sends_before_a152 + 1);

    // Subsequent full run starts from step 1 (`gen_pdf`) cleanly!
    let pdfs_before_full = tool_spy.count_for("gen_pdf");
    let full_after = stack_r
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_pdf_report".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    stack_r.engine.run_until_idle("space_default", &full_after.id).await.unwrap();
    assert_eq!(tool_spy.count_for("gen_pdf"), pdfs_before_full + 1);
}

// ============================================================================
// Test 9: A258 — Deep Task -> Child Task -> Child Workflow -> Unplanned Order
// Pause Cascade (`Graceful -> Immediate`) + External Reference Isolation + Reuse Resume
// ============================================================================

#[tokio::test]
async fn a258_deep_task_workflow_delegation_pause_cascade_external_wait_and_reuse_resume() {
    let db = Database::open_in_memory().expect("db");
    let tool_spy = Arc::new(RecordingToolExecutor::new());
    let stack = build_stack(
        db.clone(),
        "boot_a258",
        CapacityLimits::default(),
        tool_spy.clone(),
        Arc::new(RecordingAgentDriver::new()),
    );

    // Child translation workflow: `translate_doc` (tool) -> `delegate_unplanned` (task, auto) -> `finalize_trans` (tool)
    let mut del_unplanned = make_step("delegate_unplanned", "task", "未规划校对子任务");
    del_unplanned.delegate_creation_mode = Some("auto".to_string());
    let wf_trans = make_wf(
        "wf_translate_a258",
        "翻译并委派校对",
        "ready",
        vec![
            make_step("translate_doc", "tool", "执行翻译"),
            del_unplanned,
            make_step("finalize_trans", "tool", "汇总译文"),
        ],
    );
    stack.workflows.save_workflow(wf_trans).unwrap();

    // 1. Parent order -> Child order (owned) -> Child workflow run
    let parent_run_id = "run_a258_parent".to_string();
    let child_order_run_id = "run_a258_child_ord".to_string();
    insert_work_order(&db, "ord_a258_parent", "父发布任务", "");
    insert_work_order(&db, "ord_a258_child", "子翻译任务", "ord_a258_parent");

    // Parent order run references `ord_a258_child` via `work_node_bindings(kind='owned')`
    stack
        .engine
        .execute_command(EngineCommand {
            request_id: "req_a258_p".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: parent_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "ord_a258_parent".to_string(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![ExecutionNode {
                        node_id: "p_wait_child".to_string(),
                        title: "等待子翻译任务".to_string(),
                        prerequisites: Vec::new(),
                        inputs: BTreeMap::new(),
                        outputs: vec![OutputSpec {
                            name: "result".to_string(),
                            value_type: "work_order".to_string(),
                        }],
                        spec: NodeSpec::Task(TaskSpec {
                            assignment_key: "ag_trans".to_string(),
                            deliverable: "译文".to_string(),
                            completion: Completion::Delivered,
                            required_outputs: BTreeMap::new(),
                        }),
                    }],
                    required_outputs: BTreeMap::new(),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("parent plan"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["p_wait_child".to_string()],
                    end_nodes: vec!["p_wait_child".to_string()],
                    allowed_nodes: BTreeSet::from(["p_wait_child".to_string()]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .unwrap();
    link_work_order_run(&db, "ord_a258_parent", &parent_run_id);
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO work_node_bindings (
                run_id, node_id, order_id, kind, unit_id, child_order_id, archived_child_id,
                assignment_key, binding_json
             ) VALUES (?1, 'p_wait_child', 'ord_a258_parent', 'owned', NULL, 'ord_a258_child', NULL, 'owned:ord_a258_child', '{}')",
            params![parent_run_id],
        )?;
        Ok(())
    })
    .unwrap();

    // Child order run invokes `wf_translate_a258`!
    stack
        .engine
        .execute_command(EngineCommand {
            request_id: "req_a258_c".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: child_order_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "ord_a258_child".to_string(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![ExecutionNode {
                        node_id: "c_call_wf".to_string(),
                        title: "执行翻译子流".to_string(),
                        prerequisites: Vec::new(),
                        inputs: BTreeMap::new(),
                        outputs: vec![OutputSpec {
                            name: "result".to_string(),
                            value_type: "workflow_run".to_string(),
                        }],
                        spec: NodeSpec::Workflow(WorkflowSpec {
                            workflow_id: "wf_translate_a258".to_string(),
                            version: VersionChoice::Effective {},
                            required_outputs: Vec::new(),
                        }),
                    }],
                    required_outputs: BTreeMap::new(),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("child plan"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["c_call_wf".to_string()],
                    end_nodes: vec!["c_call_wf".to_string()],
                    allowed_nodes: BTreeSet::from(["c_call_wf".to_string()]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .unwrap();

    link_work_order_run(&db, "ord_a258_child", &child_order_run_id);

    // Independent External Order referencing `ord_a258_child` (kind = 'reference') + independent sibling step!
    let ext_run_id = "run_a258_ext".to_string();
    insert_work_order(&db, "ord_a258_ext", "外部独立任务", "");
    stack
        .engine
        .execute_command(EngineCommand {
            request_id: "req_a258_ext".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: ext_run_id.clone(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: "ord_a258_ext".to_string(),
                plan: ExecutionPlan {
                    format_version: PlanFormatVersion::V1,
                    nodes: vec![
                        ExecutionNode {
                            node_id: "ext_sibling".to_string(),
                            title: "外部无关步骤".to_string(),
                            prerequisites: Vec::new(),
                            inputs: BTreeMap::new(),
                            outputs: vec![OutputSpec {
                                name: "result".to_string(),
                                value_type: "tool_output".to_string(),
                            }],
                            spec: NodeSpec::Tool(ToolSpec {
                                capability_id: "local.ext".to_string(),
                                operation: "run".to_string(),
                                contract_version: "1".to_string(),
                            }),
                        },
                        ExecutionNode {
                            node_id: "ext_ref_child".to_string(),
                            title: "外部引用子翻译产出".to_string(),
                            prerequisites: Vec::new(),
                            inputs: BTreeMap::new(),
                            outputs: vec![OutputSpec {
                                name: "result".to_string(),
                                value_type: "work_order".to_string(),
                            }],
                            spec: NodeSpec::Task(TaskSpec {
                                assignment_key: "ag_ext".to_string(),
                                deliverable: "引用译文".to_string(),
                                completion: Completion::Delivered,
                                required_outputs: BTreeMap::new(),
                            }),
                        },
                    ],
                    required_outputs: BTreeMap::new(),
                    completion_requirements: Vec::new(),
                },
                decision: default_plan_decision("external plan"),
                scope: RunScope {
                    v: V1,
                    start_nodes: vec!["ext_sibling".to_string(), "ext_ref_child".to_string()],
                    end_nodes: vec!["ext_sibling".to_string(), "ext_ref_child".to_string()],
                    allowed_nodes: BTreeSet::from([
                        "ext_sibling".to_string(),
                        "ext_ref_child".to_string(),
                    ]),
                    replacements: BTreeMap::new(),
                    approval_refs: Vec::new(),
                },
                inputs: Inputs {
                    v: V1,
                    values: BTreeMap::new(),
                    initial_values: None,
                },
                config: default_work_plan_config(),
            },
        })
        .unwrap();
    link_work_order_run(&db, "ord_a258_ext", &ext_run_id);
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO work_node_bindings (
                run_id, node_id, order_id, kind, unit_id, child_order_id, archived_child_id,
                assignment_key, binding_json
             ) VALUES (?1, 'ext_ref_child', 'ord_a258_ext', 'reference', NULL, 'ord_a258_child', NULL, 'ref:ord_a258_child', '{}')",
            params![ext_run_id],
        )?;
        Ok(())
    })
    .unwrap();

    // Drive parent & child order -> `translate_doc` completes (count = 1), `delegate_unplanned` creates unplanned order!
    stack.engine.run_until_idle("space_default", &parent_run_id).await.unwrap();
    stack.engine.run_until_idle("space_default", &child_order_run_id).await.unwrap();
    assert_eq!(tool_spy.count_for("translate_doc"), 1);

    let wf_link = db
        .read_snapshot(|c| wf_store::get_nested_link_in_tx(c, &child_order_run_id, "c_call_wf", 1))
        .unwrap()
        .expect("child order -> child wf");
    let orig_child_wf_run_id = wf_link.child_run_id.unwrap();
    let del_link = db
        .read_snapshot(|c| {
            wf_store::get_nested_link_in_tx(c, &orig_child_wf_run_id, "delegate_unplanned", 1)
        })
        .unwrap()
        .expect("child wf -> unplanned order");
    let unplanned_order_id = del_link.child_order_id.unwrap();

    // 2. Pause `ord_a258_parent` Graceful -> upgrade to Immediate!
    let now = now_epoch();
    let pause_id = db
        .write_tx(|tx| {
            let p1 = pause_order_tree_in_tx(
                tx,
                "space_default",
                "ord_a258_parent",
                "user",
                PauseMode::Graceful,
                now,
            )?;
            let p2 = pause_order_tree_in_tx(
                tx,
                "space_default",
                "ord_a258_parent",
                "user",
                PauseMode::Immediate,
                now + 1.0,
            )?;
            assert_eq!(p1, p2, "Upgrading Graceful -> Immediate must reuse same pause_id");
            Ok(p2)
        })
        .unwrap();

    // Assert ALL owned runs (parent order, child order, nested child workflow) are `Paused` with `Immediate`!
    for rid in [&parent_run_id, &child_order_run_id, &orig_child_wf_run_id] {
        let snap = stack.engine.snapshot("space_default", rid).unwrap().unwrap();
        assert_eq!(snap.run.status, ExecutionStatus::Paused, "Owned run {rid} must be Paused");
        assert!(
            snap.run
                .pause_sources
                .iter()
                .any(|p| p.pause_id == pause_id && p.mode == PauseMode::Immediate),
            "Owned run {rid} must carry upgraded Immediate pause"
        );
    }

    // Assert unplanned delegated child order (`current_run_id IS NULL`) is `paused` (0 planning turns)!
    let (unplanned_status, unplanned_run): (String, Option<String>) = db
        .read_snapshot(|c| {
            c.query_row(
                "SELECT status, current_run_id FROM work_orders WHERE id = ?1",
                params![unplanned_order_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(unplanned_status, "paused");
    assert!(unplanned_run.is_none());

    // Assert External order is NOT paused: its sibling step completes cleanly while ref step waits!
    stack.engine.run_until_idle("space_default", &ext_run_id).await.unwrap();
    let ext_snap = stack.engine.snapshot("space_default", &ext_run_id).unwrap().unwrap();
    assert_eq!(ext_snap.run.status, ExecutionStatus::Waiting);
    assert!(ext_snap.run.pause_sources.is_empty(), "External reference order must NOT be paused");
    assert_eq!(tool_spy.count_for("ext_sibling"), 1);

    // 3. Resume `ord_a258_parent` -> cascades unlock into child order, child workflow, AND unplanned order!
    let all_kinds = BTreeSet::from([
        NodeKind::Tool,
        NodeKind::Agent,
        NodeKind::Human,
        NodeKind::Condition,
        NodeKind::Task,
        NodeKind::Workflow,
    ]);
    db.write_tx(|tx| {
        resume_order_pause_in_tx(
            tx,
            "space_default",
            "ord_a258_parent",
            &pause_id,
            now + 2.0,
            "boot_a258",
            &all_kinds,
        )
    })
    .unwrap();

    // Unplanned order leaves `paused`, then delivers -> wakes child workflow on ORIGINAL `run_id`!
    let resumed_unplanned_status: String = db
        .read_snapshot(|c| {
            c.query_row(
                "SELECT status FROM work_orders WHERE id = ?1",
                params![unplanned_order_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(resumed_unplanned_status, "pending_approval");

    db.write_tx(|tx| {
        tx.execute(
            "UPDATE work_orders SET status = 'delivered' WHERE id = ?1",
            params![unplanned_order_id],
        )?;
        Ok(())
    })
    .unwrap();
    wake_parent_for_child_source(&db, &stack.engine, "space_default", &unplanned_order_id).unwrap();
    stack
        .engine
        .run_until_idle("space_default", &orig_child_wf_run_id)
        .await
        .unwrap();

    // Completed translation MUST be reused (count stays 1) & original child workflow run_id completes!
    assert_eq!(
        tool_spy.count_for("translate_doc"),
        1,
        "A258: Completed translation step MUST be reused upon resume!"
    );
    assert_eq!(tool_spy.count_for("finalize_trans"), 1);
    assert_eq!(
        stack
            .engine
            .snapshot("space_default", &orig_child_wf_run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        ExecutionStatus::Completed
    );

    // Wake child order -> deliver child order -> wake parent order -> parent completes!
    wake_parent_for_child_source(&db, &stack.engine, "space_default", &orig_child_wf_run_id).unwrap();
    stack.engine.run_until_idle("space_default", &child_order_run_id).await.unwrap();
    assert_eq!(
        stack
            .engine
            .snapshot("space_default", &child_order_run_id)
            .unwrap()
            .unwrap()
            .run
            .status,
        ExecutionStatus::Completed
    );
}
