use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use rusqlite::params;

use crate::domain::settings::UpdateSettingsInput;
use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    ExecutorRegistry, NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
    SystemClock,
};
use crate::execution::wire::{
    AttemptResult, ConfigSource, ExecutionStatus, Failure, MaterialVersion, Observed, OutputOrigin,
    RecoveryMode, V1,
};
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::sessions::{CapacityLimits, SessionManager};
use crate::shared::error::AppResult;
use crate::work::executor::{
    AgentNodeExecutor, AgentTurnDriver, AgentTurnOutput, AgentTurnParams, HumanNodeExecutor,
};
use crate::workflows::{
    reconcile_or_record_workflow_save, ApplyWorkflowNlPatchInput, ConditionNodeExecutor,
    StartWorkflowRunInput, SubmitWorkflowConfirmInput, WorkflowBranchRoute, WorkflowConfirmAction,
    WorkflowDefinition, WorkflowParallelBranch, WorkflowPatch, WorkflowPatchGenerator,
    WorkflowPatchOp, WorkflowRunConfirmAction, WorkflowService, WorkflowStep,
};

struct SpyTool {
    counts: Arc<Mutex<BTreeMap<String, usize>>>,
    fail_nodes: BTreeSet<String>,
}

impl SpyTool {
    fn new() -> Self {
        Self {
            counts: Arc::new(Mutex::new(BTreeMap::new())),
            fail_nodes: BTreeSet::new(),
        }
    }

    fn count(&self, node_id: &str) -> usize {
        *self
            .counts
            .lock()
            .expect("lock counts")
            .get(node_id)
            .unwrap_or(&0)
    }
}

impl NodeExecutor for SpyTool {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            *self
                .counts
                .lock()
                .expect("lock counts")
                .entry(ctx.key.node_id.clone())
                .or_insert(0) += 1;

            if self.fail_nodes.contains(&ctx.key.node_id) {
                return Ok(NodeOutcome::Failed(Failure {
                    v: V1,
                    code: "test.branch_failed".to_string(),
                    detail: Some(format!("Step `{}` failed", ctx.key.node_id)),
                    evidence_ids: Vec::new(),
                }));
            }

            let mut outputs = BTreeMap::new();
            outputs.insert(
                "result".to_string(),
                MaterialVersion {
                    resource_kind: "spy_tool".to_string(),
                    resource_id: format!("{}:g{}", ctx.key.node_id, ctx.key.generation),
                    version: format!("g{}", ctx.key.generation),
                    unit_id: Some(ctx.key.node_id.clone()),
                    origin: Some(OutputOrigin {
                        run_id: ctx.key.run_id.clone(),
                        node_id: ctx.key.node_id.clone(),
                        generation: ctx.key.generation,
                        attempt_id: ctx.key.attempt_id.clone(),
                        output: "result".to_string(),
                    }),
                    verification_ids: Vec::new(),
                },
            );
            Ok(NodeOutcome::Completed(AttemptResult {
                v: V1,
                outputs,
                summary: format!("Completed `{}` gen {}", ctx.key.node_id, ctx.key.generation),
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

struct CountingAgent {
    calls: Arc<AtomicUsize>,
}

impl AgentTurnDriver for CountingAgent {
    fn resolve_environment(
        &self,
        _ctx: &NodeContext,
        agent_id: &str,
    ) -> AppResult<crate::execution::wire::ProviderEnvironment> {
        Ok(crate::execution::wire::ProviderEnvironment {
            v: V1,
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
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(AgentTurnOutput {
                summary: format!("Draft #{n} by {}", params.agent_id),
                text: format!("Report body revision {n}"),
                native_session_id: Some(format!("sess_{}", params.agent_id)),
                native_turn_id: Some(format!("turn_{n}")),
            })
        })
    }
}

struct StubPatchGenerator {
    patch: WorkflowPatch,
}

impl WorkflowPatchGenerator for StubPatchGenerator {
    fn generate_patch<'a>(
        &'a self,
        _wf: &'a WorkflowDefinition,
        _prompt: &'a str,
    ) -> BoxFuture<'a, AppResult<(WorkflowPatch, bool)>> {
        let p = self.patch.clone();
        Box::pin(async move { Ok((p, true)) })
    }
}

fn step(id: &str, kind: &str, title: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        prompt: Some(format!("Prompt for {title}")),
        tool_source: if kind == "tool" {
            Some("本地工具".to_string())
        } else {
            None
        },
        agent_role: if kind == "dynamic_agent" {
            Some(title.to_string())
        } else {
            None
        },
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

fn make_wf(space_id: &str, id: &str, name: &str, steps: Vec<WorkflowStep>) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        space_id: space_id.to_string(),
        name: name.to_string(),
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
        steps,
        last_run_summary: None,
        last_run_tone: None,
        updated_at: 1000,
    }
}

/// **A85–A86**: Parallel dual human-confirmation cards expose independent `waitId` / `materialSetId` /
/// `confirmPayload`, support targeted rework on one branch without disturbing the sibling, reject
/// double-clicks, and execute ONLY the checked actions per card.
#[tokio::test]
async fn a85_a86_parallel_dual_approval_cards_isolated_actions_and_selective_rework() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(SpyTool::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(Arc::new(HumanNodeExecutor));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a85",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let mut confirm_a = step("confirm_a", "human_confirm", "确认周报正文");
    confirm_a.confirm_actions = Some(vec![
        WorkflowConfirmAction {
            id: "act_save_a".to_string(),
            label: "保存周报".to_string(),
            hint: "本地存档".to_string(),
            default_checked: true,
            external: Some(false),
        },
        WorkflowConfirmAction {
            id: "act_send_a".to_string(),
            label: "外发周报".to_string(),
            hint: "对外通知".to_string(),
            default_checked: false,
            external: Some(true),
        },
    ]);
    let mut confirm_b = step("confirm_b", "human_confirm", "确认风险清单");
    confirm_b.confirm_actions = Some(vec![
        WorkflowConfirmAction {
            id: "act_save_b".to_string(),
            label: "保存风险表".to_string(),
            hint: "本地存档".to_string(),
            default_checked: true,
            external: Some(false),
        },
        WorkflowConfirmAction {
            id: "act_alert_b".to_string(),
            label: "推送告警".to_string(),
            hint: "外部推送".to_string(),
            default_checked: false,
            external: Some(true),
        },
    ]);

    let mut par = step("par_dual", "parallel", "并行草拟与审批");
    par.parallel_branches = Some(vec![
        WorkflowParallelBranch {
            id: "lane_a".to_string(),
            label: "路线 A".to_string(),
            steps: vec![step("draft_a", "tool", "起草周报"), confirm_a],
        },
        WorkflowParallelBranch {
            id: "lane_b".to_string(),
            label: "路线 B".to_string(),
            steps: vec![step("draft_b", "tool", "起草风险表"), confirm_b],
        },
    ]);

    let wf = make_wf(
        "space_default",
        "wf_dual_confirm",
        "双路并行确认",
        vec![par, step("final_deliver", "tool", "最终归档")],
    );
    wf_svc.save_workflow(wf.clone()).expect("save");

    let started = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start");
    engine.run_until_idle("space_default", &started.id).await.unwrap();

    let waiting = wf_svc
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    assert_eq!(waiting.status, "awaiting_confirm");
    assert_eq!(
        waiting.waits.len(),
        2,
        "Both parallel approval cards must be exposed in waits[]"
    );

    let wait_a = waiting
        .waits
        .iter()
        .find(|w| w.node_id.as_deref() == Some("confirm_a"))
        .expect("wait_a");
    let wait_b = waiting
        .waits
        .iter()
        .find(|w| w.node_id.as_deref() == Some("confirm_b"))
        .expect("wait_b");
    assert_ne!(wait_a.wait_id, wait_b.wait_id);
    assert_ne!(wait_a.material_set_id, wait_b.material_set_id);
    assert!(wait_a
        .confirm_payload
        .as_ref()
        .unwrap()
        .actions
        .iter()
        .any(|a| a.id == "act_save_a"));
    assert!(wait_b
        .confirm_payload
        .as_ref()
        .unwrap()
        .actions
        .iter()
        .any(|a| a.id == "act_save_b"));

    // 1. Targeted rework on ONLY Lane A (`draft_a`) leaves Lane B untouched!
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &started.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(wait_a.wait_id.clone()),
                material_set_id: wait_a.material_set_id.clone(),
                expected_revision: Some(waiting.revision),
                decision: Some("rework".to_string()),
                rework_target_node_ids: Some(vec!["draft_a".to_string()]),
                draft_title: "退回周报".to_string(),
                draft_body: "请补充进度明细".to_string(),
                actions: vec![],
            },
        )
        .expect("rework lane A");
    engine.run_until_idle("space_default", &started.id).await.unwrap();

    assert_eq!(spy.count("draft_a"), 2);
    assert_eq!(spy.count("draft_b"), 1, "Sibling draft_b must NOT rerun");
    assert_eq!(spy.count("final_deliver"), 0);

    let waiting2 = wf_svc
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    assert_eq!(waiting2.waits.len(), 2);
    let wait_a2 = waiting2
        .waits
        .iter()
        .find(|w| w.node_id.as_deref() == Some("confirm_a"))
        .expect("wait_a g2");
    assert_ne!(wait_a2.wait_id, wait_a.wait_id);
    assert_eq!(wait_a2.generation, Some(2));

    // 2. Approve Lane A checking ONLY `act_save_a` -> double-click rejected!
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &started.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(wait_a2.wait_id.clone()),
                material_set_id: wait_a2.material_set_id.clone(),
                expected_revision: Some(waiting2.revision),
                decision: Some("approve".to_string()),
                rework_target_node_ids: None,
                draft_title: "周报确认稿".to_string(),
                draft_body: "仅保存周报".to_string(),
                actions: vec![
                    WorkflowRunConfirmAction {
                        id: "act_save_a".to_string(),
                        label: "保存周报".to_string(),
                        hint: String::new(),
                        checked: true,
                        external: Some(false),
                    },
                    WorkflowRunConfirmAction {
                        id: "act_send_a".to_string(),
                        label: "外发周报".to_string(),
                        hint: String::new(),
                        checked: false,
                        external: Some(true),
                    },
                ],
            },
        )
        .expect("approve lane A");
    engine.run_until_idle("space_default", &started.id).await.unwrap();

    // Double-click on wait_a2 MUST fail!
    let double_click = wf_svc.submit_run_confirmation(
        Some("space_default"),
        &started.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(wait_a2.wait_id.clone()),
            material_set_id: wait_a2.material_set_id.clone(),
            expected_revision: Some(waiting2.revision),
            draft_title: "dup".to_string(),
            draft_body: "dup".to_string(),
            actions: vec![],
            ..Default::default()
        },
    );
    assert!(double_click.is_err());

    // Remaining open card MUST still be `confirm_b` with its own actions (NOT overwritten by Lane A!)
    let waiting3 = wf_svc
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    assert_eq!(waiting3.status, "awaiting_confirm");
    assert_eq!(waiting3.waits.len(), 1);
    let wait_b_open = &waiting3.waits[0];
    assert_eq!(wait_b_open.node_id.as_deref(), Some("confirm_b"));
    assert!(
        wait_b_open
            .confirm_payload
            .as_ref()
            .unwrap()
            .actions
            .iter()
            .any(|a| a.id == "act_save_b"),
        "Lane B card must keep its own declared actions after Lane A approval!"
    );
    assert_eq!(spy.count("final_deliver"), 0);

    // 3. Approve Lane B checking ONLY `act_save_b` -> final_deliver runs ONCE!
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &started.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(wait_b_open.wait_id.clone()),
                material_set_id: wait_b_open.material_set_id.clone(),
                expected_revision: Some(waiting3.revision),
                decision: Some("approve".to_string()),
                rework_target_node_ids: None,
                draft_title: "风险表确认稿".to_string(),
                draft_body: "仅保存风险表".to_string(),
                actions: vec![
                    WorkflowRunConfirmAction {
                        id: "act_save_b".to_string(),
                        label: "保存风险表".to_string(),
                        hint: String::new(),
                        checked: true,
                        external: Some(false),
                    },
                    WorkflowRunConfirmAction {
                        id: "act_alert_b".to_string(),
                        label: "推送告警".to_string(),
                        hint: String::new(),
                        checked: false,
                        external: Some(true),
                    },
                ],
            },
        )
        .expect("approve lane B");
    engine.run_until_idle("space_default", &started.id).await.unwrap();

    let done = wf_svc
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    assert_eq!(done.status, "completed");
    assert_eq!(spy.count("final_deliver"), 1);
}

/// **A117–A118**: End-to-end weekly report (`Tool -> Dynamic Agent -> Human -> Tool`):
/// dry-run preview (0 writes), crash/restart during approval wait restores exact wait,
/// rework regenerates draft, approve + idempotent save produces 1 draft.
#[tokio::test]
async fn a117_a118_end_to_end_weekly_report_preview_crash_rework_and_idempotent_save() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(SpyTool::new());
    let agent_calls = Arc::new(AtomicUsize::new(0));
    let agent_driver = Arc::new(CountingAgent {
        calls: agent_calls.clone(),
    });
    let sessions1 = SessionManager::new(
        db.clone(),
        clock.clone(),
        "boot_a117_1".to_string(),
        CapacityLimits::default(),
    );
    let mut reg1 = ExecutorRegistry::new();
    reg1.register(spy.clone());
    reg1.register(Arc::new(AgentNodeExecutor::new(
        sessions1.clone(),
        agent_driver.clone(),
    )));
    reg1.register(Arc::new(HumanNodeExecutor));
    let engine1 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg1),
        clock.clone(),
        "boot_a117_1",
    ));
    let wf_svc1 = WorkflowService::new(db.clone(), engine1.clone());

    let wf = make_wf(
        "space_default",
        "wf_weekly_e2e",
        "每周项目周报 E2E",
        vec![
            step("collect", "tool", "读取纪要"),
            step("draft", "dynamic_agent", "周报撰写助手"),
            step("confirm", "human_confirm", "我来确认周报"),
            step("save", "tool", "保存周报草稿"),
        ],
    );
    wf_svc1.save_workflow(wf.clone()).expect("save");

    // 1. Dry-run preview produces plan with ZERO runs & ZERO tool/agent calls
    let preview = wf_svc1
        .preview_workflow_plan(Some("space_default"), &wf.id, None, None)
        .expect("preview");
    assert_eq!(preview.node_count, 4);
    assert_eq!(wf_svc1.list_workflow_runs(Some("space_default")).unwrap().len(), 0);
    assert_eq!(spy.count("collect"), 0);
    assert_eq!(agent_calls.load(Ordering::SeqCst), 0);

    // 2. Start & advance to Human approval gate
    let started = wf_svc1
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
        .expect("start");
    engine1.run_until_idle("space_default", &started.id).await.unwrap();
    assert_eq!(spy.count("collect"), 1);
    assert_eq!(agent_calls.load(Ordering::SeqCst), 1);
    assert_eq!(spy.count("save"), 0);

    // 3. Crash & restart on `boot_a117_2` -> restores open approval wait without rerunning collect/draft!
    let sessions2 = SessionManager::new(
        db.clone(),
        clock.clone(),
        "boot_a117_2".to_string(),
        CapacityLimits::default(),
    );
    let mut reg2 = ExecutorRegistry::new();
    reg2.register(spy.clone());
    reg2.register(Arc::new(AgentNodeExecutor::new(sessions2, agent_driver)));
    reg2.register(Arc::new(HumanNodeExecutor));
    let engine2 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg2),
        clock,
        "boot_a117_2",
    ));
    let wf_svc2 = WorkflowService::new(db.clone(), engine2.clone());
    engine2.recover_on_startup().await.expect("recover");

    let restored = wf_svc2
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    assert_eq!(restored.status, "awaiting_confirm");
    assert_eq!(restored.waits.len(), 1);
    assert_eq!(spy.count("collect"), 1);
    assert_eq!(agent_calls.load(Ordering::SeqCst), 1);

    // 4. Rework `draft` -> approve g2 -> `save` runs ONCE + idempotent draft save deduplicates!
    let w1 = &restored.waits[0];
    wf_svc2
        .submit_run_confirmation(
            Some("space_default"),
            &started.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(w1.wait_id.clone()),
                material_set_id: w1.material_set_id.clone(),
                expected_revision: Some(restored.revision),
                decision: Some("rework".to_string()),
                rework_target_node_ids: Some(vec!["draft".to_string()]),
                draft_title: "请重写".to_string(),
                draft_body: "补充客户里程碑".to_string(),
                actions: vec![],
            },
        )
        .expect("rework");
    engine2.run_until_idle("space_default", &started.id).await.unwrap();
    assert_eq!(agent_calls.load(Ordering::SeqCst), 2);
    assert_eq!(spy.count("collect"), 1, "Upstream collect must stay reused");

    let restored2 = wf_svc2
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    let w2 = &restored2.waits[0];
    wf_svc2
        .submit_run_confirmation(
            Some("space_default"),
            &started.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(w2.wait_id.clone()),
                material_set_id: w2.material_set_id.clone(),
                expected_revision: Some(restored2.revision),
                decision: Some("approve".to_string()),
                rework_target_node_ids: None,
                draft_title: "周报终稿".to_string(),
                draft_body: "已核对确认".to_string(),
                actions: vec![WorkflowRunConfirmAction {
                    id: "act_continue".to_string(),
                    label: "确认无误并放行后续步骤".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                }],
            },
        )
        .expect("approve");
    engine2.run_until_idle("space_default", &started.id).await.unwrap();

    let done = wf_svc2
        .get_workflow_run(Some("space_default"), &started.id)
        .unwrap()
        .unwrap();
    assert_eq!(done.status, "completed");
    assert_eq!(spy.count("save"), 1);

    let s1 = reconcile_or_record_workflow_save(
        &db,
        "space_default",
        &started.id,
        "save",
        "weekly:save:g1",
        "proj_default",
        |_tx| Ok("doc_weekly_final".to_string()),
    )
    .expect("first save");
    let s2 = reconcile_or_record_workflow_save(
        &db,
        "space_default",
        &started.id,
        "save",
        "weekly:save:g1",
        "proj_default",
        |_tx| Ok("doc_duplicate_never".to_string()),
    )
    .expect("idempotent replay");
    assert_eq!(s1.doc_id, "doc_weekly_final");
    assert!(!s1.deduplicated);
    assert_eq!(s2.doc_id, "doc_weekly_final");
    assert!(s2.deduplicated);
}

/// **A262–A263**: Nested Condition + Parallel:
/// - Unselected outer branch has 0 inner eval/wait/tool calls.
/// - Failing required branch surfaces `failureReason` on downstream join in `WorkflowRunStepProgress`.
/// - 1-slot vs 2-slot `SessionManager` produces identical completion & outputs.
#[tokio::test]
async fn a262_a263_nested_condition_parallel_unselected_zero_exec_slot_parity_and_failure_reason() {
    // 1. 1-slot vs 2-slot SessionManager parity on nested Condition -> Parallel Agent workflow
    let run_with_slots = |max_slots: usize| async move {
        let db = Database::open_in_memory().expect("db");
        let clock = Arc::new(SystemClock::new());
        let spy = Arc::new(SpyTool::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let sessions = SessionManager::new(
            db.clone(),
            clock.clone(),
            format!("boot_slots_{max_slots}"),
            CapacityLimits {
                global_max: max_slots,
                default_per_agent_max: max_slots,
                ..CapacityLimits::default()
            },
        );
        let mut reg = ExecutorRegistry::new();
        reg.register(spy.clone());
        reg.register(Arc::new(AgentNodeExecutor::new(
            sessions,
            Arc::new(CountingAgent {
                calls: calls.clone(),
            }),
        )));
        reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
        let engine = Arc::new(ExecutionEngine::new(
            db.clone(),
            Arc::new(reg),
            clock,
            format!("boot_slots_{max_slots}"),
        ));
        let wf_svc = WorkflowService::new(db.clone(), engine.clone());

        let mut par = step("par_inner", "parallel", "并行整理");
        par.parallel_branches = Some(vec![
            WorkflowParallelBranch {
                id: "b1".to_string(),
                label: "分支 1".to_string(),
                steps: vec![step("agent_1", "dynamic_agent", "角色甲")],
            },
            WorkflowParallelBranch {
                id: "b2".to_string(),
                label: "分支 2".to_string(),
                steps: vec![step("agent_2", "dynamic_agent", "角色乙")],
            },
        ]);
        let mut cond = step("outer_cond", "condition", "外层分流");
        cond.condition_mode = Some("fixed_rule".to_string());
        cond.routes = Some(vec![
            WorkflowBranchRoute {
                id: "r_par".to_string(),
                label: "走并行".to_string(),
                condition_text: "mode == \"par\"".to_string(),
                is_default: Some(false),
                tone: Some("amber".to_string()),
                steps: vec![par],
            },
            WorkflowBranchRoute {
                id: "r_fast".to_string(),
                label: "快速路（默认）".to_string(),
                condition_text: String::new(),
                is_default: Some(true),
                tone: Some("neutral".to_string()),
                steps: vec![step("fast_tool", "tool", "快速跳过")],
            },
        ]);
        let wf = make_wf(
            "space_default",
            "wf_slot_parity",
            "嵌套槽位一致性",
            vec![cond, step("join_out", "tool", "最终汇合")],
        );
        wf_svc.save_workflow(wf.clone()).unwrap();

        // Run A: selects `r_par` -> both agents execute; `fast_tool` gets 0 calls!
        let r_par = wf_svc
            .start_workflow_run(
                StartWorkflowRunInput {
                    space_id: Some("space_default".to_string()),
                    workflow_id: wf.id.clone(),
                    trigger_label: None,
                    partial: None,
                    initial_input: Some(r#"{"mode":"par"}"#.to_string()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        engine.run_until_idle("space_default", &r_par.id).await.unwrap();
        let proj_par = wf_svc
            .get_workflow_run(Some("space_default"), &r_par.id)
            .unwrap()
            .unwrap();
        assert_eq!(proj_par.status, "completed");
        assert_eq!(spy.count("fast_tool"), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Run B: selects `r_fast` -> outer unselected parallel branch gets ZERO agent calls!
        let r_fast = wf_svc
            .start_workflow_run(
                StartWorkflowRunInput {
                    space_id: Some("space_default".to_string()),
                    workflow_id: wf.id,
                    trigger_label: None,
                    partial: None,
                    initial_input: Some(r#"{"mode":"fast"}"#.to_string()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        engine.run_until_idle("space_default", &r_fast.id).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "Unselected parallel branch = 0 agent calls");
        assert_eq!(spy.count("fast_tool"), 1);

        proj_par
            .steps
            .into_iter()
            .map(|s| (s.step_id, s.status))
            .collect::<Vec<_>>()
    };

    let res_1_slot = run_with_slots(1).await;
    let res_2_slot = run_with_slots(2).await;
    assert_eq!(res_1_slot, res_2_slot, "1-slot vs 2-slot must yield identical outcomes");

    // 2. Failing required parallel branch surfaces `failure_reason` on downstream join!
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let mut spy_fail = SpyTool::new();
    spy_fail.fail_nodes.insert("bad_lane".to_string());
    let spy_fail = Arc::new(spy_fail);
    let mut reg = ExecutorRegistry::new();
    reg.register(spy_fail.clone());
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a263_fail",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());
    let mut par = step("par_req", "parallel", "并行校验");
    par.parallel_branches = Some(vec![
        WorkflowParallelBranch {
            id: "l1".to_string(),
            label: "好分支".to_string(),
            steps: vec![step("good_lane", "tool", "好分支")],
        },
        WorkflowParallelBranch {
            id: "l2".to_string(),
            label: "坏分支".to_string(),
            steps: vec![step("bad_lane", "tool", "坏分支")],
        },
    ]);
    let wf = make_wf(
        "space_default",
        "wf_fail_reason",
        "失败原因投影",
        vec![par, step("downstream_join", "tool", "汇合发布")],
    );
    wf_svc.save_workflow(wf.clone()).unwrap();
    let r = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    engine.run_until_idle("space_default", &r.id).await.unwrap();

    let failed_proj = wf_svc
        .get_workflow_run(Some("space_default"), &r.id)
        .unwrap()
        .unwrap();
    assert_eq!(failed_proj.status, "failed");
    assert_eq!(spy_fail.count("downstream_join"), 0);
    let join_step = failed_proj
        .steps
        .iter()
        .find(|s| s.step_id == "downstream_join")
        .expect("join step");
    assert_eq!(join_step.status, "failed");
    assert!(
        join_step
            .failure_reason
            .as_deref()
            .unwrap_or("")
            .contains("bad_lane"),
        "Downstream join must expose root failing branch reason: {:?}",
        join_step.failure_reason
    );
}

/// **A268**: Workflow-level `recovery_policy` (`inherit` / `smart_auto` / `manual`) resolves and freezes
/// into `RunConfig` at run start, surviving subsequent global setting changes and Core restart!
#[tokio::test]
async fn a268_workflow_recovery_policy_inherit_auto_manual_frozen_across_global_change_and_restart()
{
    let db = Database::open_in_memory().expect("db");
    let settings_repo = SettingsRepo::new(db.clone());
    let ws = crate::shared::paths::default_workspace_dir();
    settings_repo
        .update(
            &UpdateSettingsInput {
                interruption_recovery_mode: Some("manual".to_string()),
                ..Default::default()
            },
            &ws,
        )
        .expect("set global manual");

    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(SpyTool::new());
    let mut reg1 = ExecutorRegistry::new();
    reg1.register(spy.clone());
    let engine1 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg1),
        clock.clone(),
        "boot_a268_1",
    ));
    let wf_svc1 = WorkflowService::new(db.clone(), engine1.clone());

    let mut wf = make_wf(
        "space_default",
        "wf_a268",
        "恢复策略冻结测试",
        vec![step("s1", "tool", "第一步"), step("s2", "tool", "第二步")],
    );

    // Run 1: inherit while global = manual -> frozen as Global/Manual
    wf.recovery_policy = Some("inherit".to_string());
    wf_svc1.save_workflow(wf.clone()).unwrap();
    let r1 = wf_svc1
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
        .unwrap();

    // Run 2: smart_auto override while global = manual -> frozen as Workflow/SmartAuto
    wf.recovery_policy = Some("smart_auto".to_string());
    wf_svc1.save_workflow(wf.clone()).unwrap();
    let r2 = wf_svc1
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
        .unwrap();

    // Flip global setting to `smart_auto`!
    settings_repo
        .update(
            &UpdateSettingsInput {
                interruption_recovery_mode: Some("smart_auto".to_string()),
                ..Default::default()
            },
            &ws,
        )
        .expect("set global smart_auto");

    // Run 3: inherit while global = smart_auto -> frozen as Global/SmartAuto
    wf.recovery_policy = Some("inherit".to_string());
    wf_svc1.save_workflow(wf.clone()).unwrap();
    let r3 = wf_svc1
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
        .unwrap();

    // Run 4: manual override while global = smart_auto -> frozen as Workflow/Manual
    wf.recovery_policy = Some("manual".to_string());
    wf_svc1.save_workflow(wf.clone()).unwrap();
    let r4 = wf_svc1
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
        .unwrap();

    // Verify exact frozen RunConfig on all 4 runs BEFORE restart
    let s1 = engine1.snapshot("space_default", &r1.id).unwrap().unwrap();
    let s2 = engine1.snapshot("space_default", &r2.id).unwrap().unwrap();
    let s3 = engine1.snapshot("space_default", &r3.id).unwrap().unwrap();
    let s4 = engine1.snapshot("space_default", &r4.id).unwrap().unwrap();
    assert_eq!(s1.run.config.recovery.source, ConfigSource::Global);
    assert_eq!(s1.run.config.recovery.mode, RecoveryMode::Manual);
    assert_eq!(s2.run.config.recovery.source, ConfigSource::Workflow);
    assert_eq!(s2.run.config.recovery.mode, RecoveryMode::SmartAuto);
    assert_eq!(s3.run.config.recovery.source, ConfigSource::Global);
    assert_eq!(s3.run.config.recovery.mode, RecoveryMode::SmartAuto);
    assert_eq!(s4.run.config.recovery.source, ConfigSource::Workflow);
    assert_eq!(s4.run.config.recovery.mode, RecoveryMode::Manual);

    // Let initial spawned tasks settle so zero background tasks race our crash-state injection
    for rid in [&r1.id, &r2.id, &r3.id, &r4.id] {
        engine1.run_until_idle("space_default", rid).await.unwrap();
    }

    // Inject exact mid-flight crash state under dead `boot_a268_1`:
    // `s1` completed, `s2` ready with `dispatch_boot = "boot_a268_1"`.
    let stale_ready_reason =
        r#"{"kind":"ready","v":1,"dispatch_boot":"boot_a268_1","action_id":"act_crash_s2"}"#;
    for rid in [&r1.id, &r2.id, &r3.id, &r4.id] {
        db.write_tx(|tx| {
            tx.execute(
                "UPDATE execution_runs SET status = 'running', result_json = NULL WHERE run_id = ?1",
                params![rid],
            )?;
            tx.execute(
                "UPDATE execution_node_runs SET status = 'completed' WHERE run_id = ?1 AND node_id = 's1'",
                params![rid],
            )?;
            tx.execute(
                "UPDATE execution_node_runs
                 SET status = 'ready', reason_json = ?2, current_attempt_id = NULL, effective_attempt_id = NULL
                 WHERE run_id = ?1 AND node_id = 's2'",
                params![rid, stale_ready_reason],
            )?;
            Ok(())
        })
        .unwrap();
    }

    // Restart under new boot instance `boot_a268_2`!
    let mut reg2 = ExecutorRegistry::new();
    reg2.register(spy);
    let engine2 = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg2),
        clock,
        "boot_a268_2",
    ));
    let wf_svc2 = WorkflowService::new(db.clone(), engine2.clone());
    let rec = engine2.recover_on_startup().await.expect("recover");
    assert_eq!(rec.manual_interruption_waits.len(), 2);

    for rid in [&r2.id, &r3.id] {
        engine2.run_until_idle("space_default", rid).await.unwrap();
    }

    assert_eq!(
        wf_svc2.get_workflow_run(Some("space_default"), &r1.id).unwrap().unwrap().status,
        "interrupted",
        "Run 1 (frozen global=manual) MUST stay interrupted even after global changed to smart_auto"
    );
    assert_eq!(
        wf_svc2.get_workflow_run(Some("space_default"), &r2.id).unwrap().unwrap().status,
        "completed",
        "Run 2 (frozen workflow=smart_auto) MUST auto-recover"
    );
    assert_eq!(
        wf_svc2.get_workflow_run(Some("space_default"), &r3.id).unwrap().unwrap().status,
        "completed",
        "Run 3 (frozen global=smart_auto) MUST auto-recover"
    );
    assert_eq!(
        wf_svc2.get_workflow_run(Some("space_default"), &r4.id).unwrap().unwrap().status,
        "interrupted",
        "Run 4 (frozen workflow=manual) MUST stay interrupted"
    );
}

/// **A274**: Multi-space isolation for same-name workflows & strict pre-dispatch rejection of
/// cross-space sub-workflow and project references!
#[tokio::test]
async fn a274_cross_space_isolation_and_reference_rejection() {
    let db = Database::open_in_memory().expect("db");
    // Seed two isolated spaces and a project inside `space_beta`
    db.write_tx(|tx| {
        tx.execute(
            "INSERT OR IGNORE INTO spaces (id, name, icon, color, is_default, created_at, updated_at)
             VALUES ('space_alpha', 'Alpha', 'A', '#111', 0, 100.0, 100.0),
                    ('space_beta', 'Beta', 'B', '#222', 0, 100.0, 100.0)",
            [],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO workspaces (id, space_id, name, cwd, is_default, created_at, updated_at)
             VALUES ('ws_beta_proj', 'space_beta', 'Beta Proj', '/tmp/beta', 0, 100.0, 100.0)",
            [],
        )?;
        Ok(())
    })
    .expect("seed spaces");

    let clock = Arc::new(SystemClock::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(SpyTool::new()));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_a274",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let wf_alpha = make_wf(
        "space_alpha",
        "wf_alpha_weekly",
        "每周项目周报",
        vec![step("s1", "tool", "Alpha 步骤")],
    );
    let wf_beta = make_wf(
        "space_beta",
        "wf_beta_weekly",
        "每周项目周报",
        vec![step("s1", "tool", "Beta 步骤")],
    );
    wf_svc.save_workflow(wf_alpha.clone()).unwrap();
    wf_svc.save_workflow(wf_beta.clone()).unwrap();

    // Lists stay strictly isolated per space!
    let list_a = wf_svc.list_workflows(Some("space_alpha")).unwrap();
    let list_b = wf_svc.list_workflows(Some("space_beta")).unwrap();
    assert_eq!(list_a.len(), 1);
    assert_eq!(list_a[0].id, "wf_alpha_weekly");
    assert_eq!(list_b.len(), 1);
    assert_eq!(list_b[0].id, "wf_beta_weekly");

    // 1. Cross-space sub-workflow reference MUST fail before creating any run!
    let mut sub_step = step("call_beta", "workflow", "跨空间子工作流");
    sub_step.target_workflow_id = Some("wf_beta_weekly".to_string());
    let wf_cross_sub = make_wf("space_alpha", "wf_cross_sub", "非法跨空间子流程", vec![sub_step]);
    wf_svc.save_workflow(wf_cross_sub.clone()).unwrap();
    let err_sub = wf_svc.start_workflow_run(
        StartWorkflowRunInput {
            space_id: Some("space_alpha".to_string()),
            workflow_id: wf_cross_sub.id,
            trigger_label: None,
            partial: None,
            initial_input: None,
            ..Default::default()
        },
        0,
    );
    let err_sub = err_sub.expect_err("must reject cross-space subworkflow");
    assert!(
        err_sub.detail.contains("workflow.cross_space_reference_forbidden")
            || err_sub.code.contains("workflow.cross_space_reference_forbidden"),
        "unexpected err: {err_sub:?}"
    );

    // 2. Cross-space project reference in `task` step MUST fail before creating any run!
    let mut task_step = step("delegate_beta", "task", "跨空间任务");
    task_step.delegate_project_id = Some("ws_beta_proj".to_string());
    let wf_cross_proj = make_wf(
        "space_alpha",
        "wf_cross_proj",
        "非法跨空间项目任务",
        vec![task_step],
    );
    wf_svc.save_workflow(wf_cross_proj.clone()).unwrap();
    let err_proj = wf_svc.start_workflow_run(
        StartWorkflowRunInput {
            space_id: Some("space_alpha".to_string()),
            workflow_id: wf_cross_proj.id,
            trigger_label: None,
            partial: None,
            initial_input: None,
            ..Default::default()
        },
        0,
    );
    let err_proj = err_proj.expect_err("must reject cross-space project");
    assert!(
        err_proj.detail.contains("workflow.cross_space_reference_forbidden")
            || err_proj.code.contains("workflow.cross_space_reference_forbidden"),
        "unexpected err: {err_proj:?}"
    );

    assert_eq!(
        wf_svc.list_workflow_runs(Some("space_alpha")).unwrap().len(),
        0,
        "Rejected cross-space runs must create ZERO runs"
    );
}

/// Conditional version save (`Audit #5`), non-destructive `discard_workflow_run` (`Audit #4`),
/// and real backend NL `WorkflowPatch` validation/application (`Slice 2C-3`).
#[tokio::test]
async fn nl_patch_conditional_save_and_non_destructive_discard() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(SpyTool::new()));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_patch",
    ));

    let mut cond_step = step("cond_1", "condition", "条件分流");
    cond_step.condition_mode = Some("ai_semantic".to_string());
    cond_step.routes = Some(vec![
        WorkflowBranchRoute {
            id: "r_def".to_string(),
            label: "默认路线".to_string(),
            condition_text: String::new(),
            is_default: Some(true),
            tone: Some("neutral".to_string()),
            steps: vec![],
        },
        WorkflowBranchRoute {
            id: "r_hit".to_string(),
            label: "命中路线".to_string(),
            condition_text: "有风险".to_string(),
            is_default: Some(false),
            tone: Some("amber".to_string()),
            steps: vec![],
        },
    ]);

    let wf = make_wf("space_default", "wf_patch", "NL 编辑测试", vec![cond_step]);

    // Stubbed LLM emits AddConditionRoute + AddStep on base_version = 1
    let gen = Arc::new(StubPatchGenerator {
        patch: WorkflowPatch {
            base_version: 1,
            observed_intent_facts: vec!["新增高优分支".to_string(), "最后增加归档步骤".to_string()],
            summary: "新增高优条件路线并在主干末尾增加归档步骤".to_string(),
            ops: vec![
                WorkflowPatchOp::AddConditionRoute {
                    condition_step_id: "cond_1".to_string(),
                    route: WorkflowBranchRoute {
                        id: "r_urgent".to_string(),
                        label: "紧急分支".to_string(),
                        condition_text: "紧急阻塞".to_string(),
                        is_default: Some(false),
                        tone: Some("amber".to_string()),
                        steps: vec![step("s_confirm", "human_confirm", "紧急审批")],
                    },
                },
                WorkflowPatchOp::AddStep {
                    after_step_id: Some("cond_1".to_string()),
                    condition_step_id: None,
                    route_id: None,
                    parallel_step_id: None,
                    branch_id: None,
                    step: step("s_archive", "tool", "归档结果"),
                },
            ],
        },
    });
    let wf_svc = WorkflowService::new(db.clone(), engine.clone()).with_patch_generator(gen);
    wf_svc.save_workflow(wf.clone()).unwrap();

    // 1. Preview-only does NOT mutate DB version
    let preview_res = wf_svc
        .apply_nl_patch(ApplyWorkflowNlPatchInput {
            space_id: Some("space_default".to_string()),
            workflow_id: wf.id.clone(),
            prompt: "加紧急分支并归档".to_string(),
            expected_definition_version: Some(1),
            preview_only: true,
        })
        .await
        .expect("preview patch");
    assert!(preview_res.used_llm);
    assert_eq!(preview_res.applied_op_count, 2);
    assert_eq!(preview_res.workflow.version, 2);
    // DB still at version 1!
    assert_eq!(wf_svc.list_workflows(Some("space_default")).unwrap()[0].version, 1);

    // 2. Real commit bumps version 1 -> 2 and sorts `r_def` (`isDefault = true`) to the END keeping stable ID!
    let applied = wf_svc
        .apply_nl_patch(ApplyWorkflowNlPatchInput {
            space_id: Some("space_default".to_string()),
            workflow_id: wf.id.clone(),
            prompt: "加紧急分支并归档".to_string(),
            expected_definition_version: Some(1),
            preview_only: false,
        })
        .await
        .expect("commit patch");
    assert_eq!(applied.workflow.version, 2);
    assert_eq!(applied.workflow.steps.len(), 2);
    let routes = applied.workflow.steps[0].routes.as_ref().unwrap();
    assert_eq!(routes.len(), 3);
    assert_eq!(routes.last().unwrap().id, "r_def", "Default route must stay at end with stable ID");
    assert_eq!(routes.last().unwrap().is_default, Some(true));

    // 3. Stale conditional save (`expected_definition_version = 1` when current = 2) -> conflict!
    let stale_save = wf_svc.save_workflow_checked(applied.workflow.clone(), Some(1));
    let stale_save = stale_save.expect_err("stale save must conflict");
    assert!(
        stale_save.detail.contains("workflow.version_conflict")
            || stale_save.code.contains("workflow.version_conflict"),
        "unexpected err: {stale_save:?}"
    );

    // 4. Reject deleting sole remaining trunk step!
    let single_wf = make_wf("space_default", "wf_single", "单步骤", vec![step("only", "tool", "唯一")]);
    let del_gen = Arc::new(StubPatchGenerator {
        patch: WorkflowPatch {
            base_version: 1,
            observed_intent_facts: vec!["删除唯一步骤".to_string()],
            summary: "尝试删最后一步".to_string(),
            ops: vec![WorkflowPatchOp::RemoveStep {
                step_id: "only".to_string(),
            }],
        },
    });
    let wf_svc_del = WorkflowService::new(db.clone(), engine.clone()).with_patch_generator(del_gen);
    wf_svc_del.save_workflow(single_wf.clone()).unwrap();
    let del_err = wf_svc_del
        .apply_nl_patch(ApplyWorkflowNlPatchInput {
            space_id: Some("space_default".to_string()),
            workflow_id: single_wf.id.clone(),
            prompt: "删掉最后一步".to_string(),
            expected_definition_version: Some(1),
            preview_only: false,
        })
        .await;
    assert_eq!(
        del_err.expect_err("cannot delete last step").code,
        "workflow.patch_cannot_delete_last_step"
    );

    // 5. `discard_workflow_run` cancels run WITHOUT deleting `one_workflow_runs` history row (`Audit #4`)!
    let run = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: single_wf.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    assert!(wf_svc.discard_workflow_run(Some("space_default"), &run.id).unwrap());
    let discarded = wf_svc
        .get_workflow_run(Some("space_default"), &run.id)
        .unwrap()
        .expect("discarded run row MUST remain auditable (not deleted)");
    assert_eq!(discarded.status, "cancelled");
    let snap = engine.snapshot("space_default", &run.id).unwrap().unwrap();
    assert_eq!(snap.run.status, ExecutionStatus::Cancelled);
}
