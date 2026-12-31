//! Slice 2A-3 / P0-8 / P0-9 regression suite verifying:
//! 1. All 4 post-prompt broken-pipe / disguised-error / auth-fallback harnesses execute 0 cold retries
//!    under `strict_session_mode = true` and return `outcome_unknown = true` preserving observed IDs.
//! 2. `TurnControl` enforces single-use `SendPermit`, pre-send handshake rejection, and early cancellation
//!    with 0 prompt writes reaching the transport layer.

#[cfg(unix)]
mod unix_controlled_tests {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    use crate::domain::agent::Agent;
    use crate::domain::room::Room;
    use crate::domain::settings::ProviderUserConfig;
    use crate::execution::wire::Mode;
    use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
    use crate::infra::providers::acp_client::{run_acp_turn_with_config_controlled, AcpTurnConfig};
    use crate::infra::providers::adapter::{TurnAbortReason, TurnControl};
    use crate::infra::providers::claude_control::{
        run_claude_control_turn_controlled, ClaudeControlTurnConfig,
    };
    use crate::infra::providers::codex_app_server::{
        run_codex_app_server_turn_controlled, CodexAppServerTurnConfig,
    };
    use crate::infra::providers::process_runner::run_provider_turn_controlled;
    use crate::infra::providers::runtime_pool::{chat_slot_key, PersistentRuntimePool};
    use crate::infra::providers::LocalProviderContext;
    use crate::sessions::OpenedSession;

    fn write_exec_script(path: &std::path::Path, content: &str) {
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn turn_control_blocks_duplicate_send_and_pre_cancelled_tokens() {
        let cancel = CancellationToken::new();
        let ctrl = TurnControl::new("t1", "space_default", cancel.clone());
        let opened = OpenedSession {
            observed_mode: Mode::Fresh,
            provider_scope: "codex".to_string(),
            native_id: Some("thr_1".to_string()),
            source_native_id: None,
            handshake_ref: "test".to_string(),
            process: None,
            remote_job_id: None,
        };
        assert!(ctrl.authorize_prompt_send(opened.clone()).is_ok());
        assert!(ctrl.was_prompt_sent());
        assert_eq!(
            ctrl.authorize_prompt_send(opened.clone()),
            Err(TurnAbortReason::PermitAlreadyConsumed),
            "second send attempt on same TurnControl must be blocked"
        );

        let cancelled_tok = CancellationToken::new();
        cancelled_tok.cancel();
        let ctrl_cancelled = TurnControl::new("t2", "space_default", cancelled_tok);
        assert_eq!(
            ctrl_cancelled.authorize_prompt_send(opened),
            Err(TurnAbortReason::Cancelled)
        );
        assert!(!ctrl_cancelled.was_prompt_sent());
    }

    #[tokio::test]
    async fn codex_strict_disconnect_after_turn_start_never_cold_retries_and_preserves_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let trace_file = tmp.path().join("codex.trace");
        let mock = tmp.path().join("mock_codex.py");
        write_exec_script(
            &mock,
            &format!(
                r#"#!/usr/bin/env python3
import sys, os, json
TRACE = {trace:?}
def log(s):
    with open(TRACE, "a") as f:
        f.write(s + "\n")
def send(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()
log(f"SPAWN pid={{os.getpid()}}")
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    m = msg.get("method")
    p = msg.get("params") or {{}}
    log(f"METHOD {{m}}")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":mid,"result":{{"capabilities":{{}}}}}})
    elif m == "thread/start":
        send({{"jsonrpc":"2.0","id":mid,"result":{{"thread":{{"id":"thr_strict_1"}}}}}})
    elif m == "turn/start":
        txt = p["input"][0]["text"]
        if txt == "warm_ok":
            send({{"jsonrpc":"2.0","id":mid,"result":{{"turn":{{"id":"trn_1"}}}}}})
            send({{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"itemId":"i1","delta":"hello"}}}})
            send({{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"trn_1","status":"completed"}}}}}})
        elif txt == "crash_after_start":
            send({{"jsonrpc":"2.0","id":mid,"result":{{"turn":{{"id":"trn_crash_99"}}}}}})
            sys.exit(1)
"#,
                trace = trace_file.to_string_lossy()
            ),
        );

        let pool = Arc::new(PersistentRuntimePool::new());
        let slot = chat_slot_key("rm_c", "ag_c");

        // Turn 1 warms pool
        let ctrl1 = TurnControl::standalone("t_codex_1", "space_default");
        let r1 = run_codex_app_server_turn_controlled(
            CodexAppServerTurnConfig {
                exe: &mock,
                cwd: tmp.path(),
                prompt: "warm_ok",
                session_id: "",
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                images: &[],
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                preapprove_mcp_flag: false,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: Some(&pool),
                persistent_slot_key: Some(&slot),
                on_stream: None,
            },
            true,
            Some(&ctrl1),
        )
        .await;
        assert_eq!(r1.returncode, 0, "warm turn failed: {}", r1.error);
        assert_eq!(r1.session_id, "thr_strict_1");

        // Turn 2 crashes AFTER `turn/start` returns `turn.id = trn_crash_99` -> MUST NOT cold retry!
        let ctrl2 = TurnControl::standalone("t_codex_2", "space_default");
        let r2 = run_codex_app_server_turn_controlled(
            CodexAppServerTurnConfig {
                exe: &mock,
                cwd: tmp.path(),
                prompt: "crash_after_start",
                session_id: &r1.session_id,
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                images: &[],
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                preapprove_mcp_flag: false,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: Some(&pool),
                persistent_slot_key: Some(&slot),
                on_stream: None,
            },
            true,
            Some(&ctrl2),
        )
        .await;
        assert_ne!(r2.returncode, 0);
        assert!(r2.outcome_unknown, "post-turn/start EOF must set outcome_unknown");
        assert_eq!(r2.error_code, "provider.outcome_unknown");
        assert_eq!(r2.session_id, "thr_strict_1");
        assert_eq!(r2.native_turn_id, "trn_crash_99");

        let trace = std::fs::read_to_string(&trace_file).unwrap();
        assert_eq!(
            trace.lines().filter(|l| l.starts_with("SPAWN ")).count(),
            1,
            "strict mode must issue 0 cold retries after turn/start; trace:\n{trace}"
        );
        assert_eq!(
            trace.lines().filter(|l| *l == "METHOD turn/start").count(),
            2
        );
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn claude_strict_disconnect_after_user_write_never_cold_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let trace_file = tmp.path().join("claude.trace");
        let mock = tmp.path().join("mock_claude.py");
        write_exec_script(
            &mock,
            &format!(
                r#"#!/usr/bin/env python3
import sys, os, json
TRACE = {trace:?}
def log(s):
    with open(TRACE, "a") as f:
        f.write(s + "\n")
def send(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()
log(f"SPAWN pid={{os.getpid()}}")
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    t = msg.get("type")
    log(f"TYPE {{t}}")
    if t == "control_request":
        rid = msg.get("request_id")
        send({{"type":"control_response","response":{{"subtype":"success","request_id":rid,"response":{{}}}}}})
    elif t == "user":
        content = msg["message"]["content"]
        if content == "warm_ok":
            send({{"type":"system","subtype":"init","session_id":"cl_sess_1"}})
            send({{"type":"assistant","session_id":"cl_sess_1","message":{{"content":[{{"type":"text","text":"ok"}}]}}}})
            send({{"type":"result","subtype":"success","session_id":"cl_sess_1","result":"ok"}})
        elif content == "crash_after_user":
            sys.exit(1)
"#,
                trace = trace_file.to_string_lossy()
            ),
        );

        let pool = Arc::new(PersistentRuntimePool::new());
        let slot = chat_slot_key("rm_cl", "ag_cl");

        let ctrl1 = TurnControl::standalone("t_cl_1", "space_default");
        let r1 = run_claude_control_turn_controlled(
            ClaudeControlTurnConfig {
                exe: &mock,
                cwd: tmp.path(),
                prompt: "warm_ok",
                session_id: "",
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: Some(&pool),
                persistent_slot_key: Some(&slot),
                on_stream: None,
            },
            true,
            Some(&ctrl1),
        )
        .await;
        assert_eq!(r1.returncode, 0, "warm claude turn failed: {}", r1.error);

        let ctrl2 = TurnControl::standalone("t_cl_2", "space_default");
        let r2 = run_claude_control_turn_controlled(
            ClaudeControlTurnConfig {
                exe: &mock,
                cwd: tmp.path(),
                prompt: "crash_after_user",
                session_id: &r1.session_id,
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: Some(&pool),
                persistent_slot_key: Some(&slot),
                on_stream: None,
            },
            true,
            Some(&ctrl2),
        )
        .await;
        assert_ne!(r2.returncode, 0);
        assert!(r2.outcome_unknown, "post-user disconnect must mark outcome_unknown");
        assert_eq!(r2.error_code, "provider.outcome_unknown");

        let trace = std::fs::read_to_string(&trace_file).unwrap();
        assert_eq!(
            trace.lines().filter(|l| l.starts_with("SPAWN ")).count(),
            1,
            "strict mode must issue 0 cold retries after user write; trace:\n{trace}"
        );
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn acp_strict_disconnect_and_disguised_error_never_cold_retry_and_agy_never_falls_back_to_dash_p() {
        let tmp = tempfile::tempdir().unwrap();
        let trace_file = tmp.path().join("acp.trace");
        let mock = tmp.path().join("mock_agy_strict.py");
        write_exec_script(
            &mock,
            &format!(
                r#"#!/usr/bin/env python3
import sys, os, json
TRACE = {trace:?}
def log(s):
    with open(TRACE, "a") as f:
        f.write(s + "\n")
argv = sys.argv[1:]
if argv[:2] == ["server", "status"]:
    print("active")
    sys.exit(0)
if "-p" in argv:
    log("FALLBACK_DASH_P")
    print(json.dumps({{"type":"result","subtype":"success","result":"SHOULD_NOT_RUN"}}), flush=True)
    sys.exit(0)
log(f"SPAWN_ACP pid={{os.getpid()}}")
def send(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    m = msg.get("method")
    p = msg.get("params") or {{}}
    log(f"METHOD {{m}}")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":True}}}}}})
    elif m == "session/new":
        send({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"acp_s1"}}}})
    elif m == "session/prompt":
        txt = p["prompt"][0]["text"]
        if txt == "disguised_err":
            send({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp_s1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M557: model not found"}}}}}}}})
            send({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}})
        elif txt == "auth_err":
            send({{"jsonrpc":"2.0","id":mid,"error":{{"code":-32000,"message":"Authentication required"}}}})
        elif txt == "crash_prompt":
            sys.exit(1)
"#,
                trace = trace_file.to_string_lossy()
            ),
        );

        // 1. Disguised executor error under strict mode -> 0 retries, outcome_unknown = true.
        let ctrl_dis = TurnControl::standalone("t_acp_dis", "space_default");
        let r_dis = run_acp_turn_with_config_controlled(
            AcpTurnConfig {
                provider_id: "agy",
                exe: &mock,
                extra_args: &["acp".to_string(), "--stdio".to_string()],
                cwd: tmp.path(),
                prompt: "disguised_err",
                session_id: "",
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: None,
                persistent_slot_key: None,
                on_stream: None,
            },
            true,
            Some(&ctrl_dis),
        )
        .await;
        assert_ne!(r_dis.returncode, 0);
        assert!(r_dis.outcome_unknown);
        assert_eq!(r_dis.error_code, "provider.outcome_unknown");

        // 2. Crash after `session/prompt` under strict mode -> 0 retries, outcome_unknown = true.
        let ctrl_crash = TurnControl::standalone("t_acp_crash", "space_default");
        let r_crash = run_acp_turn_with_config_controlled(
            AcpTurnConfig {
                provider_id: "agy",
                exe: &mock,
                extra_args: &["acp".to_string(), "--stdio".to_string()],
                cwd: tmp.path(),
                prompt: "crash_prompt",
                session_id: "",
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: None,
                persistent_slot_key: None,
                on_stream: None,
            },
            true,
            Some(&ctrl_crash),
        )
        .await;
        assert_ne!(r_crash.returncode, 0);
        assert!(r_crash.outcome_unknown);
        assert_eq!(r_crash.error_code, "provider.outcome_unknown");

        // 3. Handshake rejection blocks `session/prompt` completely (0 writes!).
        let ctrl_rej = TurnControl::standalone("t_acp_rej", "space_default").with_session_handshake(
            Arc::new(|_opened| Err("handshake denied by test".to_string())),
        );
        let r_rej = run_acp_turn_with_config_controlled(
            AcpTurnConfig {
                provider_id: "agy",
                exe: &mock,
                extra_args: &["acp".to_string(), "--stdio".to_string()],
                cwd: tmp.path(),
                prompt: "crash_prompt",
                session_id: "",
                fork_from_session_id: "",
                model: "",
                effort: "",
                sandbox_mode: "readonly",
                timeout_secs: 10,
                extra_env: &[],
                platform_mcp: None,
                interaction_handler: None,
                interaction_ctx: None,
                runtime_pool: None,
                persistent_slot_key: None,
                on_stream: None,
            },
            true,
            Some(&ctrl_rej),
        )
        .await;
        assert_eq!(r_rej.error_code, "provider.session_unavailable");
        assert!(!ctrl_rej.was_prompt_sent());

        // 4. AgyAdapter controlled turn on ACP auth error MUST NOT silently fall back to `agy -p`!
        let mut cfgs = HashMap::new();
        cfgs.insert(
            "agy".to_string(),
            ProviderUserConfig {
                binary_path: mock.to_string_lossy().into_owned(),
                env: HashMap::new(),
            },
        );
        let local_ctx = LocalProviderContext {
            sidecar: BuiltinSidecarManager::new(crate::shared::paths::AppPaths::from_data_dir(
                tmp.path().to_path_buf(),
            )),
            runtime_dir: Some(tmp.path().to_path_buf()),
            ollama_base_url: String::new(),
            builtin_default_model: String::new(),
            acp_agents: Vec::new(),
            provider_configs: cfgs,
            json_schema: None,
            platform_mcp: None,
            interaction_handler: None,
            interaction_ctx: None,
            runtime_pool: None,
            persistent_slot_key: Some("slot:chat:r1:a1".to_string()),
        };
        let agent = Agent {
            id: "a1".to_string(),
            name: "Agy".to_string(),
            title: "dev".to_string(),
            personality: String::new(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            provider: "agy".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: tmp.path().to_string_lossy().into_owned(),
            sandbox_mode: "readonly".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
            ephemeral_order_id: String::new(),
            max_parallel_tasks: None,
            created_at: 0.0,
            updated_at: 0.0,
        };
        let room = Room {
            id: "r1".to_string(),
            name: "Test".to_string(),
            kind: "group".to_string(),
            chat_mode: "group".to_string(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            auto_relay: false,
            max_hops: 1,
            blackboard: String::new(),
            active_goal: String::new(),
            active_goal_since_msg_id: 0,
            user_nickname: String::new(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            avatar_url: String::new(),
            admin_enabled: false,
            admin_agent_id: String::new(),
            admin_agent: None,
            admin_provider: String::new(),
            admin_model: String::new(),
            admin_effort: String::new(),
            source_kind: String::new(),
            source_session_id: String::new(),
            space_id: "space_default".to_string(),
            workspace_id: String::new(),
            pinned: false,
            paused: false,
            last_read_msg_id: 0,
            unread_count: 0,
            dissolved_at: None,
            parent_room_id: String::new(),
            parent_msg_id: None,
            huddle_role_key: String::new(),
            huddle_lead_agent_id: String::new(),
            huddle_status: String::new(),
            huddle_context_scope: Default::default(),
            created_at: 0.0,
            updated_at: 0.0,
            members: Vec::new(),
            message_count: 0,
            last_message: None,
        };
        let ctrl_agy = TurnControl::standalone("t_agy_auth", "space_default");
        let r_agy = run_provider_turn_controlled(
            "agy",
            &agent,
            &room,
            "auth_err",
            "",
            "",
            &[],
            10,
            Some(&local_ctx),
            None,
            &ctrl_agy,
        )
        .await;
        assert_ne!(r_agy.returncode, 0);
        assert!(r_agy.error.to_ascii_lowercase().contains("authentication required"));

        let trace = std::fs::read_to_string(&trace_file).unwrap();
        assert_eq!(
            trace.lines().filter(|l| *l == "FALLBACK_DASH_P").count(),
            0,
            "controlled Agy turn MUST NEVER fall back to `agy -p`; trace:\n{trace}"
        );
        // Exactly 4 `session/new` opens across 4 cases (disguised_err, crash_prompt, handshake_rej,
        // agy auth_err; `probe_acp_stdio` only runs `initialize` without opening a session) -> 0 retries!
        assert_eq!(
            trace.lines().filter(|l| *l == "METHOD session/new").count(),
            4,
            "expected exactly 4 ACP session opens (0 retries); trace:\n{trace}"
        );
        // Only 3 `session/prompt` calls (handshake rejection sent 0 prompts!).
        assert_eq!(
            trace.lines().filter(|l| *l == "METHOD session/prompt").count(),
            3,
            "handshake rejection must transmit 0 session/prompt frames; trace:\n{trace}"
        );
    }
}
