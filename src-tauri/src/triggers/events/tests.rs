//! Wave 2D — Slice 2D-1 Acceptance Tests:
//! External Event Inbound Gateway, Cryptographic Signatures, Atomic Deduplication,
//! Token-Bucket Rate Limiting, Deterministic 0-LLM Pre-Filters, Local-Host Directory Guard,
//! and Post-Confirmation External Writeback (`A13`, `A45`, `A67`–`A70`, `A75`, `A98`–`A99`, `A276`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chrono::NaiveDate;
use rusqlite::params;
use serde_json::{json, Value};

use crate::execution::engine::ExecutionEngine;
use crate::execution::ports::{ExecutorRegistry, SystemClock};
use crate::execution::wire::ExecutionStatus;
use crate::infra::sqlite::Database;
use crate::plugins::{
    LocalMcpRuntimeSpec, McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership,
    PluginCapability, PluginCapabilityKind, PluginContributes, PluginManifest, PluginService,
};
use crate::shared::time::now_epoch;
use crate::triggers::events::{
    sign_dingtalk, sign_feishu_v2, sign_webhook_body, ConfirmEventWritebackInput, EventFilterSpec,
    EventGatewayService, EventTriggerCondition, PrepareEventWritebackInput,
    ReviseEventWritebackInput, SaveEventRuleInput, SaveEventSourceInput,
};
use crate::triggers::{SaveScheduleRuleInput, TriggerService};
use crate::work::executor::HumanNodeExecutor;
use crate::workflows::{
    model::{WorkflowConfirmAction, WorkflowDefinition, WorkflowStep},
    ConditionNodeExecutor, ToolNodeExecutor, WorkflowNodeExecutor, WorkflowService,
};

const WRITEBACK_MCP_PY: &str = r#"
import json, os, sys

ledger = os.environ.get("ONE_WB_LEDGER", "")
counter = 0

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
                "serverInfo": {"name": "one-writeback-mcp", "version": "1.0.0"},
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
                        "name": "post_ticket_comment",
                        "description": "Write comment back to external ticket/IM channel",
                        "inputSchema": {"type": "object"},
                    }
                ]
            },
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        counter += 1
        params = req.get("params") or {}
        args = params.get("arguments") or {}
        receipt_id = f"ext_comment_{counter}"
        entry = {
            "receipt_id": receipt_id,
            "ticket_id": args.get("ticket_id"),
            "channel_id": args.get("channel_id"),
            "body": args.get("body"),
            "idempotency_key": args.get("idempotency_key"),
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

struct EventTestStack {
    db: Database,
    plugins: PluginService,
    engine: Arc<ExecutionEngine>,
    workflows: WorkflowService,
    triggers: TriggerService,
    events: EventGatewayService,
}

fn setup_event_stack() -> EventTestStack {
    let db = Database::open_in_memory().expect("in-memory db");
    let clock = Arc::new(SystemClock::new());
    let plugins = PluginService::new(db.clone());
    let subwf = Arc::new(WorkflowNodeExecutor::new(db.clone()));
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(ToolNodeExecutor::new(plugins.clone())));
    reg.register(Arc::new(ConditionNodeExecutor::new(db.clone(), None, None)));
    reg.register(Arc::new(HumanNodeExecutor));
    reg.register(subwf.clone());

    let engine = Arc::new(ExecutionEngine::new(
        db.clone(),
        Arc::new(reg),
        clock,
        "boot_ev_test",
    ));
    subwf.set_engine(Arc::downgrade(&engine));
    let workflows = WorkflowService::new(db.clone(), engine.clone()).with_plugins(plugins.clone());
    let triggers = TriggerService::new(db.clone(), workflows.clone());
    let events = EventGatewayService::new(db.clone(), workflows.clone(), plugins.clone());

    EventTestStack {
        db,
        plugins,
        engine,
        workflows,
        triggers,
        events,
    }
}

fn seed_space_and_workspace(db: &Database, space_id: &str, ws_id: &str, cwd: &str) {
    let now = now_epoch();
    db.write_tx(|tx| {
        tx.execute(
            "INSERT OR IGNORE INTO spaces (id, name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)",
            params![space_id, format!("Space {space_id}"), now],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO workspaces (id, space_id, name, cwd, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![ws_id, space_id, format!("Proj {ws_id}"), cwd, now],
        )?;
        Ok(())
    })
    .expect("seed space and workspace");
}

fn make_simple_wf(space_id: &str, id: &str, with_confirm: bool) -> WorkflowDefinition {
    let mut steps = vec![WorkflowStep {
        id: "s_fix".to_string(),
        kind: "tool".to_string(),
        title: "本机沙箱分析与修复".to_string(),
        subtitle: String::new(),
        prompt: Some("根据入站工单定位并修复问题".to_string()),
        tool_source: Some("builtin:local_tool".to_string()),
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
    }];
    if with_confirm {
        steps.push(WorkflowStep {
            id: "s_confirm".to_string(),
            kind: "human_confirm".to_string(),
            title: "人工验收并确认回推".to_string(),
            subtitle: "确认差异与回推文案".to_string(),
            prompt: Some("查看测试结果与回推草稿".to_string()),
            tool_source: None,
            agent_role: None,
            attached_skills: None,
            input_hint: None,
            condition_mode: None,
            routes: None,
            parallel_branches: None,
            confirm_actions: Some(vec![WorkflowConfirmAction {
                id: "act_confirm_wb".to_string(),
                label: "确认回推工单".to_string(),
                hint: "向外部系统发送评论".to_string(),
                default_checked: true,
                external: Some(true),
            }]),
            target_workflow_id: None,
            delegate_agent_id: None,
            delegate_project_id: None,
            delegate_creation_mode: None,
        });
    }
    WorkflowDefinition {
        id: id.to_string(),
        space_id: space_id.to_string(),
        name: format!("WF {id}"),
        description: "工单自动处理流".to_string(),
        icon: "flow".to_string(),
        tag: "事件触发".to_string(),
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

fn install_writeback_plugin(plugins: &PluginService, space_id: &str, ledger: &std::path::Path) {
    let mut env = HashMap::new();
    env.insert(
        "ONE_WB_LEDGER".to_string(),
        ledger.to_string_lossy().into_owned(),
    );
    let manifest = PluginManifest {
        manifest_version: 1,
        id: "jira.bridge".to_string(),
        version: "1.0.0".to_string(),
        name: "Jira 工单回推插件".to_string(),
        description: "确认后回写工单评论".to_string(),
        categories: vec!["ticket".to_string()],
        contributes: PluginContributes {
            skills: vec![],
            mcp_runtime: Some(LocalMcpRuntimeSpec {
                transport: "stdio".to_string(),
                command: "python3".to_string(),
                args: vec!["-u".to_string(), "-c".to_string(), WRITEBACK_MCP_PY.to_string()],
                env,
                cwd: None,
                timeout_secs: Some(10),
                lifecycle: McpLifecyclePolicy::IdleTimeout,
                idle_timeout_secs: Some(30),
                concurrency_mode: McpConcurrencyMode::Shared,
                ownership: McpProcessOwnership::ManagedByOne,
                external_endpoint: None,
            }),
            workflows: vec![],
        },
        capabilities: vec![PluginCapability {
            id: "jira.bridge:post_ticket_comment".to_string(),
            name: "post_ticket_comment".to_string(),
            kind: PluginCapabilityKind::McpTool,
            description: "Post comment back to Jira ticket".to_string(),
            categories: vec!["ticket".to_string()],
            risk_level: "external_send".to_string(),
            input_schema: json!({"type": "object"}),
            verify_tool: None,
        }],
        dependencies: vec![],
    };
    plugins
        .install_manifest_plugin(Some(space_id), manifest, "local_mcp", "local://jira-bridge", true)
        .expect("install writeback plugin");
}

// ============================================================================
// 1. Platform Signature Verification (Webhook / Feishu / DingTalk / Ticket)
// ============================================================================

#[tokio::test]
async fn platform_signature_verification_and_feishu_challenge_work_fail_closed() {
    let stack = setup_event_stack();
    seed_space_and_workspace(&stack.db, "space_default", "ws_1", "/tmp");
    stack
        .workflows
        .save_workflow(make_simple_wf("space_default", "wf_ev_sig", false))
        .unwrap();

    // 1. Generic Webhook with HMAC-SHA256 + timestamp replay window
    let wh_src = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_default".to_string()),
            name: "Local Webhook".to_string(),
            platform: "webhook".to_string(),
            signing_secret: Some("wh_secret_top".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert!(wh_src.has_signing_secret);
    assert_eq!(wh_src.inbound_path, format!("/api/events/inbound/{}", wh_src.id));

    stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_default".to_string()),
            source_id: wh_src.id.clone(),
            name: "Webhook Trigger".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_ev_sig".to_string()),
            ..Default::default()
        })
        .unwrap();

    let body = br#"{"event_id":"wh_evt_1","event_type":"deploy.hook","text":"Run check"}"#;
    let now = 1_700_000_000.0;
    let ts_str = "1700000000";

    // Wrong signature rejected BEFORE parsing (`event.invalid_signature`)
    let mut bad_headers = HashMap::new();
    bad_headers.insert("x-one-signature".to_string(), "sha256=deadbeef".to_string());
    let err_bad = stack
        .events
        .ingest_raw_http_event(&wh_src.id, &bad_headers, body, Some(now))
        .expect_err("tampered signature must fail");
    assert_eq!(err_bad.code, "event.invalid_signature");

    // Expired timestamp (>300s skew) rejected (`event.signature_expired`)
    let stale_ts = "1699999000";
    let mut stale_headers = HashMap::new();
    stale_headers.insert("x-one-timestamp".to_string(), stale_ts.to_string());
    stale_headers.insert(
        "x-one-signature".to_string(),
        sign_webhook_body("wh_secret_top", Some(stale_ts), body),
    );
    let err_stale = stack
        .events
        .ingest_raw_http_event(&wh_src.id, &stale_headers, body, Some(now))
        .expect_err("stale timestamp must fail");
    assert_eq!(err_stale.code, "event.signature_expired");

    // Valid HMAC-SHA256 succeeds!
    let mut ok_headers = HashMap::new();
    ok_headers.insert("x-one-timestamp".to_string(), ts_str.to_string());
    ok_headers.insert(
        "x-one-signature".to_string(),
        sign_webhook_body("wh_secret_top", Some(ts_str), body),
    );
    let ok_res = stack
        .events
        .ingest_raw_http_event(&wh_src.id, &ok_headers, body, Some(now))
        .expect("valid webhook accepted");
    assert_eq!(ok_res.dispatched_count, 1);
    assert_eq!(ok_res.llm_calls_made, 0);

    // 2. Feishu v2: `X-Lark-Signature` + `url_verification` challenge + message parsing
    let fs_src = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_default".to_string()),
            name: "飞书研发群".to_string(),
            platform: "feishu".to_string(),
            signing_secret: Some("lark_encrypt_key_123".to_string()),
            ..Default::default()
        })
        .unwrap();
    let challenge_body = br#"{"type":"url_verification","challenge":"ch_abc_999"}"#;
    let mut fs_hdrs = HashMap::new();
    fs_hdrs.insert("x-lark-request-timestamp".to_string(), ts_str.to_string());
    fs_hdrs.insert("x-lark-request-nonce".to_string(), "nonce42".to_string());
    fs_hdrs.insert(
        "x-lark-signature".to_string(),
        sign_feishu_v2("lark_encrypt_key_123", ts_str, "nonce42", challenge_body),
    );
    let ch_res = stack
        .events
        .ingest_raw_http_event(&fs_src.id, &fs_hdrs, challenge_body, Some(now))
        .expect("feishu challenge");
    assert_eq!(ch_res.challenge.as_deref(), Some("ch_abc_999"));
    assert_eq!(ch_res.dispatched_count, 0);

    // 3. DingTalk `timestamp` + `sign` (Base64 HMAC-SHA256)
    let dt_src = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_default".to_string()),
            name: "钉钉告警群".to_string(),
            platform: "dingtalk".to_string(),
            signing_secret: Some("ding_sec_xyz".to_string()),
            ..Default::default()
        })
        .unwrap();
    stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_default".to_string()),
            source_id: dt_src.id.clone(),
            name: "钉钉告警处理".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_ev_sig".to_string()),
            ..Default::default()
        })
        .unwrap();
    let ts_ms = "1700000000000";
    let dt_body =
        r#"{"msgId":"dt_msg_1","conversationId":"cid_ops","senderNick":"OnCall","text":{"content":"服务告警"}}"#
            .as_bytes();
    let mut dt_hdrs = HashMap::new();
    dt_hdrs.insert("timestamp".to_string(), ts_ms.to_string());
    dt_hdrs.insert("sign".to_string(), sign_dingtalk("ding_sec_xyz", ts_ms));
    let dt_res = stack
        .events
        .ingest_raw_http_event(&dt_src.id, &dt_hdrs, dt_body, Some(now))
        .expect("dingtalk event accepted");
    assert_eq!(dt_res.dispatched_count, 1);
    assert_eq!(dt_res.external_event_id, "dt_msg_1");
}

// ============================================================================
// 2. A13, A45, A276: Dedup, Rule Pause vs Cron Independence & Cross-Space Isolation
// ============================================================================

#[tokio::test]
async fn a13_a45_a276_idempotent_dedup_rule_disable_cron_independence_and_space_delete() {
    let stack = setup_event_stack();
    seed_space_and_workspace(&stack.db, "space_a", "ws_a", "/tmp");
    seed_space_and_workspace(&stack.db, "space_b", "ws_b", "/tmp");

    stack
        .workflows
        .save_workflow(make_simple_wf("space_a", "wf_ticket_a", false))
        .unwrap();
    stack
        .workflows
        .save_workflow(make_simple_wf("space_b", "wf_ticket_b", false))
        .unwrap();
    stack
        .workflows
        .save_workflow(make_simple_wf("space_a", "wf_weekly_a", false))
        .unwrap();

    // Local weekly cron rule in space_a (`A45`)
    stack
        .triggers
        .save_schedule(SaveScheduleRuleInput {
            space_id: Some("space_a".to_string()),
            enabled: Some(true),
            cycle: "weekly".to_string(),
            weekdays: vec![5],
            time: "17:00".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_weekly_a".to_string()),
            ..Default::default()
        })
        .unwrap();

    // Event sources in BOTH space_a and space_b receiving the EXACT SAME `external_event_id` (`A276`)
    let src_a = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_a".to_string()),
            name: "Space A Jira".to_string(),
            platform: "ticket".to_string(),
            signing_secret: Some("sec_a".to_string()),
            ..Default::default()
        })
        .unwrap();
    let src_b = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_b".to_string()),
            name: "Space B Jira".to_string(),
            platform: "ticket".to_string(),
            signing_secret: Some("sec_b".to_string()),
            ..Default::default()
        })
        .unwrap();

    let rule_a = stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_a".to_string()),
            source_id: src_a.id.clone(),
            name: "工单指派 LT".to_string(),
            filter: EventFilterSpec {
                event_types: vec!["ticket.assigned".to_string()],
                required_fields: BTreeMap::from([
                    ("issue_type".to_string(), "bug".to_string()),
                    ("assignee".to_string(), "LT".to_string()),
                ]),
                ..Default::default()
            },
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_ticket_a".to_string()),
            ..Default::default()
        })
        .unwrap();
    let _rule_b = stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_b".to_string()),
            source_id: src_b.id.clone(),
            name: "Space B 工单处理".to_string(),
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_ticket_b".to_string()),
            ..Default::default()
        })
        .unwrap();

    let ticket_body = r#"{
        "event_id": "JIRA-EVT-1024",
        "event_type": "ticket.assigned",
        "ticket_id": "APP-1024",
        "issue_type": "bug",
        "assignee": "LT",
        "summary": "登录超时异常"
    }"#
    .as_bytes();
    let mut hdr_a = HashMap::new();
    hdr_a.insert("x-ticket-token".to_string(), "sec_a".to_string());
    let mut hdr_b = HashMap::new();
    hdr_b.insert("x-ticket-token".to_string(), "sec_b".to_string());

    // A13 & A45: Deliver EXACT SAME event TWICE to Space A -> only 1 workflow run created!
    let r1 = stack
        .events
        .ingest_raw_http_event(&src_a.id, &hdr_a, ticket_body, Some(1000.0))
        .unwrap();
    let r2 = stack
        .events
        .ingest_raw_http_event(&src_a.id, &hdr_a, ticket_body, Some(1001.0))
        .unwrap();
    assert_eq!(r1.dispatched_count, 1);
    assert!(!r1.deduplicated);
    assert_eq!(r2.dispatched_count, 0);
    assert!(r2.deduplicated);
    assert_eq!(
        r1.receipts[0].target_run_id,
        r2.receipts[0].target_run_id
    );
    assert_eq!(
        stack.workflows.list_workflow_runs(Some("space_a")).unwrap().len(),
        1
    );

    // A276: Same `external_event_id` in Space B creates 1 independent run in Space B!
    let rb = stack
        .events
        .ingest_raw_http_event(&src_b.id, &hdr_b, ticket_body, Some(1002.0))
        .unwrap();
    assert_eq!(rb.dispatched_count, 1);
    assert_ne!(
        rb.receipts[0].target_run_id,
        r1.receipts[0].target_run_id
    );

    // A45: Disable Space A event rule -> new event skips, while Space A weekly cron STILL fires!
    stack
        .events
        .toggle_event_rule(Some("space_a"), &rule_a.id, false)
        .unwrap();
    let ticket_body_2 = br#"{
        "event_id": "JIRA-EVT-1025",
        "event_type": "ticket.assigned",
        "ticket_id": "APP-1025",
        "issue_type": "bug",
        "assignee": "LT"
    }"#;
    let r_disabled = stack
        .events
        .ingest_raw_http_event(&src_a.id, &hdr_a, ticket_body_2, Some(1005.0))
        .unwrap();
    assert_eq!(r_disabled.dispatched_count, 0);
    assert_eq!(r_disabled.receipts[0].status, "skipped_disabled");

    // Weekly Friday 17:00 cron in Space A STILL fires cleanly!
    let fri = NaiveDate::from_ymd_opt(2026, 7, 3)
        .unwrap()
        .and_hms_opt(17, 0, 5)
        .unwrap();
    assert_eq!(stack.triggers.tick_due_schedules_at(fri).unwrap(), 1);

    // A276: Delete Space A -> incoming event for Space A is rejected with 0 runs, while Space B keeps working!
    stack
        .db
        .write_tx(|tx| {
            tx.execute("DELETE FROM spaces WHERE id = 'space_a'", [])?;
            Ok(())
        })
        .unwrap();
    let ticket_body_3 = br#"{"event_id":"JIRA-EVT-1026","event_type":"ticket.assigned","ticket_id":"APP-1026"}"#;
    let del_err = stack
        .events
        .ingest_raw_http_event(&src_a.id, &hdr_a, ticket_body_3, Some(1010.0))
        .expect_err("deleted space must reject inbound event");
    assert_eq!(del_err.code, "event.space_deleted");

    let rb2 = stack
        .events
        .ingest_raw_http_event(&src_b.id, &hdr_b, ticket_body_3, Some(1010.0))
        .expect("space B continues unaffected");
    assert_eq!(rb2.dispatched_count, 1);

    // Concurrent race dedup (`A13` / `A68`): 6 simultaneous deliveries of the same event -> EXACTLY 1 run!
    let race_body = r#"{"event_id":"JIRA-RACE-999","event_type":"ticket.assigned","ticket_id":"APP-999"}"#.as_bytes();
    let results: Vec<_> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for _ in 0..6 {
            let ev_svc = stack.events.clone();
            let sid = src_b.id.clone();
            let hdr = hdr_b.clone();
            handles.push(s.spawn(move || {
                ev_svc.ingest_raw_http_event(&sid, &hdr, race_body, Some(1020.0))
            }));
        }
        handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect()
    });
    let total_dispatched: usize = results.iter().map(|r| r.dispatched_count).sum();
    assert_eq!(
        total_dispatched, 1,
        "Concurrent duplicate delivery must dispatch AT MOST ONCE"
    );
}

// ============================================================================
// 3. A67, A68, A69: Token-Bucket Rate Limiting, Deterministic 0-LLM Filters & Concurrency Cap
// ============================================================================

#[tokio::test]
async fn a67_a68_a69_rate_limit_deterministic_zero_llm_filters_and_concurrency_cap() {
    let stack = setup_event_stack();
    seed_space_and_workspace(&stack.db, "space_default", "ws_1", "/tmp");
    stack
        .workflows
        .save_workflow(make_simple_wf("space_default", "wf_confirm_hold", true))
        .unwrap();

    // Source with strict channel/sender allowlist, burst=2, refill=60/min (1/sec), max_concurrent=1
    let src = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_default".to_string()),
            name: "研发白名单群".to_string(),
            platform: "webhook".to_string(),
            signing_secret: Some("sec_rl".to_string()),
            allowed_channels: vec!["grp_dev_only".to_string()],
            allowed_senders: vec!["alice".to_string(), "bob".to_string()],
            allowed_event_types: vec!["message.created".to_string()],
            rate_limit_capacity: Some(2),
            rate_limit_refill_per_min: Some(60.0),
            max_concurrent_runs: Some(1),
            ..Default::default()
        })
        .unwrap();

    stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_default".to_string()),
            source_id: src.id.clone(),
            name: "仅响应 [BUG] 前缀".to_string(),
            filter: EventFilterSpec {
                prefix: Some("[BUG]".to_string()),
                exclude_keywords: vec!["忽略".to_string()],
                ..Default::default()
            },
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_confirm_hold".to_string()),
            max_concurrent_runs: Some(1),
            ..Default::default()
        })
        .unwrap();

    let mut hdrs = HashMap::new();
    hdrs.insert("x-one-secret".to_string(), "sec_rl".to_string());

    // 1. Disallowed channel -> skipped_filter, 0 LLM calls, 0 runs
    let bad_ch = br#"{"event_id":"ev_bad_ch","event_type":"message.created","channel_id":"grp_random","sender_id":"alice","text":"[BUG] crash"}"#;
    let r_ch = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, bad_ch, Some(2000.0))
        .unwrap();
    assert_eq!(r_ch.dispatched_count, 0);
    assert_eq!(r_ch.llm_calls_made, 0);
    assert_eq!(
        r_ch.receipts[0].reason_code.as_deref(),
        Some("event.channel_not_allowed")
    );

    // 2. Excluded keyword -> skipped_filter, 0 LLM calls, 0 runs (consumes 2nd burst token)
    let excl = r#"{"event_id":"ev_excl","event_type":"message.created","channel_id":"grp_dev_only","sender_id":"alice","text":"[BUG] 测试忽略"}"#.as_bytes();
    let r_excl = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, excl, Some(2000.0))
        .unwrap();
    assert_eq!(r_excl.dispatched_count, 0);
    assert_eq!(r_excl.llm_calls_made, 0);
    assert_eq!(
        r_excl.receipts[0].reason_code.as_deref(),
        Some("event.filter_excluded_keyword")
    );

    // 3. 3rd event in same second -> Token Bucket EXHAUSTED (`rate_limited == true`, 0 LLM, 0 runs)!
    let storm = br#"{"event_id":"ev_storm","event_type":"message.created","channel_id":"grp_dev_only","sender_id":"alice","text":"[BUG] real issue"}"#;
    let r_storm = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, storm, Some(2000.0))
        .unwrap();
    assert!(r_storm.rate_limited);
    assert_eq!(r_storm.dispatched_count, 0);
    assert_eq!(r_storm.llm_calls_made, 0);
    assert_eq!(r_storm.receipts[0].status, "skipped_rate_limited");

    // 4. Advance clock by 2.0s (refills 2 tokens) -> retrying the previously 429'd `ev_storm` NOW succeeds!
    let r_ok1 = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, storm, Some(2002.0))
        .unwrap();
    assert!(!r_ok1.rate_limited);
    assert!(!r_ok1.deduplicated);
    assert_eq!(r_ok1.dispatched_count, 1);
    assert_eq!(r_ok1.llm_calls_made, 0);
    // Immediate retry of `ev_storm` after acceptance deduplicates cleanly!
    let r_ok1_dup = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, storm, Some(2002.5))
        .unwrap();
    assert!(r_ok1_dup.deduplicated);
    assert_eq!(r_ok1_dup.dispatched_count, 0);
    let run1_id = r_ok1.receipts[0].target_run_id.clone().unwrap();
    // Drive Run #1 until it pauses at Human confirmation (still active -> occupies the 1 concurrency slot!)
    let mut st = ExecutionStatus::Running;
    for _ in 0..20 {
        let snap = stack
            .engine
            .run_until_idle("space_default", &run1_id)
            .await
            .unwrap();
        st = snap.run.status;
        if st != ExecutionStatus::Running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(st, ExecutionStatus::Waiting);

    // 5. While Run #1 is active (`waiting`), a 2nd matching event hits `max_concurrent_runs = 1`!
    let valid_2 = r#"{"event_id":"ev_ok_2","event_type":"message.created","channel_id":"grp_dev_only","sender_id":"bob","text":"[BUG] 另一条工单"}"#.as_bytes();
    let r_cap = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, valid_2, Some(2003.0))
        .unwrap();
    assert_eq!(r_cap.dispatched_count, 0);
    assert_eq!(r_cap.receipts[0].status, "skipped_concurrency_cap");

    // 6. AiSemantic rule without verified toolless evaluator fails closed (0 LLM, 0 runs)
    let ai_src = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_default".to_string()),
            name: "AI 语义群".to_string(),
            platform: "webhook".to_string(),
            signing_secret: Some("sec_ai".to_string()),
            ..Default::default()
        })
        .unwrap();
    stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_default".to_string()),
            source_id: ai_src.id.clone(),
            name: "语义判断规则".to_string(),
            condition: EventTriggerCondition::AiSemantic {
                instruction: "有人明确指派 Bug 给我时触发".to_string(),
                target_user: Some("LT".to_string()),
                require_subject_ref: true,
                triage_identity_json: None,
            },
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_confirm_hold".to_string()),
            ..Default::default()
        })
        .unwrap();
    let mut ai_hdrs = HashMap::new();
    ai_hdrs.insert("x-one-secret".to_string(), "sec_ai".to_string());
    let r_ai = stack
        .events
        .ingest_raw_http_event(
            &ai_src.id,
            &ai_hdrs,
            r#"{"event_id":"ev_ai_1","text":"@LT 帮忙看看"}"#.as_bytes(),
            Some(2005.0),
        )
        .unwrap();
    assert_eq!(r_ai.dispatched_count, 0);
    assert_eq!(r_ai.llm_calls_made, 0);
    assert_eq!(r_ai.receipts[0].status, "pending_semantic_triage");
}

// ============================================================================
// 4. A70, A75, A98, A99: Local Directory Guard & Post-Confirmation Writeback
// ============================================================================

#[tokio::test]
async fn a70_a75_a98_a99_local_dir_guard_and_post_confirmation_writeback_lifecycle() {
    let stack = setup_event_stack();
    let tmp = tempfile::tempdir().unwrap();
    let real_proj_dir = tmp.path().join("repo_alpha");
    std::fs::create_dir_all(&real_proj_dir).unwrap();
    let missing_proj_dir = tmp.path().join("repo_deleted_on_disk");
    let ledger = tmp.path().join("writeback_ledger.jsonl");

    seed_space_and_workspace(
        &stack.db,
        "space_default",
        "ws_real",
        real_proj_dir.to_str().unwrap(),
    );
    seed_space_and_workspace(
        &stack.db,
        "space_default",
        "ws_missing",
        missing_proj_dir.to_str().unwrap(),
    );
    install_writeback_plugin(&stack.plugins, "space_default", &ledger);

    stack
        .workflows
        .save_workflow(make_simple_wf("space_default", "wf_bugfix", true))
        .unwrap();

    let src = stack
        .events
        .save_event_source(SaveEventSourceInput {
            space_id: Some("space_default".to_string()),
            name: "Jira 工单源".to_string(),
            platform: "ticket".to_string(),
            signing_secret: Some("jira_sec".to_string()),
            plugin_id: Some("jira.bridge".to_string()),
            ..Default::default()
        })
        .unwrap();

    // --- A99: Missing local project directory blocks execution cleanly with ZERO remote dispatch ---
    let bad_dir_rule = stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_default".to_string()),
            source_id: src.id.clone(),
            name: "目录缺失规则".to_string(),
            filter: EventFilterSpec {
                required_fields: BTreeMap::from([("project_key".to_string(), "GONE".to_string())]),
                ..Default::default()
            },
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_bugfix".to_string()),
            local_project_id: Some("ws_missing".to_string()),
            ..Default::default()
        })
        .unwrap();

    // --- A70 & A98: Real local project directory rule with post-confirmation writeback ---
    let good_rule = stack
        .events
        .save_event_rule(SaveEventRuleInput {
            space_id: Some("space_default".to_string()),
            source_id: src.id.clone(),
            name: "本机沙箱修复并回推".to_string(),
            filter: EventFilterSpec {
                required_fields: BTreeMap::from([("project_key".to_string(), "APP".to_string())]),
                ..Default::default()
            },
            action_kind: "workflow".to_string(),
            workflow_id: Some("wf_bugfix".to_string()),
            local_project_id: Some("ws_real".to_string()),
            writeback_plugin_id: Some("jira.bridge".to_string()),
            writeback_capability_id: Some("jira.bridge:post_ticket_comment".to_string()),
            writeback_target_channel: Some("jira:APP".to_string()),
            require_human_confirm_writeback: Some(true),
            ..Default::default()
        })
        .unwrap();

    let mut hdrs = HashMap::new();
    hdrs.insert("x-ticket-token".to_string(), "jira_sec".to_string());

    // A99 check: missing local dir event -> diagnostic receipt saved, 0 workflow runs started!
    let ev_missing = br#"{"event_id":"ev_gone_1","event_type":"ticket.assigned","ticket_id":"GONE-1","project_key":"GONE"}"#;
    let res_missing = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, ev_missing, Some(3000.0))
        .unwrap();
    assert_eq!(res_missing.dispatched_count, 0);
    let gone_rcpt = res_missing
        .receipts
        .iter()
        .find(|r| r.rule_id == bad_dir_rule.id)
        .unwrap();
    assert_eq!(gone_rcpt.status, "skipped_local_dir_missing");
    assert_eq!(
        gone_rcpt.reason_code.as_deref(),
        Some("event.local_project_inaccessible")
    );
    assert_eq!(
        stack
            .workflows
            .list_workflow_runs(Some("space_default"))
            .unwrap()
            .len(),
        0
    );

    // A70 & A98: Valid ticket event -> launches local workflow carrying D33 source context!
    let ev_ok = r#"{"event_id":"ev_app_1024","event_type":"ticket.assigned","ticket_id":"APP-1024","project_key":"APP","summary":"修复登录异常"}"#.as_bytes();
    let res_ok = stack
        .events
        .ingest_raw_http_event(&src.id, &hdrs, ev_ok, Some(3005.0))
        .unwrap();
    assert_eq!(res_ok.dispatched_count, 1);
    let ok_rcpt = res_ok
        .receipts
        .iter()
        .find(|r| r.rule_id == good_rule.id)
        .unwrap();
    assert_eq!(ok_rcpt.status, "dispatched");
    assert!(ok_rcpt.source_context_json.contains("APP-1024"));
    assert!(ok_rcpt
        .source_context_json
        .contains(real_proj_dir.to_str().unwrap()));

    // Prepare writeback draft after local fix -> 0 external messages sent before user confirm (`A75`)!
    let draft_v1 = stack
        .events
        .prepare_event_writeback(PrepareEventWritebackInput {
            space_id: Some("space_default".to_string()),
            receipt_id: ok_rcpt.receipt_id.clone(),
            draft_body: "已在本地沙箱修复登录超时并通过单元测试。".to_string(),
            ..Default::default()
        })
        .expect("prepare writeback draft");
    assert_eq!(draft_v1.status, "pending_confirm");
    assert_eq!(draft_v1.draft_revision, 1);
    assert_eq!(draft_v1.ticket_id.as_deref(), Some("APP-1024"));
    assert!(!ledger.exists(), "Zero external writes before human confirm");

    // A75: User edits draft body AND switches ticket target -> bumps to rev 2 with 0 external sends!
    let draft_v2 = stack
        .events
        .revise_event_writeback(ReviseEventWritebackInput {
            space_id: Some("space_default".to_string()),
            writeback_id: draft_v1.writeback_id.clone(),
            expected_draft_revision: 1,
            ticket_id: Some("APP-1024-FOLLOWUP".to_string()),
            target_channel_id: None,
            draft_body: "已修复登录超时（含边界回归测试，PR #88 已合并）。".to_string(),
        })
        .expect("revise writeback draft");
    assert_eq!(draft_v2.draft_revision, 2);
    assert_ne!(draft_v2.draft_target_key, draft_v1.draft_target_key);
    assert!(!ledger.exists(), "Revising draft must NOT send externally");

    // A75: Stale confirmation request targeting rev 1 or old target_key MUST be rejected (0 sends)!
    let stale_rev_err = stack
        .events
        .confirm_and_send_event_writeback(ConfirmEventWritebackInput {
            space_id: Some("space_default".to_string()),
            writeback_id: draft_v1.writeback_id.clone(),
            expected_draft_revision: 1,
            expected_target_key: Some(draft_v1.draft_target_key.clone()),
        })
        .await
        .expect_err("stale rev 1 confirm must fail");
    assert!(stale_rev_err
        .to_string()
        .contains("event.writeback_stale_draft"));

    let stale_key_err = stack
        .events
        .confirm_and_send_event_writeback(ConfirmEventWritebackInput {
            space_id: Some("space_default".to_string()),
            writeback_id: draft_v2.writeback_id.clone(),
            expected_draft_revision: 2,
            expected_target_key: Some(draft_v1.draft_target_key.clone()),
        })
        .await
        .expect_err("stale target_key confirm must fail");
    assert!(stale_key_err
        .to_string()
        .contains("event.writeback_stale_draft"));
    assert!(!ledger.exists(), "Rejected stale confirms must send 0 times");

    // A75 & A98: Confirming latest rev 2 sends ONCE via authorized Jira plugin; duplicate click is idempotent!
    let sent_1 = stack
        .events
        .confirm_and_send_event_writeback(ConfirmEventWritebackInput {
            space_id: Some("space_default".to_string()),
            writeback_id: draft_v2.writeback_id.clone(),
            expected_draft_revision: 2,
            expected_target_key: Some(draft_v2.draft_target_key.clone()),
        })
        .await
        .expect("confirm latest writeback");
    assert_eq!(sent_1.status, "confirmed_sent");
    assert_eq!(sent_1.external_receipt_id.as_deref(), Some("ext_comment_1"));

    let sent_2 = stack
        .events
        .confirm_and_send_event_writeback(ConfirmEventWritebackInput {
            space_id: Some("space_default".to_string()),
            writeback_id: draft_v2.writeback_id.clone(),
            expected_draft_revision: 2,
            expected_target_key: Some(draft_v2.draft_target_key.clone()),
        })
        .await
        .expect("duplicate confirm is idempotent");
    assert_eq!(sent_2.external_receipt_id, sent_1.external_receipt_id);

    // Ledger confirms EXACTLY ONE external comment sent with revised ticket & body!
    let entries: Vec<Value> = std::fs::read_to_string(&ledger)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["ticket_id"], "APP-1024-FOLLOWUP");
    assert!(entries[0]["body"]
        .as_str()
        .unwrap()
        .contains("PR #88"));
}
