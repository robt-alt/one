mod interactions;

use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::domain::provider::ProviderTurnResult;
use crate::domain::runtime_interaction::{
    ApprovalDecision, RuntimeInteractionContext, RuntimeInteractionHandler,
    RuntimeInteractionRequest, RuntimeInteractionResponse, RuntimePermissionMode,
};
use crate::infra::mcp::PlatformMcpMount;
use crate::infra::providers::cli_locator::{build_augmented_path, is_windows_cmd_shim};
use crate::infra::providers::output_parser::{
    extract_denied_actions, extract_stream_error_diagnostic,
};
use crate::infra::providers::stdio_rpc::{
    append_raw_line, write_json_line, ActiveTimeoutBudget, BufferedLineStream, StdioReadErr,
};
use crate::infra::providers::stream_decoder::{DefaultCliStreamDecoder, StreamEventDecoder};
use crate::infra::providers::{StreamCallback, StreamProgress};
use crate::shared::text::take_chars;

use interactions::{
    build_ask_user_question_request, build_claude_approval_request, build_control_error_reply,
    build_control_success_reply, is_claude_mutating_or_shell_tool, is_one_platform_mcp_tool,
    translate_claude_interaction_response,
};

/// Configuration for one bidirectional `claude -p --input-format stream-json --output-format stream-json --permission-prompt-tool stdio` turn.
pub struct ClaudeControlTurnConfig<'a> {
    pub exe: &'a Path,
    pub cwd: &'a Path,
    pub prompt: &'a str,
    pub session_id: &'a str,
    pub fork_from_session_id: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub sandbox_mode: &'a str,
    pub timeout_secs: u64,
    pub extra_env: &'a [(String, String)],
    pub platform_mcp: Option<&'a PlatformMcpMount>,
    pub interaction_handler: Option<&'a Arc<dyn RuntimeInteractionHandler>>,
    pub interaction_ctx: Option<&'a RuntimeInteractionContext>,
    pub on_stream: Option<StreamCallback>,
}

/// Thin wrapper over [`BufferedLineStream`] adding Claude-specific `control_cancel_request` tracking.
struct ClaudeLineStream {
    inner: BufferedLineStream,
    cancelled_req_ids: HashSet<String>,
}

impl ClaudeLineStream {
    fn new(lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>) -> Self {
        Self {
            inner: BufferedLineStream::new(lines),
            cancelled_req_ids: HashSet::new(),
        }
    }

    fn mark_cancelled(&mut self, req_id: &str) {
        if !req_id.is_empty() {
            self.cancelled_req_ids.insert(req_id.to_string());
        }
    }

    fn take_cancelled(&mut self, req_id: &str) -> bool {
        !req_id.is_empty() && self.cancelled_req_ids.remove(req_id)
    }

    async fn next_line(
        &mut self,
        budget: &mut ActiveTimeoutBudget,
        raw_stdout: &mut String,
    ) -> Result<Option<String>, StdioReadErr> {
        self.inner.next_line(budget, raw_stdout).await
    }
}

fn emit_decoder_progress(
    decoder: &DefaultCliStreamDecoder,
    delta: crate::infra::providers::stream_decoder::StreamDecodeDelta,
    emitted_session_id: &mut String,
    on_stream: &Option<StreamCallback>,
) {
    let discovered_sid = decoder.session_id().trim();
    let mut fresh_sid = if !discovered_sid.is_empty() && discovered_sid != emitted_session_id.as_str() {
        *emitted_session_id = discovered_sid.to_string();
        Some(discovered_sid.to_string())
    } else {
        None
    };
    let Some(cb) = on_stream else {
        return;
    };
    if !delta.step_updates.is_empty() {
        for step in delta.step_updates {
            cb(StreamProgress {
                text: decoder.current_text().to_string(),
                thinking: decoder.thinking_text().to_string(),
                activity: decoder.activity().to_string(),
                step_update: Some(step),
                session_id: fresh_sid.take(),
            });
        }
    } else if delta.changed || fresh_sid.is_some() {
        cb(StreamProgress {
            text: decoder.current_text().to_string(),
            thinking: decoder.thinking_text().to_string(),
            activity: decoder.activity().to_string(),
            step_update: None,
            session_id: fresh_sid.take(),
        });
    }
}

/// Await a human response while concurrently monitoring Claude's stdout so subprocess crashes
/// (`EOF`), `control_cancel_request`, or early `"type": "result"` immediately drop the pending
/// Future (triggering RAII UI card cleanup) with zero timeout drift.
#[allow(clippy::too_many_arguments)]
async fn await_claude_interaction(
    handler: &Arc<dyn RuntimeInteractionHandler>,
    ui_req: RuntimeInteractionRequest,
    control_req_id: &str,
    stream: &mut ClaudeLineStream,
    raw_stdout: &mut String,
    decoder: &mut DefaultCliStreamDecoder,
    emitted_session_id: &mut String,
    on_stream: &Option<StreamCallback>,
) -> Result<Option<RuntimeInteractionResponse>, String> {
    if stream.inner.eof {
        return Ok(None);
    }
    let mut pending_fut = handler.request(ui_req);
    loop {
        tokio::select! {
            resp = &mut pending_fut => {
                return Ok(Some(resp));
            }
            line_res = stream.inner.lines.next_line() => {
                match line_res {
                    Ok(Some(next_line)) => {
                        append_raw_line(raw_stdout, &next_line);
                        let trimmed = next_line.trim();
                        if trimmed.is_empty() || !trimmed.starts_with('{') {
                            continue;
                        }
                        if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                            let mtype = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            if mtype == "control_cancel_request" {
                                let cancel_id = msg
                                    .get("request_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if cancel_id == control_req_id {
                                    // Claude withdrew this control request — drop pending_fut so RAII clears UI card.
                                    return Ok(None);
                                }
                                stream.mark_cancelled(cancel_id);
                                continue;
                            }
                            if mtype == "result" {
                                stream.inner.queued.push_back(next_line);
                                return Ok(None);
                            }
                            if mtype != "control_request" && mtype != "control_response" {
                                let delta = decoder.feed_line(trimmed);
                                emit_decoder_progress(decoder, delta, emitted_session_id, on_stream);
                                continue;
                            }
                        }
                        stream.inner.queued.push_back(next_line);
                    }
                    Ok(None) => {
                        stream.inner.eof = true;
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

/// Build the CLI argument list for Claude Code bidirectional stdio control mode.
pub fn build_claude_control_args(cfg: &ClaudeControlTurnConfig<'_>) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-p".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--include-partial-messages".to_string(),
        "--permission-prompt-tool".to_string(),
        "stdio".to_string(),
    ];

    if !cfg.session_id.is_empty() {
        args.push("--resume".to_string());
        args.push(cfg.session_id.to_string());
    } else if !cfg.fork_from_session_id.is_empty() {
        args.push("--resume".to_string());
        args.push(cfg.fork_from_session_id.to_string());
        args.push("--fork-session".to_string());
    }

    let mode = RuntimePermissionMode::from_str_lossy(cfg.sandbox_mode);
    let mut allowed_tools: Vec<String> = Vec::new();
    match mode {
        RuntimePermissionMode::ReadOnly => {
            // Keep local repo writes & shell strictly disabled via `--disallowed-tools`, while
            // running live `stream-json` control in `default` mode + pre-allowing read/web tools so
            // `WebSearch`, `WebFetch`, and user-configured MCP tools auto-pass via `can_use_tool`
            // instead of failing under `dontAsk`.
            args.push("--permission-mode".to_string());
            args.push("default".to_string());
            for tool in ["Read", "Glob", "Grep", "WebSearch", "WebFetch"] {
                allowed_tools.push(tool.to_string());
            }
            args.push("--disallowed-tools".to_string());
            args.push("Edit,Write,MultiEdit,NotebookEdit,Bash".to_string());
        }
        RuntimePermissionMode::Supervised => {
            args.push("--permission-mode".to_string());
            args.push("default".to_string());
        }
        RuntimePermissionMode::SandboxAskEscalation => {
            args.push("--permission-mode".to_string());
            args.push("acceptEdits".to_string());
        }
        RuntimePermissionMode::FullAuto => {
            args.push("--dangerously-skip-permissions".to_string());
        }
    }

    if let Some(mcp) = cfg
        .platform_mcp
        .filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
    {
        let mcp_cfg = json!({
            "mcpServers": {
                &mcp.server_name: {
                    "type": "http",
                    "url": &mcp.url
                }
            }
        })
        .to_string();
        for tool in &mcp.allowed_tools {
            allowed_tools.push(format!("mcp__{}__{tool}", mcp.server_name));
        }
        args.push("--mcp-config".to_string());
        args.push(mcp_cfg);
    }

    if !allowed_tools.is_empty() {
        args.push("--allowed-tools".to_string());
        args.push(allowed_tools.join(","));
    }

    if !cfg.model.is_empty() {
        args.push("--model".to_string());
        args.push(cfg.model.to_string());
    }
    if !cfg.effort.is_empty() {
        args.push("--effort".to_string());
        args.push(cfg.effort.to_string());
    }

    args
}

/// Execute one complete Claude Code turn over bidirectional `stream-json` + `--permission-prompt-tool stdio`,
/// surfacing live token/thinking deltas, `ExecutionStep`s, interactive tool approvals (`can_use_tool`),
/// and `AskUserQuestion` prompts through One's unified [`RuntimeInteractionHandler`].
pub async fn run_claude_control_turn(cfg: ClaudeControlTurnConfig<'_>) -> ProviderTurnResult {
    let args = build_claude_control_args(&cfg);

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
                error: format!("Failed to spawn `claude`: {err}"),
                ..Default::default()
            };
        }
    };

    let Some(mut stdin) = child.stdin.take() else {
        return ProviderTurnResult {
            session_id: cfg.session_id.to_string(),
            returncode: 1,
            error: "Failed to open Claude Code stdin pipe".to_string(),
            ..Default::default()
        };
    };
    let Some(stdout) = child.stdout.take() else {
        return ProviderTurnResult {
            session_id: cfg.session_id.to_string(),
            returncode: 1,
            error: "Failed to open Claude Code stdout pipe".to_string(),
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

    let mut stream = ClaudeLineStream::new(BufReader::new(stdout).lines());
    let mut raw_stdout = String::new();
    let mut decoder = DefaultCliStreamDecoder::new();
    let mut emitted_session_id = cfg.session_id.trim().to_string();
    let mut budget = ActiveTimeoutBudget::new(cfg.timeout_secs);
    let mut denied_actions: Vec<String> = Vec::new();
    let mut result_is_error = false;
    let mut result_error_text = String::new();
    let mut turn_completed = false;
    let perm_mode = RuntimePermissionMode::from_str_lossy(cfg.sandbox_mode);

    let outcome = async {
        // 1. Handshake (`control_request: initialize`)
        let init_id = "one_init_1";
        let init_req = json!({
            "type": "control_request",
            "request_id": init_id,
            "request": {
                "subtype": "initialize"
            }
        });
        write_json_line(&mut stdin, &init_req)
            .await
            .map_err(StdioReadErr::Io)?;

        let mut init_ack = false;
        while let Some(line) = stream.next_line(&mut budget, &mut raw_stdout).await? {
            let trimmed = line.trim();
            if trimmed.is_empty() || !trimmed.starts_with('{') {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(trimmed) {
                if msg.get("type").and_then(|v| v.as_str()) == Some("control_response") {
                    let resp_obj = msg.get("response").unwrap_or(&Value::Null);
                    if resp_obj.get("request_id").and_then(|v| v.as_str()) == Some(init_id) {
                        if resp_obj.get("subtype").and_then(|v| v.as_str()) == Some("error") {
                            let emsg = resp_obj
                                .get("error")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Claude control initialize failed");
                            return Err(StdioReadErr::Io(emsg.to_string()));
                        }
                        init_ack = true;
                        break;
                    }
                }
            }
            let delta = decoder.feed_line(trimmed);
            emit_decoder_progress(&decoder, delta, &mut emitted_session_id, &cfg.on_stream);
        }

        if !init_ack {
            return Err(StdioReadErr::Io(
                "Claude Code closed stdout before acknowledging control initialize".to_string(),
            ));
        }

        // 2. Send user prompt over NDJSON stdin (keep stdin open for control responses)
        let user_msg = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": cfg.prompt
            }
        });
        write_json_line(&mut stdin, &user_msg)
            .await
            .map_err(StdioReadErr::Io)?;

        // 3. Stream deltas, tool steps, and interactive control requests until `type == "result"`
        while !turn_completed {
            let Some(line) = stream.next_line(&mut budget, &mut raw_stdout).await? else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() || !trimmed.starts_with('{') {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let mtype = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match mtype {
                "control_request" => {
                    let req_id = msg
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if stream.take_cancelled(&req_id) {
                        continue;
                    }
                    let request = msg.get("request").unwrap_or(&Value::Null);
                    let subtype = request
                        .get("subtype")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");

                    if subtype != "can_use_tool" {
                        let err_reply = build_control_error_reply(
                            &req_id,
                            &format!("Unsupported control request subtype `{subtype}`"),
                        );
                        let _ = write_json_line(&mut stdin, &err_reply).await;
                        continue;
                    }

                    let tool_name = request
                        .get("tool_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let tool_input = request
                        .get("input")
                        .cloned()
                        .unwrap_or_else(|| json!({}));

                    let is_one_mcp = is_one_platform_mcp_tool(tool_name, cfg.platform_mcp);
                    let is_ask_question = tool_name == "AskUserQuestion";

                    let reply_opt: Option<Value> = if is_one_mcp {
                        Some(build_control_success_reply(
                            &req_id,
                            json!({
                                "behavior": "allow",
                                "updatedInput": tool_input
                            }),
                        ))
                    } else if is_ask_question {
                        if let (Some(handler), Some(ui_req)) = (
                            cfg.interaction_handler,
                            build_ask_user_question_request(&tool_input, cfg.interaction_ctx),
                        ) {
                            await_claude_interaction(
                                handler,
                                ui_req,
                                &req_id,
                                &mut stream,
                                &mut raw_stdout,
                                &mut decoder,
                                &mut emitted_session_id,
                                &cfg.on_stream,
                            )
                            .await
                            .map_err(StdioReadErr::Io)?
                            .map(|resp| {
                                translate_claude_interaction_response(
                                    &req_id,
                                    tool_name,
                                    &tool_input,
                                    request,
                                    &resp,
                                )
                            })
                        } else {
                            Some(build_control_success_reply(
                                &req_id,
                                json!({
                                    "behavior": "deny",
                                    "message": "Interactive user input is unavailable in this turn"
                                }),
                            ))
                        }
                    } else {
                        match perm_mode {
                            RuntimePermissionMode::FullAuto => Some(build_control_success_reply(
                                &req_id,
                                json!({
                                    "behavior": "allow",
                                    "updatedInput": tool_input
                                }),
                            )),
                            RuntimePermissionMode::ReadOnly => {
                                if is_claude_mutating_or_shell_tool(tool_name) {
                                    let denied_tag = format!("claude_readonly_denied: {tool_name}");
                                    if !denied_actions.contains(&denied_tag) {
                                        denied_actions.push(denied_tag);
                                    }
                                    Some(build_control_success_reply(
                                        &req_id,
                                        json!({
                                            "behavior": "deny",
                                            "message": "Read-only session cannot execute modifying or shell tools"
                                        }),
                                    ))
                                } else {
                                    Some(build_control_success_reply(
                                        &req_id,
                                        json!({
                                            "behavior": "allow",
                                            "updatedInput": tool_input
                                        }),
                                    ))
                                }
                            }
                            RuntimePermissionMode::Supervised
                            | RuntimePermissionMode::SandboxAskEscalation => {
                                if let Some(handler) = cfg.interaction_handler {
                                    let ui_req = build_claude_approval_request(
                                        tool_name,
                                        &tool_input,
                                        request,
                                        cfg.interaction_ctx,
                                    );
                                    await_claude_interaction(
                                        handler,
                                        ui_req,
                                        &req_id,
                                        &mut stream,
                                        &mut raw_stdout,
                                        &mut decoder,
                                        &mut emitted_session_id,
                                        &cfg.on_stream,
                                    )
                                    .await
                                    .map_err(StdioReadErr::Io)?
                                    .map(|resp| {
                                        if resp.decision == ApprovalDecision::Deny {
                                            let tag = format!("user_declined: {tool_name}");
                                            if !denied_actions.contains(&tag) {
                                                denied_actions.push(tag);
                                            }
                                        }
                                        translate_claude_interaction_response(
                                            &req_id,
                                            tool_name,
                                            &tool_input,
                                            request,
                                            &resp,
                                        )
                                    })
                                } else {
                                    Some(build_control_success_reply(
                                        &req_id,
                                        json!({
                                            "behavior": "deny",
                                            "message": "Interactive approval is unavailable"
                                        }),
                                    ))
                                }
                            }
                        }
                    };

                    if let Some(reply) = reply_opt {
                        let _ = write_json_line(&mut stdin, &reply).await;
                    }
                }
                "control_cancel_request" => {
                    if let Some(cancel_id) = msg.get("request_id").and_then(|v| v.as_str()) {
                        stream.mark_cancelled(cancel_id);
                    }
                }
                "control_response" => {}
                "result" => {
                    let delta = decoder.feed_line(trimmed);
                    emit_decoder_progress(&decoder, delta, &mut emitted_session_id, &cfg.on_stream);
                    if msg.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false)
                        || msg
                            .get("subtype")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| s.starts_with("error"))
                    {
                        result_is_error = true;
                        if let Some(err_s) = msg
                            .get("result")
                            .or_else(|| msg.get("error"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            result_error_text = err_s.to_string();
                        } else if let Some(errs) = msg.get("errors").and_then(|v| v.as_array()) {
                            let joined: Vec<&str> = errs
                                .iter()
                                .filter_map(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect();
                            if !joined.is_empty() {
                                result_error_text = joined.join("; ");
                            }
                        }
                    }
                    turn_completed = true;
                }
                _ => {
                    let delta = decoder.feed_line(trimmed);
                    emit_decoder_progress(&decoder, delta, &mut emitted_session_id, &cfg.on_stream);
                }
            }
        }

        let _ = stdin.shutdown().await;
        drop(stdin);
        Ok::<(), StdioReadErr>(())
    }
    .await;

    // Close stdin & terminate lingering process cleanly after `result` or error.
    let timed_out = matches!(outcome, Err(StdioReadErr::TimedOut));
    let mut exit_code: Option<i32> = None;
    if timed_out {
        let _ = child.kill().await;
    } else {
        match tokio::time::timeout(Duration::from_millis(1500), child.wait()).await {
            Ok(Ok(status)) => {
                exit_code = status.code();
            }
            _ => {
                let _ = child.kill().await;
            }
        }
    }

    let raw_stderr = tokio::time::timeout(Duration::from_millis(500), stderr_handle)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();

    let final_sid = if !decoder.session_id().is_empty() {
        decoder.session_id().to_string()
    } else {
        cfg.session_id.to_string()
    };

    for item in extract_denied_actions(&raw_stdout) {
        if !denied_actions.contains(&item) {
            denied_actions.push(item);
        }
    }

    let final_text = decoder.best_text();
    let final_thinking = decoder.thinking_text().trim().to_string();
    let steps = decoder.steps().to_vec();

    match outcome {
        Err(StdioReadErr::TimedOut) => ProviderTurnResult {
            text: final_text,
            thinking: final_thinking,
            session_id: final_sid,
            raw_stdout,
            raw_stderr,
            returncode: 124,
            error: format!("CLI `claude` timed out after {}s", cfg.timeout_secs),
            error_code: "provider.cli_timeout".to_string(),
            error_params: json!({ "provider": "claude", "seconds": cfg.timeout_secs }),
            denied_actions,
            activity_steps: steps,
        },
        Err(StdioReadErr::Io(err_msg)) => {
            let err_detail = if !raw_stderr.trim().is_empty() {
                format!("{err_msg}\n{}", take_chars(raw_stderr.trim(), 400))
            } else {
                err_msg
            };
            ProviderTurnResult {
                text: final_text,
                thinking: final_thinking,
                session_id: final_sid,
                raw_stdout,
                raw_stderr,
                returncode: 1,
                error: err_detail,
                denied_actions,
                activity_steps: steps,
                ..Default::default()
            }
        }
        Ok(()) => {
            if !turn_completed && (final_text.is_empty() || exit_code.is_some_and(|c| c != 0)) {
                let err_detail = extract_stream_error_diagnostic(&raw_stdout)
                    .or_else(|| {
                        let s = raw_stderr.trim();
                        (!s.is_empty()).then(|| take_chars(s, 400))
                    })
                    .unwrap_or_else(|| {
                        "Claude Code process exited before completing the turn".to_string()
                    });
                return ProviderTurnResult {
                    text: final_text,
                    thinking: final_thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: exit_code.filter(|&c| c != 0).unwrap_or(1),
                    error: err_detail,
                    denied_actions,
                    activity_steps: steps,
                    ..Default::default()
                };
            }
            if result_is_error {
                let err_detail = if !result_error_text.is_empty() {
                    result_error_text
                } else {
                    extract_stream_error_diagnostic(&raw_stdout)
                        .unwrap_or_else(|| "Claude Code returned an error result".to_string())
                };
                return ProviderTurnResult {
                    text: final_text,
                    thinking: final_thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 1,
                    error: err_detail,
                    denied_actions,
                    activity_steps: steps,
                    ..Default::default()
                };
            }
            ProviderTurnResult {
                text: final_text,
                thinking: final_thinking,
                session_id: final_sid,
                raw_stdout,
                raw_stderr,
                returncode: 0,
                error: String::new(),
                denied_actions,
                activity_steps: steps,
                ..Default::default()
            }
        }
    }
}
