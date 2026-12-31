use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use rusqlite::params;

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{
    ExecutorRegistry, NodeContext, NodeExecutor, NodeKind, NodeObservation, NodeOutcome, Probe,
    SystemClock,
};
use crate::execution::wire::{
    AttemptResult, ExecutionStatus, Failure, MaterialVersion, NodeSpec, Observed, OutputOrigin,
    WaitScope, V1,
};
use crate::infra::sqlite::Database;
use crate::plugins::{ImportLocalMcpInput, PluginGrantPolicy, PluginService};
use crate::sessions::{CapacityLimits, SessionManager};
use crate::shared::error::{AppError, AppResult};
use crate::work::executor::{
    AgentNodeExecutor, AgentTurnDriver, AgentTurnOutput, AgentTurnParams, HumanNodeExecutor,
};
use crate::workflows::{
    acquire_artifact_ref, analyze_workflow_bindings, apply_binding_suggestion,
    approve_temp_plugin_override, classify_failure, get_recovery_budget_status,
    grant_extra_recovery_rounds, inspect_hybrid_recovery, promote_artifact_to_final,
    reconcile_or_record_workflow_save, register_workflow_artifact, release_artifact_ref,
    reserve_recovery_round, resolve_authorized_temp_plugin_override, resolve_bindings_on_demand,
    settle_recovery_round, sweep_expired_artifacts, ApplyBindingOutcome, BindingIssue,
    BindingResolutionMode, ConditionNodeExecutor, ExplicitFieldBinding, FailureClass,
    FieldContract, FixedConversion, HybridNodeDisposition, PartialRunSelection,
    RecommendedRecoveryAction, RecoveryReservation, RecoveryRoundRequest, SemanticBindingAdvisor,
    SemanticBindingChoice, StartWorkflowRunInput, StepIoContract, SubmitWorkflowConfirmInput,
    TempPluginOverrideRecord, ToolNodeExecutor, UpstreamCandidate, ValueKind,
    WorkflowArtifactRecord, WorkflowConfirmAction, WorkflowDefinition, WorkflowParallelBranch,
    WorkflowRunConfirmAction, WorkflowService, WorkflowStep,
};

struct CountingBindingAdvisor {
    calls: Arc<AtomicUsize>,
    choose_step_id: String,
    choose_output: String,
}

impl SemanticBindingAdvisor for CountingBindingAdvisor {
    fn disambiguate<'a>(
        &'a self,
        _wf: &'a WorkflowDefinition,
        _step_id: &'a str,
        _step_title: &'a str,
        _field: &'a FieldContract,
        _candidates: &'a [UpstreamCandidate],
    ) -> BoxFuture<'a, AppResult<Option<SemanticBindingChoice>>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(SemanticBindingChoice {
                source_step_id: self.choose_step_id.clone(),
                source_output: self.choose_output.clone(),
                rationale: Some("Selected customer-facing weekly PDF".to_string()),
            }))
        })
    }
}

struct CountingAgentDriver {
    calls: Arc<AtomicUsize>,
}

impl AgentTurnDriver for CountingAgentDriver {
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
                summary: format!("Agent turn #{n} ({})", params.brief),
                text: format!("Draft v{n}"),
                native_session_id: Some(format!("sess_{}", params.agent_id)),
                native_turn_id: Some(format!("turn_{n}")),
            })
        })
    }
}

struct OrderedSpyToolExecutor {
    log: Arc<Mutex<Vec<String>>>,
    counts: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl OrderedSpyToolExecutor {
    fn new() -> Self {
        Self {
            log: Arc::new(Mutex::new(Vec::new())),
            counts: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn count_for(&self, nid: &str) -> usize {
        *self
            .counts
            .lock()
            .expect("lock counts")
            .get(nid)
            .unwrap_or(&0)
    }
}

impl NodeExecutor for OrderedSpyToolExecutor {
    fn kind(&self) -> NodeKind {
        NodeKind::Tool
    }

    fn execute(self: Arc<Self>, ctx: NodeContext) -> BoxFuture<'static, AppResult<NodeOutcome>> {
        Box::pin(async move {
            self.log
                .lock()
                .expect("lock log")
                .push(ctx.key.node_id.clone());
            *self
                .counts
                .lock()
                .expect("lock counts")
                .entry(ctx.key.node_id.clone())
                .or_insert(0) += 1;

            let mut outputs = BTreeMap::new();
            let rep_note = ctx
                .inputs
                .values
                .get("upstream_0")
                .map(|m| m.resource_id.clone())
                .unwrap_or_else(|| format!("out:{}:g{}", ctx.key.node_id, ctx.key.generation));
            outputs.insert(
                "result".to_string(),
                MaterialVersion {
                    resource_kind: "spy_tool".to_string(),
                    resource_id: rep_note,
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
                summary: format!("Spy tool `{}` g{}", ctx.key.node_id, ctx.key.generation),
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

fn simple_step(id: &str, kind: &str, title: &str) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        prompt: Some(format!("Execute {title}")),
        tool_source: Some("本地工具".to_string()),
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

fn base_wf(id: &str, steps: Vec<WorkflowStep>) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        space_id: "space_default".to_string(),
        name: format!("WF {id}"),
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

/// **A133–A138 (D49 / D50 / D90)**:
/// - Fixed conversions (`Image -> ImageList`), simple reordering (`pick -> watermark -> resize -> save`),
///   and order conflicts (`watermark` dragged before `pick`) invoke **0 LLM calls**.
/// - Multi-file ambiguity invokes the semantic advisor ONLY for the ambiguous field.
/// - Late suggestion ticket with outdated `definition_version` or user-locked field is discarded (`DiscardedStale`).
/// - User-visible step list never adds synthetic glue nodes; unresolved ambiguities yield business clarifications.
#[tokio::test]
async fn a133_a134_a135_a136_a137_a138_d90_smart_binding_zero_llm_reorder_conflict_and_stale_ticket()
{
    let photo_contracts = BTreeMap::from([
        (
            "pick_photo".to_string(),
            StepIoContract {
                step_id: "pick_photo".to_string(),
                title: "选照片".to_string(),
                inputs: vec![],
                outputs: vec![FieldContract {
                    name: "photo".to_string(),
                    label: "原图".to_string(),
                    value_kind: ValueKind::Image,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
        (
            "resize".to_string(),
            StepIoContract {
                step_id: "resize".to_string(),
                title: "调整尺寸".to_string(),
                inputs: vec![FieldContract {
                    name: "src_img".to_string(),
                    label: "输入图片".to_string(),
                    value_kind: ValueKind::Image,
                    semantic_tag: None,
                    required: true,
                }],
                outputs: vec![FieldContract {
                    name: "resized_img".to_string(),
                    label: "缩放图".to_string(),
                    value_kind: ValueKind::Image,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
        (
            "watermark".to_string(),
            StepIoContract {
                step_id: "watermark".to_string(),
                title: "加水印".to_string(),
                inputs: vec![FieldContract {
                    name: "src_img".to_string(),
                    label: "输入图片".to_string(),
                    value_kind: ValueKind::Image,
                    semantic_tag: None,
                    required: true,
                }],
                outputs: vec![FieldContract {
                    name: "marked_img".to_string(),
                    label: "水印图".to_string(),
                    value_kind: ValueKind::Image,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
        (
            "save_album".to_string(),
            StepIoContract {
                step_id: "save_album".to_string(),
                title: "保存到相册".to_string(),
                inputs: vec![FieldContract {
                    name: "photos".to_string(),
                    label: "图片列表".to_string(),
                    value_kind: ValueKind::ImageList,
                    semantic_tag: None,
                    required: true,
                }],
                outputs: vec![FieldContract {
                    name: "album_ref".to_string(),
                    label: "相册条目".to_string(),
                    value_kind: ValueKind::Text,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
    ]);

    let advisor_calls = Arc::new(AtomicUsize::new(0));
    let advisor = CountingBindingAdvisor {
        calls: advisor_calls.clone(),
        choose_step_id: "export_report".to_string(),
        choose_output: "pdf".to_string(),
    };

    // 1. Original order: pick_photo -> resize -> watermark -> save_album (Image -> ImageList fixed wrap!)
    let wf_v1 = base_wf(
        "wf_photo",
        vec![
            simple_step("pick_photo", "tool", "选照片"),
            simple_step("resize", "tool", "调整尺寸"),
            simple_step("watermark", "tool", "加水印"),
            simple_step("save_album", "tool", "保存到相册"),
        ],
    );
    let (rep1, _) = resolve_bindings_on_demand(
        &wf_v1,
        &[],
        &photo_contracts,
        None,
        Some(&advisor),
    )
    .await
    .expect("resolve v1");
    assert_eq!(rep1.semantic_calls_made, 0);
    assert_eq!(advisor_calls.load(Ordering::SeqCst), 0);
    assert!(rep1.issues.is_empty());
    assert_eq!(
        rep1.visible_step_ids,
        vec!["pick_photo", "resize", "watermark", "save_album"],
        "D50: fixed conversion glue must NOT add extra visible steps"
    );
    let save_bind1 = rep1
        .bindings
        .iter()
        .find(|b| b.step_id == "save_album")
        .expect("save bind");
    assert_eq!(save_bind1.source_step_id, "watermark");
    assert_eq!(save_bind1.conversion, FixedConversion::WrapSingleToList);
    assert_eq!(save_bind1.mode, BindingResolutionMode::FixedConversion);

    // 2. Reorder: pick_photo -> watermark -> resize -> save_album (0 LLM calls!)
    let mut wf_v2 = base_wf(
        "wf_photo",
        vec![
            simple_step("pick_photo", "tool", "选照片"),
            simple_step("watermark", "tool", "加水印"),
            simple_step("resize", "tool", "调整尺寸"),
            simple_step("save_album", "tool", "保存到相册"),
        ],
    );
    wf_v2.version = 2;
    let (rep2, _) = resolve_bindings_on_demand(
        &wf_v2,
        &[],
        &photo_contracts,
        Some(&wf_v1.steps),
        Some(&advisor),
    )
    .await
    .expect("resolve v2");
    assert_eq!(advisor_calls.load(Ordering::SeqCst), 0, "Simple reorder = 0 LLM calls");
    assert!(rep2.issues.is_empty());
    assert_eq!(
        rep2.bindings
            .iter()
            .find(|b| b.step_id == "watermark")
            .unwrap()
            .source_step_id,
        "pick_photo"
    );
    assert_eq!(
        rep2.bindings
            .iter()
            .find(|b| b.step_id == "resize")
            .unwrap()
            .source_step_id,
        "watermark"
    );
    assert_eq!(
        rep2.bindings
            .iter()
            .find(|b| b.step_id == "save_album")
            .unwrap()
            .source_step_id,
        "resize"
    );

    // 3. Order conflict: watermark dragged BEFORE pick_photo -> 0 LLM calls + exact conflict message!
    let wf_conflict = base_wf(
        "wf_photo",
        vec![
            simple_step("watermark", "tool", "加水印"),
            simple_step("pick_photo", "tool", "选照片"),
            simple_step("resize", "tool", "调整尺寸"),
            simple_step("save_album", "tool", "保存到相册"),
        ],
    );
    let (rep_conf, _) = resolve_bindings_on_demand(
        &wf_conflict,
        &[],
        &photo_contracts,
        Some(&wf_v2.steps),
        Some(&advisor),
    )
    .await
    .expect("resolve conflict");
    assert_eq!(advisor_calls.load(Ordering::SeqCst), 0, "Order conflict = 0 LLM calls");
    assert!(rep_conf.issues.iter().any(|i| matches!(
        i,
        BindingIssue::OrderConflict {
            step_id,
            required_producer_id,
            message,
            ..
        } if step_id == "watermark"
            && required_producer_id == "pick_photo"
            && message.contains("选照片")
    )));

    // 4. Multi-file ambiguity: 2 independent PDFs -> invokes advisor ONCE, returns version-pinned ticket!
    let pdf_contracts = BTreeMap::from([
        (
            "read_meeting".to_string(),
            StepIoContract {
                step_id: "read_meeting".to_string(),
                title: "读取会议原文".to_string(),
                inputs: vec![],
                outputs: vec![FieldContract {
                    name: "pdf".to_string(),
                    label: "会议原文 PDF".to_string(),
                    value_kind: ValueKind::Pdf,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
        (
            "export_report".to_string(),
            StepIoContract {
                step_id: "export_report".to_string(),
                title: "导出客户周报".to_string(),
                inputs: vec![],
                outputs: vec![FieldContract {
                    name: "pdf".to_string(),
                    label: "周报 PDF".to_string(),
                    value_kind: ValueKind::Pdf,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
        (
            "send_customer".to_string(),
            StepIoContract {
                step_id: "send_customer".to_string(),
                title: "发给客户".to_string(),
                inputs: vec![FieldContract {
                    name: "attachment".to_string(),
                    label: "附件 PDF".to_string(),
                    value_kind: ValueKind::Pdf,
                    semantic_tag: None,
                    required: true,
                }],
                outputs: vec![FieldContract {
                    name: "receipt".to_string(),
                    label: "发送回执".to_string(),
                    value_kind: ValueKind::Text,
                    semantic_tag: None,
                    required: true,
                }],
            },
        ),
    ]);

    let mut wf_pdf = base_wf(
        "wf_pdf",
        vec![
            simple_step("read_meeting", "tool", "读取会议原文"),
            simple_step("export_report", "tool", "导出客户周报"),
            simple_step("send_customer", "tool", "发给客户"),
        ],
    );
    // Without advisor: surfaces business-language ClarificationQuestion with 2 concrete options (A138)
    let det_only = analyze_workflow_bindings(&wf_pdf, &[], &pdf_contracts, None);
    assert_eq!(det_only.clarifications.len(), 1);
    assert_eq!(det_only.clarifications[0].options.len(), 2);

    // With advisor: invokes semantic disambiguation ONCE and emits version=1 ticket!
    let (rep_sem, tickets) = resolve_bindings_on_demand(
        &wf_pdf,
        &[],
        &pdf_contracts,
        None,
        Some(&advisor),
    )
    .await
    .expect("resolve semantic");
    assert_eq!(rep_sem.semantic_calls_made, 1);
    assert_eq!(advisor_calls.load(Ordering::SeqCst), 1);
    assert_eq!(tickets.len(), 1);
    let ticket_v1 = &tickets[0];
    assert_eq!(ticket_v1.definition_version, 1);
    assert_eq!(ticket_v1.suggested_source_step_id, "export_report");

    // 5. A135: Stale suggestion discarded when user drags again (version bumped 1 -> 2) OR locks field!
    wf_pdf.version = 2;
    let mut explicit = Vec::new();
    let stale_res = apply_binding_suggestion(&wf_pdf, &mut explicit, ticket_v1);
    assert!(matches!(
        stale_res,
        ApplyBindingOutcome::DiscardedStale { ref reason } if reason.contains("definition_version_mismatch")
    ));
    assert!(explicit.is_empty());

    // Even at matching version=1, if user manually locked `(send_customer, attachment)`, late suggestion is discarded!
    wf_pdf.version = 1;
    explicit.push(ExplicitFieldBinding {
        step_id: "send_customer".to_string(),
        field_name: "attachment".to_string(),
        source_step_id: "read_meeting".to_string(),
        source_output: "pdf".to_string(),
        conversion: Some(FixedConversion::PassThrough),
        locked: true,
    });
    let locked_res = apply_binding_suggestion(&wf_pdf, &mut explicit, ticket_v1);
    assert!(matches!(
        locked_res,
        ApplyBindingOutcome::DiscardedStale { ref reason } if reason == "field_locked_by_user"
    ));
    assert_eq!(explicit[0].source_step_id, "read_meeting");
}

/// **A120–A122, A131 (D46 Hybrid Recovery & Idempotent Draft Save)**:
/// - Interrupted writing Agent step with saved checkpoint/session -> `ResumeAttemptInPlace`.
/// - Stateless ended step with no checkpoint -> `RetryFreshAttempt`.
/// - Completed upstream -> `ReuseCompletedOutput`.
/// - Atomic SQLite idempotent draft save rolls back on crash-before-commit and deduplicates on crash-after-commit!
#[tokio::test]
async fn a120_a121_a122_a131_d46_hybrid_recovery_and_idempotent_draft_save() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(OrderedSpyToolExecutor::new());
    let sessions = SessionManager::new(
        db.clone(),
        clock.clone(),
        "boot_d46".to_string(),
        CapacityLimits::default(),
    );
    let agent_calls = Arc::new(AtomicUsize::new(0));
    let agent_driver = Arc::new(CountingAgentDriver {
        calls: agent_calls.clone(),
    });
    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(Arc::new(AgentNodeExecutor::new(sessions, agent_driver)));
    reg.register(Arc::new(HumanNodeExecutor));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_d46",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let wf = base_wf(
        "wf_d46",
        vec![
            simple_step("read_notes", "tool", "读取会议记录"),
            simple_step("write_report", "dynamic_agent", "撰写一万字周报"),
            simple_step("save_doc", "tool", "保存周报草稿"),
        ],
    );
    wf_svc.save_workflow(wf.clone()).expect("save");
    let started = wf_svc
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

    // Complete step 1 (`read_notes`)
    assert_eq!(engine.step_once("space_default", &started.id).await.unwrap(), 1);

    // Simulate step 2 (`write_report`) interrupted mid-writing WITH a persisted checkpoint + native session!
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO execution_attempts (
                attempt_id, run_id, node_id, attempt_no, plan_version, generation, phase,
                actor_id, inputs_json, resources_json, progress_seq, progress_json,
                repair_count, owner_instance, fence, claimed_at, started_at
             ) VALUES (
                'att_write_1', ?1, 'write_report', 1, 1, 1, 'interrupted',
                'wf_writer',
                '{\"v\":1,\"values\":{}}',
                '{\"v\":1,\"sandbox_id\":\"chk_5000_words\",\"session_ref_ids\":[\"sess_writer_1\"],\"write_targets\":[],\"processes\":[]}',
                1,
                '{\"v\":1,\"summary\":\"5000 words saved\",\"activity_refs\":[\"chk_5000_words\"],\"last_event_at\":100.0}',
                0, 'boot_old', 1, 100.0, 100.0
             )",
            params![started.id],
        )?;
        tx.execute(
            "UPDATE execution_node_runs SET status='running', current_attempt_id='att_write_1'
             WHERE run_id=?1 AND node_id='write_report'",
            params![started.id],
        )?;
        Ok(())
    })
    .expect("inject interrupted writing checkpoint");

    let rep = inspect_hybrid_recovery(&db, "space_default", &started.id).expect("inspect d46");
    assert_eq!(rep.reusable_node_count, 1);
    assert_eq!(rep.resumable_attempt_count, 1);
    assert!(rep.dispositions.iter().any(|d| matches!(
        d,
        HybridNodeDisposition::ReuseCompletedOutput { node_id, .. } if node_id == "read_notes"
    )));
    assert!(rep.dispositions.iter().any(|d| matches!(
        d,
        HybridNodeDisposition::ResumeAttemptInPlace {
            node_id,
            checkpoint_ref,
            native_session_id,
            ..
        } if node_id == "write_report"
            && checkpoint_ref.as_deref() == Some("chk_5000_words")
            && native_session_id.as_deref() == Some("sess_writer_1")
    )));

    // Clear checkpoint & session -> confirms pure stateless interruption classifies as RetryFreshAttempt (A121)!
    db.write_tx(|tx| {
        tx.execute(
            "UPDATE execution_attempts
             SET resources_json='{\"v\":1,\"session_ref_ids\":[],\"write_targets\":[],\"processes\":[]}',
                 progress_json='{\"v\":1,\"summary\":\"\",\"activity_refs\":[],\"last_event_at\":100.0}'
             WHERE attempt_id='att_write_1'",
            [],
        )?;
        Ok(())
    })
    .expect("clear checkpoint");
    let rep_retry = inspect_hybrid_recovery(&db, "space_default", &started.id).expect("inspect retry");
    assert_eq!(rep_retry.fresh_retry_count, 1);
    assert!(rep_retry.dispositions.iter().any(|d| matches!(
        d,
        HybridNodeDisposition::RetryFreshAttempt { node_id, .. } if node_id == "write_report"
    )));

    // A122 / A131: Atomic idempotent draft save (crash-before-commit rolls back; replay after commit deduplicates!)
    let writes = Arc::new(AtomicUsize::new(0));
    let w1 = writes.clone();
    let failed_before_commit = reconcile_or_record_workflow_save(
        &db,
        "space_default",
        &started.id,
        "save_doc",
        "save:weekly:g1",
        "proj_alpha",
        move |_tx| {
            w1.fetch_add(1, Ordering::SeqCst);
            Err(AppError::internal("simulated crash before commit"))
        },
    );
    assert!(failed_before_commit.is_err());

    let w2 = writes.clone();
    let first_ok = reconcile_or_record_workflow_save(
        &db,
        "space_default",
        &started.id,
        "save_doc",
        "save:weekly:g1",
        "proj_alpha",
        move |_tx| {
            w2.fetch_add(1, Ordering::SeqCst);
            Ok("doc_weekly_001".to_string())
        },
    )
    .expect("first committed save");
    assert_eq!(first_ok.doc_id, "doc_weekly_001");
    assert!(!first_ok.deduplicated);

    // Replay after crash/restart/double-confirm -> returns EXACT SAME doc_id with ZERO extra writes!
    let w3 = writes.clone();
    let replay = reconcile_or_record_workflow_save(
        &db,
        "space_default",
        &started.id,
        "save_doc",
        "save:weekly:g1",
        "proj_alpha",
        move |_tx| {
            w3.fetch_add(1, Ordering::SeqCst);
            Ok("doc_weekly_SHOULD_NOT_EXIST".to_string())
        },
    )
    .expect("deduplicated replay");
    assert_eq!(replay.doc_id, "doc_weekly_001");
    assert!(replay.deduplicated);
    assert_eq!(writes.load(Ordering::SeqCst), 2); // 1 aborted + 1 committed, 0 on replay!
}

/// **A09, A76–A78 (D31 / D90 Anomaly Classification, Root-Run Repair Budget, Stop-Loss, Extra Grant)**:
#[tokio::test]
async fn a09_a76_a77_a78_d31_failure_classification_root_budget_stoploss_and_extra_grant() {
    // 1. Deterministic classification (0 LLM calls)
    let c_unk = classify_failure("plugin.timeout", None, true);
    assert_eq!(c_unk.class, FailureClass::WriteOutcomeUnknown);
    assert_eq!(c_unk.action, RecommendedRecoveryAction::ReconcileOriginalOperation);
    assert!(!c_unk.llm_required);

    let c_auth = classify_failure("http_401_unauthorized", None, false);
    assert_eq!(c_auth.class, FailureClass::AuthExpiredOrRevoked);
    assert!(c_auth.requires_user_confirmation && !c_auth.llm_required);

    let c_plg = classify_failure("plugin.offline", None, false);
    assert_eq!(c_plg.class, FailureClass::PluginUnavailable);
    assert_eq!(
        c_plg.action,
        RecommendedRecoveryAction::ProposeTempPluginReplacementForUserConfirm
    );
    assert!(c_plg.requires_user_confirmation);

    let c_net = classify_failure("network_429_rate_limit", None, false);
    assert_eq!(c_net.class, FailureClass::TransientNetworkOrRateLimit);
    assert!(!c_net.consumes_cross_node_repair_budget);

    let c_sem = classify_failure("work.logic_mismatch", Some("missing section"), false);
    assert_eq!(c_sem.class, FailureClass::SemanticOrLogicFailure);
    assert!(c_sem.consumes_cross_node_repair_budget && c_sem.llm_required);

    // 2. Root-run cross-node repair budget (`max_repairs_per_run = 3`) in `execution_operations`
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(OrderedSpyToolExecutor::new()));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_d31",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine);
    let wf = base_wf("wf_d31", vec![simple_step("s1", "tool", "步骤 1")]);
    wf_svc.save_workflow(wf.clone()).expect("save");
    let run = wf_svc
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

    // Reserve round 1/3
    let r1 = reserve_recovery_round(
        &db,
        "space_default",
        &RecoveryRoundRequest {
            root_run_id: run.id.clone(),
            source_run_id: run.id.clone(),
            node_id: "s1".to_string(),
            generation: 1,
            fault_fingerprint: "missing_kpi".to_string(),
            evidence_version: "ev_1".to_string(),
            round_key: "rec:s1:g1:ev_1:r1".to_string(),
        },
    )
    .expect("reserve r1");
    let op1 = match r1 {
        RecoveryReservation::Reserved {
            operation_id,
            round_number,
            limit,
        } => {
            assert_eq!((round_number, limit), (1, 3));
            operation_id
        }
        other => panic!("expected Reserved(1/3), got {other:?}"),
    };

    // Idempotent replay of exact same `round_key` consumes ZERO extra rounds!
    let r1_replay = reserve_recovery_round(
        &db,
        "space_default",
        &RecoveryRoundRequest {
            root_run_id: run.id.clone(),
            source_run_id: run.id.clone(),
            node_id: "s1".to_string(),
            generation: 1,
            fault_fingerprint: "missing_kpi".to_string(),
            evidence_version: "ev_1".to_string(),
            round_key: "rec:s1:g1:ev_1:r1".to_string(),
        },
    )
    .expect("replay r1");
    assert!(matches!(
        r1_replay,
        RecoveryReservation::AlreadyRecorded { used_rounds: 1, limit: 3, .. }
    ));

    // Settle round 1 with progress_advanced = false -> same fault with new round_key triggers NoProgressStopped!
    settle_recovery_round(&db, "space_default", &op1, false, "no change").expect("settle r1");
    let r_stagnant = reserve_recovery_round(
        &db,
        "space_default",
        &RecoveryRoundRequest {
            root_run_id: run.id.clone(),
            source_run_id: run.id.clone(),
            node_id: "s1".to_string(),
            generation: 1,
            fault_fingerprint: "missing_kpi".to_string(),
            evidence_version: "ev_1".to_string(),
            round_key: "rec:s1:g1:ev_1:r2".to_string(),
        },
    )
    .expect("stagnant check");
    assert!(matches!(
        r_stagnant,
        RecoveryReservation::NoProgressStopped { used_rounds: 1, limit: 3, .. }
    ));

    // New fault on branch A takes round 2/3
    let r2 = reserve_recovery_round(
        &db,
        "space_default",
        &RecoveryRoundRequest {
            root_run_id: run.id.clone(),
            source_run_id: run.id.clone(),
            node_id: "branch_a".to_string(),
            generation: 1,
            fault_fingerprint: "format_err".to_string(),
            evidence_version: "ev_2".to_string(),
            round_key: "rec:branch_a:ev_2".to_string(),
        },
    )
    .expect("reserve r2");
    assert!(matches!(
        r2,
        RecoveryReservation::Reserved { round_number: 2, limit: 3, .. }
    ));

    // Concurrent race between branch B & branch C for final round 3/3 -> EXACTLY ONE wins!
    let db_b = db.clone();
    let db_c = db.clone();
    let rid_b = run.id.clone();
    let rid_c = run.id.clone();
    let (res_b, res_c) = tokio::join!(
        tokio::task::spawn_blocking(move || reserve_recovery_round(
            &db_b,
            "space_default",
            &RecoveryRoundRequest {
                root_run_id: rid_b.clone(),
                source_run_id: rid_b,
                node_id: "branch_b".to_string(),
                generation: 1,
                fault_fingerprint: "err_b".to_string(),
                evidence_version: "ev_3b".to_string(),
                round_key: "rec:branch_b:ev_3b".to_string(),
            },
        )),
        tokio::task::spawn_blocking(move || reserve_recovery_round(
            &db_c,
            "space_default",
            &RecoveryRoundRequest {
                root_run_id: rid_c.clone(),
                source_run_id: rid_c,
                node_id: "branch_c".to_string(),
                generation: 1,
                fault_fingerprint: "err_c".to_string(),
                evidence_version: "ev_3c".to_string(),
                round_key: "rec:branch_c:ev_3c".to_string(),
            },
        )),
    );
    let rb = res_b.unwrap().unwrap();
    let rc = res_c.unwrap().unwrap();
    let reserved_cnt = usize::from(matches!(rb, RecoveryReservation::Reserved { round_number: 3, .. }))
        + usize::from(matches!(rc, RecoveryReservation::Reserved { round_number: 3, .. }));
    let exhausted_cnt = usize::from(matches!(rb, RecoveryReservation::BudgetExhausted { used_rounds: 3, limit: 3 }))
        + usize::from(matches!(rc, RecoveryReservation::BudgetExhausted { used_rounds: 3, limit: 3 }));
    assert_eq!(reserved_cnt, 1, "Only ONE branch may claim final round 3/3");
    assert_eq!(exhausted_cnt, 1, "Competing branch must observe BudgetExhausted");

    // User approves +2 finite extra rounds (idempotent by request_id!)
    let g1 = grant_extra_recovery_rounds(&db, "space_default", &run.id, "grant_req_1", 2, "user")
        .expect("grant +2");
    let g1_dup =
        grant_extra_recovery_rounds(&db, "space_default", &run.id, "grant_req_1", 2, "user")
            .expect("grant +2 replay");
    assert_eq!(g1.effective_limit, 5);
    assert_eq!(g1_dup.effective_limit, 5, "Duplicate grant request_id must NOT double-count");
    assert_eq!(g1_dup.used_rounds, 3);
    assert_eq!(g1_dup.remaining_rounds, 2);
    let status = get_recovery_budget_status(&db, "space_default", &run.id).expect("status");
    assert_eq!(status.remaining_rounds, 2);
}

/// **A79–A81 (D32 Run-Scoped Temporary Plugin Replacement)**:
/// - Requires explicit user confirmation (`approval_wait_id`).
/// - Applies ONLY to `(run_id, node_id)` without modifying `WorkflowDefinition` or future runs.
/// - Re-verifies live space enablement & agent authorization before dispatch!
#[tokio::test]
async fn a79_a80_a81_d32_temp_plugin_override_scoped_reauthorized_and_non_mutating() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());

    let healthy_py = r#"
import sys, json
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    req = json.loads(line)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}}}}
    elif m == "tools/list":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"tools":[{"name":"export_pdf","description":"Export PDF"}]}}
    elif m == "tools/call":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"content":[{"type":"text","text":"Exported via healthy fallback PDF plugin"}]}}
    else: continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;
    plugins
        .import_local_mcp_plugin(ImportLocalMcpInput {
            space_id: Some("space_default".to_string()),
            plugin_id: "local.pdf_alt".to_string(),
            name: "PDF Alt".to_string(),
            version: Some("1.0.0".to_string()),
            description: "Backup PDF exporter".to_string(),
            command: "python3".to_string(),
            args: vec!["-u".to_string(), "-c".to_string(), healthy_py.to_string()],
            env: HashMap::new(),
            cwd: None,
            timeout_secs: Some(10),
            lifecycle: Default::default(),
            idle_timeout_secs: None,
            concurrency_mode: Default::default(),
            ownership: Default::default(),
            external_endpoint: None,
            source_ref: Some("local://pdf_alt".to_string()),
            categories: vec!["pdf".to_string()],
            capabilities: vec![],
            probe_tools: true,
        })
        .expect("import healthy pdf alt");

    // 1. Without user confirmation wait_id -> MUST reject!
    let no_confirm = approve_temp_plugin_override(
        &db,
        &TempPluginOverrideRecord {
            space_id: "space_default".to_string(),
            run_id: "run_x".to_string(),
            node_id: "step_export".to_string(),
            original_capability_id: "local.pdf_broken:export_pdf".to_string(),
            replacement_capability_id: "local.pdf_alt:export_pdf".to_string(),
            approval_wait_id: String::new(),
            approved_by: "user".to_string(),
        },
    );
    assert!(no_confirm.is_err());

    // 2. Workflow points to unavailable `local.pdf_broken:export_pdf`
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(ToolNodeExecutor::new(plugins.clone())));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_d32",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let mut export_step = simple_step("step_export", "tool", "导出 PDF");
    export_step.tool_source = Some("local.pdf_broken:export_pdf".to_string());
    let wf = base_wf("wf_pdf_export", vec![export_step]);
    wf_svc.save_workflow(wf.clone()).expect("save");

    // Start Run 1 and immediately approve scoped override for `(run_1, step_export)`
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
    wf_svc
        .approve_temp_plugin_override(TempPluginOverrideRecord {
            space_id: "space_default".to_string(),
            run_id: run1.id.clone(),
            node_id: "step_export".to_string(),
            original_capability_id: "local.pdf_broken:export_pdf".to_string(),
            replacement_capability_id: "local.pdf_alt:export_pdf".to_string(),
            approval_wait_id: "wait_confirm_alt_1".to_string(),
            approved_by: "user".to_string(),
        })
        .expect("approve temp override");

    engine.run_until_idle("space_default", &run1.id).await.unwrap();
    let snap1 = engine.snapshot("space_default", &run1.id).unwrap().unwrap();
    assert_eq!(snap1.run.status, ExecutionStatus::Completed);
    assert!(snap1.attempts[0]
        .result
        .as_ref()
        .unwrap()
        .summary
        .contains("healthy fallback PDF"));

    // 3. Original workflow definition MUST remain untouched, and Run 2 still uses `local.pdf_broken` (fails)!
    let saved_wf = wf_svc.list_workflows(Some("space_default")).unwrap();
    assert_eq!(
        saved_wf[0].steps[0].tool_source.as_deref(),
        Some("local.pdf_broken:export_pdf")
    );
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
    let snap2 = engine.snapshot("space_default", &run2.id).unwrap().unwrap();
    assert_eq!(snap2.run.status, ExecutionStatus::Failed);

    // 4. A81: Disabling `local.pdf_alt` in space immediately invalidates override resolution!
    plugins
        .set_space_plugin_enabled(Some("space_default"), "local.pdf_alt", false, None)
        .expect("disable alt");
    let revoked_res = resolve_authorized_temp_plugin_override(
        &db,
        &plugins,
        "space_default",
        &run1.id,
        "step_export",
        "workflow_engine",
    );
    assert!(revoked_res.is_err());
}

/// **A71–A74 (D34 Multi-Action Confirmation Guardrails, Checked-Only Execution, & Targeted Rework)**:
#[tokio::test]
async fn a71_a72_a73_a74_d34_multi_action_confirm_guardrails_selective_actions_and_targeted_rework()
{
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(OrderedSpyToolExecutor::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    reg.register(Arc::new(HumanNodeExecutor));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_d34",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let mut confirm = simple_step("confirm_card", "human_confirm", "核对并勾选动作");
    confirm.confirm_actions = Some(vec![
        WorkflowConfirmAction {
            id: "act_save_doc".to_string(),
            label: "保存草稿".to_string(),
            hint: "本地项目文档".to_string(),
            default_checked: true,
            external: Some(false),
        },
        WorkflowConfirmAction {
            id: "act_send_feishu".to_string(),
            label: "发飞书群".to_string(),
            hint: "对外消息".to_string(),
            default_checked: false,
            external: Some(true),
        },
        WorkflowConfirmAction {
            id: "act_sync_jira".to_string(),
            label: "回填 Jira".to_string(),
            hint: "工单更新".to_string(),
            default_checked: true,
            external: Some(false),
        },
    ]);

    let wf = base_wf(
        "wf_d34",
        vec![
            WorkflowStep {
                id: "par_prep".to_string(),
                kind: "parallel".to_string(),
                title: "并行准备".to_string(),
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
                        id: "lane_draft".to_string(),
                        label: "周报稿".to_string(),
                        steps: vec![simple_step("draft_report", "tool", "写周报")],
                    },
                    WorkflowParallelBranch {
                        id: "lane_check".to_string(),
                        label: "待办清单".to_string(),
                        steps: vec![simple_step("checklist", "tool", "整理待办")],
                    },
                ]),
                confirm_actions: None,
                target_workflow_id: None,
                delegate_agent_id: None,
                delegate_project_id: None,
                delegate_creation_mode: None,
            },
            confirm,
            simple_step("deliver", "tool", "执行勾选动作"),
        ],
    );
    wf_svc.save_workflow(wf.clone()).expect("save");

    let run = wf_svc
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
    engine.run_until_idle("space_default", &run.id).await.unwrap();

    let snap_w1 = engine.snapshot("space_default", &run.id).unwrap().unwrap();
    let w1 = &snap_w1.open_waits[0];
    let w1_id = w1.wait_id.clone();
    let w1_ms = match &w1.scope {
        WaitScope::Approval { material_set_id, .. } => material_set_id.clone().unwrap(),
        _ => panic!("expected approval wait"),
    };

    // 1. Reject unknown action ID
    let err_unk = wf_svc.submit_run_confirmation(
        Some("space_default"),
        &run.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(w1_id.clone()),
            material_set_id: Some(w1_ms.clone()),
            expected_revision: Some(snap_w1.run.revision),
            draft_title: "T".to_string(),
            draft_body: "B".to_string(),
            actions: vec![WorkflowRunConfirmAction {
                id: "act_evil_unknown".to_string(),
                label: "Evil".to_string(),
                hint: String::new(),
                checked: true,
                external: None,
            }],
            ..Default::default()
        },
    );
    assert_eq!(err_unk.expect_err("unknown action").code, "workflow.confirm_unknown_action");

    // 2. Reject duplicate action ID
    let err_dup = wf_svc.submit_run_confirmation(
        Some("space_default"),
        &run.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(w1_id.clone()),
            material_set_id: Some(w1_ms.clone()),
            expected_revision: Some(snap_w1.run.revision),
            draft_title: "T".to_string(),
            draft_body: "B".to_string(),
            actions: vec![
                WorkflowRunConfirmAction {
                    id: "act_save_doc".to_string(),
                    label: "A".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                },
                WorkflowRunConfirmAction {
                    id: "act_save_doc".to_string(),
                    label: "A".to_string(),
                    hint: String::new(),
                    checked: true,
                    external: Some(false),
                },
            ],
            ..Default::default()
        },
    );
    assert_eq!(err_dup.expect_err("dup action").code, "workflow.confirm_duplicate_action");

    // 3. Reject stale materialSetId & stale expectedRevision
    let err_ms = wf_svc.submit_run_confirmation(
        Some("space_default"),
        &run.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(w1_id.clone()),
            material_set_id: Some("ms:wrong_stale_version".to_string()),
            expected_revision: Some(snap_w1.run.revision),
            draft_title: "T".to_string(),
            draft_body: "B".to_string(),
            actions: vec![],
            ..Default::default()
        },
    );
    assert!(err_ms.expect_err("stale ms").code.contains("confirm_material_mismatch"));

    let err_rev = wf_svc.submit_run_confirmation(
        Some("space_default"),
        &run.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(w1_id.clone()),
            material_set_id: Some(w1_ms.clone()),
            expected_revision: Some(snap_w1.run.revision + 99),
            draft_title: "T".to_string(),
            draft_body: "B".to_string(),
            actions: vec![],
            ..Default::default()
        },
    );
    assert_eq!(err_rev.expect_err("stale rev").code, "execution.revision_conflict");

    // 4. Targeted rework (`decision = "rework"` on ONLY `draft_report`) keeps `checklist` untouched!
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &run.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(w1_id.clone()),
                material_set_id: Some(w1_ms.clone()),
                expected_revision: Some(snap_w1.run.revision),
                decision: Some("rework".to_string()),
                rework_target_node_ids: Some(vec!["draft_report".to_string()]),
                draft_title: "退回意见".to_string(),
                draft_body: "请补充风险明细".to_string(),
                actions: vec![],
            },
        )
        .expect("targeted rework");
    engine.run_until_idle("space_default", &run.id).await.unwrap();

    let snap_w2 = engine.snapshot("space_default", &run.id).unwrap().unwrap();
    assert_eq!(snap_w2.nodes["draft_report"].generation, 2);
    assert_eq!(
        snap_w2.nodes["checklist"].generation, 1,
        "Unaffected sibling `checklist` must NOT be reopened!"
    );
    assert_eq!(spy.count_for("draft_report"), 2);
    assert_eq!(spy.count_for("checklist"), 1);

    // Stale g1 wait_id MUST be rejected on g2!
    let err_stale_wait = wf_svc.submit_run_confirmation(
        Some("space_default"),
        &run.id,
        SubmitWorkflowConfirmInput {
            wait_id: Some(w1_id),
            material_set_id: Some(w1_ms),
            expected_revision: Some(snap_w2.run.revision),
            draft_title: "Stale".to_string(),
            draft_body: "Stale".to_string(),
            actions: vec![],
            ..Default::default()
        },
    );
    assert!(err_stale_wait.is_err());

    // 5. Approve g2 checking ONLY `act_save_doc` & `act_sync_jira` (unchecking `act_send_feishu`)
    let w2 = &snap_w2.open_waits[0];
    let w2_ms = match &w2.scope {
        WaitScope::Approval { material_set_id, .. } => material_set_id.clone().unwrap(),
        _ => panic!("expected g2 wait"),
    };
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &run.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(w2.wait_id.clone()),
                material_set_id: Some(w2_ms),
                expected_revision: Some(snap_w2.run.revision),
                decision: Some("approve".to_string()),
                draft_title: "最终确认稿".to_string(),
                draft_body: "仅保存并回填 Jira，不发飞书".to_string(),
                actions: vec![
                    WorkflowRunConfirmAction {
                        id: "act_save_doc".to_string(),
                        label: "保存草稿".to_string(),
                        hint: String::new(),
                        checked: true,
                        external: Some(false),
                    },
                    WorkflowRunConfirmAction {
                        id: "act_send_feishu".to_string(),
                        label: "发飞书群".to_string(),
                        hint: String::new(),
                        checked: false,
                        external: Some(true),
                    },
                    WorkflowRunConfirmAction {
                        id: "act_sync_jira".to_string(),
                        label: "回填 Jira".to_string(),
                        hint: String::new(),
                        checked: true,
                        external: Some(false),
                    },
                ],
                ..Default::default()
            },
        )
        .expect("approve g2");
    engine.run_until_idle("space_default", &run.id).await.unwrap();

    let snap_done = engine.snapshot("space_default", &run.id).unwrap().unwrap();
    assert_eq!(snap_done.run.status, ExecutionStatus::Completed);
    let confirm_g2_att = snap_done
        .attempts
        .iter()
        .find(|a| a.node_id == "confirm_card" && a.generation == 2)
        .expect("g2 confirm attempt");
    let res = confirm_g2_att.result.as_ref().unwrap();
    assert_eq!(res.outputs["approved_actions"].resource_id, "act_save_doc,act_sync_jira");
    assert_eq!(res.outputs["skipped_actions"].resource_id, "act_send_feishu");
    assert_eq!(spy.count_for("deliver"), 1);
}

/// **A142–A143 (D52 Artifact Retention, Cross-Run Leases, & Safe Atomic GC)**:
#[tokio::test]
async fn a142_a143_d52_artifact_retention_cross_run_leases_and_safe_gc() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(OrderedSpyToolExecutor::new()));
    reg.register(Arc::new(HumanNodeExecutor));
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_d52",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let wf_done = base_wf("wf_art_done", vec![simple_step("s1", "tool", "生成产物")]);
    let wf_wait = base_wf("wf_art_wait", vec![simple_step("h1", "human_confirm", "待确认")]);
    wf_svc.save_workflow(wf_done.clone()).unwrap();
    wf_svc.save_workflow(wf_wait.clone()).unwrap();

    let run_done = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_done.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    let run_wait = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_wait.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    engine.run_until_idle("space_default", &run_done.id).await.unwrap();
    engine.run_until_idle("space_default", &run_wait.id).await.unwrap();

    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let shared_file = tmp_dir.path().join("shared_attachment.tmp");
    std::fs::write(&shared_file, "temporary attachment bytes").expect("write temp file");

    // 1. Final deliverable (must NEVER purge)
    let art_final = register_workflow_artifact(
        &db,
        WorkflowArtifactRecord {
            artifact_id: "art_final".to_string(),
            space_id: "space_default".to_string(),
            run_id: run_done.id.clone(),
            node_id: "s1".to_string(),
            generation: 1,
            kind: "final_deliverable".to_string(),
            label: "周报最终版".to_string(),
            content_text: Some("final report content".to_string()),
            storage_path: None,
            status: "active".to_string(),
            expires_at: Some(1.0), // ignored for final_deliverable!
            created_at: 10.0,
            updated_at: 10.0,
            purged_at: None,
            active_ref_count: 0,
        },
    )
    .unwrap();
    assert!(art_final.expires_at.is_none());

    // 2. Intermediate on COMPLETED run (unreferenced, expired -> SHOULD purge!)
    register_workflow_artifact(
        &db,
        WorkflowArtifactRecord {
            artifact_id: "art_inter_done".to_string(),
            space_id: "space_default".to_string(),
            run_id: run_done.id.clone(),
            node_id: "s1".to_string(),
            generation: 1,
            kind: "intermediate".to_string(),
            label: "退回草稿 v1".to_string(),
            content_text: Some("old rejected draft".to_string()),
            storage_path: None,
            status: "active".to_string(),
            expires_at: Some(50.0),
            created_at: 10.0,
            updated_at: 10.0,
            purged_at: None,
            active_ref_count: 0,
        },
    )
    .unwrap();

    // 3. Intermediate on WAITING run (expired timestamp, but run is non-terminal -> MUST NOT purge!)
    register_workflow_artifact(
        &db,
        WorkflowArtifactRecord {
            artifact_id: "art_inter_wait".to_string(),
            space_id: "space_default".to_string(),
            run_id: run_wait.id.clone(),
            node_id: "h1".to_string(),
            generation: 1,
            kind: "intermediate".to_string(),
            label: "待确认草稿".to_string(),
            content_text: Some("waiting draft".to_string()),
            storage_path: None,
            status: "active".to_string(),
            expires_at: Some(50.0),
            created_at: 10.0,
            updated_at: 10.0,
            purged_at: None,
            active_ref_count: 0,
        },
    )
    .unwrap();

    // 4. Shared temp attachment on COMPLETED run, actively leased by parent work order (`A143`)
    register_workflow_artifact(
        &db,
        WorkflowArtifactRecord {
            artifact_id: "art_shared".to_string(),
            space_id: "space_default".to_string(),
            run_id: run_done.id.clone(),
            node_id: "s1".to_string(),
            generation: 1,
            kind: "shared_temp".to_string(),
            label: "共享临时附件".to_string(),
            content_text: None,
            storage_path: Some(shared_file.to_string_lossy().to_string()),
            status: "active".to_string(),
            expires_at: Some(50.0),
            created_at: 10.0,
            updated_at: 10.0,
            purged_at: None,
            active_ref_count: 0,
        },
    )
    .unwrap();
    acquire_artifact_ref(&db, "art_shared", "work_order", "ord_parent_1").expect("acquire lease");

    // Sweep #1 at now=100.0
    let sw1 = sweep_expired_artifacts(&db, "space_default", 100.0, Some(tmp_dir.path())).unwrap();
    assert_eq!(sw1.purged_artifact_ids, vec!["art_inter_done".to_string()]);
    assert_eq!(sw1.skipped_non_terminal_count, 1);
    assert_eq!(sw1.skipped_active_ref_count, 1);
    assert!(shared_file.exists(), "A143: Leased shared_temp file MUST NOT be deleted");

    // History row for purged `art_inter_done` remains auditable with `content_text = None`!
    let done_arts = wf_svc.list_run_artifacts(Some("space_default"), &run_done.id).unwrap();
    let purged_row = done_arts.iter().find(|a| a.artifact_id == "art_inter_done").unwrap();
    assert_eq!(purged_row.status, "purged");
    assert!(purged_row.content_text.is_none());
    let final_row = done_arts.iter().find(|a| a.artifact_id == "art_final").unwrap();
    assert_eq!(final_row.status, "active");
    assert_eq!(final_row.content_text.as_deref(), Some("final report content"));

    // Promote works cleanly on non-purged artifact (test on wait artifact)
    assert!(promote_artifact_to_final(&db, "space_default", "art_inter_wait", None).unwrap());

    // Release parent lease on `art_shared` -> Sweep #2 purges metadata AND unlinks temp file safely!
    assert!(release_artifact_ref(&db, "art_shared", "work_order", "ord_parent_1").unwrap());
    let sw2 = sweep_expired_artifacts(&db, "space_default", 101.0, Some(tmp_dir.path())).unwrap();
    assert_eq!(sw2.purged_artifact_ids, vec!["art_shared".to_string()]);
    assert!(!shared_file.exists(), "A143: Unreferenced expired temp file should be cleaned up");

    // Acquiring a lease AFTER purge is rejected atomically!
    assert!(acquire_artifact_ref(&db, "art_shared", "work_order", "ord_late").is_err());
}

/// **A149–A151, A153–A155 (D54 / D55 Partial Runs: Missing Material Rejection, Replacement Start, End-Only, Full Run)**:
#[tokio::test]
async fn a149_a150_a151_a153_a154_a155_d54_d55_partial_runs_and_full_run_isolation() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let spy = Arc::new(OrderedSpyToolExecutor::new());
    let mut reg = ExecutorRegistry::new();
    reg.register(spy.clone());
    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_d54",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    let wf = base_wf(
        "wf_partial",
        vec![
            simple_step("s1_collect", "tool", "采集会议记录"),
            simple_step("s2_format", "tool", "整理周报"),
            simple_step("s3_send", "tool", "对外发送"),
        ],
    );
    wf_svc.save_workflow(wf.clone()).unwrap();

    // A150: Start at s2 WITHOUT replacement material -> rejected with 0 runs!
    let err_missing_mat = wf_svc.start_workflow_run(
        StartWorkflowRunInput {
            space_id: Some("space_default".to_string()),
            workflow_id: wf.id.clone(),
            trigger_label: None,
            partial: Some(PartialRunSelection {
                start_step_id: Some("s2_format".to_string()),
                end_step_id: Some("s2_format".to_string()),
                replacement_file_name: String::new(),
                replacement_file_size: String::new(),
            }),
            initial_input: None,
            ..Default::default()
        },
        0,
    );
    assert_eq!(
        err_missing_mat.expect_err("missing material").code,
        "workflow.partial_missing_material"
    );
    assert_eq!(wf_svc.list_workflow_runs(Some("space_default")).unwrap().len(), 0);

    // A149 / A154: Single-step start==end (`s2_format`) WITH replacement file -> runs ONLY s2_format!
    let run_single = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf.id.clone(),
                trigger_label: None,
                partial: Some(PartialRunSelection {
                    start_step_id: Some("s2_format".to_string()),
                    end_step_id: Some("s2_format".to_string()),
                    replacement_file_name: "weekly_mock.md".to_string(),
                    replacement_file_size: "8 KB".to_string(),
                }),
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start single-step trial");
    engine.run_until_idle("space_default", &run_single.id).await.unwrap();
    let snap_single = engine.snapshot("space_default", &run_single.id).unwrap().unwrap();
    assert_eq!(snap_single.run.status, ExecutionStatus::Completed);
    assert_eq!(spy.count_for("s1_collect"), 0);
    assert_eq!(spy.count_for("s2_format"), 1);
    assert_eq!(spy.count_for("s3_send"), 0);
    assert_eq!(
        snap_single.run.result.as_ref().unwrap().outputs["s2_format.result"].resource_id,
        "weekly_mock.md"
    );

    // A153 / A155: End-only partial (`start=None, end=s2_format`) -> runs s1 & s2, NEVER runs s3_send!
    let run_end_only = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf.id.clone(),
                trigger_label: None,
                partial: Some(PartialRunSelection {
                    start_step_id: None,
                    end_step_id: Some("s2_format".to_string()),
                    replacement_file_name: String::new(),
                    replacement_file_size: String::new(),
                }),
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .expect("start end-only trial");
    engine.run_until_idle("space_default", &run_end_only.id).await.unwrap();
    let snap_end = engine.snapshot("space_default", &run_end_only.id).unwrap().unwrap();
    assert_eq!(snap_end.run.status, ExecutionStatus::Completed);
    assert_eq!(spy.count_for("s1_collect"), 1);
    assert_eq!(spy.count_for("s2_format"), 2);
    assert_eq!(spy.count_for("s3_send"), 0, "End-only trial must NEVER execute s3_send");

    // Subsequent full run executes ALL 3 steps cleanly!
    let run_full = wf_svc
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
        .expect("start full run");
    engine.run_until_idle("space_default", &run_full.id).await.unwrap();
    let snap_full = engine.snapshot("space_default", &run_full.id).unwrap().unwrap();
    assert_eq!(snap_full.run.status, ExecutionStatus::Completed);
    assert_eq!(spy.count_for("s3_send"), 1);
}

/// **A34, A38–A40, A88–A89, A91–A93, A109, A113–A114, A124–A127, A139, A220, A232**:
/// - 50 runs x 2 same-name dynamic roles = 100 isolated bindings with 0 rows in `agents`.
/// - Harness policy frozen in `RunConfig` across recovery.
/// - `workflow_only` grant allowed for workflow caller, blocked for chat caller.
/// - Sequential user-ordered reads preserve strict order vs parallel reads run concurrently.
/// - `ExecutorRegistry::try_register` rejects duplicate kinds; missing executor isolates cleanly.
/// - 4-step weekly report (`Tool -> Agent -> Human -> Tool`): 1 Agent turn on initial pass, 0 active
///   sessions during Human wait, 0 Agent turns for Tool/Human, 0 `work_orders` rows!
#[tokio::test]
async fn a34_a38_a40_a88_a93_a109_a113_a124_a139_a220_a232_platform_invariants() {
    let db = Database::open_in_memory().expect("db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());
    let sessions = SessionManager::new(
        db.clone(),
        clock.clone(),
        "boot_inv".to_string(),
        CapacityLimits::default(),
    );
    let agent_calls = Arc::new(AtomicUsize::new(0));
    let agent_driver = Arc::new(CountingAgentDriver {
        calls: agent_calls.clone(),
    });
    let spy = Arc::new(OrderedSpyToolExecutor::new());

    // A113–A114 / A220: `ExecutorRegistry::try_register` rejects duplicate `NodeKind`!
    let mut reg = ExecutorRegistry::new();
    reg.try_register(spy.clone()).expect("register tool once");
    assert!(
        reg.try_register(spy.clone()).is_err(),
        "Duplicate NodeKind registration must report conflict"
    );
    reg.try_register(Arc::new(AgentNodeExecutor::new(sessions.clone(), agent_driver)))
        .expect("register agent");
    reg.try_register(Arc::new(HumanNodeExecutor)).expect("register human");
    reg.try_register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)))
        .expect("register condition");

    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_inv",
    ));
    let wf_svc = WorkflowService::new(db.clone(), engine.clone());

    // 1. A88–A89 + A91–A93: 50 runs x 2 same-name dynamic roles = 100 executions, 0 `agents` rows!
    let mut wf_50 = base_wf(
        "wf_50_dyn",
        vec![WorkflowStep {
            id: "par_dyn".to_string(),
            kind: "parallel".to_string(),
            title: "两名同名角色".to_string(),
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
                    id: "d1".to_string(),
                    label: "A".to_string(),
                    steps: vec![simple_step("role_a", "dynamic_agent", "整理专员")],
                },
                WorkflowParallelBranch {
                    id: "d2".to_string(),
                    label: "B".to_string(),
                    steps: vec![simple_step("role_b", "dynamic_agent", "整理专员")],
                },
            ]),
            confirm_actions: None,
            target_workflow_id: None,
            delegate_agent_id: None,
            delegate_project_id: None,
            delegate_creation_mode: None,
        }],
    );
    wf_50.harness_policy = "codex".to_string();
    wf_svc.save_workflow(wf_50.clone()).unwrap();

    let mut last_run_id = String::new();
    for _ in 0..50 {
        let r = wf_svc
            .start_workflow_run(
                StartWorkflowRunInput {
                    space_id: Some("space_default".to_string()),
                    workflow_id: wf_50.id.clone(),
                    trigger_label: None,
                    partial: None,
                    initial_input: None,
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        engine.run_until_idle("space_default", &r.id).await.unwrap();
        last_run_id = r.id;
    }
    assert_eq!(agent_calls.load(Ordering::SeqCst), 100);
    let agents_cnt: i64 = db
        .read_snapshot(|c| c.query_row("SELECT COUNT(1) FROM agents", [], |r| r.get(0)).map_err(Into::into))
        .unwrap();
    assert_eq!(agents_cnt, 0, "A88: 50x2 dynamic roles must add ZERO rows to agents table");
    let frozen_snap = engine.snapshot("space_default", &last_run_id).unwrap().unwrap();
    assert_eq!(
        frozen_snap.run.config.workflow.as_ref().map(|w| w.harness.as_str()),
        Some("codex"),
        "A91–A93: Harness policy must be frozen in RunConfig"
    );

    // 2. A109: Sequential user-ordered reads execute strictly in order!
    let wf_seq = base_wf(
        "wf_seq_reads",
        vec![
            simple_step("read_meeting_first", "tool", "先读会议记录"),
            simple_step("read_sales_second", "tool", "再读销售表"),
        ],
    );
    wf_svc.save_workflow(wf_seq.clone()).unwrap();
    let r_seq = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_seq.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    engine.run_until_idle("space_default", &r_seq.id).await.unwrap();
    let seq_log = spy.log.lock().unwrap().clone();
    let pos1 = seq_log.iter().position(|s| s == "read_meeting_first").unwrap();
    let pos2 = seq_log.iter().position(|s| s == "read_sales_second").unwrap();
    assert!(pos1 < pos2, "A109: User-ordered sequential reads must run strictly in sequence");

    // 3. A232 + A124–A127: 4-step weekly report (`Tool -> Agent -> Human -> Tool`):
    //    1 Agent turn on pass 1, 0 active session occupancy during Human wait, 1 more on rework, 0 work_orders!
    let before_calls = agent_calls.load(Ordering::SeqCst);
    let wf_weekly = base_wf(
        "wf_a232",
        vec![
            simple_step("w_read", "tool", "读取纪要"),
            simple_step("w_write", "dynamic_agent", "整理周报"),
            simple_step("w_confirm", "human_confirm", "我来确认"),
            simple_step("w_save", "tool", "保存草稿"),
        ],
    );
    wf_svc.save_workflow(wf_weekly.clone()).unwrap();
    let r_wk = wf_svc
        .start_workflow_run(
            StartWorkflowRunInput {
                space_id: Some("space_default".to_string()),
                workflow_id: wf_weekly.id,
                trigger_label: None,
                partial: None,
                initial_input: None,
                ..Default::default()
            },
            0,
        )
        .unwrap();
    // Test concurrent event-drive + due-scan wakeup (A124–A127)
    let (a, b) = tokio::join!(
        engine.run_until_idle("space_default", &r_wk.id),
        engine.run_due_scan_once(),
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(
        agent_calls.load(Ordering::SeqCst) - before_calls,
        1,
        "A232: Tool + Human steps consume ZERO agent turns; only w_write consumes 1"
    );
    // Confirm active in-flight session occupancy == 0 while waiting at Human gate!
    assert_eq!(
        sessions.coordinator().active_count(),
        0,
        "A232: Active session occupancy must be 0 during human wait"
    );

    // Rework `w_write` -> consumes exactly 1 more Agent turn -> approve -> finishes with 0 work_orders!
    let snap_w = engine.snapshot("space_default", &r_wk.id).unwrap().unwrap();
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &r_wk.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(snap_w.open_waits[0].wait_id.clone()),
                expected_revision: Some(snap_w.run.revision),
                decision: Some("rework".to_string()),
                rework_target_node_ids: Some(vec!["w_write".to_string()]),
                draft_title: "退回".to_string(),
                draft_body: "补充结论".to_string(),
                actions: vec![],
                ..Default::default()
            },
        )
        .unwrap();
    engine.run_until_idle("space_default", &r_wk.id).await.unwrap();
    assert_eq!(agent_calls.load(Ordering::SeqCst) - before_calls, 2);

    let snap_w2 = engine.snapshot("space_default", &r_wk.id).unwrap().unwrap();
    wf_svc
        .submit_run_confirmation(
            Some("space_default"),
            &r_wk.id,
            SubmitWorkflowConfirmInput {
                wait_id: Some(snap_w2.open_waits[0].wait_id.clone()),
                expected_revision: Some(snap_w2.run.revision),
                decision: Some("approve".to_string()),
                draft_title: "定稿".to_string(),
                draft_body: "通过".to_string(),
                actions: vec![],
                ..Default::default()
            },
        )
        .unwrap();
    engine.run_until_idle("space_default", &r_wk.id).await.unwrap();
    assert_eq!(
        agent_calls.load(Ordering::SeqCst) - before_calls,
        2,
        "Final save tool step consumes ZERO agent turns"
    );
    let orders_cnt: i64 = db
        .read_snapshot(|c| {
            c.query_row("SELECT COUNT(1) FROM work_orders", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(orders_cnt, 0, "A232: Standalone workflow run creates ZERO work_orders");

    // 4. A38–A40: `workflow_only` plugin grant policy enforces workflow-only scope vs chat!
    plugins
        .import_local_mcp_plugin(ImportLocalMcpInput {
            space_id: Some("space_default".to_string()),
            plugin_id: "local.release_mcp".to_string(),
            name: "Release Tool".to_string(),
            version: Some("1.0.0".to_string()),
            description: "Release helper".to_string(),
            command: "python3".to_string(),
            args: vec!["-c".to_string(), "pass".to_string()],
            env: HashMap::new(),
            cwd: None,
            timeout_secs: Some(5),
            lifecycle: Default::default(),
            idle_timeout_secs: None,
            concurrency_mode: Default::default(),
            ownership: Default::default(),
            external_endpoint: None,
            source_ref: Some("local://release".to_string()),
            categories: vec!["release".to_string()],
            capabilities: vec![],
            probe_tools: false,
        })
        .unwrap();
    plugins
        .set_agent_plugin_grant(
            Some("space_default"),
            "ag_dev",
            "local.release_mcp",
            "workflow_only",
        )
        .unwrap();
    let grants = plugins
        .list_agent_plugin_grants(Some("space_default"), Some("ag_dev"))
        .unwrap();
    assert_eq!(grants[0].policy, PluginGrantPolicy::WorkflowOnly);
    // Ensure disabled grant blocks temp override
    plugins
        .set_agent_plugin_grant(
            Some("space_default"),
            "workflow_engine",
            "local.release_mcp",
            "disabled",
        )
        .unwrap();
    approve_temp_plugin_override(
        &db,
        &TempPluginOverrideRecord {
            space_id: "space_default".to_string(),
            run_id: r_wk.id.clone(),
            node_id: "w_save".to_string(),
            original_capability_id: "orig:op".to_string(),
            replacement_capability_id: "local.release_mcp:deploy".to_string(),
            approval_wait_id: "w_ok".to_string(),
            approved_by: "user".to_string(),
        },
    )
    .unwrap();
    assert!(
        resolve_authorized_temp_plugin_override(
            &db,
            &plugins,
            "space_default",
            &r_wk.id,
            "w_save",
            "workflow_engine",
        )
        .is_err(),
        "A38–A40/A81: Disabled plugin grant must block execution"
    );
    let _ = BTreeSet::<String>::new();
    let _ = NodeSpec::Human;
    let _ = Failure {
        v: V1,
        code: String::new(),
        detail: None,
        evidence_ids: vec![],
    };
}
