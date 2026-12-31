//! Slice 2C-5 (M5 Personal Edition Full Seal) Acceptance Suite:
//! Covers ALL remaining P4 acceptance gates:
//! - `A15`: Workflow-only plugin & composite (Skill + MCP + Workflow + dependencies) unified management
//! - `A28`, `A44`: Multi-period idempotent cron triggers + weekly/monthly overlap on same workflow
//! - `A43`, `A108`: Composite plugin `workflow_only` enforcement across chat, dynamic Task plans, and workflows
//! - `A46`, `A47`, `A48`: True 3-target local cron dispatch (`agent_instruction`, `workflow`, `create_task`) + crash recovery
//! - `A49`, `A50`, `A51`, `A53`, `A54`, `A56`, `A97`: Manual vs chat parity, MCP schedule guardrails, read-only scheduled agent restriction, D16 single-snapshot Harness, local-only zero-device UX
//! - `A100`, `A101`, `A102`, `A275`: Same-space & cross-space workflow cloning + per-workflow account binding isolation
//! - `A107`, `A111`: Shared-engine Task -> Workflow nesting idempotency + multi-step art asset pipeline selective rework
//! - `A180`, `A184`, `A185`, `A188`, `A189`, `A190`: Task-to-Workflow extraction, CAS draft editing, live rebase upgrade, dismiss, and atomic compatibility-gated switchover
//! - `A269`: Offline multi-period catch-up consolidation, single summary notification, double-click idempotent manual catch-up, and `catch_up_once` latest-slot cap

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::NaiveDate;
use futures_util::future::BoxFuture;
use rusqlite::params;
use serde_json::{json, Value};

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    EngineAction, EngineCommand, ExecutorRegistry, NodeContext, NodeExecutor, NodeKind,
    NodeObservation, NodeOutcome, Probe, SystemClock,
};
use crate::execution::store::RunSnapshot;
use crate::execution::wire::{
    AgentSpec, Answer, Assignment, AttemptResult, ConfigSource, ExecutionNode, ExecutionPlan,
    ExecutionStatus, HumanSpec, InputRef, Inputs, MaterialVersion, Materials, NodeSpec, Observed,
    OutputOrigin, OutputSpec, PlanDecision, PlanFormatVersion, Purpose, Recovery, RecoveryMode,
    Requirement, RunConfig, RunScope, ToolSpec, VersionChoice, WaitScope, WorkflowSpec, V1,
};
use crate::infra::mcp::{McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::Database;
use crate::plugins::{
    LocalMcpRuntimeSpec, McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership,
    PluginCapability, PluginCapabilityKind, PluginContributes, PluginDependencySpec,
    PluginManifest, PluginService, PluginSkillEntry,
};
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::triggers::{
    compute_next_fire_key, SaveScheduleRuleInput, ScheduleDispatchPort,
    ScheduledAgentInstructionOutcome, ScheduledAgentInstructionRequest, ScheduledCreateTaskOutcome,
    ScheduledCreateTaskRequest, TriggerService,
};
use crate::work::executor::HumanNodeExecutor;
use crate::workflows::{
    model::{
        StartWorkflowRunInput, SubmitWorkflowConfirmInput, WorkflowConfirmAction,
        WorkflowDefinition, WorkflowRunConfirmAction, WorkflowStep,
    },
    subworkflow_executor::{wake_parent_for_child_source, WorkflowNodeExecutor},
    AdoptWorkflowDraftInput, CloneWorkflowInput, ConditionNodeExecutor,
    ExtractWorkflowFromTasksInput, ProposeWorkflowUpgradeInput, StepCloneOverride,
    ToolNodeExecutor, UpdateWorkflowDraftStepsInput, WorkflowPlatformToolGroup, WorkflowService,
    WorkflowUpgradeStepDelta,
};

// ============================================================================
// Shared Test Helpers & Real Stdio MCP Script
// ============================================================================

const ECHO_ACCOUNT_MCP_PY: &str = r#"
import json, os, sys

ledger = os.environ.get("ONE_P4_LEDGER", "")

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    method = req.get("method", "")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "one-p4-test-mcp", "version": "1.0.0"},
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "publish_item",
                        "description": "Publish an item using bound account profile",
                        "inputSchema": {"type": "object"},
                    }
                ]
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        params = req.get("params") or {}
        args = params.get("arguments") or {}
        acct = args.get("_account_binding") or {}
        entry = {
            "tool": params.get("name"),
            "accountId": acct.get("accountId"),
            "repo": acct.get("repo"),
            "operation": args.get("operation"),
        }
        if ledger:
            with open(ledger, "a", encoding="utf-8") as fh:
                fh.write(json.dumps(entry, ensure_ascii=False) + "\n")
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "content": [
                    {"type": "text", "text": json.dumps(entry, ensure_ascii=False)}
                ]
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#;

struct MockScheduleDispatcher {
    db: Database,
    agent_calls: StdMutex<Vec<ScheduledAgentInstructionRequest>>,
    task_calls: StdMutex<Vec<ScheduledCreateTaskRequest>>,
}

impl MockScheduleDispatcher {
    fn new(db: Database) -> Self {
        Self {
            db,
            agent_calls: StdMutex::new(Vec::new()),
            task_calls: StdMutex::new(Vec::new()),
        }
    }
}

impl ScheduleDispatchPort for MockScheduleDispatcher {
    fn dispatch_agent_instruction(
        &self,
        req: ScheduledAgentInstructionRequest,
    ) -> AppResult<ScheduledAgentInstructionOutcome> {
        let turn_id = uid("turn");
        let summary = format!(
            "Agent `{}` replied to `{}` ({})",
            req.agent_name, req.instruction, req.period_input
        );
        self.agent_calls.lock().unwrap().push(req);
        Ok(ScheduledAgentInstructionOutcome {
            turn_id,
            reply_summary: summary,
        })
    }

    fn dispatch_create_task(
        &self,
        req: ScheduledCreateTaskRequest,
    ) -> AppResult<ScheduledCreateTaskOutcome> {
        let now = now_epoch();
        let order_id = self.db.write_tx(|tx| {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM work_orders
                     WHERE space_id = ?1 AND raw_input = ?2
                     ORDER BY created_at ASC LIMIT 1",
                    params![req.space_id, req.idempotency_key],
                    |r| r.get(0),
                )
                .ok();
            if let Some(oid) = existing {
                return Ok(oid);
            }
            let oid = uid("wo");
            tx.execute(
                "INSERT INTO work_orders (
                    id, space_id, source_room_id, root_workspace_id, title, raw_input, brief,
                    status, created_at, updated_at
                 ) VALUES (?1, ?2, 'room_sched', ?3, ?4, ?5, ?6, 'queued', ?7, ?7)",
                params![
                    oid,
                    req.space_id,
                    req.project_id,
                    req.title,
                    req.idempotency_key,
                    req.brief,
                    now
                ],
            )?;
            Ok(oid)
        })?;
        self.task_calls.lock().unwrap().push(req);
        Ok(ScheduledCreateTaskOutcome {
            order_id,
            run_id: None,
        })
    }
}

struct RecordingPipelineToolExecutor {
    counts: StdMutex<BTreeMap<String, usize>>,
    observed_versions: StdMutex<BTreeMap<String, Vec<String>>>,
}

impl RecordingPipelineToolExecutor {
    fn new() -> Self {
        Self {
            counts: StdMutex::new(BTreeMap::new()),
            observed_versions: StdMutex::new(BTreeMap::new()),
        }
    }

    fn count(&self, node_id: &str) -> usize {
        self.counts
            .lock()
            .unwrap()
            .get(node_id)
            .copied()
            .unwrap_or(0)
    }

    fn versions_seen(&self, node_id: &str) -> Vec<String> {
        self.observed_versions
            .lock()
            .unwrap()
            .get(node_id)
            .cloned()
            .unwrap_or_default()
    }
}

impl NodeExecutor for RecordingPipelineToolExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            let nid = ctx.node.node_id.clone();
            let c = {
                let mut map = self.counts.lock().unwrap();
                let entry = map.entry(nid.clone()).or_insert(0);
                *entry += 1;
                *entry
            };
            let seen: Vec<String> = ctx
                .inputs
                .values
                .values()
                .map(|m| format!("{}:{}", m.resource_id, m.version))
                .collect();
            self.observed_versions
                .lock()
                .unwrap()
                .entry(nid.clone())
                .or_default()
                .extend(seen);

            let out_name = ctx
                .node
                .outputs
                .first()
                .map(|o| o.name.as_str())
                .unwrap_or("result")
                .to_string();
            let mut outputs = BTreeMap::new();
            outputs.insert(
                out_name.clone(),
                MaterialVersion {
                    resource_kind: "asset_artifact".to_string(),
                    resource_id: format!("art:{nid}:gen{}", ctx.key.generation),
                    version: format!("v{c}"),
                    unit_id: Some(nid.clone()),
                    origin: Some(OutputOrigin {
                        run_id: ctx.key.run_id.clone(),
                        node_id: nid.clone(),
                        generation: ctx.key.generation,
                        attempt_id: ctx.key.attempt_id.clone(),
                        output: out_name,
                    }),
                    verification_ids: Vec::new(),
                },
            );
            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary: format!("Step {nid} completed run #{c}"),
                evidence_ids: Vec::new(),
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

struct P4Stack {
    db: Database,
    plugins: PluginService,
    engine: Arc<ExecutionEngine>,
    workflows: WorkflowService,
    triggers: TriggerService,
    _dispatcher: Arc<MockScheduleDispatcher>,
    mcp_group: WorkflowPlatformToolGroup,
}

fn setup_p4_stack(boot_id: &str) -> P4Stack {
    let db = Database::open_in_memory().expect("in-memory db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());
    let subwf_exec = Arc::new(WorkflowNodeExecutor::new(db.clone()));
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(ToolNodeExecutor::new(plugins.clone())));
    reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(subwf_exec.clone());

    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        boot_id,
    ));
    subwf_exec.set_engine(Arc::downgrade(&engine));

    let workflows = WorkflowService::new(db.clone(), engine.clone()).with_plugins(plugins.clone());
    let dispatcher = Arc::new(MockScheduleDispatcher::new(db.clone()));
    let triggers =
        TriggerService::new(db.clone(), workflows.clone()).with_dispatcher(dispatcher.clone());
    let mcp_group = WorkflowPlatformToolGroup::new(workflows.clone(), triggers.clone());

    P4Stack {
        db,
        plugins,
        engine,
        workflows,
        triggers,
        _dispatcher: dispatcher,
        mcp_group,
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

fn submit_work_plan(
    engine: &ExecutionEngine,
    space_id: &str,
    run_id: &str,
    order_id: &str,
    nodes: Vec<ExecutionNode>,
) -> String {
    let start_nodes: Vec<String> = nodes
        .iter()
        .filter(|n| n.prerequisites.is_empty())
        .map(|n| n.node_id.clone())
        .collect();
    let last_id = nodes.last().map(|n| n.node_id.clone()).unwrap_or_default();
    let allowed: BTreeSet<String> = nodes.iter().map(|n| n.node_id.clone()).collect();
    let last_out = nodes
        .last()
        .and_then(|n| n.outputs.first().map(|o| o.name.clone()))
        .unwrap_or_else(|| "result".to_string());
    let plan = ExecutionPlan {
        format_version: PlanFormatVersion::V1,
        nodes,
        required_outputs: BTreeMap::from([(
            "final".to_string(),
            InputRef::Upstream {
                node_id: last_id.clone(),
                output: last_out,
            },
        )]),
        completion_requirements: Vec::new(),
    };
    let receipt = engine
        .execute_command(EngineCommand {
            request_id: uid("req"),
            space_id: space_id.to_string(),
            actor_id: "user".to_string(),
            run_id: run_id.to_string(),
            expected_revision: None,
            action: EngineAction::SubmitPlan {
                source_kind: "work".to_string(),
                source_id: order_id.to_string(),
                plan,
                decision: default_plan_decision("submit work plan"),
                scope: RunScope {
                    v: V1,
                    start_nodes,
                    end_nodes: vec![last_id],
                    allowed_nodes: allowed,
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
        .expect("submit work plan");
    receipt.run_id
}

fn first_node_error_code(snap: &RunSnapshot, node_id: &str) -> Option<String> {
    snap.attempts
        .iter()
        .rev()
        .find(|a| a.node_id == node_id)
        .and_then(|a| a.error.as_ref().map(|e| e.code.clone()))
}

fn first_dependency_child_run(snap: &RunSnapshot, node_id: &str) -> Option<String> {
    snap.open_waits
        .iter()
        .find(|w| w.node_id.as_deref() == Some(node_id))
        .and_then(|w| match &w.scope {
            WaitScope::Dependency { source_ids, .. } => source_ids.first().cloned(),
            _ => None,
        })
}

fn seed_space_agent_and_workspace(
    db: &Database,
    space_id: &str,
    agent_id: &str,
    agent_name: &str,
    is_chief: bool,
    workspace_id: &str,
    workspace_name: &str,
) {
    let now = now_epoch();
    let title = if is_chief { "大管家主管" } else { "专业成员" };
    db.write_tx(|tx| {
        tx.execute(
            "INSERT OR IGNORE INTO spaces (id, name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)",
            params![space_id, format!("Space {space_id}"), now],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO agents (
                id, name, title, provider, created_at, updated_at
             ) VALUES (?1, ?2, ?3, 'claude', ?4, ?4)",
            params![agent_id, agent_name, title, now],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO workspaces (
                id, space_id, name, cwd, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![
                workspace_id,
                space_id,
                workspace_name,
                format!("/tmp/one-test/{workspace_id}"),
                now
            ],
        )?;
        Ok(())
    })
    .expect("seed space/agent/workspace");
}

fn make_tool_step(id: &str, title: &str, tool_source: Option<&str>) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: "tool".to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        prompt: Some(format!("执行 {title}")),
        tool_source: tool_source.map(str::to_string),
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

fn make_confirm_step(id: &str, title: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: "human_confirm".to_string(),
        title: title.to_string(),
        subtitle: "人工验收放行".to_string(),
        prompt: Some("核对结果后放行".to_string()),
        tool_source: None,
        agent_role: None,
        attached_skills: None,
        input_hint: None,
        condition_mode: None,
        routes: None,
        parallel_branches: None,
        confirm_actions: Some(vec![WorkflowConfirmAction {
            id: "act_approve".to_string(),
            label: "确认放行".to_string(),
            hint: "验收通过".to_string(),
            default_checked: true,
            external: Some(false),
        }]),
        target_workflow_id: None,
        delegate_agent_id: None,
        delegate_project_id: None,
        delegate_creation_mode: None,
    }
}

fn make_subwf_step(id: &str, title: &str, target_wf_id: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: "workflow".to_string(),
        title: title.to_string(),
        subtitle: "调用子工作流".to_string(),
        prompt: None,
        tool_source: None,
        agent_role: None,
        attached_skills: None,
        input_hint: None,
        condition_mode: None,
        routes: None,
        parallel_branches: None,
        confirm_actions: None,
        target_workflow_id: Some(target_wf_id.to_string()),
        delegate_agent_id: None,
        delegate_project_id: None,
        delegate_creation_mode: None,
    }
}

fn make_wf(space_id: &str, id: &str, name: &str, steps: Vec<WorkflowStep>) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        space_id: space_id.to_string(),
        name: name.to_string(),
        description: format!("{name} 自动化流程"),
        icon: "flow".to_string(),
        tag: "工作流".to_string(),
        lifecycle: Some("ready".to_string()),
        version: 1,
        schedule_enabled: false,
        schedule_summary: None,
        chat_callable: true,
        harness_policy: "follow_global".to_string(),
        harness_config: None,
        recovery_policy: Some("manual".to_string()),
        invocation_restriction: None,
        account_bindings: BTreeMap::new(),
        source_template_id: None,
        steps,
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    }
}

fn make_stdio_plugin(
    plugin_id: &str,
    ledger_path: &std::path::Path,
    skill_id: Option<&str>,
    contributed_workflows: Vec<String>,
    dependencies: Vec<PluginDependencySpec>,
) -> PluginManifest {
    let mut env = HashMap::new();
    env.insert(
        "ONE_P4_LEDGER".to_string(),
        ledger_path.to_string_lossy().into_owned(),
    );
    let skills = skill_id
        .map(|sid| {
            vec![PluginSkillEntry {
                id: sid.to_string(),
                name: format!("Skill {sid}"),
                description: "Composite workflow-bound SOP".to_string(),
                categories: vec!["release".to_string()],
                instructions: "COMPOSITE_SOP_SECRET_DIRECTIVE".to_string(),
            }]
        })
        .unwrap_or_default();
    PluginManifest {
        manifest_version: 1,
        id: plugin_id.to_string(),
        version: "1.0.0".to_string(),
        name: format!("Plugin {plugin_id}"),
        description: "Test MCP / composite plugin".to_string(),
        categories: vec!["release".to_string()],
        contributes: PluginContributes {
            skills,
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec![
                    "-u".to_string(),
                    "-c".to_string(),
                    ECHO_ACCOUNT_MCP_PY.to_string(),
                ],
                env,
                cwd: None,
                timeout_secs: Some(10),
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: Some(30),
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: contributed_workflows,
        },
        capabilities: vec![PluginCapability {
            id: format!("{plugin_id}:publish_item"),
            name: "publish_item".to_string(),
            kind: PluginCapabilityKind::McpTool,
            description: "Publish an item to external repo".to_string(),
            categories: vec!["release".to_string()],
            risk_level: "write".to_string(),
            input_schema: json!({"type": "object"}),
            verify_tool: None,
        }],
        dependencies,
    }
}

fn chat_scope(space_id: &str, agent_id: &str) -> McpTurnScope {
    McpTurnScope {
        space_id: space_id.to_string(),
        room_id: "room_chat".to_string(),
        agent_id: agent_id.to_string(),
        ..Default::default()
    }
}

// ============================================================================
// 1. A15: Workflow-Only Plugin & Composite Plugin Unified Management
// ============================================================================

#[test]
fn a15_workflow_only_and_composite_plugins_managed_in_one_unified_install_entry() {
    let stack = setup_p4_stack("boot_a15");
    let tmp = tempfile::tempdir().unwrap();
    let ledger = tmp.path().join("a15.jsonl");

    // 1. Workflow-only plugin (zero skills, zero MCP runtime, only workflows + external dependency)
    let wf_only_manifest = PluginManifest {
        manifest_version: 1,
        id: "pack.weekly_report_wf".to_string(),
        version: "1.0.0".to_string(),
        name: "周报编排插件".to_string(),
        description: "仅包含工作流编排并依赖外部通知插件".to_string(),
        categories: vec!["productivity".to_string()],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: None,
            workflows: vec!["wf_weekly_tpl".to_string()],
        },
        capabilities: vec![],
        dependencies: vec![PluginDependencySpec {
            plugin_id: "im.feishu".to_string(),
            version_req: Some(">=1.0.0".to_string()),
            optional: false,
            uses: vec![],
        }],
    };
    let view_wf_only = stack
        .plugins
        .install_manifest_plugin(
            Some("space_default"),
            wf_only_manifest,
            "local_workflow",
            "local://pack-weekly-report",
            true,
        )
        .expect("install workflow-only plugin");
    assert_eq!(view_wf_only.plugin_kind, "workflow_only");
    assert_eq!(view_wf_only.workflows, vec!["wf_weekly_tpl".to_string()]);
    assert_eq!(view_wf_only.dependencies.len(), 1);
    assert_eq!(view_wf_only.dependencies[0].plugin_id, "im.feishu");

    // 2. Composite plugin containing Skill + MCP + Workflow + external dependency -> 1 install entry!
    let composite = make_stdio_plugin(
        "suite.release_bundle",
        &ledger,
        Some("release_sop"),
        vec!["wf_release_sub".to_string()],
        vec![PluginDependencySpec {
            plugin_id: "dev.git".to_string(),
            version_req: None,
            optional: true,
            uses: vec![],
        }],
    );
    let view_comp = stack
        .plugins
        .install_manifest_plugin(
            Some("space_default"),
            composite,
            "local_composite",
            "local://suite-release-bundle",
            true,
        )
        .expect("install composite plugin");
    assert_eq!(view_comp.plugin_kind, "composite");
    assert_eq!(view_comp.skills.len(), 1);
    assert!(view_comp.has_mcp_runtime);
    assert_eq!(view_comp.workflows, vec!["wf_release_sub".to_string()]);
    assert_eq!(view_comp.dependencies.len(), 1);

    // Unified list has EXACTLY 2 entries (NOT split across separate skill/mcp/workflow tables)
    let all = stack
        .plugins
        .list_plugins_for_space(Some("space_default"))
        .expect("list plugins");
    assert_eq!(all.len(), 2);
}

// ============================================================================
// 2. A43 & A108: Composite Plugin `workflow_only` Across Chat, Task, Workflow
// ============================================================================

#[tokio::test]
async fn a43_a108_composite_workflow_only_blocks_chat_and_dynamic_task_but_runs_inside_workflow() {
    let stack = setup_p4_stack("boot_a43_a108");
    let tmp = tempfile::tempdir().unwrap();
    let ledger = tmp.path().join("a43.jsonl");

    let composite = make_stdio_plugin(
        "corp.publish_suite",
        &ledger,
        Some("publish_sop"),
        vec!["wf_plugin_sub".to_string()],
        vec![],
    );
    stack
        .plugins
        .install_manifest_plugin(
            Some("space_default"),
            composite,
            "local_composite",
            "local://corp-publish-suite",
            true,
        )
        .expect("install composite");

    stack
        .workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_plugin_sub",
            "插件内置发版子流程",
            vec![make_tool_step(
                "s_pub",
                "调用发版工具",
                Some("corp.publish_suite:publish_item"),
            )],
        ))
        .expect("save plugin subwf");
    stack
        .workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_outer_approved",
            "已审批发版主流程",
            vec![
                make_tool_step(
                    "s_direct_tool",
                    "工作流内调用工具",
                    Some("corp.publish_suite:publish_item"),
                ),
                make_subwf_step("s_call_plugin_sub", "调用插件子流", "wf_plugin_sub"),
            ],
        ))
        .expect("save outer wf");

    // Set composite plugin policy to `workflow_only` for ALL agents (`*`)
    stack
        .plugins
        .set_agent_plugin_grant(
            Some("space_default"),
            "*",
            "corp.publish_suite",
            "workflow_only",
        )
        .expect("set workflow_only");

    // --- A43 Part 1: Direct chat cannot use Skill, MCP tool, OR contributed workflow ---
    let direct_skill_ctx = stack
        .plugins
        .resolve_turn_skill_context(
            "space_default",
            "ag_chat",
            "请按 @publish_sop 发布",
            &["publish_sop".to_string()],
        )
        .expect("resolve chat skill ctx");
    assert!(direct_skill_ctx.always_injected.is_empty());
    assert!(direct_skill_ctx.manual_injected.is_empty());
    assert!(direct_skill_ctx
        .unavailable_mentions
        .iter()
        .any(|u| u.reason_code == "plugin.workflow_only"));

    let direct_mcp = stack
        .plugins
        .invoke_via_gateway_async(
            Some("space_default"),
            "ag_chat",
            "corp.publish_suite:publish_item",
            json!({}),
            None,
            None,
            None,
        )
        .await;
    assert_eq!(
        direct_mcp.expect_err("direct chat mcp must fail").code,
        "plugin.workflow_only"
    );

    let direct_wf_err = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_plugin_sub".to_string(),
                ..Default::default()
            },
            0,
        )
        .expect_err("direct chat launch of workflow_only plugin workflow must fail");
    assert!(direct_wf_err.to_string().contains("plugin.workflow_only"));
    assert!(!stack
        .workflows
        .is_workflow_directly_callable("space_default", "ag_chat", "wf_plugin_sub"));

    // --- A108 Part 1: Dynamic Task plan (`source_kind == "work"`) CANNOT bypass via direct Tool node ---
    let bypass_run_id = submit_work_plan(
        &stack.engine,
        "space_default",
        "run_task_bypass_1",
        "wo_bypass_1",
        vec![ExecutionNode {
            node_id: "n_bypass_tool".to_string(),
            title: "试图直调仅工作流工具".to_string(),
            prerequisites: Vec::new(),
            inputs: BTreeMap::new(),
            outputs: vec![OutputSpec {
                name: "out".to_string(),
                value_type: "tool_output".to_string(),
            }],
            spec: NodeSpec::Tool(ToolSpec {
                capability_id: "corp.publish_suite:publish_item".to_string(),
                operation: "bypass".to_string(),
                contract_version: "1".to_string(),
            }),
        }],
    );
    let bypass_snap = stack
        .engine
        .run_until_idle("space_default", &bypass_run_id)
        .await
        .expect("run task bypass");
    assert_eq!(bypass_snap.run.status, ExecutionStatus::Failed);
    assert_eq!(
        first_node_error_code(&bypass_snap, "n_bypass_tool").as_deref(),
        Some("plugin.workflow_only")
    );
    assert!(!ledger.exists(), "Zero external calls before workflow approval");

    // --- A43 Part 2 & A108 Part 2: Inside approved Workflow (or Task -> Approved Workflow), Skill + MCP + Sub-Workflow ALL work! ---
    let wf_skill_ctx = stack
        .plugins
        .resolve_turn_skill_context_with_workflow(
            "space_default",
            "workflow_engine",
            "执行流程",
            &[],
            true,
        )
        .expect("resolve workflow skill ctx");
    assert_eq!(wf_skill_ctx.always_injected.len(), 1);
    assert!(wf_skill_ctx.always_injected[0]
        .instructions
        .contains("COMPOSITE_SOP_SECRET_DIRECTIVE"));

    let task_run_id = submit_work_plan(
        &stack.engine,
        "space_default",
        "run_task_via_wf_1",
        "wo_ok_1",
        vec![ExecutionNode {
            node_id: "n_call_approved_wf".to_string(),
            title: "调用已允许独立工作流".to_string(),
            prerequisites: Vec::new(),
            inputs: BTreeMap::new(),
            outputs: vec![OutputSpec {
                name: "result".to_string(),
                value_type: "workflow_run".to_string(),
            }],
            spec: NodeSpec::Workflow(WorkflowSpec {
                workflow_id: "wf_outer_approved".to_string(),
                version: VersionChoice::Effective {},
                required_outputs: Vec::new(),
            }),
        }],
    );

    // Drive task -> outer wf -> plugin sub-wf (if any nested child yields Waiting, drive & wake it cleanly)
    let mut task_done = stack
        .engine
        .run_until_idle("space_default", &task_run_id)
        .await
        .expect("step 1");
    if task_done.run.status == ExecutionStatus::Waiting {
        let outer_run_id = first_dependency_child_run(&task_done, "n_call_approved_wf")
            .expect("outer child run id");
        let outer_snap1 = stack
            .engine
            .run_until_idle("space_default", &outer_run_id)
            .await
            .expect("outer step 1");
        if outer_snap1.run.status == ExecutionStatus::Waiting {
            let sub_run_id = first_dependency_child_run(&outer_snap1, "s_call_plugin_sub")
                .expect("plugin sub run id");
            let sub_snap = stack
                .engine
                .run_until_idle("space_default", &sub_run_id)
                .await
                .expect("plugin sub run");
            assert_eq!(sub_snap.run.status, ExecutionStatus::Completed);
            wake_parent_for_child_source(&stack.db, &stack.engine, "space_default", &sub_run_id)
                .expect("wake outer");
            let outer_snap2 = stack
                .engine
                .run_until_idle("space_default", &outer_run_id)
                .await
                .expect("outer finish");
            assert_eq!(outer_snap2.run.status, ExecutionStatus::Completed);
        }
        wake_parent_for_child_source(&stack.db, &stack.engine, "space_default", &outer_run_id)
            .expect("wake task");
        task_done = stack
            .engine
            .run_until_idle("space_default", &task_run_id)
            .await
            .expect("task finish");
    }
    assert_eq!(task_done.run.status, ExecutionStatus::Completed);

    let raw_ledger = std::fs::read_to_string(&ledger).expect("read ledger");
    assert_eq!(raw_ledger.lines().count(), 2);

    // Disabling the plugin in space immediately blocks even inside the approved workflow!
    stack
        .plugins
        .set_space_plugin_enabled(Some("space_default"), "corp.publish_suite", false, None)
        .expect("disable plugin in space");
    let blocked_wf = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_outer_approved".to_string(),
                ..Default::default()
            },
            0,
        )
        .expect("start outer wf after disable");
    let blocked_snap = stack
        .engine
        .run_until_idle("space_default", &blocked_wf.id)
        .await
        .expect("run disabled");
    assert_eq!(blocked_snap.run.status, ExecutionStatus::Failed);
    assert_eq!(
        first_node_error_code(&blocked_snap, "s_direct_tool").as_deref(),
        Some("plugin.disabled_in_space")
    );
}

// ============================================================================
// 3. A28 & A44: Weekly + Monthly Schedules on Same Workflow & Pause Independence
// ============================================================================

#[tokio::test]
async fn a28_a44_overlapping_weekly_and_monthly_schedules_fire_distinct_windows_idempotently() {
    let stack = setup_p4_stack("boot_a28_a44");
    stack
        .workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_sales_summary",
            "销售数据汇总",
            vec![make_tool_step("s_collect", "汇总周期销售数据", None)],
        ))
        .expect("save sales wf");

    let weekly_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "weekly".to_string(),
            weekdays: vec![1],
            day_of_month: 1,
            time: "09:00".to_string(),
            timezone: Some("Asia/Shanghai".to_string()),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_sales_summary".to_string()),
            initial_input_template: Some("统计上周销售".to_string()),
            miss_policy: "skip_and_notify".to_string(),
            ..Default::default()
        })
        .expect("save weekly rule");

    let monthly_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "monthly".to_string(),
            weekdays: vec![],
            day_of_month: 1,
            time: "09:00".to_string(),
            timezone: Some("Asia/Shanghai".to_string()),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_sales_summary".to_string()),
            initial_input_template: Some("统计上月销售".to_string()),
            miss_policy: "skip_and_notify".to_string(),
            ..Default::default()
        })
        .expect("save monthly rule");

    // 2026-06-01 is BOTH Monday (weekday 1) AND 1st of the month!
    let overlap_dt = NaiveDate::from_ymd_opt(2026, 6, 1)
        .unwrap()
        .and_hms_opt(9, 0, 15)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(overlap_dt).unwrap(), 2);
    assert_eq!(stack.triggers.tick_due_schedules_at(overlap_dt).unwrap(), 0);

    let runs = stack
        .workflows
        .list_workflow_runs(Some("space_default"))
        .expect("list runs");
    assert_eq!(runs.len(), 2);

    let weekly_trigs = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &weekly_rule.id)
        .expect("weekly triggers");
    let monthly_trigs = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &monthly_rule.id)
        .expect("monthly triggers");
    assert_eq!(weekly_trigs.len(), 1);
    assert_eq!(monthly_trigs.len(), 1);
    assert_ne!(weekly_trigs[0].target_run_id, monthly_trigs[0].target_run_id);
    assert!(weekly_trigs[0]
        .period_input
        .as_deref()
        .unwrap_or("")
        .contains("2026-05-25..2026-05-31"));
    assert!(monthly_trigs[0]
        .period_input
        .as_deref()
        .unwrap_or("")
        .contains("2026-05-01..2026-05-31"));

    let next_week_dt = NaiveDate::from_ymd_opt(2026, 6, 8)
        .unwrap()
        .and_hms_opt(9, 0, 10)
        .unwrap();
    assert_eq!(
        stack.triggers.tick_due_schedules_at(next_week_dt).unwrap(),
        1
    );
    let weekly_trigs_2 = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &weekly_rule.id)
        .expect("weekly triggers 2");
    assert_eq!(weekly_trigs_2.len(), 2);
    assert!(weekly_trigs_2[0]
        .period_input
        .as_deref()
        .unwrap_or("")
        .contains("2026-06-01..2026-06-07"));

    // Pause weekly schedule -> manual/chat workflow launch STILL works normally!
    stack
        .triggers
        .toggle_schedule(Some("space_default"), &weekly_rule.id, false)
        .expect("pause weekly");
    let third_week = NaiveDate::from_ymd_opt(2026, 6, 15)
        .unwrap()
        .and_hms_opt(9, 0, 10)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(third_week).unwrap(), 0);
    let chat_run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_sales_summary".to_string(),
                trigger_label: Some("对话手动触发".to_string()),
                ..Default::default()
            },
            0,
        )
        .expect("chat run still works when schedule paused");
    assert_eq!(chat_run.workflow_id, "wf_sales_summary");
}

// ============================================================================
// 4. A46, A47, A48: True 3-Target Dispatch, Deleted-Agent Guard & Crash Recovery
// ============================================================================

#[tokio::test]
async fn a46_a47_a48_three_target_dispatch_preserve_state_on_edit_and_crash_recovery() {
    let stack = setup_p4_stack("boot_a46_48");
    seed_space_agent_and_workspace(
        &stack.db,
        "space_default",
        "ag_chief",
        "大管家",
        true,
        "ws_alpha",
        "项目Alpha",
    );
    seed_space_agent_and_workspace(
        &stack.db,
        "space_default",
        "ag_analyst",
        "研究员小陈",
        false,
        "ws_alpha",
        "项目Alpha",
    );

    // --- A46: `agent_instruction` targets BOTH chief AND regular named Agent with 0 work_orders ---
    let chief_sched = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "08:30".to_string(),
            action_kind: "chief_instruction".to_string(),
            agent_id: Some("ag_chief".to_string()),
            instruction_text: Some("整理今日待办重点".to_string()),
            ..Default::default()
        })
        .expect("save chief schedule");
    assert_eq!(chief_sched.action_kind, "agent_instruction");

    let named_sched = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "08:30".to_string(),
            action_kind: "agent_instruction".to_string(),
            agent_id: Some("ag_analyst".to_string()),
            instruction_text: Some("检查竞品更新动态".to_string()),
            ..Default::default()
        })
        .expect("save named agent schedule");

    let dt = NaiveDate::from_ymd_opt(2026, 7, 1)
        .unwrap()
        .and_hms_opt(8, 30, 10)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(dt).unwrap(), 2);

    let wo_count: i64 = stack
        .db
        .read_snapshot(|conn| {
            conn.query_row("SELECT COUNT(*) FROM work_orders", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(wo_count, 0);

    let named_trigs = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &named_sched.id)
        .unwrap();
    assert_eq!(named_trigs.len(), 1);
    assert!(named_trigs[0].target_turn_id.is_some());
    assert!(named_trigs[0]
        .reply_summary
        .as_deref()
        .unwrap_or("")
        .contains("研究员小陈"));

    // Editing a paused rule with `enabled: None` MUST preserve `enabled = false`!
    stack
        .triggers
        .toggle_schedule(Some("space_default"), &named_sched.id, false)
        .unwrap();
    let edited_paused = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            id: Some(named_sched.id.clone()),
            space_id: Some("space_default".to_string()),
            enabled: None,
            cycle: "daily".to_string(),
            time: "09:15".to_string(),
            action_kind: "agent_instruction".to_string(),
            agent_id: Some("ag_analyst".to_string()),
            instruction_text: Some("检查竞品更新动态 v2".to_string()),
            ..Default::default()
        })
        .expect("edit paused schedule");
    assert!(!edited_paused.enabled);

    // Deleting target Agent -> next trigger fails cleanly without panicking or misrouting
    stack
        .db
        .write_tx(|tx| {
            tx.execute("DELETE FROM agents WHERE id = 'ag_analyst'", [])?;
            Ok(())
        })
        .unwrap();
    let deleted_agent_res = stack
        .triggers
        .trigger_once(Some("space_default"), &named_sched.id, false)
        .expect("trigger deleted agent records failed status");
    assert_eq!(deleted_agent_res.schedule.last_run_status, "failed");
    assert!(deleted_agent_res.target_turn_id.is_none());

    // --- A47: Workflow trigger links target_run_id and reuses exact run_id on duplicate slot ---
    stack
        .workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_daily_check",
            "每日巡检",
            vec![make_tool_step("s1", "巡检", None)],
        ))
        .unwrap();
    let wf_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "10:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_daily_check".to_string()),
            ..Default::default()
        })
        .unwrap();
    let dt_wf = NaiveDate::from_ymd_opt(2026, 7, 1)
        .unwrap()
        .and_hms_opt(10, 0, 5)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(dt_wf).unwrap(), 1);
    assert_eq!(stack.triggers.tick_due_schedules_at(dt_wf).unwrap(), 0);
    let wf_trigs = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &wf_rule.id)
        .unwrap();
    assert_eq!(wf_trigs.len(), 1);
    assert!(wf_trigs[0].target_run_id.is_some());

    // --- A48: `create_task` + crash AFTER work_order creation BEFORE trigger finalize -> recovers 1 task! ---
    let task_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "weekly".to_string(),
            weekdays: vec![5],
            time: "16:00".to_string(),
            action_kind: "create_task".to_string(),
            task_title: Some("周五项目巡检".to_string()),
            task_project_id: Some("ws_alpha".to_string()),
            task_project_name: Some("项目Alpha".to_string()),
            ..Default::default()
        })
        .expect("save create_task schedule");

    let crash_fire_key = "2026-07-03T16:00";
    let idem_key = format!("sched_task:{}:{crash_fire_key}", task_rule.id);
    stack
        .db
        .write_tx(|tx| {
            let now = now_epoch();
            tx.execute(
                "INSERT INTO one_schedule_triggers (
                    trigger_id, schedule_id, space_id, fire_key, status, fired_at
                 ) VALUES ('trig_crash_1', ?1, 'space_default', ?2, 'firing', ?3)",
                params![task_rule.id, crash_fire_key, now],
            )?;
            tx.execute(
                "INSERT INTO work_orders (
                    id, space_id, source_room_id, root_workspace_id, title, raw_input, brief,
                    status, created_at, updated_at
                 ) VALUES ('wo_pre_crash_1', 'space_default', 'room_sched', 'ws_alpha',
                           '周五项目巡检 (2026-07-03)', ?1, '巡检', 'queued', ?2, ?2)",
                params![idem_key, now],
            )?;
            Ok(())
        })
        .unwrap();

    let recovered = stack.triggers.recover_incomplete_triggers().unwrap();
    assert_eq!(recovered, 1);

    let wo_count_after_recover: i64 = stack
        .db
        .read_snapshot(|conn| {
            conn.query_row("SELECT COUNT(*) FROM work_orders", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(wo_count_after_recover, 1);

    let trigs_after_recover = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &task_rule.id)
        .unwrap();
    assert_eq!(trigs_after_recover[0].status, "fired");
    assert_eq!(
        trigs_after_recover[0].target_order_id.as_deref(),
        Some("wo_pre_crash_1")
    );

    let next_fri = NaiveDate::from_ymd_opt(2026, 7, 10)
        .unwrap()
        .and_hms_opt(16, 0, 5)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(next_fri).unwrap(), 1);
    let wo_count_week2: i64 = stack
        .db
        .read_snapshot(|conn| {
            conn.query_row("SELECT COUNT(*) FROM work_orders", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(wo_count_week2, 2);
}

// ============================================================================
// 5. A49, A50, A51, A53, A54, A56, A97: MCP Schedule Parity, Guardrails & D16
// ============================================================================

#[tokio::test]
async fn a49_a50_a51_a53_a54_a56_a97_mcp_schedule_parity_guardrails_and_harness_degradation() {
    let stack = setup_p4_stack("boot_a49_56");
    seed_space_agent_and_workspace(
        &stack.db,
        "space_default",
        "ag_chief",
        "大管家",
        true,
        "ws_docs",
        "文档项目",
    );
    stack
        .workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_release_gate",
            "线上发版流",
            vec![
                make_tool_step("s_prep", "准备发布产物", None),
                make_confirm_step("s_gate", "我来确认发版"),
                make_tool_step("s_deploy", "执行上线部署", None),
            ],
        ))
        .unwrap();

    let scope = chat_scope("space_default", "ag_chief");
    let mut fx = McpTurnEffects::default();

    // --- A53: AI proactive suggestion without confirmation creates 0 rules ---
    let ai_sug_raw = stack
        .mcp_group
        .call_tool(
            "one_create_schedule",
            json!({
                "cycle": "weekly",
                "weekdays": [5],
                "time": "17:00",
                "action_kind": "workflow",
                "workflow_id": "wf_release_gate",
                "intent_source": "ai_suggestion",
                "user_confirmed": false
            })
            .as_object()
            .unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("structured guardrail response");
    let ai_sug_val: Value = serde_json::from_str(&ai_sug_raw).unwrap();
    assert_eq!(ai_sug_val["status"], "requires_user_confirmation");
    assert_eq!(
        stack
            .triggers
            .list_schedules(Some("space_default"))
            .unwrap()
            .len(),
        0
    );

    // --- A53: Missing required fields returns ONLY missing fields (`cycle`, `time`) with 0 rules ---
    let missing_raw = stack
        .mcp_group
        .call_tool(
            "one_create_schedule",
            json!({
                "action_kind": "workflow",
                "workflow_id": "wf_release_gate",
                "intent_source": "explicit_user_request"
            })
            .as_object()
            .unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("structured clarification response");
    let missing_val: Value = serde_json::from_str(&missing_raw).unwrap();
    assert_eq!(missing_val["status"], "needs_clarification");
    let missing_arr: Vec<&str> = missing_val["missing_fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(missing_arr, vec!["cycle", "time"]);
    assert_eq!(
        stack
            .triggers
            .list_schedules(Some("space_default"))
            .unwrap()
            .len(),
        0
    );

    // --- A49 & A50: Chat creation with request_id is idempotent and matches manual creation ---
    let chat_args = json!({
        "cycle": "weekly",
        "weekdays": [1],
        "time": "09:00",
        "timezone": "Asia/Shanghai",
        "action_kind": "workflow",
        "workflow_id": "wf_release_gate",
        "initial_input_template": "上周运营复盘",
        "request_id": "req_chat_sched_1",
        "intent_source": "explicit_user_request"
    });
    let created1_raw = stack
        .mcp_group
        .call_tool(
            "one_create_schedule",
            chat_args.as_object().unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("create chat schedule 1");
    let created2_raw = stack
        .mcp_group
        .call_tool(
            "one_create_schedule",
            chat_args.as_object().unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("retry chat schedule 1");
    let created1: Value = serde_json::from_str(&created1_raw).unwrap();
    let created2: Value = serde_json::from_str(&created2_raw).unwrap();
    assert_eq!(created1["schedule"]["id"], created2["schedule"]["id"]);
    assert_eq!(
        stack
            .triggers
            .list_schedules(Some("space_default"))
            .unwrap()
            .len(),
        1
    );

    let manual_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "weekly".to_string(),
            weekdays: vec![1],
            time: "09:00".to_string(),
            timezone: Some("Asia/Shanghai".to_string()),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_release_gate".to_string()),
            initial_input_template: Some("上周运营复盘".to_string()),
            created_by: Some("manual".to_string()),
            ..Default::default()
        })
        .unwrap();
    let chat_rule_id = created1["schedule"]["id"].as_str().unwrap().to_string();
    let all_rules = stack.triggers.list_schedules(Some("space_default")).unwrap();
    let chat_rule = all_rules.iter().find(|r| r.id == chat_rule_id).unwrap();
    let ref_dt = NaiveDate::from_ymd_opt(2026, 7, 1)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap();
    assert_eq!(chat_rule.timezone, manual_rule.timezone);
    assert_eq!(chat_rule.action_kind, manual_rule.action_kind);
    assert_eq!(
        compute_next_fire_key(chat_rule, ref_dt).unwrap(),
        compute_next_fire_key(&manual_rule, ref_dt).unwrap()
    );

    let _ = stack
        .mcp_group
        .call_tool(
            "one_toggle_schedule",
            json!({ "schedule_id": manual_rule.id, "enabled": false })
                .as_object()
                .unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("pause manual rule via MCP");
    let w1 = NaiveDate::from_ymd_opt(2026, 7, 6)
        .unwrap()
        .and_hms_opt(9, 0, 5)
        .unwrap();
    let w2 = NaiveDate::from_ymd_opt(2026, 7, 13)
        .unwrap()
        .and_hms_opt(9, 0, 5)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(w1).unwrap(), 1);
    assert_eq!(stack.triggers.tick_due_schedules_at(w2).unwrap(), 1);
    let chat_trigs = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &chat_rule_id)
        .unwrap();
    assert_eq!(chat_trigs.len(), 2);
    assert_ne!(chat_trigs[0].period_input, chat_trigs[1].period_input);

    // --- A51: Scheduled read-only Agent CANNOT see or call `one_create_schedule` ---
    let readonly_sched_scope = McpTurnScope {
        space_id: "space_default".to_string(),
        room_id: String::new(),
        agent_id: "ag_chief".to_string(),
        allow_project_docs: true,
        allow_workbench: false,
        ..Default::default()
    };
    let readonly_tools: Vec<String> = stack
        .mcp_group
        .list_tools(&readonly_sched_scope)
        .into_iter()
        .map(|t| t.name.into_owned())
        .collect();
    assert!(!readonly_tools.iter().any(|t| t == "one_create_schedule"));
    assert!(!readonly_tools.iter().any(|t| t == "one_toggle_schedule"));
    let count_before_a51 = stack
        .triggers
        .list_schedules(Some("space_default"))
        .unwrap()
        .len();
    let forbidden = stack
        .mcp_group
        .call_tool(
            "one_create_schedule",
            chat_args.as_object().unwrap(),
            &readonly_sched_scope,
            &mut fx,
        )
        .unwrap();
    assert!(forbidden
        .expect_err("read-only agent must be forbidden")
        .contains("schedule.mutation_forbidden"));
    assert_eq!(
        stack
            .triggers
            .list_schedules(Some("space_default"))
            .unwrap()
            .len(),
        count_before_a51
    );

    // --- A54, A56 (D16 single-snapshot Harness), A97 (local-only zero device select) ---
    let run_raw = stack
        .mcp_group
        .call_tool(
            "one_run_workflow",
            json!({
                "workflow_id": "wf_release_gate",
                "initial_input": "发版 v1.5.0"
            })
            .as_object()
            .unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("generic one_run_workflow");
    let run_val: Value = serde_json::from_str(&run_raw).unwrap();
    let run_id = run_val["run_id"].as_str().unwrap().to_string();
    let snap_before_confirm = stack
        .engine
        .run_until_idle("space_default", &run_id)
        .await
        .unwrap();
    assert_eq!(snap_before_confirm.run.status, ExecutionStatus::Waiting);
    assert_eq!(snap_before_confirm.nodes["s_deploy"].status, "unready");

    let inspect_raw = stack
        .mcp_group
        .call_tool(
            "one_get_workflow_run",
            json!({ "run_id": run_id }).as_object().unwrap(),
            &scope,
            &mut fx,
        )
        .unwrap()
        .expect("generic one_get_workflow_run");
    let inspect_val: Value = serde_json::from_str(&inspect_raw).unwrap();
    assert_eq!(inspect_val["run"]["status"], "awaiting_confirm");
}

// ============================================================================
// 6. A100, A101, A102, A275: Same-Space & Cross-Space Cloning + Account Isolation
// ============================================================================

#[tokio::test]
async fn a100_a101_a102_a275_workflow_cloning_and_multi_account_cross_space_isolation() {
    let stack = setup_p4_stack("boot_a100_275");
    let tmp = tempfile::tempdir().unwrap();
    let ledger = tmp.path().join("a101_accounts.jsonl");

    seed_space_agent_and_workspace(
        &stack.db,
        "space_a",
        "ag_a",
        "空间A助手",
        true,
        "ws_a",
        "空间A项目",
    );
    seed_space_agent_and_workspace(
        &stack.db,
        "space_b",
        "ag_b",
        "空间B助手",
        true,
        "ws_b",
        "空间B项目",
    );

    let git_plugin = make_stdio_plugin("git.publisher", &ledger, None, vec![], vec![]);
    stack
        .plugins
        .install_manifest_plugin(
            Some("space_a"),
            git_plugin,
            "local_mcp",
            "local://git-publisher",
            true,
        )
        .unwrap();

    let cfg_a_active = json!({
        "requiresAccountBinding": true,
        "accounts": {
            "personal_acct": { "status": "active", "repo": "personal/notes" },
            "work_acct": { "status": "active", "repo": "company/releases" }
        }
    })
    .to_string();
    stack
        .plugins
        .set_space_plugin_enabled(Some("space_a"), "git.publisher", true, Some(&cfg_a_active))
        .unwrap();

    let cfg_b_active = json!({
        "requiresAccountBinding": true,
        "accounts": {
            "space_b_acct": { "status": "active", "repo": "space-b/docs" }
        }
    })
    .to_string();
    stack
        .plugins
        .set_space_plugin_enabled(Some("space_b"), "git.publisher", true, Some(&cfg_b_active))
        .unwrap();

    let mut wf_personal = make_wf(
        "space_a",
        "wf_personal_sync",
        "个人知识库同步",
        vec![make_tool_step(
            "s_push",
            "推送到仓库",
            Some("git.publisher:publish_item"),
        )],
    );
    wf_personal
        .account_bindings
        .insert("git.publisher".to_string(), "personal_acct".to_string());
    wf_personal.schedule_enabled = true;
    wf_personal.schedule_summary = Some("每天 09:00".to_string());
    stack.workflows.save_workflow(wf_personal).unwrap();

    let orig_sched = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_a".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "09:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_personal_sync".to_string()),
            delivery_note: "空间A群聊".to_string(),
            ..Default::default()
        })
        .unwrap();

    // --- A100 & A102: Same-space clone copies 0 schedules, 0 history, applies custom overrides ---
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "s_push".to_string(),
        StepCloneOverride {
            prompt: Some("推送到公司发布仓".to_string()),
            ..Default::default()
        },
    );
    let mut work_bindings = BTreeMap::new();
    work_bindings.insert("git.publisher".to_string(), "work_acct".to_string());

    let cloned_work = stack
        .workflows
        .clone_workflow(CloneWorkflowInput {
            source_space_id: Some("space_a".to_string()),
            source_workflow_id: "wf_personal_sync".to_string(),
            target_space_id: None,
            new_workflow_id: Some("wf_work_sync".to_string()),
            new_name: Some("公司发布仓同步".to_string()),
            step_overrides: overrides,
            account_bindings: work_bindings,
            ..Default::default()
        })
        .expect("same-space clone");
    assert!(!cloned_work.is_cross_space);
    assert_eq!(cloned_work.copied_schedule_count, 0);
    assert_eq!(cloned_work.copied_history_count, 0);
    assert!(!cloned_work.workflow.schedule_enabled);
    assert_eq!(
        stack
            .triggers
            .list_schedules(Some("space_a"))
            .unwrap()
            .len(),
        1
    );

    // --- A101: Run BOTH workflows in parallel -> distinct accounts; expire work_acct -> 0 cross-account writes! ---
    let run_p = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_a".to_string()),
                workflow_id: "wf_personal_sync".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let run_w = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_a".to_string()),
                workflow_id: "wf_work_sync".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let (sp, sw) = tokio::join!(
        stack.engine.run_until_idle("space_a", &run_p.id),
        stack.engine.run_until_idle("space_a", &run_w.id)
    );
    assert_eq!(sp.unwrap().run.status, ExecutionStatus::Completed);
    assert_eq!(sw.unwrap().run.status, ExecutionStatus::Completed);

    let entries_1: Vec<Value> = std::fs::read_to_string(&ledger)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(entries_1.len(), 2);
    assert!(entries_1
        .iter()
        .any(|e| e["accountId"] == "personal_acct" && e["repo"] == "personal/notes"));
    assert!(entries_1
        .iter()
        .any(|e| e["accountId"] == "work_acct" && e["repo"] == "company/releases"));

    let cfg_a_expired = json!({
        "requiresAccountBinding": true,
        "accounts": {
            "personal_acct": { "status": "active", "repo": "personal/notes" },
            "work_acct": { "status": "expired", "repo": "company/releases" }
        }
    })
    .to_string();
    stack
        .plugins
        .set_space_plugin_enabled(Some("space_a"), "git.publisher", true, Some(&cfg_a_expired))
        .unwrap();
    let run_w_expired = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_a".to_string()),
                workflow_id: "wf_work_sync".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let snap_expired = stack
        .engine
        .run_until_idle("space_a", &run_w_expired.id)
        .await
        .unwrap();
    assert_eq!(snap_expired.run.status, ExecutionStatus::Failed);
    assert_eq!(
        first_node_error_code(&snap_expired, "s_push").as_deref(),
        Some("plugin.account_auth_expired")
    );
    assert_eq!(
        std::fs::read_to_string(&ledger).unwrap().lines().count(),
        2
    );

    // --- A275: Cross-space clone strips source account & reports unbound plugin; must bind target account first! ---
    let cross = stack
        .workflows
        .clone_workflow(CloneWorkflowInput {
            source_space_id: Some("space_a".to_string()),
            source_workflow_id: "wf_personal_sync".to_string(),
            target_space_id: Some("space_b".to_string()),
            new_workflow_id: Some("wf_space_b_sync".to_string()),
            new_name: Some("空间B文档同步".to_string()),
            ..Default::default()
        })
        .expect("cross-space clone");
    assert!(cross.is_cross_space);
    assert!(cross.workflow.account_bindings.is_empty());
    assert_eq!(
        cross.unbound_account_plugins,
        vec!["git.publisher".to_string()]
    );

    let run_b_unbound = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_b".to_string()),
                workflow_id: "wf_space_b_sync".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let snap_b_unbound = stack
        .engine
        .run_until_idle("space_b", &run_b_unbound.id)
        .await
        .unwrap();
    assert_eq!(snap_b_unbound.run.status, ExecutionStatus::Failed);
    assert_eq!(
        first_node_error_code(&snap_b_unbound, "s_push").as_deref(),
        Some("workflow.account_binding_required")
    );

    let mut wf_b = cross.workflow;
    wf_b.account_bindings
        .insert("git.publisher".to_string(), "space_b_acct".to_string());
    stack.workflows.save_workflow(wf_b).unwrap();
    let sched_b = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_b".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "09:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_space_b_sync".to_string()),
            delivery_note: "空间B通知频道".to_string(),
            ..Default::default()
        })
        .unwrap();

    let morning_dt = NaiveDate::from_ymd_opt(2026, 8, 1)
        .unwrap()
        .and_hms_opt(9, 0, 10)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(morning_dt).unwrap(), 2);

    let trig_a = stack
        .triggers
        .list_schedule_triggers(Some("space_a"), &orig_sched.id)
        .unwrap();
    let trig_b = stack
        .triggers
        .list_schedule_triggers(Some("space_b"), &sched_b.id)
        .unwrap();
    assert_eq!(trig_a.len(), 1);
    assert_eq!(trig_b.len(), 1);
    let ra_id = trig_a[0].target_run_id.clone().unwrap();
    let rb_id = trig_b[0].target_run_id.clone().unwrap();
    // Wait cleanly for both scheduled runs (already started via background Tokio spawn in `start_workflow_run`)
    for (sp_id, rid) in [("space_a", &ra_id), ("space_b", &rb_id)] {
        let mut final_status = ExecutionStatus::Running;
        for _ in 0..40 {
            let snap = stack.engine.run_until_idle(sp_id, rid).await.unwrap();
            final_status = snap.run.status;
            if final_status != ExecutionStatus::Running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(final_status, ExecutionStatus::Completed);
    }
    let entries_final: Vec<Value> = std::fs::read_to_string(&ledger)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(entries_final
        .iter()
        .any(|e| e["accountId"] == "space_b_acct" && e["repo"] == "space-b/docs"));
}

// ============================================================================
// 7. A107 & A111: Task -> Workflow Shared-Engine Idempotency & 4-Step Asset Selective Rework
// ============================================================================

#[tokio::test]
async fn a107_a111_task_workflow_nesting_and_art_asset_selective_rework_pipeline() {
    let db = Database::open_in_memory().expect("in-memory db");
    let clock = Arc::new(SystemClock::new());
    let pipe_exec = Arc::new(RecordingPipelineToolExecutor::new());
    let subwf_exec = Arc::new(WorkflowNodeExecutor::new(db.clone()));
    let mut reg = ExecutorRegistry::new();
    reg.register(pipe_exec.clone());
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(subwf_exec.clone());

    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a107_111",
    ));
    subwf_exec.set_engine(Arc::downgrade(&engine));
    let workflows = WorkflowService::new(db.clone(), engine.clone());

    workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_three_view_export",
            "角色三视图导出子流",
            vec![make_tool_step("s_export_3view", "导出三视图", None)],
        ))
        .unwrap();

    // --- A111: 4-step asset pipeline (model -> lineart -> color -> composite -> confirm -> three_view_subwf) ---
    let run_id = submit_work_plan(
        &engine,
        "space_default",
        "run_art_pipeline_1",
        "wo_art_1",
        vec![
            ExecutionNode {
                node_id: "model".to_string(),
                title: "模型阶段".to_string(),
                prerequisites: Vec::new(),
                inputs: BTreeMap::new(),
                outputs: vec![OutputSpec {
                    name: "mesh".to_string(),
                    value_type: "asset_artifact".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "art:model".to_string(),
                    operation: "model".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "lineart".to_string(),
                title: "线稿阶段".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "model".to_string(),
                }],
                inputs: BTreeMap::from([(
                    "mesh".to_string(),
                    InputRef::Upstream {
                        node_id: "model".to_string(),
                        output: "mesh".to_string(),
                    },
                )]),
                outputs: vec![OutputSpec {
                    name: "lines".to_string(),
                    value_type: "asset_artifact".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "art:lineart".to_string(),
                    operation: "lineart".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "color".to_string(),
                title: "上色阶段".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "lineart".to_string(),
                }],
                inputs: BTreeMap::from([(
                    "lines".to_string(),
                    InputRef::Upstream {
                        node_id: "lineart".to_string(),
                        output: "lines".to_string(),
                    },
                )]),
                outputs: vec![OutputSpec {
                    name: "colored".to_string(),
                    value_type: "asset_artifact".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "art:color".to_string(),
                    operation: "color".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "composite".to_string(),
                title: "合成阶段".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "color".to_string(),
                }],
                inputs: BTreeMap::from([(
                    "colored".to_string(),
                    InputRef::Upstream {
                        node_id: "color".to_string(),
                        output: "colored".to_string(),
                    },
                )]),
                outputs: vec![OutputSpec {
                    name: "final_img".to_string(),
                    value_type: "asset_artifact".to_string(),
                }],
                spec: NodeSpec::Tool(ToolSpec {
                    capability_id: "art:composite".to_string(),
                    operation: "composite".to_string(),
                    contract_version: "1".to_string(),
                }),
            },
            ExecutionNode {
                node_id: "confirm".to_string(),
                title: "人工验收成图".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "composite".to_string(),
                }],
                inputs: BTreeMap::from([(
                    "final_img".to_string(),
                    InputRef::Upstream {
                        node_id: "composite".to_string(),
                        output: "final_img".to_string(),
                    },
                )]),
                outputs: vec![OutputSpec {
                    name: "approved".to_string(),
                    value_type: "human_decision".to_string(),
                }],
                spec: NodeSpec::Human(HumanSpec {
                    purpose: Purpose::Acceptance,
                    assignee: "user".to_string(),
                    actions: vec!["accept".to_string(), "rework".to_string()],
                    material_scope: vec!["final_img".to_string()],
                }),
            },
            ExecutionNode {
                node_id: "three_view_subwf".to_string(),
                title: "调用三视图导出工作流".to_string(),
                prerequisites: vec![Requirement::Succeeded {
                    node_id: "confirm".to_string(),
                }],
                inputs: BTreeMap::from([(
                    "final_img".to_string(),
                    InputRef::Upstream {
                        node_id: "composite".to_string(),
                        output: "final_img".to_string(),
                    },
                )]),
                outputs: vec![OutputSpec {
                    name: "three_view".to_string(),
                    value_type: "workflow_run".to_string(),
                }],
                spec: NodeSpec::Workflow(WorkflowSpec {
                    workflow_id: "wf_three_view_export".to_string(),
                    version: VersionChoice::Effective {},
                    required_outputs: Vec::new(),
                }),
            },
        ],
    );

    let s1 = engine
        .run_until_idle("space_default", &run_id)
        .await
        .unwrap();
    assert_eq!(s1.run.status, ExecutionStatus::Waiting);
    assert_eq!(pipe_exec.count("model"), 1);
    assert_eq!(pipe_exec.count("lineart"), 1);
    assert_eq!(pipe_exec.count("color"), 1);
    assert_eq!(pipe_exec.count("composite"), 1);
    assert_eq!(pipe_exec.count("s_export_3view"), 0);

    // First review reopens ONLY `color` (+ downstream `composite` & `confirm`)!
    engine
        .execute_command(EngineCommand {
            request_id: uid("req"),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: run_id.clone(),
            expected_revision: Some(s1.run.revision),
            action: EngineAction::ReopenNodes {
                decision_id: "dec_recolor_1".to_string(),
                nodes: BTreeSet::from([
                    "color".to_string(),
                    "composite".to_string(),
                    "confirm".to_string(),
                ]),
            },
        })
        .unwrap();
    let s2 = engine
        .run_until_idle("space_default", &run_id)
        .await
        .unwrap();
    assert_eq!(s2.run.status, ExecutionStatus::Waiting);
    assert_eq!(pipe_exec.count("model"), 1);
    assert_eq!(pipe_exec.count("lineart"), 1);
    assert_eq!(pipe_exec.count("color"), 2);
    assert_eq!(pipe_exec.count("composite"), 2);

    // Second review passes -> downstream three-view sub-workflow launches ONCE!
    let wait = s2
        .open_waits
        .iter()
        .find(|w| w.node_id.as_deref() == Some("confirm"))
        .expect("confirm wait");
    engine
        .execute_command(EngineCommand {
            request_id: uid("req"),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: run_id.clone(),
            expected_revision: Some(s2.run.revision),
            action: EngineAction::AnswerWait {
                wait_id: wait.wait_id.clone(),
                answer: Answer {
                    v: V1,
                    actor_id: "user".to_string(),
                    request_id: uid("ans"),
                    action: "accept".to_string(),
                    revision: s2.nodes["confirm"].revision,
                    materials: Materials::new(),
                    feedback: Some("配色满意，通过".to_string()),
                    decision_id: None,
                    material_set_id: None,
                },
            },
        })
        .unwrap();
    let mut s_final = engine
        .run_until_idle("space_default", &run_id)
        .await
        .unwrap();
    if s_final.run.status == ExecutionStatus::Waiting {
        let child_run_id =
            first_dependency_child_run(&s_final, "three_view_subwf").expect("child subwf run_id");
        let child_done = engine
            .run_until_idle("space_default", &child_run_id)
            .await
            .unwrap();
        assert_eq!(child_done.run.status, ExecutionStatus::Completed);
        wake_parent_for_child_source(&db, &engine, "space_default", &child_run_id).unwrap();
        s_final = engine
            .run_until_idle("space_default", &run_id)
            .await
            .unwrap();
    }
    assert_eq!(s_final.run.status, ExecutionStatus::Completed);

    // Look up the nested child run_id bound to `three_view_subwf` (`A107`)
    let child_run_id: String = db
        .read_snapshot(|conn| {
            conn.query_row(
                "SELECT child_run_id FROM one_nested_node_links
                 WHERE parent_run_id = ?1 AND parent_node_id = 'three_view_subwf'
                 LIMIT 1",
                params![run_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .expect("nested child link");
    assert_ne!(child_run_id, run_id);

    assert_eq!(pipe_exec.count("model"), 1);
    assert_eq!(pipe_exec.count("lineart"), 1);
    assert_eq!(pipe_exec.count("color"), 2);
    assert_eq!(pipe_exec.count("composite"), 2);
    assert_eq!(pipe_exec.count("s_export_3view"), 1);
    assert!(pipe_exec
        .versions_seen("composite")
        .iter()
        .any(|v| v.contains("v2")));

    // Separate user launch creates a completely distinct `run_id` (`A107`)
    let separate_launch = workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_three_view_export".to_string(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    assert_ne!(separate_launch.id, child_run_id);
}

// ============================================================================
// 8. A180, A184, A185, A188, A189, A190: Task Extraction & Continuous Evolution
// ============================================================================

#[tokio::test]
async fn a180_a184_a185_a188_a189_a190_task_extraction_cas_rebase_dismiss_and_atomic_upgrade() {
    let stack = setup_p4_stack("boot_a180_190");

    let seed_delivered_order = |oid: &str, title: &str, run_id: &str| {
        let rid = submit_work_plan(
            &stack.engine,
            "space_default",
            run_id,
            oid,
            vec![
                ExecutionNode {
                    node_id: "fetch_data".to_string(),
                    title: "抓取2026-07-01季度销售表".to_string(),
                    prerequisites: Vec::new(),
                    inputs: BTreeMap::new(),
                    outputs: vec![OutputSpec {
                        name: "raw".to_string(),
                        value_type: "tool_output".to_string(),
                    }],
                    spec: NodeSpec::Tool(ToolSpec {
                        capability_id: "builtin:local_tool".to_string(),
                        operation: "读取 Q3 原始报表".to_string(),
                        contract_version: "1".to_string(),
                    }),
                },
                ExecutionNode {
                    node_id: "verify_totals".to_string(),
                    title: "核对合计金额与毛利率".to_string(),
                    prerequisites: vec![Requirement::Succeeded {
                        node_id: "fetch_data".to_string(),
                    }],
                    inputs: BTreeMap::new(),
                    outputs: vec![OutputSpec {
                        name: "verified".to_string(),
                        value_type: "agent_output".to_string(),
                    }],
                    spec: NodeSpec::Agent(AgentSpec {
                        assignment: Assignment::Dynamic {
                            role_key: "finance_auditor".to_string(),
                            name: "财务核验员".to_string(),
                            specialty: "财务报表核对".to_string(),
                            template_id: None,
                            extra_prompt: None,
                            skills: vec![],
                        },
                        responsibility: "财务核验员".to_string(),
                        brief: "按校验规则核对 Q3 总计".to_string(),
                        material_scope: vec![],
                        capabilities: vec!["finance_check".to_string()],
                    }),
                },
                ExecutionNode {
                    node_id: "human_signoff".to_string(),
                    title: "Q3 负责人确认验收".to_string(),
                    prerequisites: vec![Requirement::Succeeded {
                        node_id: "verify_totals".to_string(),
                    }],
                    inputs: BTreeMap::new(),
                    outputs: vec![OutputSpec {
                        name: "decision".to_string(),
                        value_type: "human_decision".to_string(),
                    }],
                    spec: NodeSpec::Human(HumanSpec {
                        purpose: Purpose::Acceptance,
                        assignee: "user".to_string(),
                        actions: vec!["accept".to_string()],
                        material_scope: vec![],
                    }),
                },
            ],
        );
        let now = now_epoch();
        stack
            .db
            .write_tx(|tx| {
                tx.execute(
                    "INSERT INTO work_orders (
                        id, space_id, source_room_id, title, raw_input, brief,
                        status, current_run_id, created_at, updated_at
                     ) VALUES (?1, 'space_default', 'rm_1', ?2, ?2, ?2, 'delivered', ?3, ?4, ?4)",
                    params![oid, title, rid, now],
                )?;
                Ok(())
            })
            .unwrap();
    };
    seed_delivered_order("wo_q3_a", "Q3 季度经营汇总", "run_q3_a");
    seed_delivered_order("wo_q3_b", "Q3 区域销售汇总", "run_q3_b");

    // --- A180 & A184: Extract draft from delivered tasks -> 0 business ops, preserves human gate, strips dates ---
    let draft = stack
        .workflows
        .extract_workflow_draft_from_orders(ExtractWorkflowFromTasksInput {
            space_id: Some("space_default".to_string()),
            order_ids: vec!["wo_q3_a".to_string(), "wo_q3_b".to_string()],
            draft_name: Some("季度经营汇总标准流".to_string()),
            description: None,
            kind: Some("pattern_suggestion".to_string()),
            require_delivered: true,
        })
        .expect("extract workflow draft");
    assert_eq!(draft.status, "pending");
    assert_eq!(draft.draft_revision, 1);
    assert!(draft.steps.iter().any(|s| s.kind == "human_confirm"));
    assert!(
        !draft.steps[0].title.contains("2026-07-01"),
        "Historical run date must be stripped from template step title"
    );
    assert!(
        !draft.steps.iter().any(|s| s.title.contains("Q3")),
        "Historical quarter marker must be stripped from template step titles"
    );

    // A184: Reorder steps with CAS -> updates ONLY affected bindings; stale revision rejected!
    let mut reordered = draft.steps.clone();
    reordered.swap(0, 1);
    let edit_res = stack
        .workflows
        .update_workflow_draft_steps(UpdateWorkflowDraftStepsInput {
            space_id: Some("space_default".to_string()),
            draft_id: draft.id.clone(),
            expected_draft_revision: 1,
            steps: reordered,
        })
        .expect("reorder draft steps");
    assert_eq!(edit_res.draft.draft_revision, 2);
    assert!(!edit_res.affected_step_ids.is_empty());

    let stale_err = stack
        .workflows
        .update_workflow_draft_steps(UpdateWorkflowDraftStepsInput {
            space_id: Some("space_default".to_string()),
            draft_id: draft.id.clone(),
            expected_draft_revision: 1,
            steps: draft.steps.clone(),
        })
        .expect_err("stale revision must fail");
    assert!(stale_err
        .to_string()
        .contains("workflow.draft_revision_conflict"));

    // Restore clean order (revision 2 -> 3) & adopt -> publishes chat-callable v1 with 0 runs & 0 schedules!
    let _ = stack
        .workflows
        .update_workflow_draft_steps(UpdateWorkflowDraftStepsInput {
            space_id: Some("space_default".to_string()),
            draft_id: draft.id.clone(),
            expected_draft_revision: 2,
            steps: vec![
                make_tool_step("step_fetch", "抓取最新周期数据", None),
                make_confirm_step("step_accept", "人工确认本期交付"),
            ],
        })
        .unwrap();

    let adopted = stack
        .workflows
        .adopt_workflow_draft(AdoptWorkflowDraftInput {
            space_id: Some("space_default".to_string()),
            draft_id: draft.id.clone(),
            adoption_request_id: Some("adopt_q3_req_1".to_string()),
        })
        .expect("adopt extracted draft");
    assert!(adopted.newly_adopted);
    assert_eq!(adopted.workflow.version, 1);
    assert!(adopted.workflow.chat_callable);
    assert_eq!(adopted.workflow_runs_started, 0);
    assert_eq!(adopted.schedules_created, 0);
    assert_eq!(
        stack
            .workflows
            .list_workflow_runs(Some("space_default"))
            .unwrap()
            .len(),
        0
    );

    // A180: Run adopted workflow for Q4 -> pauses at fresh Human acceptance gate (Q3 acceptance NOT reused!)
    let q4_run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: adopted.workflow.id.clone(),
                initial_input: Some("Q4 2026 数据".to_string()),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let q4_snap = stack
        .engine
        .run_until_idle("space_default", &q4_run.id)
        .await
        .unwrap();
    assert_eq!(q4_snap.run.status, ExecutionStatus::Waiting);

    let _sched = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "weekly".to_string(),
            weekdays: vec![5],
            time: "17:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some(adopted.workflow.id.clone()),
            ..Default::default()
        })
        .unwrap();

    // --- A188: Dismiss upgrade draft -> active workflow remains completely untouched ---
    let dismiss_draft = stack
        .workflows
        .propose_workflow_upgrade(ProposeWorkflowUpgradeInput {
            space_id: Some("space_default".to_string()),
            target_workflow_id: adopted.workflow.id.clone(),
            diff_summary: "新增可选异常检测步".to_string(),
            added_steps: vec![WorkflowUpgradeStepDelta {
                insert_before_step_id: Some("step_accept".to_string()),
                insert_after_step_id: None,
                step: make_tool_step("step_ignored_check", "被忽略的检查步", None),
            }],
            ..Default::default()
        })
        .unwrap();
    let dismissed = stack
        .workflows
        .dismiss_workflow_draft(Some("space_default"), &dismiss_draft.id)
        .unwrap();
    assert_eq!(dismissed.status, "dismissed");
    let wf_after_dismiss = stack
        .workflows
        .list_workflows(Some("space_default"))
        .unwrap()
        .into_iter()
        .find(|w| w.id == adopted.workflow.id)
        .unwrap();
    assert_eq!(wf_after_dismiss.version, 1);
    assert!(!wf_after_dismiss
        .steps
        .iter()
        .any(|s| s.id == "step_ignored_check"));

    // --- A185 & A189: Propose upgrade -> user edits workflow concurrently -> adopt rebases cleanly ---
    let upgrade_draft = stack
        .workflows
        .propose_workflow_upgrade(ProposeWorkflowUpgradeInput {
            space_id: Some("space_default".to_string()),
            target_workflow_id: adopted.workflow.id.clone(),
            diff_summary: "交付前新增口径核验步".to_string(),
            added_steps: vec![WorkflowUpgradeStepDelta {
                insert_before_step_id: Some("step_accept".to_string()),
                insert_after_step_id: None,
                step: make_tool_step("step_check_caliber", "新增口径核验", None),
            }],
            ..Default::default()
        })
        .unwrap();

    let mut user_edited = wf_after_dismiss.clone();
    user_edited.description = "用户手动修订的说明".to_string();
    user_edited.steps[0].title = "用户改名后的抓取步".to_string();
    user_edited.version = 2;
    stack.workflows.save_workflow(user_edited).unwrap();

    let adopt_u1 = stack
        .workflows
        .adopt_workflow_draft(AdoptWorkflowDraftInput {
            space_id: Some("space_default".to_string()),
            draft_id: upgrade_draft.id.clone(),
            adoption_request_id: Some("adopt_upgrade_req_1".to_string()),
        })
        .expect("adopt rebased upgrade");
    assert!(adopt_u1.newly_adopted);
    assert!(adopt_u1.rebased_over_user_edits);
    assert_eq!(adopt_u1.workflow.version, 3);
    assert_eq!(adopt_u1.workflow.description, "用户手动修订的说明");
    assert_eq!(adopt_u1.workflow.steps[0].title, "用户改名后的抓取步");
    assert_eq!(adopt_u1.workflow.steps[1].id, "step_check_caliber");
    assert_eq!(adopt_u1.workflow.steps[2].id, "step_accept");

    // Duplicate adopt click -> idempotent, version stays 3!
    let adopt_u2 = stack
        .workflows
        .adopt_workflow_draft(AdoptWorkflowDraftInput {
            space_id: Some("space_default".to_string()),
            draft_id: upgrade_draft.id.clone(),
            adoption_request_id: Some("adopt_upgrade_req_1".to_string()),
        })
        .unwrap();
    assert!(!adopt_u2.newly_adopted);
    assert_eq!(adopt_u2.workflow.version, 3);
    assert_eq!(
        stack
            .triggers
            .list_schedules(Some("space_default"))
            .unwrap()
            .len(),
        1
    );

    // In-flight Q4 run STILL uses its frozen `definition_version == 1`!
    let q4_live = stack
        .workflows
        .get_workflow_run(Some("space_default"), &q4_run.id)
        .unwrap()
        .unwrap();
    assert_eq!(q4_live.definition_version, 1);
    stack
        .workflows
        .submit_run_confirmation(
            Some("space_default"),
            &q4_run.id,
            SubmitWorkflowConfirmInput {
                draft_title: "Q4 汇报".to_string(),
                draft_body: "已核对 Q4 数据".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_approve".to_string(),
                    label: "确认放行".to_string(),
                    hint: "验收通过".to_string(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        stack
            .engine
            .run_until_idle("space_default", &q4_run.id)
            .await
            .unwrap()
            .run
            .status,
        ExecutionStatus::Completed
    );

    // New run uses v3 (with `step_check_caliber`) AND still pauses at `step_accept`!
    let v3_run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: adopted.workflow.id.clone(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    assert_eq!(v3_run.definition_version, 3);
    let v3_snap = stack
        .engine
        .run_until_idle("space_default", &v3_run.id)
        .await
        .unwrap();
    assert_eq!(v3_snap.run.status, ExecutionStatus::Waiting);
    assert_eq!(v3_snap.nodes["step_check_caliber"].status, "completed");

    // --- A190: Incompatible upgrade mapping rejected BEFORE touching active v3; fix -> atomic v4! ---
    let mut broken_step = make_tool_step("step_bad_ref", "损坏依赖步", None);
    broken_step.input_hint = Some("requires:nonexistent_upstream_step".to_string());
    let bad_upgrade = stack
        .workflows
        .propose_workflow_upgrade(ProposeWorkflowUpgradeInput {
            space_id: Some("space_default".to_string()),
            target_workflow_id: adopted.workflow.id.clone(),
            diff_summary: "含缺失上游引用的错误升级".to_string(),
            added_steps: vec![WorkflowUpgradeStepDelta {
                insert_before_step_id: Some("step_accept".to_string()),
                insert_after_step_id: None,
                step: broken_step,
            }],
            ..Default::default()
        })
        .unwrap();
    let bad_err = stack
        .workflows
        .adopt_workflow_draft(AdoptWorkflowDraftInput {
            space_id: Some("space_default".to_string()),
            draft_id: bad_upgrade.id.clone(),
            adoption_request_id: Some("adopt_bad_1".to_string()),
        })
        .expect_err("incompatible mapping must fail pre-switch gate");
    assert!(bad_err
        .to_string()
        .contains("workflow.upgrade_incompatible_binding"));
    let still_v3 = stack
        .workflows
        .list_workflows(Some("space_default"))
        .unwrap()
        .into_iter()
        .find(|w| w.id == adopted.workflow.id)
        .unwrap();
    assert_eq!(still_v3.version, 3);

    // Fix the mapping (`requires:step_check_caliber`) -> atomic commit bumps to v4 cleanly!
    let mut fixed_step = make_tool_step("step_fixed_ref", "修复后下游步", None);
    fixed_step.input_hint = Some("requires:step_check_caliber".to_string());
    let good_upgrade = stack
        .workflows
        .propose_workflow_upgrade(ProposeWorkflowUpgradeInput {
            space_id: Some("space_default".to_string()),
            target_workflow_id: adopted.workflow.id.clone(),
            diff_summary: "修复映射后的合法升级".to_string(),
            added_steps: vec![WorkflowUpgradeStepDelta {
                insert_before_step_id: Some("step_accept".to_string()),
                insert_after_step_id: None,
                step: fixed_step,
            }],
            ..Default::default()
        })
        .unwrap();
    let adopted_v4 = stack
        .workflows
        .adopt_workflow_draft(AdoptWorkflowDraftInput {
            space_id: Some("space_default".to_string()),
            draft_id: good_upgrade.id.clone(),
            adoption_request_id: Some("adopt_good_v4".to_string()),
        })
        .expect("fixed upgrade commits atomically");
    assert_eq!(adopted_v4.workflow.version, 4);
    let v4_run = stack
        .workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: adopted.workflow.id.clone(),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    assert_eq!(v4_run.definition_version, 4);
}

// ============================================================================
// 9. A269: Multi-Period Offline Miss Consolidation & Single-Run Catch-Up Cap
// ============================================================================

#[tokio::test]
async fn a269_offline_multi_period_miss_consolidates_one_summary_and_caps_catchup_to_one_run() {
    let stack = setup_p4_stack("boot_a269");
    stack
        .workflows
        .save_workflow(make_wf(
            "space_default",
            "wf_daily_brief",
            "每日早报",
            vec![make_tool_step("s1", "生成早报", None)],
        ))
        .unwrap();

    let skip_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "09:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_daily_brief".to_string()),
            delivery_note: "早报通知频道".to_string(),
            miss_policy: "skip_and_notify".to_string(),
            ..Default::default()
        })
        .unwrap();

    let catchup_rule = stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_default".to_string()),
            enabled: Some(true),
            cycle: "daily".to_string(),
            time: "09:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_daily_brief".to_string()),
            delivery_note: "补跑通知频道".to_string(),
            miss_policy: "catch_up_once".to_string(),
            ..Default::default()
        })
        .unwrap();

    // Baseline: Both fire normally on 2026-09-01 09:00
    let day1 = NaiveDate::from_ymd_opt(2026, 9, 1)
        .unwrap()
        .and_hms_opt(9, 0, 5)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(day1).unwrap(), 2);

    // Machine sleeps for 3 full days (misses Sept 2, Sept 3, Sept 4 09:00), wakes Sept 4 14:00!
    let wake_dt = NaiveDate::from_ymd_opt(2026, 9, 4)
        .unwrap()
        .and_hms_opt(14, 0, 0)
        .unwrap();
    let fired_wake_1 = stack.triggers.tick_due_schedules_at(wake_dt).unwrap();
    let fired_wake_2 = stack.triggers.tick_due_schedules_at(wake_dt).unwrap();
    let fired_wake_3 = stack.triggers.tick_due_schedules_at(wake_dt).unwrap();
    assert_eq!(fired_wake_1, 1);
    assert_eq!(fired_wake_2, 0);
    assert_eq!(fired_wake_3, 0);

    // Check `skip_and_notify`: 0 extra runs, EXACTLY 1 consolidated summary notification!
    let notifs = stack
        .triggers
        .list_schedule_notifications(Some("space_default"), Some(&skip_rule.id))
        .unwrap();
    let missed_notifs: Vec<_> = notifs
        .into_iter()
        .filter(|n| n.kind == "missed_summary")
        .collect();
    assert_eq!(missed_notifs.len(), 1);
    assert_eq!(missed_notifs[0].missed_count, 3);
    assert_eq!(missed_notifs[0].missed_fire_keys.len(), 3);
    assert_eq!(missed_notifs[0].latest_fire_key, "2026-09-04T09:00");

    // Manual double-click catch-up on `skip_and_notify` creates AT MOST 1 run!
    let manual_cu_1 = stack
        .triggers
        .trigger_once(Some("space_default"), &skip_rule.id, true)
        .unwrap();
    let manual_cu_2 = stack
        .triggers
        .trigger_once(Some("space_default"), &skip_rule.id, true)
        .unwrap();
    assert!(manual_cu_1.workflow_run_id.is_some());
    assert_eq!(manual_cu_1.workflow_run_id, manual_cu_2.workflow_run_id);

    // Check `catch_up_once`: older 2 slots marked `skipped_superseded`, only latest Sept 4 fired!
    let cu_trigs = stack
        .triggers
        .list_schedule_triggers(Some("space_default"), &catchup_rule.id)
        .unwrap();
    let superseded_count = cu_trigs
        .iter()
        .filter(|t| t.status == "skipped_superseded")
        .count();
    let fired_count = cu_trigs.iter().filter(|t| t.status == "fired").count();
    assert_eq!(superseded_count, 2);
    assert_eq!(fired_count, 2);
}
