mod buffer;
mod interactions;

use serde_json::{json, Value};
use std::any::Any;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::domain::provider::ProviderTurnResult;
use crate::domain::runtime_interaction::{
    ApprovalDecision, RuntimeInteractionContext, RuntimeInteractionHandler,
    RuntimeInteractionKind, RuntimeInteractionRequest, RuntimeInteractionResponse,
    RuntimePermissionMode,
};
use crate::execution::wire::Mode;
use crate::infra::mcp::PlatformMcpMount;
use crate::infra::process::{ManagedChild, ManagedStdin, ProcessStdio, ProcessTreeSpec};
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::cli_locator::{build_augmented_path, is_windows_cmd_shim};
use crate::infra::providers::runtime_pool::{
    compute_fingerprint, PersistentRuntimePool, PooledRuntime, RuntimeSlotMeta, StderrRing,
};
use crate::infra::providers::stdio_rpc::{
    append_raw_line, format_rpc_error, write_json_line, ActiveTimeoutBudget, BufferedLineStream,
    StdioReadErr,
};
use crate::infra::providers::{StreamCallback, StreamProgress};
use crate::sessions::OpenedSession;
use crate::shared::text::take_chars;

pub use buffer::{AppServerDelta, CodexAppServerBuffer};
pub use interactions::build_server_request_reply;

use interactions::{
    build_codex_interaction_request, codex_approval_policy, thread_sandbox_mode,
    translate_codex_interaction_response, turn_sandbox_policy,
};

/// Configuration for one isolated `codex app-server --listen stdio://` turn.
pub struct CodexAppServerTurnConfig<'a> {
    pub exe: &'a Path,
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub session_id: &'a str,
    pub fork_from_session_id: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub sandbox_mode: &'a str,
    pub images: &'a [String],
    pub timeout_secs: u64,
    pub extra_env: &'a [(String, String)],
    pub platform_mcp: Option<&'a PlatformMcpMount>,
    pub preapprove_mcp_flag: bool,
    pub interaction_handler: Option<&'a Arc<dyn RuntimeInteractionHandler>>,
    pub interaction_ctx: Option<&'a RuntimeInteractionContext>,
    pub runtime_pool: Option<&'a Arc<PersistentRuntimePool>>,
    pub persistent_slot_key: Option<&'a str>,
    pub on_stream: Option<StreamCallback>,
}

fn compute_codex_fingerprint(cfg: &CodexAppServerTurnConfig<'_>, args: &[String]) -> String {
    let mut owned: Vec<String> = Vec::new();
    owned.push("codex_app_server".to_string());
    owned.push(cfg.exe.to_string_lossy().into_owned());
    owned.push(cfg.cwd.to_string_lossy().into_owned());
    owned.push(cfg.sandbox_mode.to_string());
    owned.push(if cfg.interaction_handler.is_some() {
        "ih:1".to_string()
    } else {
        "ih:0".to_string()
    });
    owned.push(format!("args:{}", args.len()));
    for a in args {
        owned.push(a.clone());
    }
    let mut env_sorted: Vec<(&str, &str)> = cfg
        .extra_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    env_sorted.sort_unstable();
    owned.push(format!("env:{}", env_sorted.len()));
    for (k, v) in env_sorted {
        owned.push(format!("{k}={v}"));
    }
    if let Some(mcp) = cfg
        .platform_mcp
        .filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
    {
        owned.push("mcp:1".to_string());
        owned.push(mcp.server_name.clone());
        owned.push(mcp.url.clone());
        let mut tools: Vec<&str> = mcp.allowed_tools.iter().map(String::as_str).collect();
        tools.sort_unstable();
        owned.push(tools.join(","));
    } else {
        owned.push("mcp:0".to_string());
    }
    let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
    compute_fingerprint(&refs)
}

struct CodexPersistentRuntime {
    fingerprint: String,
    thread_id: String,
    child: ManagedChild,
    stdin: ManagedStdin,
    stream: BufferedLineStream,
    stderr: StderrRing,
    next_rpc_id: u64,
}

impl CodexPersistentRuntime {
    fn alloc_rpc_id(&mut self) -> u64 {
        if matches!(self.next_rpc_id, 21..=23) {
            self.next_rpc_id = 24;
        }
        let id = self.next_rpc_id;
        self.next_rpc_id += 1;
        id
    }
}

impl PooledRuntime for CodexPersistentRuntime {
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }

    fn runtime_kind(&self) -> &'static str {
        "codex_app_server"
    }

    fn provider_id(&self) -> &str {
        "codex"
    }

    fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    fn session_id(&self) -> &str {
        &self.thread_id
    }

    fn is_alive(&mut self) -> bool {
        !self.stream.eof && matches!(self.child.try_wait(), Ok(None))
    }

    fn shutdown_graceful(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let _ = teardown_codex_runtime(*self, true, false, Duration::from_millis(800)).await;
        })
    }
}

async fn teardown_codex_runtime(
    mut rt: CodexPersistentRuntime,
    unsubscribe: bool,
    force_kill: bool,
    wait_budget: Duration,
) -> (Option<i32>, String) {
    if unsubscribe && !force_kill && !rt.thread_id.is_empty() && !rt.stream.eof {
        let unsub_id = rt.alloc_rpc_id();
        let unsub_req = json!({
            "jsonrpc": "2.0",
            "id": unsub_id,
            "method": "thread/unsubscribe",
            "params": { "threadId": rt.thread_id }
        });
        if write_json_line(&mut rt.stdin, &unsub_req).await.is_ok() {
            let unsub_wait = async {
                while let Ok(Some(line)) = rt.stream.lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || !trimmed.starts_with('{') {
                        continue;
                    }
                    if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                        if msg.get("id").and_then(|v| v.as_u64()) == Some(unsub_id) {
                            break;
                        }
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_millis(400), unsub_wait).await;
        }
    }

    let _ = rt.stdin.shutdown().await;
    drop(rt.stdin);

    let exit_code = if force_kill {
        let _ = rt.child.terminate_tree(Duration::from_millis(150)).await;
        None
    } else {
        match tokio::time::timeout(wait_budget, rt.child.wait()).await {
            Ok(Ok(st)) => st.code(),
            _ => {
                let _ = rt.child.terminate_tree(Duration::from_millis(250)).await;
                None
            }
        }
    };
    let raw_stderr = rt.stderr.flush_after_exit(Duration::from_millis(400)).await;
    (exit_code, raw_stderr)
}

fn emit_stream_progress(
    buf: &CodexAppServerBuffer,
    delta: AppServerDelta,
    on_stream: &Option<StreamCallback>,
) {
    let Some(cb) = on_stream else {
        return;
    };
    if !delta.step_updates.is_empty() {
        for step in delta.step_updates {
            cb(StreamProgress {
                text: buf.current_text.clone(),
                thinking: buf.thinking_text.clone(),
                activity: buf.activity.clone(),
                step_update: Some(step),
                session_id: None,
            });
        }
    } else if delta.changed {
        cb(StreamProgress {
            text: buf.current_text.clone(),
            thinking: buf.thinking_text.clone(),
            activity: buf.activity.clone(),
            step_update: None,
            session_id: None,
        });
    }
}

/// Await a human response from `RuntimeInteractionHandler` while concurrently monitoring
/// child stdout so subprocess crashes (EOF) or Codex `serverRequest/resolved` notifications
/// immediately drop the pending Future (triggering RAII card cleanup) with zero timeout drift.
async fn await_codex_interaction(
    handler: &Arc<dyn RuntimeInteractionHandler>,
    ui_req: RuntimeInteractionRequest,
    req_id: &Value,
    stream: &mut BufferedLineStream,
    raw_stdout: &mut String,
    buf: &mut CodexAppServerBuffer,
    on_stream: &Option<StreamCallback>,
) -> Result<Option<RuntimeInteractionResponse>, String> {
    if stream.eof {
        return Ok(None);
    }
    let mut pending_fut = handler.request(ui_req);
    loop {
        tokio::select! {
            resp = &mut pending_fut => {
                return Ok(Some(resp));
            }
            line_res = stream.lines.next_line() => {
                match line_res {
                    Ok(Some(next_line)) => {
                        append_raw_line(raw_stdout, &next_line);
                        let trimmed = next_line.trim();
                        if trimmed.is_empty() || !trimmed.starts_with('{') {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                            let has_id = msg.get("id").is_some_and(|v| !v.is_null());
                            let method_opt = msg.get("method").and_then(|v| v.as_str());
                            if !has_id {
                                if let Some(method) = method_opt {
                                    let params = msg.get("params").unwrap_or(&Value::Null);
                                    if method == "serverRequest/resolved"
                                        && params.get("requestId") == Some(req_id)
                                    {
                                        // Server cancelled/resolved this request — drop pending_fut so RAII removes the UI card.
                                        return Ok(None);
                                    }
                                    let delta = buf.apply_notification(method, params);
                                    emit_stream_progress(buf, delta, on_stream);
                                    if buf.turn_completed {
                                        return Ok(None);
                                    }
                                    continue;
                                }
                            }
                        }
                        stream.queued.push_back(next_line);
                    }
                    Ok(None) => {
                        stream.eof = true;
                        // Subprocess exited/crashed — drop pending_fut so RAII removes the UI card immediately.
                        return Ok(None);
                    }
                    Err(e) => {
                        return Err(e.to_string());
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn process_incoming_line(
    trimmed: &str,
    stream: &mut BufferedLineStream,
    raw_stdout: &mut String,
    stdin: &mut ManagedStdin,
    sandbox_mode: &str,
    platform_mcp: Option<&PlatformMcpMount>,
    interaction_handler: Option<&Arc<dyn RuntimeInteractionHandler>>,
    interaction_ctx: Option<&RuntimeInteractionContext>,
    buf: &mut CodexAppServerBuffer,
    on_stream: &Option<StreamCallback>,
    expected_id: Option<u64>,
) -> Result<Option<Value>, String> {
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return Ok(None);
    }
    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
        return Ok(None);
    };

    let has_id = msg.get("id").is_some_and(|v| !v.is_null());
    let method_opt = msg.get("method").and_then(|v| v.as_str());

    if has_id && method_opt.is_none() {
        if let Some(target) = expected_id {
            let id_matches = msg
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|id| id == target)
                .unwrap_or(false);
            if id_matches {
                if let Some(err) = msg.get("error") {
                    return Err(format_rpc_error("Codex app-server", err));
                }
                return Ok(Some(msg.get("result").cloned().unwrap_or(Value::Null)));
            }
        }
        return Ok(None);
    }

    if let Some(method) = method_opt {
        if has_id {
            let req_id = msg.get("id").cloned().unwrap_or(Value::Null);
            let params = msg.get("params").unwrap_or(&Value::Null);
            let mode = RuntimePermissionMode::from_str_lossy(sandbox_mode);
            let is_one_platform_mcp = method == "mcpServer/elicitation/request"
                && platform_mcp.is_some_and(|m| {
                    params
                        .get("serverName")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case(&m.server_name))
                });
            let is_user_input = method == "item/tool/requestUserInput";
            let should_prompt = !is_one_platform_mcp
                && interaction_handler.is_some()
                && (is_user_input
                    || matches!(
                        mode,
                        RuntimePermissionMode::Supervised
                            | RuntimePermissionMode::SandboxAskEscalation
                    ));

            let reply_opt: Option<Value> = if is_one_platform_mcp {
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "action": "accept", "content": {} }
                }))
            } else if should_prompt {
                if let (Some(handler), Some(ui_req)) = (
                    interaction_handler,
                    build_codex_interaction_request(method, params, buf, interaction_ctx),
                ) {
                    let is_req_user_input = ui_req.kind == RuntimeInteractionKind::UserInput;
                    match await_codex_interaction(
                        handler,
                        ui_req,
                        &req_id,
                        stream,
                        raw_stdout,
                        buf,
                        on_stream,
                    )
                    .await?
                    {
                        Some(resp) => {
                            if resp.decision == ApprovalDecision::Deny && !is_req_user_input {
                                buf.push_denied(format!("user_declined: {method}"));
                            }
                            Some(translate_codex_interaction_response(
                                method, req_id, params, &resp,
                            ))
                        }
                        None => None,
                    }
                } else {
                    Some(build_server_request_reply(method, req_id, sandbox_mode))
                }
            } else {
                if mode != RuntimePermissionMode::FullAuto
                    && matches!(
                        method,
                        "item/commandExecution/requestApproval"
                            | "item/fileChange/requestApproval"
                            | "execCommandApproval"
                            | "applyPatchApproval"
                    )
                {
                    buf.push_denied(format!("approval_declined: {method}"));
                }
                Some(build_server_request_reply(method, req_id, sandbox_mode))
            };
            if let Some(reply) = reply_opt {
                let _ = write_json_line(stdin, &reply).await;
            }
        } else {
            let params = msg.get("params").unwrap_or(&Value::Null);
            let delta = buf.apply_notification(method, params);
            emit_stream_progress(buf, delta, on_stream);
        }
    }

    Ok(None)
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_rpc_response(
    stream: &mut BufferedLineStream,
    budget: &mut ActiveTimeoutBudget,
    stdin: &mut ManagedStdin,
    expected_id: u64,
    sandbox_mode: &str,
    platform_mcp: Option<&PlatformMcpMount>,
    interaction_handler: Option<&Arc<dyn RuntimeInteractionHandler>>,
    interaction_ctx: Option<&RuntimeInteractionContext>,
    raw_stdout: &mut String,
    buf: &mut CodexAppServerBuffer,
    on_stream: &Option<StreamCallback>,
) -> Result<Value, StdioReadErr> {
    while let Some(line) = stream.next_line(budget, raw_stdout).await? {
        if let Some(res) = process_incoming_line(
            line.trim(),
            stream,
            raw_stdout,
            stdin,
            sandbox_mode,
            platform_mcp,
            interaction_handler,
            interaction_ctx,
            buf,
            on_stream,
            Some(expected_id),
        )
        .await
        .map_err(StdioReadErr::Io)?
        {
            return Ok(res);
        }
    }
    Err(StdioReadErr::Io(format!(
        "Codex app-server closed stdout before responding to request #{expected_id}"
    )))
}

fn is_active_writer_conflict(err: &str) -> bool {
    err.to_ascii_lowercase()
        .contains("already has an active writer")
}

/// Execute one complete Codex turn over `codex app-server --listen stdio://`, yielding
/// real-time token-by-token text deltas, live reasoning summaries, structured `ExecutionStep`
/// updates, and persistent subprocess pooling across consecutive chat turns.
pub async fn run_codex_app_server_turn(cfg: CodexAppServerTurnConfig<'_>) -> ProviderTurnResult {
    run_codex_app_server_turn_controlled(cfg, false, None).await
}

/// Controlled Codex App-Server execution enforcing P0-8 strict session verification,
/// single-use `SendPermit` gating, cooperative `CancellationToken`, and zero post-`turn/start`
/// blind cold retries.
pub async fn run_codex_app_server_turn_controlled(
    cfg: CodexAppServerTurnConfig<'_>,
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> ProviderTurnResult {
    let effective_strict =
        strict_session_mode || control.is_some_and(|c| c.strict_session_mode);
    let (first_res, warm_pipe_failed) =
        run_codex_app_server_turn_once(&cfg, true, effective_strict, control).await;
    if warm_pipe_failed && !effective_strict && !first_res.outcome_unknown {
        tracing::warn!(
            "[codex_app_server] warm pooled runtime failed on slot={:?}; cold-retrying once",
            cfg.persistent_slot_key
        );
        let (retry_res, _) =
            run_codex_app_server_turn_once(&cfg, false, effective_strict, control).await;
        return retry_res;
    }
    first_res
}

async fn run_codex_app_server_turn_once(
    cfg: &CodexAppServerTurnConfig<'_>,
    allow_warm: bool,
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> (ProviderTurnResult, bool) {
    let cwd_str = cfg.cwd.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec![
        "app-server".to_string(),
        "--listen".to_string(),
        "stdio://".to_string(),
    ];
    if let Some(mcp) = cfg
        .platform_mcp
        .filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
    {
        let escaped = mcp.url.replace('\\', "\\\\").replace('"', "\\\"");
        args.push("-c".to_string());
        args.push(format!("mcp_servers.{}.url=\"{escaped}\"", mcp.server_name));
        if cfg.preapprove_mcp_flag {
            args.push("-c".to_string());
            args.push(format!(
                "mcp_servers.{}.default_tools_approval_mode=\"approve\"",
                mcp.server_name
            ));
        }
    }

    let pool_slot = cfg.runtime_pool.zip(
        cfg.persistent_slot_key
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    );
    let fingerprint = compute_codex_fingerprint(cfg, &args);
    let perm_mode = RuntimePermissionMode::from_str_lossy(cfg.sandbox_mode);
    let sandbox_str = thread_sandbox_mode(perm_mode);
    let (approval_policy_str, approvals_reviewer_opt) =
        codex_approval_policy(perm_mode, cfg.interaction_handler.is_some());
    let mut budget =
        ActiveTimeoutBudget::with_cancel(cfg.timeout_secs, control.map(|c| c.cancel.clone()));
    let mut raw_stdout = String::new();
    let mut buf = CodexAppServerBuffer::new(cfg.session_id);

    if control.is_some_and(TurnControl::is_cancelled) {
        return (
            ProviderTurnResult::coded_error(
                cfg.session_id,
                130,
                "provider.cancelled",
                json!({ "provider": "codex" }),
                "Codex turn cancelled before launch",
            ),
            false,
        );
    }

    let warm_rt = if allow_warm {
        pool_slot.and_then(|(pool, slot)| {
            pool.checkout::<CodexPersistentRuntime>(slot, &fingerprint, cfg.session_id)
        })
    } else {
        None
    };

    let (mut rt, was_warm) = if let Some(warm) = warm_rt {
        warm.stderr.clear();
        buf.thread_id = warm.thread_id.clone();
        (*warm, true)
    } else {
        let mut spec = if is_windows_cmd_shim(cfg.exe) {
            let mut s = ProcessTreeSpec::new("cmd.exe");
            s.args.push("/C".to_string());
            s.args.push(cfg.exe.to_string_lossy().into_owned());
            s
        } else {
            ProcessTreeSpec::new(cfg.exe)
        };
        spec = spec
            .args(args)
            .cwd(cfg.cwd)
            .env("PATH", build_augmented_path())
            .envs(cfg.extra_env.iter().cloned())
            .stdin(ProcessStdio::Piped)
            .stdout(ProcessStdio::Piped)
            .stderr(ProcessStdio::Piped);

        let mut child = match ManagedChild::spawn(spec) {
            Ok(c) => c,
            Err(err) => {
                return (
                    ProviderTurnResult {
                        session_id: cfg.session_id.to_string(),
                        returncode: 1,
                        error: format!("Failed to spawn `codex app-server`: {err}"),
                        ..Default::default()
                    },
                    false,
                );
            }
        };

        let Some(stdin) = child.take_stdin() else {
            let _ = child.terminate_tree(Duration::from_millis(150)).await;
            return (
                ProviderTurnResult {
                    session_id: cfg.session_id.to_string(),
                    returncode: 1,
                    error: "Failed to open codex app-server stdin pipe".to_string(),
                    ..Default::default()
                },
                false,
            );
        };
        let Some(stdout) = child.take_stdout() else {
            let _ = child.terminate_tree(Duration::from_millis(150)).await;
            return (
                ProviderTurnResult {
                    session_id: cfg.session_id.to_string(),
                    returncode: 1,
                    error: "Failed to open codex app-server stdout pipe".to_string(),
                    ..Default::default()
                },
                false,
            );
        };
        let stderr = match child.take_stderr() {
            Some(pipe) => StderrRing::spawn(pipe),
            None => StderrRing::default(),
        };

        let mut rt = CodexPersistentRuntime {
            fingerprint,
            thread_id: cfg.session_id.to_string(),
            child,
            stdin,
            stream: BufferedLineStream::new(BufReader::new(stdout).lines()),
            stderr,
            next_rpc_id: 3,
        };

        let is_fork = cfg.session_id.is_empty() && !cfg.fork_from_session_id.is_empty();
        let init_outcome = async {
            // 1. JSON-RPC handshake (`initialize` -> `initialized`)
            let init_req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "one",
                        "title": "One",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            });
            write_json_line(&mut rt.stdin, &init_req)
                .await
                .map_err(StdioReadErr::Io)?;
            let _ = wait_for_rpc_response(
                &mut rt.stream,
                &mut budget,
                &mut rt.stdin,
                1,
                cfg.sandbox_mode,
                cfg.platform_mcp,
                cfg.interaction_handler,
                cfg.interaction_ctx,
                &mut raw_stdout,
                &mut buf,
                &cfg.on_stream,
            )
            .await?;

            let initialized_notif = json!({
                "jsonrpc": "2.0",
                "method": "initialized"
            });
            write_json_line(&mut rt.stdin, &initialized_notif)
                .await
                .map_err(StdioReadErr::Io)?;

            // 2. Open, resume, or fork thread
            let mut thread_params = serde_json::Map::new();
            thread_params.insert("cwd".to_string(), json!(cwd_str));
            thread_params.insert("sandbox".to_string(), json!(sandbox_str));
            thread_params.insert("approvalPolicy".to_string(), json!(approval_policy_str));
            if let Some(reviewer) = approvals_reviewer_opt {
                thread_params.insert("approvalsReviewer".to_string(), json!(reviewer));
            }
            if !cfg.model.is_empty() {
                thread_params.insert("model".to_string(), json!(cfg.model));
            }

            let thread_method = if !cfg.session_id.is_empty() {
                thread_params.insert("threadId".to_string(), json!(cfg.session_id));
                "thread/resume"
            } else if is_fork {
                thread_params.insert("threadId".to_string(), json!(cfg.fork_from_session_id));
                "thread/fork"
            } else {
                "thread/start"
            };

            let thread_req = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": thread_method,
                "params": Value::Object(thread_params.clone())
            });
            write_json_line(&mut rt.stdin, &thread_req)
                .await
                .map_err(StdioReadErr::Io)?;
            let thread_res = match wait_for_rpc_response(
                &mut rt.stream,
                &mut budget,
                &mut rt.stdin,
                2,
                cfg.sandbox_mode,
                cfg.platform_mcp,
                cfg.interaction_handler,
                cfg.interaction_ctx,
                &mut raw_stdout,
                &mut buf,
                &cfg.on_stream,
            )
            .await
            {
                Ok(res) => res,
                Err(StdioReadErr::Io(err))
                    if !strict_session_mode
                        && thread_method == "thread/resume"
                        && is_active_writer_conflict(&err) =>
                {
                    tokio::time::sleep(Duration::from_millis(450)).await;
                    let retry_req = json!({
                        "jsonrpc": "2.0",
                        "id": 21,
                        "method": "thread/resume",
                        "params": Value::Object(thread_params.clone())
                    });
                    write_json_line(&mut rt.stdin, &retry_req)
                        .await
                        .map_err(StdioReadErr::Io)?;
                    match wait_for_rpc_response(
                        &mut rt.stream,
                        &mut budget,
                        &mut rt.stdin,
                        21,
                        cfg.sandbox_mode,
                        cfg.platform_mcp,
                        cfg.interaction_handler,
                        cfg.interaction_ctx,
                        &mut raw_stdout,
                        &mut buf,
                        &cfg.on_stream,
                    )
                    .await
                    {
                        Ok(res) => res,
                        Err(StdioReadErr::Io(retry_err))
                            if is_active_writer_conflict(&retry_err) =>
                        {
                            tracing::warn!(
                                "Codex thread {} still has an active writer after retry; auto-forking to preserve history",
                                cfg.session_id
                            );
                            let fork_req = json!({
                                "jsonrpc": "2.0",
                                "id": 22,
                                "method": "thread/fork",
                                "params": Value::Object(thread_params)
                            });
                            write_json_line(&mut rt.stdin, &fork_req)
                                .await
                                .map_err(StdioReadErr::Io)?;
                            wait_for_rpc_response(
                                &mut rt.stream,
                                &mut budget,
                                &mut rt.stdin,
                                22,
                                cfg.sandbox_mode,
                                cfg.platform_mcp,
                                cfg.interaction_handler,
                                cfg.interaction_ctx,
                                &mut raw_stdout,
                                &mut buf,
                                &cfg.on_stream,
                            )
                            .await?
                        }
                        Err(other) => return Err(other),
                    }
                }
                Err(StdioReadErr::Io(err))
                    if !strict_session_mode
                        && !rt.stream.eof
                        && (thread_method == "thread/fork"
                            || (thread_method == "thread/resume"
                                && (err.to_ascii_lowercase().contains("not found")
                                    || err.to_ascii_lowercase().contains("no such")
                                    || err.to_ascii_lowercase().contains("does not exist")))) =>
                {
                    tracing::warn!(
                        "Codex {} failed ({}); falling back to fresh thread/start",
                        thread_method,
                        err
                    );
                    let mut fresh_params = thread_params;
                    fresh_params.remove("threadId");
                    let start_req = json!({
                        "jsonrpc": "2.0",
                        "id": 23,
                        "method": "thread/start",
                        "params": Value::Object(fresh_params)
                    });
                    write_json_line(&mut rt.stdin, &start_req)
                        .await
                        .map_err(StdioReadErr::Io)?;
                    wait_for_rpc_response(
                        &mut rt.stream,
                        &mut budget,
                        &mut rt.stdin,
                        23,
                        cfg.sandbox_mode,
                        cfg.platform_mcp,
                        cfg.interaction_handler,
                        cfg.interaction_ctx,
                        &mut raw_stdout,
                        &mut buf,
                        &cfg.on_stream,
                    )
                    .await?
                }
                Err(other) => return Err(other),
            };

            if let Some(tid) = thread_res
                .get("thread")
                .and_then(|t| t.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                buf.thread_id = tid.to_string();
                rt.thread_id = tid.to_string();
            }
            if buf.thread_id.is_empty() {
                return Err(StdioReadErr::Io(
                    "Codex app-server did not return a thread.id".to_string(),
                ));
            }
            if strict_session_mode {
                if !cfg.session_id.trim().is_empty() && buf.thread_id != cfg.session_id.trim() {
                    return Err(StdioReadErr::Io(format!(
                        "Codex thread/resume returned mismatched thread_id `{}` (expected `{}`)",
                        buf.thread_id,
                        cfg.session_id.trim()
                    )));
                }
                if is_fork && buf.thread_id == cfg.fork_from_session_id.trim() {
                    return Err(StdioReadErr::Io(format!(
                        "Codex thread/fork returned source thread_id `{}`; refusing to overwrite source session",
                        buf.thread_id
                    )));
                }
            }
            Ok::<(), StdioReadErr>(())
        }
        .await;

        if let Err(err) = init_outcome {
            let (_, raw_stderr) =
                teardown_codex_runtime(rt, false, true, Duration::from_millis(400)).await;
            let final_sid = if !buf.thread_id.is_empty() {
                buf.thread_id.clone()
            } else {
                cfg.session_id.to_string()
            };
            return match err {
                StdioReadErr::Cancelled => (
                    ProviderTurnResult {
                        text: buf.best_text(),
                        thinking: buf.thinking_text.trim().to_string(),
                        session_id: final_sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: 130,
                        error: "CLI `codex` cancelled during handshake".to_string(),
                        error_code: "provider.cancelled".to_string(),
                        error_params: json!({ "provider": "codex" }),
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        ..Default::default()
                    },
                    false,
                ),
                StdioReadErr::TimedOut => (
                    ProviderTurnResult {
                        text: buf.best_text(),
                        thinking: buf.thinking_text.trim().to_string(),
                        session_id: final_sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: 124,
                        error: format!("CLI `codex` timed out after {}s", cfg.timeout_secs),
                        error_code: "provider.cli_timeout".to_string(),
                        error_params: json!({ "provider": "codex", "seconds": cfg.timeout_secs }),
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        ..Default::default()
                    },
                    false,
                ),
                StdioReadErr::Io(err_msg) => (
                    ProviderTurnResult {
                        text: buf.best_text(),
                        thinking: buf.thinking_text.trim().to_string(),
                        session_id: final_sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: 1,
                        error: err_msg,
                        error_code: if strict_session_mode {
                            "provider.session_unavailable".to_string()
                        } else {
                            String::new()
                        },
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        ..Default::default()
                    },
                    false,
                ),
            };
        }

        (rt, false)
    };

    // P0-8: Verify opened thread identity, cancellation, and consume single-use SendPermit BEFORE `turn/start`.
    if let Some(ctrl) = control {
        let observed_mode = if !cfg.session_id.trim().is_empty() {
            Mode::Resume
        } else if !cfg.fork_from_session_id.trim().is_empty() {
            Mode::Fork
        } else {
            Mode::Fresh
        };
        let opened = OpenedSession {
            observed_mode,
            provider_scope: "codex".to_string(),
            native_id: (!buf.thread_id.is_empty()).then(|| buf.thread_id.clone()),
            source_native_id: (!cfg.fork_from_session_id.trim().is_empty())
                .then(|| cfg.fork_from_session_id.trim().to_string()),
            handshake_ref: format!(
                "codex:{}:{}",
                if was_warm { "warm" } else { "cold" },
                buf.thread_id
            ),
            process: Some(rt.child.process_identity()),
            remote_job_id: None,
        };
        if let Err(abort) = ctrl.authorize_prompt_send(opened) {
            let _ = teardown_codex_runtime(rt, !was_warm, true, Duration::from_millis(250)).await;
            return (abort.into_turn_result(&buf.thread_id), false);
        }
    }

    // 3. Start turn with text + optional local images and stream until `turn/completed`
    let mut prompt_written = false;
    let outcome = async {
        let mut input_items: Vec<Value> = vec![json!({
            "type": "text",
            "text": cfg.prompt
        })];
        for img in cfg.images {
            if !img.trim().is_empty() {
                input_items.push(json!({
                    "type": "localImage",
                    "path": img
                }));
            }
        }

        let mut turn_params = serde_json::Map::new();
        turn_params.insert("threadId".to_string(), json!(buf.thread_id));
        turn_params.insert("input".to_string(), Value::Array(input_items));
        turn_params.insert("cwd".to_string(), json!(cwd_str));
        turn_params.insert("approvalPolicy".to_string(), json!(approval_policy_str));
        if let Some(reviewer) = approvals_reviewer_opt {
            turn_params.insert("approvalsReviewer".to_string(), json!(reviewer));
        }
        if let Some(policy) = turn_sandbox_policy(perm_mode) {
            turn_params.insert("sandboxPolicy".to_string(), policy);
        }
        if !cfg.model.is_empty() {
            turn_params.insert("model".to_string(), json!(cfg.model));
        }
        if !cfg.effort.is_empty() {
            turn_params.insert("effort".to_string(), json!(cfg.effort));
        }

        let turn_rpc_id = rt.alloc_rpc_id();
        let turn_req = json!({
            "jsonrpc": "2.0",
            "id": turn_rpc_id,
            "method": "turn/start",
            "params": Value::Object(turn_params)
        });
        prompt_written = true;
        write_json_line(&mut rt.stdin, &turn_req)
            .await
            .map_err(StdioReadErr::Io)?;
        let turn_start_res = wait_for_rpc_response(
            &mut rt.stream,
            &mut budget,
            &mut rt.stdin,
            turn_rpc_id,
            cfg.sandbox_mode,
            cfg.platform_mcp,
            cfg.interaction_handler,
            cfg.interaction_ctx,
            &mut raw_stdout,
            &mut buf,
            &cfg.on_stream,
        )
        .await?;
        if let Some(tid) = turn_start_res
            .get("turn")
            .and_then(|t| t.get("id"))
            .or_else(|| turn_start_res.get("turnId"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            buf.native_turn_id = tid.to_string();
        }

        // Persist the live thread ID immediately once `turn/start` is acknowledged so an
        // interruption on Turn 1 can still resume the exact Codex thread.
        if !was_warm && !buf.thread_id.is_empty() && buf.thread_id != cfg.session_id.trim() {
            if let Some(ref cb) = cfg.on_stream {
                cb(StreamProgress {
                    session_id: Some(buf.thread_id.clone()),
                    ..Default::default()
                });
            }
        }

        // 4. Stream live deltas & steps until `turn/completed` (or stdout EOF)
        while !buf.turn_completed {
            let Some(line) = rt.stream.next_line(&mut budget, &mut raw_stdout).await? else {
                break;
            };
            let _ = process_incoming_line(
                line.trim(),
                &mut rt.stream,
                &mut raw_stdout,
                &mut rt.stdin,
                cfg.sandbox_mode,
                cfg.platform_mcp,
                cfg.interaction_handler,
                cfg.interaction_ctx,
                &mut buf,
                &cfg.on_stream,
                None,
            )
            .await
            .map_err(StdioReadErr::Io)?;
        }

        Ok::<(), StdioReadErr>(())
    }
    .await;

    let final_sid = if !buf.thread_id.is_empty() {
        buf.thread_id.clone()
    } else {
        cfg.session_id.to_string()
    };
    let text = buf.best_text();
    let thinking = buf.thinking_text.trim().to_string();

    match outcome {
        Err(StdioReadErr::Cancelled) => {
            if !buf.native_turn_id.is_empty() && !buf.thread_id.is_empty() {
                let int_id = rt.alloc_rpc_id();
                let int_req = json!({
                    "jsonrpc": "2.0",
                    "id": int_id,
                    "method": "turn/interrupt",
                    "params": { "threadId": buf.thread_id, "turnId": buf.native_turn_id }
                });
                let _ = write_json_line(&mut rt.stdin, &int_req).await;
            }
            let (_, raw_stderr) =
                teardown_codex_runtime(rt, false, true, Duration::from_millis(300)).await;
            (
                ProviderTurnResult {
                    text,
                    thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 130,
                    error: "CLI `codex` turn cancelled".to_string(),
                    error_code: "provider.cancelled".to_string(),
                    error_params: json!({ "provider": "codex" }),
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    usage: buf.usage,
                    outcome_unknown: prompt_written,
                    native_turn_id: buf.native_turn_id,
                },
                false,
            )
        }
        Err(StdioReadErr::TimedOut) => {
            let (_, raw_stderr) =
                teardown_codex_runtime(rt, false, true, Duration::from_millis(500)).await;
            (
                ProviderTurnResult {
                    text,
                    thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 124,
                    error: format!("CLI `codex` timed out after {}s", cfg.timeout_secs),
                    error_code: "provider.cli_timeout".to_string(),
                    error_params: json!({ "provider": "codex", "seconds": cfg.timeout_secs }),
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    usage: buf.usage,
                    outcome_unknown: prompt_written,
                    native_turn_id: buf.native_turn_id,
                },
                false,
            )
        }
        Err(StdioReadErr::Io(err_msg)) => {
            let (_, raw_stderr) =
                teardown_codex_runtime(rt, false, true, Duration::from_millis(500)).await;
            // P0-8: Once `turn/start` has been written in strict mode, NEVER blind cold-retry;
            // report `outcome_unknown = true` preserving `session_id` and `native_turn_id`.
            let retry_warm = !strict_session_mode && was_warm && text.is_empty();
            (
                ProviderTurnResult {
                    text,
                    thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 1,
                    error: err_msg,
                    error_code: if prompt_written && strict_session_mode {
                        "provider.outcome_unknown".to_string()
                    } else {
                        String::new()
                    },
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    outcome_unknown: prompt_written && strict_session_mode,
                    native_turn_id: buf.native_turn_id,
                    ..Default::default()
                },
                retry_warm,
            )
        }
        Ok(()) => {
            if buf.turn_status == "failed" && text.is_empty() {
                let (_, raw_stderr) =
                    teardown_codex_runtime(rt, true, false, Duration::from_millis(2000)).await;
                let err = if !buf.turn_error.is_empty() {
                    buf.turn_error
                } else if !raw_stderr.trim().is_empty() {
                    take_chars(raw_stderr.trim(), 600)
                } else {
                    "Codex app-server turn failed".to_string()
                };
                return (
                    ProviderTurnResult {
                        text,
                        thinking,
                        session_id: final_sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: 1,
                        error: err,
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        native_turn_id: buf.native_turn_id,
                        ..Default::default()
                    },
                    false,
                );
            }

            if text.is_empty() {
                let (exit_code_opt, raw_stderr) =
                    teardown_codex_runtime(rt, true, false, Duration::from_millis(2000)).await;
                let exit_code = exit_code_opt.unwrap_or(0);
                let retry_warm = !strict_session_mode && was_warm && !buf.turn_completed;
                let unknown = prompt_written && !buf.turn_completed && strict_session_mode;
                let err = if !buf.turn_error.is_empty() {
                    buf.turn_error
                } else if exit_code != 0 && !raw_stderr.trim().is_empty() {
                    take_chars(raw_stderr.trim(), 600)
                } else {
                    "Codex returned an empty response".to_string()
                };
                return (
                    ProviderTurnResult {
                        text,
                        thinking,
                        session_id: final_sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: if exit_code != 0 { exit_code } else { 1 },
                        error: err,
                        error_code: if unknown {
                            "provider.outcome_unknown".to_string()
                        } else {
                            String::new()
                        },
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        outcome_unknown: unknown,
                        native_turn_id: buf.native_turn_id,
                        ..Default::default()
                    },
                    retry_warm,
                );
            }

            // Healthy completed turn: keep Codex app-server & thread subscription warm in pool
            // when opted in (releasing `thread/unsubscribe` cleanly on eviction/shutdown instead).
            let raw_stderr = if let Some((pool, slot_key)) = pool_slot {
                if buf.turn_completed
                    && buf.turn_status != "failed"
                    && !final_sid.is_empty()
                    && rt.is_alive()
                {
                    let snap = rt.stderr.snapshot();
                    rt.thread_id = final_sid.clone();
                    pool.checkin(
                        RuntimeSlotMeta::from_slot(slot_key, "codex"),
                        Box::new(rt),
                    );
                    snap
                } else {
                    let (_, stderr) =
                        teardown_codex_runtime(rt, true, false, Duration::from_millis(2000)).await;
                    stderr
                }
            } else {
                let (_, stderr) =
                    teardown_codex_runtime(rt, true, false, Duration::from_millis(2000)).await;
                stderr
            };

            (
                ProviderTurnResult {
                    text,
                    thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 0,
                    error: String::new(),
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    usage: buf.usage,
                    ..Default::default()
                },
                false,
            )
        }
    }
}
