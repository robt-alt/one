mod buffer;
mod interactions;

use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};

use crate::domain::provider::ProviderTurnResult;
use crate::domain::runtime_interaction::{
    ApprovalDecision, RuntimeInteractionContext, RuntimeInteractionHandler,
    RuntimeInteractionKind, RuntimeInteractionRequest, RuntimeInteractionResponse,
    RuntimePermissionMode,
};
use crate::infra::mcp::PlatformMcpMount;
use crate::infra::providers::cli_locator::{build_augmented_path, is_windows_cmd_shim};
use crate::infra::providers::stdio_rpc::{
    append_raw_line, format_rpc_error, write_json_line, ActiveTimeoutBudget, BufferedLineStream,
    StdioReadErr,
};
use crate::infra::providers::{StreamCallback, StreamProgress};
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
    pub on_stream: Option<StreamCallback>,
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
    stdin: &mut ChildStdin,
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
    stdin: &mut ChildStdin,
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
/// updates, and clean turn completion without waiting on CLI shutdown.
pub async fn run_codex_app_server_turn(cfg: CodexAppServerTurnConfig<'_>) -> ProviderTurnResult {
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

    let mut cmd = if is_windows_cmd_shim(cfg.exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(cfg.exe);
        c
    } else {
        Command::new(cfg.exe)
    };
    cmd.args(&args)
        .current_dir(cfg.cwd)
        .env("PATH", build_augmented_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    for (k, v) in cfg.extra_env {
        cmd.env(k, v);
    }

    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return ProviderTurnResult {
                session_id: cfg.session_id.to_string(),
                returncode: 1,
                error: format!("Failed to spawn `codex app-server`: {err}"),
                ..Default::default()
            };
        }
    };

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill().await;
        return ProviderTurnResult {
            session_id: cfg.session_id.to_string(),
            returncode: 1,
            error: "Failed to open codex app-server stdin pipe".to_string(),
            ..Default::default()
        };
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        return ProviderTurnResult {
            session_id: cfg.session_id.to_string(),
            returncode: 1,
            error: "Failed to open codex app-server stdout pipe".to_string(),
            ..Default::default()
        };
    };
    let stderr_pipe = child.stderr.take();
    let stderr_handle = tokio::spawn(async move {
        let mut s = String::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_string(&mut s).await;
        }
        s
    });

    let mut stream = BufferedLineStream::new(BufReader::new(stdout).lines());
    let mut raw_stdout = String::new();
    let mut buf = CodexAppServerBuffer::new(cfg.session_id);

    let is_fork = cfg.session_id.is_empty() && !cfg.fork_from_session_id.is_empty();
    let perm_mode = RuntimePermissionMode::from_str_lossy(cfg.sandbox_mode);
    let sandbox_str = thread_sandbox_mode(perm_mode);
    let (approval_policy_str, approvals_reviewer_opt) =
        codex_approval_policy(perm_mode, cfg.interaction_handler.is_some());
    let mut budget = ActiveTimeoutBudget::new(cfg.timeout_secs);

    let outcome = async {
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
        write_json_line(&mut stdin, &init_req)
            .await
            .map_err(StdioReadErr::Io)?;
        let _ = wait_for_rpc_response(
            &mut stream,
            &mut budget,
            &mut stdin,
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
        write_json_line(&mut stdin, &initialized_notif)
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
        write_json_line(&mut stdin, &thread_req)
            .await
            .map_err(StdioReadErr::Io)?;
        let thread_res = match wait_for_rpc_response(
            &mut stream,
            &mut budget,
            &mut stdin,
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
                if thread_method == "thread/resume" && is_active_writer_conflict(&err) =>
            {
                // Transient writer-lock race (e.g. sibling process finishing shutdown): wait briefly and retry once.
                tokio::time::sleep(Duration::from_millis(450)).await;
                let retry_req = json!({
                    "jsonrpc": "2.0",
                    "id": 21,
                    "method": "thread/resume",
                    "params": Value::Object(thread_params.clone())
                });
                write_json_line(&mut stdin, &retry_req)
                    .await
                    .map_err(StdioReadErr::Io)?;
                match wait_for_rpc_response(
                    &mut stream,
                    &mut budget,
                    &mut stdin,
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
                    Err(StdioReadErr::Io(retry_err)) if is_active_writer_conflict(&retry_err) => {
                        // Orphaned stale lock or external Codex client holds the writer lock:
                        // seamlessly fork from the locked thread to preserve 100% history on a fresh unlocked thread.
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
                        write_json_line(&mut stdin, &fork_req)
                            .await
                            .map_err(StdioReadErr::Io)?;
                        wait_for_rpc_response(
                            &mut stream,
                            &mut budget,
                            &mut stdin,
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
                if thread_method == "thread/resume"
                    && !stream.eof
                    && (err.to_ascii_lowercase().contains("not found")
                        || err.to_ascii_lowercase().contains("no such")
                        || err.to_ascii_lowercase().contains("does not exist")) =>
            {
                // Saved thread was pruned or interrupted before Codex persisted any turn state:
                // cleanly start a fresh thread rather than trapping the user in a resume loop.
                tracing::warn!(
                    "Codex thread {} not found on resume; falling back to fresh thread/start",
                    cfg.session_id
                );
                let mut fresh_params = thread_params;
                fresh_params.remove("threadId");
                let start_req = json!({
                    "jsonrpc": "2.0",
                    "id": 23,
                    "method": "thread/start",
                    "params": Value::Object(fresh_params)
                });
                write_json_line(&mut stdin, &start_req)
                    .await
                    .map_err(StdioReadErr::Io)?;
                wait_for_rpc_response(
                    &mut stream,
                    &mut budget,
                    &mut stdin,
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
        }
        if buf.thread_id.is_empty() {
            return Err(StdioReadErr::Io(
                "Codex app-server did not return a thread.id".to_string(),
            ));
        }

        // 3. Start turn with text + optional local images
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

        let turn_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "turn/start",
            "params": Value::Object(turn_params)
        });
        write_json_line(&mut stdin, &turn_req)
            .await
            .map_err(StdioReadErr::Io)?;
        let _ = wait_for_rpc_response(
            &mut stream,
            &mut budget,
            &mut stdin,
            3,
            cfg.sandbox_mode,
            cfg.platform_mcp,
            cfg.interaction_handler,
            cfg.interaction_ctx,
            &mut raw_stdout,
            &mut buf,
            &cfg.on_stream,
        )
        .await?;

        // Persist the live thread ID immediately once `turn/start` is acknowledged so an
        // interruption on Turn 1 can still resume the exact Codex thread.
        if !buf.thread_id.is_empty() && buf.thread_id != cfg.session_id.trim() {
            if let Some(ref cb) = cfg.on_stream {
                cb(StreamProgress {
                    session_id: Some(buf.thread_id.clone()),
                    ..Default::default()
                });
            }
        }

        // 4. Stream live deltas & steps until `turn/completed` (or stdout EOF)
        while !buf.turn_completed {
            let Some(line) = stream.next_line(&mut budget, &mut raw_stdout).await? else {
                break;
            };
            let _ = process_incoming_line(
                line.trim(),
                &mut stream,
                &mut raw_stdout,
                &mut stdin,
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

        // 5. Explicitly unsubscribe the thread so Codex releases its exclusive writer lock
        // cleanly before stdin EOF (prevents stale `already has an active writer` locks).
        if !buf.thread_id.is_empty() && !stream.eof {
            let unsub_req = json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "thread/unsubscribe",
                "params": { "threadId": buf.thread_id }
            });
            if write_json_line(&mut stdin, &unsub_req).await.is_ok() {
                let unsub_wait = async {
                    while let Ok(Some(line)) = stream.lines.next_line().await {
                        let trimmed = line.trim();
                        if trimmed.is_empty() || !trimmed.starts_with('{') {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                            if msg.get("id").and_then(|v| v.as_u64()) == Some(4) {
                                break;
                            }
                        }
                    }
                };
                let _ = tokio::time::timeout(Duration::from_millis(400), unsub_wait).await;
            }
        }

        let _ = stdin.shutdown().await;
        drop(stdin);
        Ok::<(), StdioReadErr>(())
    }
    .await;

    match outcome {
        Err(StdioReadErr::TimedOut) => {
            let _ = child.kill().await;
            let raw_stderr = tokio::time::timeout(Duration::from_millis(500), stderr_handle)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            let final_sid = if !buf.thread_id.is_empty() {
                buf.thread_id.clone()
            } else {
                cfg.session_id.to_string()
            };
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
            }
        }
        Err(StdioReadErr::Io(err_msg)) => {
            let _ = child.kill().await;
            let raw_stderr = tokio::time::timeout(Duration::from_millis(500), stderr_handle)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            let final_sid = if !buf.thread_id.is_empty() {
                buf.thread_id.clone()
            } else {
                cfg.session_id.to_string()
            };
            let text = buf.best_text();
            ProviderTurnResult {
                text,
                thinking: buf.thinking_text.trim().to_string(),
                session_id: final_sid,
                raw_stdout,
                raw_stderr,
                returncode: 1,
                error: err_msg,
                denied_actions: buf.denied_actions,
                activity_steps: buf.steps,
                ..Default::default()
            }
        }
        Ok(()) => {
            // Give `codex app-server` enough time to flush rollout state, release writer locks,
            // and exit cleanly after stdin EOF before resorting to SIGKILL.
            let wait_res = tokio::time::timeout(Duration::from_millis(2000), child.wait()).await;
            let exit_code = match wait_res {
                Ok(Ok(st)) => st.code().unwrap_or(0),
                _ => {
                    let _ = child.kill().await;
                    0
                }
            };
            let raw_stderr = tokio::time::timeout(Duration::from_millis(400), stderr_handle)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();

            let final_sid = if !buf.thread_id.is_empty() {
                buf.thread_id.clone()
            } else {
                cfg.session_id.to_string()
            };
            let text = buf.best_text();
            let thinking = buf.thinking_text.trim().to_string();

            if buf.turn_status == "failed" && text.is_empty() {
                let err = if !buf.turn_error.is_empty() {
                    buf.turn_error
                } else if !raw_stderr.trim().is_empty() {
                    take_chars(raw_stderr.trim(), 600)
                } else {
                    "Codex app-server turn failed".to_string()
                };
                return ProviderTurnResult {
                    text,
                    thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 1,
                    error: err,
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    ..Default::default()
                };
            }

            if text.is_empty() {
                let err = if !buf.turn_error.is_empty() {
                    buf.turn_error
                } else if exit_code != 0 && !raw_stderr.trim().is_empty() {
                    take_chars(raw_stderr.trim(), 600)
                } else {
                    "Codex returned an empty response".to_string()
                };
                return ProviderTurnResult {
                    text,
                    thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: if exit_code != 0 { exit_code } else { 1 },
                    error: err,
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    ..Default::default()
                };
            }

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
                ..Default::default()
            }
        }
    }
}
