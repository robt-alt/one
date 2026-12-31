use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Map};

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{ExecutorRegistry, SystemClock};
use crate::execution::store as exec_store;
use crate::infra::mcp::{McpTurnEffects, McpTurnScope, PlatformToolGroup};
use crate::infra::sqlite::Database;
use crate::plugins::{ImportLocalMcpInput, PluginService};
use crate::sessions::{CapacityLimits, SessionManager};
use crate::shared::error::AppResult;
use crate::triggers::TriggerService;
use crate::work::executor::{
    AgentNodeExecutor, AgentTurnDriver, AgentTurnOutput, AgentTurnParams, HumanNodeExecutor,
};
use crate::workflows::{
    ConditionNodeExecutor, PartialRunSelection, StartWorkflowRunInput, SubmitWorkflowConfirmInput,
    ToolNodeExecutor, WorkflowBranchRoute, WorkflowConfirmAction, WorkflowDefinition,
    WorkflowParallelBranch, WorkflowPlatformToolGroup, WorkflowRunConfirmAction, WorkflowService,
    WorkflowStep, MAX_EVENT_HOPS,
};

struct StubAgentDriver {
    calls: Arc<AtomicUsize>,
}

impl AgentTurnDriver for StubAgentDriver {
    fn resolve_environment(
        &self,
        _ctx: &crate::execution::ports::NodeContext,
        agent_id: &str,
    ) -> AppResult<crate::execution::wire::ProviderEnvironment> {
        Ok(crate::execution::wire::ProviderEnvironment {
            v: crate::execution::wire::V1,
            provider_id: "stub".to_string(),
            account_ref: "local".to_string(),
            harness: "stub".to_string(),
            model: "stub-1".to_string(),
            reasoning_effort: None,
            cwd_identity: "/tmp".to_string(),
            sandbox_mode: "readonly".to_string(),
            isolation_ref: "test".to_string(),
            startup_fingerprint: format!("stub:{agent_id}"),
        })
    }

    fn run_turn(
        self: Arc<Self>,
        params: AgentTurnParams,
        _cancelled: tokio::sync::watch::Receiver<bool>,
    ) -> BoxFuture<'static, AppResult<AgentTurnOutput>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(AgentTurnOutput {
                summary: format!(
                    "Dynamic role `{}` finished: {}",
                    params.dynamic_role_name.as_deref().unwrap_or(&params.agent_id),
                    params.brief
                ),
                text: format!("Output for {}", params.brief),
                native_session_id: None,
                native_turn_id: None,
            })
        })
    }
}

fn setup_stack(
    boot_id: &str,
) -> (
    Database,
    PluginService,
    Arc<ExecutionEngine>,
    WorkflowService,
    TriggerService,
    Arc<AtomicUsize>,
) {
    let db = Database::open_in_memory().expect("in-memory db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());
    let sessions = SessionManager::new(
        db.clone(),
        clock.clone(),
        boot_id.to_string(),
        CapacityLimits::default(),
    );
    let agent_calls = Arc::new(AtomicUsize::new(0));
    let agent_driver = Arc::new(StubAgentDriver {
        calls: agent_calls.clone(),
    });
    let mut registry = ExecutorRegistry::new();
    registry.register(Arc::new(AgentNodeExecutor::new(sessions, agent_driver)));
    registry.register(Arc::new(HumanNodeExecutor));
    registry.register(Arc::new(ToolNodeExecutor::new(plugins.clone())));
    registry.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(registry),
        clock,
        boot_id,
    ));
    let workflows = WorkflowService::new(db.clone(), engine.clone());
    let triggers = TriggerService::new(db.clone(), workflows.clone());
    (db, plugins, engine, workflows, triggers, agent_calls)
}

#[tokio::test]
async fn canvas_workflow_compiles_runs_mcp_parallel_dynamic_agent_human_gate_with_zero_agent_rows()
{
    let (db, plugins, engine, workflows, triggers, agent_calls) = setup_stack("boot_wf_1");

    // 1. Register a real local stdio MCP server so step 1 invokes an actual MCP tool!
    let py_script = r#"
import sys, json
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}}}
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"tools": [{"name": "summarize_notes", "description": "Read notes"}]}}
    elif method == "tools/call":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": "Collected 3 meeting highlights"}]}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

    plugins
        .import_local_mcp_plugin(ImportLocalMcpInput {
            space_id: Some("space_default".to_string()),
            plugin_id: "local.notes_mcp".to_string(),
            name: "Notes MCP".to_string(),
            version: Some("1.0.0".to_string()),
            description: "Local notes MCP".to_string(),
            command: "python3".to_string(),
            args: vec!["-u".to_string(), "-c".to_string(), py_script.to_string()],
            env: HashMap::new(),
            cwd: None,
            timeout_secs: Some(10),
            lifecycle: Default::default(),
            idle_timeout_secs: None,
            concurrency_mode: Default::default(),
            ownership: Default::default(),
            external_endpoint: None,
            source_ref: Some("local://notes_mcp".to_string()),
            categories: vec!["notes".to_string()],
            capabilities: vec![],
            probe_tools: true,
        })
        .expect("import local mcp");

    // 2. Save a canvas workflow: MCP Tool -> Parallel (2 dynamic agents) -> Condition -> Human Confirm -> Final Tool
    let wf = WorkflowDefinition {
        id: "wf_weekly_demo".to_string(),
        space_id: "space_default".to_string(),
        name: "每周项目周报".to_string(),
        description: "MCP 采集 -> 并行分析 -> 条件判断 -> 人工确认 -> 归档".to_string(),
        icon: "report".to_string(),
        tag: "草稿".to_string(),
        lifecycle: Some("draft".to_string()),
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
                id: "step_mcp".to_string(),
                kind: "tool".to_string(),
                title: "读取本周纪要".to_string(),
                subtitle: "调用本地 MCP".to_string(),
                prompt: Some("读取本周会议纪要".to_string()),
                tool_source: Some("local.notes_mcp:summarize_notes".to_string()),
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
            },
            WorkflowStep {
                id: "step_parallel".to_string(),
                kind: "parallel".to_string(),
                title: "并行分析".to_string(),
                subtitle: "双路推进".to_string(),
                prompt: None,
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: None,
                routes: None,
                parallel_branches: Some(vec![
                    WorkflowParallelBranch {
                        id: "lane_a".to_string(),
                        label: "路线 A".to_string(),
                        steps: vec![WorkflowStep {
                            id: "step_da_a".to_string(),
                            kind: "dynamic_agent".to_string(),
                            title: "提炼核心进展".to_string(),
                            subtitle: "汇总关键结论".to_string(),
                            prompt: Some("提炼本周进展".to_string()),
                            tool_source: None,
                            agent_role: Some("进展整理专员".to_string()),
                            attached_skills: Some(vec![]),
                            input_hint: None,
                            condition_mode: None,
                            routes: None,
                            parallel_branches: None,
                            confirm_actions: None,
                            target_workflow_id: None,
                            delegate_agent_id: None,
                            delegate_project_id: None,
                            delegate_creation_mode: None,
                        }],
                    },
                    WorkflowParallelBranch {
                        id: "lane_b".to_string(),
                        label: "路线 B".to_string(),
                        steps: vec![WorkflowStep {
                            id: "step_da_b".to_string(),
                            kind: "dynamic_agent".to_string(),
                            title: "排查阻塞风险".to_string(),
                            subtitle: "核对遗漏项".to_string(),
                            prompt: Some("排查阻塞与延期风险".to_string()),
                            tool_source: None,
                            agent_role: Some("风险审校专员".to_string()),
                            attached_skills: Some(vec![]),
                            input_hint: None,
                            condition_mode: None,
                            routes: None,
                            parallel_branches: None,
                            confirm_actions: None,
                            target_workflow_id: None,
                            delegate_agent_id: None,
                            delegate_project_id: None,
                            delegate_creation_mode: None,
                        }],
                    },
                ]),
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            WorkflowStep {
                id: "step_cond".to_string(),
                kind: "condition".to_string(),
                title: "判断是否存在阻塞风险".to_string(),
                subtitle: "分流".to_string(),
                prompt: None,
                tool_source: None,
                agent_role: None,
                attached_skills: None,
                input_hint: None,
                condition_mode: Some("fixed_rule".to_string()),
                routes: Some(vec![
                    WorkflowBranchRoute {
                        id: "route_risk".to_string(),
                        label: "有风险 · 交我确认".to_string(),
                        condition_text: "exists(upstream_0)".to_string(),
                        is_default: Some(false),
                        tone: Some("amber".to_string()),
                        steps: vec![WorkflowStep {
                            id: "step_confirm".to_string(),
                            kind: "human_confirm".to_string(),
                            title: "我来确认周报".to_string(),
                            subtitle: "审批后继续".to_string(),
                            prompt: None,
                            tool_source: None,
                            agent_role: None,
                            attached_skills: None,
                            input_hint: None,
                            condition_mode: None,
                            routes: None,
                            parallel_branches: None,
                            confirm_actions: Some(vec![WorkflowConfirmAction {
                                id: "act_save".to_string(),
                                label: "写入项目文档".to_string(),
                                hint: "本地存档".to_string(),
                                default_checked: true,
                                external: Some(false),
                            }]),
                            target_workflow_id: None,
                            delegate_agent_id: None,
                            delegate_project_id: None,
                            delegate_creation_mode: None,
                        }],
                    },
                    WorkflowBranchRoute {
                        id: "route_ok".to_string(),
                        label: "无风险（默认）".to_string(),
                        condition_text: "其他情况".to_string(),
                        is_default: Some(true),
                        tone: Some("neutral".to_string()),
                        steps: vec![],
                    },
                ]),
                parallel_branches: None,
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            WorkflowStep {
                id: "step_archive".to_string(),
                kind: "tool".to_string(),
                title: "归档最终周报".to_string(),
                subtitle: "保存到知识库".to_string(),
                prompt: Some("保存确认后的周报".to_string()),
                tool_source: Some("本地知识库".to_string()),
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
            },
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    };

    workflows.save_workflow(wf).expect("save workflow");
    let published = workflows
        .publish_workflow(Some("space_default"), "wf_weekly_demo")
        .expect("publish workflow");
    assert_eq!(published.lifecycle.as_deref(), Some("ready"));

    // 3. Start run & drive ExecutionEngine to idle (stops at Human Confirm gate!)
    let started = workflows
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: "wf_weekly_demo".to_string(),
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start run");

    engine
        .run_until_idle("space_default", &started.id)
        .await
        .expect("drive until human gate");

    let waiting = workflows
        .get_workflow_run(Some("space_default"), &started.id)
        .expect("get waiting")
        .expect("exists");
    assert_eq!(waiting.status, "awaiting_confirm");
    assert!(waiting.confirm_payload.is_some());
    assert_eq!(agent_calls.load(Ordering::SeqCst), 2);
    // Confirm upstream MCP output is embedded in confirm draft body!
    assert!(waiting
        .confirm_payload
        .as_ref()
        .unwrap()
        .draft_body
        .contains("Collected 3 meeting highlights"));

    // D35/D36 invariant: Dynamic workflow roles must create ZERO rows in `agents` table!
    let agent_row_count: i64 = db
        .read_snapshot(|conn| {
            conn.query_row("SELECT COUNT(1) FROM agents", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .expect("count agents");
    assert_eq!(agent_row_count, 0);

    // 4. Submit human confirmation -> drives final archive step to completion!
    workflows
        .submit_run_confirmation(
            Some("space_default"),
            &started.id,
            SubmitWorkflowConfirmInput {
                draft_title: "周报最终版".to_string(),
                draft_body: "已核对确认，放行归档。".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_save".to_string(),
                    label: "写入项目文档".to_string(),
                    hint: "本地存档".to_string(),
                    checked: true,
                    external: Some(false),
                }],
                ..Default::default()
            },
        )
        .expect("submit confirm");

    engine
        .run_until_idle("space_default", &started.id)
        .await
        .expect("drive to completion");

    let done = workflows
        .get_workflow_run(Some("space_default"), &started.id)
        .expect("get done")
        .expect("exists");
    assert_eq!(done.status, "completed");
    assert!(done.steps.iter().all(|s| s.status == "done" || s.status == "branch_matched"));

    // 5. Recursion depth guard (MAX_EVENT_HOPS = 8) blocks depth 9!
    let too_deep = workflows.start_workflow_run(
        StartWorkflowRunInput {
            space_id: Some("space_default".to_string()),
            workflow_id: "wf_weekly_demo".to_string(),
            trigger_label: None,
            partial: None,
            initial_input: None,
            ..Default::default()
        },
        MAX_EVENT_HOPS + 1,
    );
    assert!(too_deep.is_err());

    // 6. Platform MCP tools (`one_list_workflows`, `one_run_workflow`) work cleanly!
    let mcp_group = WorkflowPlatformToolGroup::new(workflows.clone(), triggers);
    let scope = McpTurnScope {
        space_id: "space_default".to_string(),
        agent_id: "ag_chat".to_string(),
        ..Default::default()
    };
    let mut effects = McpTurnEffects::default();
    let list_json = mcp_group
        .call_tool("one_list_workflows", &Map::new(), &scope, &mut effects)
        .expect("handled")
        .expect("ok");
    assert!(list_json.contains("wf_weekly_demo"));

    let mut run_args = Map::new();
    run_args.insert("workflow_id".to_string(), json!("wf_weekly_demo"));
    let run_json = mcp_group
        .call_tool("one_run_workflow", &run_args, &scope, &mut effects)
        .expect("handled")
        .expect("ok");
    assert!(run_json.contains("run_id"));
}

#[tokio::test]
async fn interrupted_workflow_recovers_with_one_click_without_rerunning_completed_step() {
    let (db, plugins, engine1, workflows1, _triggers, _) = setup_stack("boot_crash_1");

    let wf = WorkflowDefinition {
        id: "wf_crash_test".to_string(),
        space_id: "space_default".to_string(),
        name: "断点恢复测试".to_string(),
        description: "步骤 1 完成后中断，恢复时直接跑步骤 2".to_string(),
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
            WorkflowStep {
                id: "s1".to_string(),
                kind: "tool".to_string(),
                title: "步骤一".to_string(),
                subtitle: "".to_string(),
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
            },
            WorkflowStep {
                id: "s2".to_string(),
                kind: "tool".to_string(),
                title: "步骤二".to_string(),
                subtitle: "".to_string(),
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
            },
        ],
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    };
    workflows1.save_workflow(wf).expect("save");

    // Submit plan without driving yet -> step_once executes ONLY step 1 (leaving step 2 ready under boot_crash_1)
    let run_id = "wfrun_crash_demo".to_string();
    let compiled = crate::workflows::compile_workflow(
        &workflows1.list_workflows(Some("space_default")).unwrap()[0],
        None,
        None,
    )
    .expect("compile");
    engine1
        .execute_command(crate::execution::ports::EngineCommand {
            request_id: "req_1".to_string(),
            space_id: "space_default".to_string(),
            actor_id: "user".to_string(),
            run_id: run_id.clone(),
            expected_revision: None,
            action: crate::execution::ports::EngineAction::SubmitPlan {
                source_kind: "workflow".to_string(),
                source_id: "wf_crash_test".to_string(),
                plan: compiled.plan,
                decision: crate::execution::wire::PlanDecision {
                    v: crate::execution::wire::V1,
                    actor_id: "user".to_string(),
                    source_ref: "test".to_string(),
                    reason: "init".to_string(),
                    changed_nodes: vec![],
                    invalidated_nodes: vec![],
                    retained_attempts: Default::default(),
                    approval_ref: None,
                },
                scope: compiled.scope,
                inputs: compiled.inputs,
                config: crate::execution::wire::RunConfig {
                    v: crate::execution::wire::V1,
                    recovery: crate::execution::wire::Recovery {
                        source: crate::execution::wire::ConfigSource::Workflow,
                        mode: crate::execution::wire::RecoveryMode::Manual,
                    },
                    workflow: None,
                    max_total_reopens: Some(6),
                    max_repairs_per_run: Some(3),
                },
            },
        })
        .expect("submit");
    db.write_tx(|tx| {
        crate::workflows::store::insert_workflow_run_in_tx(
            tx,
            &crate::workflows::store::WorkflowRunMetaRow {
                run_id: run_id.clone(),
                space_id: "space_default".to_string(),
                workflow_id: "wf_crash_test".to_string(),
                workflow_name: "断点恢复测试".to_string(),
                run_number: 1,
                trigger_label: "手动运行".to_string(),
                harness_label: "One Core".to_string(),
                is_partial_test: false,
                partial_range_label: None,
                draft_override: None,
                started_at: 1000,
                updated_at: 1000,
            },
        )
    })
    .expect("insert meta");

    // Execute ONLY step 1
    let ran = engine1
        .step_once("space_default", &run_id)
        .await
        .expect("step 1");
    assert_eq!(ran, 1);

    // Simulate Core restart under new boot instance `boot_crash_2`!
    let clock2 = Arc::new(SystemClock::new());
    let mut reg2 = ExecutorRegistry::new();
    reg2.register(Arc::new(ToolNodeExecutor::new(plugins)));
    reg2.register(Arc::new(HumanNodeExecutor));
    let engine2 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg2),
        clock2,
        "boot_crash_2",
    ));
    let workflows2 = WorkflowService::new(db.clone(), engine2.clone());

    let rec = engine2.recover_on_startup().await.expect("recover");
    assert_eq!(rec.manual_interruption_waits.len(), 1);

    let interrupted = workflows2
        .get_workflow_run(Some("space_default"), &run_id)
        .unwrap()
        .unwrap();
    assert_eq!(interrupted.status, "interrupted");
    assert_eq!(interrupted.steps[0].status, "done");
    assert_eq!(interrupted.steps[1].status, "interrupted");

    // One-click resume completes step 2 WITHOUT re-running step 1!
    workflows2
        .resume_interrupted_run(Some("space_default"), &run_id)
        .expect("resume");
    engine2
        .run_until_idle("space_default", &run_id)
        .await
        .expect("finish after resume");

    let completed = workflows2
        .get_workflow_run(Some("space_default"), &run_id)
        .unwrap()
        .unwrap();
    assert_eq!(completed.status, "completed");

    let snap = db
        .read_snapshot(|conn| exec_store::load_run_snapshot_in_tx(conn, "space_default", &run_id))
        .unwrap()
        .unwrap();
    let s1_attempts = snap.attempts.iter().filter(|a| a.node_id == "s1").count();
    let s2_attempts = snap.attempts.iter().filter(|a| a.node_id == "s2").count();
    assert_eq!(s1_attempts, 1, "completed step 1 must NOT be re-executed");
    assert_eq!(s2_attempts, 1, "step 2 should execute once after recovery");

    // Verify PartialRunSelection compiles cleanly
    let partial = PartialRunSelection {
        start_step_id: Some("s2".to_string()),
        end_step_id: Some("s2".to_string()),
        replacement_file_name: "mock.md".to_string(),
        replacement_file_size: "12 KB".to_string(),
    };
    let compiled_partial = crate::workflows::compile_workflow(
        &workflows2.list_workflows(Some("space_default")).unwrap()[0],
        Some(&partial),
        None,
    )
    .expect("compile partial");
    assert_eq!(compiled_partial.scope.start_nodes, vec!["s2".to_string()]);
    assert!(compiled_partial.scope.replacements.contains_key("s1.result"));
}
