mod interactions;

use serde_json::{json, Value};
use std::any::Any;
use std::collections::HashSet;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::domain::provider::ProviderTurnResult;
use crate::domain::runtime_interaction::{
    ApprovalDecision, RuntimeInteractionContext, RuntimeInteractionHandler,
    RuntimeInteractionRequest, RuntimeInteractionResponse, RuntimePermissionMode,
};
use crate::execution::wire::Mode;
use crate::infra::mcp::PlatformMcpMount;
use crate::infra::process::{ManagedChild, ManagedStdin, ManagedStdout, ProcessStdio, ProcessTreeSpec};
use crate::infra::providers::adapter::TurnControl;
use crate::infra::providers::cli_locator::{build_augmented_path, is_windows_cmd_shim};
use crate::infra::providers::output_parser::{
    extract_denied_actions, extract_stream_error_diagnostic,
};
use crate::infra::providers::runtime_pool::{
    compute_fingerprint, PersistentRuntimePool, PooledRuntime, RuntimeSlotMeta, StderrRing,
};
use crate::infra::providers::stdio_rpc::{
    append_raw_line, write_json_line, ActiveTimeoutBudget, BufferedLineStream, StdioReadErr,
};
use crate::infra::providers::stream_decoder::{DefaultCliStreamDecoder, StreamEventDecoder};
use crate::infra::providers::usage_collector::parse_claude_stream_usage;
use crate::infra::providers::{StreamCallback, StreamProgress};
use crate::sessions::OpenedSession;
use crate::shared::text::take_chars;

use interactions::{
    build_ask_user_question_request, build_claude_approval_request, build_control_error_reply,
    build_control_success_reply, is_claude_readonly_allowed, is_one_platform_mcp_tool,
    should_auto_allow_claude_work_tool, translate_claude_interaction_response,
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
    pub runtime_pool: Option<&'a Arc<PersistentRuntimePool>>,
    pub persistent_slot_key: Option<&'a str>,
    pub on_stream: Option<StreamCallback>,
}

/// Session-independent fingerprint for Claude Code persistent stdio runtimes.
/// Deliberately omits `session_id` / `fork_from_session_id` (checked separately by
/// [`PersistentRuntimePool::checkout`]) so Turn 1 (`session_id = ""`) and Turn 2
/// (`session_id = "<id>"`) match cleanly without respawning.
fn compute_claude_fingerprint(cfg: &ClaudeControlTurnConfig<'_>) -> String {
    let mut owned: Vec<String> = Vec::new();
    owned.push("claude_control".to_string());
    owned.push(cfg.exe.to_string_lossy().into_owned());
    owned.push(cfg.cwd.to_string_lossy().into_owned());
    owned.push(cfg.sandbox_mode.to_string());
    owned.push(cfg.model.to_string());
    owned.push(cfg.effort.to_string());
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

struct ClaudePersistentRuntime {
    fingerprint: String,
    session_id: String,
    child: ManagedChild,
    stdin: ManagedStdin,
    stream: ClaudeLineStream,
    stderr: StderrRing,
}

impl PooledRuntime for ClaudePersistentRuntime {
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }

    fn runtime_kind(&self) -> &'static str {
        "claude_control"
    }

    fn provider_id(&self) -> &str {
        "claude"
    }

    fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn is_alive(&mut self) -> bool {
        !self.stream.inner.eof && matches!(self.child.try_wait(), Ok(None))
    }

    fn shutdown_graceful(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let _ = teardown_claude_runtime(*self, false, Duration::from_millis(400)).await;
        })
    }
}

async fn teardown_claude_runtime(
    mut rt: ClaudePersistentRuntime,
    force_kill: bool,
    wait_budget: Duration,
) -> (Option<i32>, String) {
    let _ = rt.stdin.shutdown().await;
    drop(rt.stdin);
    let exit_code = if force_kill {
        let _ = rt.child.terminate_tree(Duration::from_millis(150)).await;
        None
    } else {
        match tokio::time::timeout(wait_budget, rt.child.wait()).await {
            Ok(Ok(status)) => status.code(),
            _ => {
                let _ = rt.child.terminate_tree(Duration::from_millis(250)).await;
                None
            }
        }
    };
    let raw_stderr = rt.stderr.flush_after_exit(Duration::from_millis(500)).await;
    (exit_code, raw_stderr)
}

/// Thin wrapper over [`BufferedLineStream`] adding Claude-specific `control_cancel_request` tracking.
struct ClaudeLineStream {
    inner: BufferedLineStream,
    cancelled_req_ids: HashSet<String>,
}

impl ClaudeLineStream {
    fn new(lines: tokio::io::Lines<BufReader<ManagedStdout>>) -> Self {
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
/// `AskUserQuestion` prompts, and persistent subprocess pooling across consecutive chat turns.
pub async fn run_claude_control_turn(cfg: ClaudeControlTurnConfig<'_>) -> ProviderTurnResult {
    run_claude_control_turn_controlled(cfg, false, None).await
}

/// Controlled Claude Code execution enforcing P0-8 strict session/permit gating, cooperative
/// cancellation, and zero post-`user` blind cold retries.
pub async fn run_claude_control_turn_controlled(
    cfg: ClaudeControlTurnConfig<'_>,
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> ProviderTurnResult {
    let effective_strict =
        strict_session_mode || control.is_some_and(|c| c.strict_session_mode);
    let (first_res, warm_pipe_failed) =
        run_claude_control_turn_once(&cfg, true, effective_strict, control).await;
    if warm_pipe_failed && !effective_strict && !first_res.outcome_unknown {
        tracing::warn!(
            "[claude_control] warm pooled runtime failed on slot={:?}; cold-retrying once",
            cfg.persistent_slot_key
        );
        let (retry_res, _) =
            run_claude_control_turn_once(&cfg, false, effective_strict, control).await;
        return retry_res;
    }
    first_res
}

async fn run_claude_control_turn_once(
    cfg: &ClaudeControlTurnConfig<'_>,
    allow_warm: bool,
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> (ProviderTurnResult, bool) {
    let pool_slot = cfg.runtime_pool.zip(
        cfg.persistent_slot_key
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    );
    let fingerprint = compute_claude_fingerprint(cfg);

    let mut raw_stdout = String::new();
    let mut decoder = DefaultCliStreamDecoder::new();
    let mut emitted_session_id = cfg.session_id.trim().to_string();
    let mut budget =
        ActiveTimeoutBudget::with_cancel(cfg.timeout_secs, control.map(|c| c.cancel.clone()));
    if control.is_some_and(TurnControl::is_cancelled) {
        return (
            ProviderTurnResult::coded_error(
                cfg.session_id,
                130,
                "provider.cancelled",
                json!({ "provider": "claude" }),
                "Claude turn cancelled before launch",
            ),
            false,
        );
    }
    let mut denied_actions: Vec<String> = Vec::new();
    let mut result_is_error = false;
    let mut result_error_text = String::new();
    let mut turn_completed = false;
    let perm_mode = RuntimePermissionMode::from_str_lossy(cfg.sandbox_mode);

    let warm_rt = if allow_warm {
        pool_slot.and_then(|(pool, slot)| {
            pool.checkout::<ClaudePersistentRuntime>(slot, &fingerprint, cfg.session_id)
        })
    } else {
        None
    };

    let (mut rt, was_warm) = if let Some(mut warm) = warm_rt {
        warm.stderr.clear();
        warm.stream.cancelled_req_ids.clear();
        emitted_session_id = warm.session_id.clone();
        (*warm, true)
    } else {
        let args = build_claude_control_args(cfg);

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
                        error: format!("Failed to spawn `claude`: {err}"),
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
                    error: "Failed to open Claude Code stdin pipe".to_string(),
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
                    error: "Failed to open Claude Code stdout pipe".to_string(),
                    ..Default::default()
                },
                false,
            );
        };
        let stderr = match child.take_stderr() {
            Some(pipe) => StderrRing::spawn(pipe),
            None => StderrRing::default(),
        };

        let mut rt = ClaudePersistentRuntime {
            fingerprint,
            session_id: cfg.session_id.trim().to_string(),
            child,
            stdin,
            stream: ClaudeLineStream::new(BufReader::new(stdout).lines()),
            stderr,
        };

        // 1. Handshake (`control_request: initialize`)
        let init_outcome = async {
            let init_id = "one_init_1";
            let init_req = json!({
                "type": "control_request",
                "request_id": init_id,
                "request": {
                    "subtype": "initialize"
                }
            });
            write_json_line(&mut rt.stdin, &init_req)
                .await
                .map_err(StdioReadErr::Io)?;

            let mut init_ack = false;
            while let Some(line) = rt.stream.next_line(&mut budget, &mut raw_stdout).await? {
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
            Ok::<(), StdioReadErr>(())
        }
        .await;

        if let Err(err) = init_outcome {
            let timed_out = matches!(err, StdioReadErr::TimedOut);
            let (_, raw_stderr) =
                teardown_claude_runtime(rt, true, Duration::from_millis(500)).await;
            let final_sid = if !decoder.session_id().is_empty() {
                decoder.session_id().to_string()
            } else {
                cfg.session_id.to_string()
            };
            let final_text = decoder.best_text();
            let final_thinking = decoder.thinking_text().trim().to_string();
            let steps = decoder.steps().to_vec();
            return match err {
                StdioReadErr::Cancelled => (
                    ProviderTurnResult {
                        text: final_text,
                        thinking: final_thinking,
                        session_id: final_sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: 130,
                        error: "CLI `claude` cancelled during initialize".to_string(),
                        error_code: "provider.cancelled".to_string(),
                        error_params: json!({ "provider": "claude" }),
                        denied_actions,
                        activity_steps: steps,
                        ..Default::default()
                    },
                    false,
                ),
                StdioReadErr::TimedOut => {
                    let _ = timed_out;
                    (
                        ProviderTurnResult {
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
                            ..Default::default()
                        },
                        false,
                    )
                }
                StdioReadErr::Io(err_msg) => {
                    let err_detail = if !raw_stderr.trim().is_empty() {
                        format!("{err_msg}\n{}", take_chars(raw_stderr.trim(), 400))
                    } else {
                        err_msg
                    };
                    (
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
                        },
                        false,
                    )
                }
            };
        }

        (rt, false)
    };

    // P0-8: Gate `user` prompt write behind cancellation & single-use SendPermit BEFORE writing.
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
            provider_scope: "claude".to_string(),
            native_id: (!rt.session_id.is_empty()).then(|| rt.session_id.clone()),
            source_native_id: (!cfg.fork_from_session_id.trim().is_empty())
                .then(|| cfg.fork_from_session_id.trim().to_string()),
            handshake_ref: format!(
                "claude_control:{}:pid={}",
                if was_warm { "warm" } else { "cold" },
                rt.child.pid().unwrap_or(0)
            ),
            process: Some(rt.child.process_identity()),
            remote_job_id: None,
        };
        if let Err(abort) = ctrl.authorize_prompt_send(opened) {
            let _ = teardown_claude_runtime(rt, true, Duration::from_millis(250)).await;
            return (abort.into_turn_result(&emitted_session_id), false);
        }
    }

    // 2. Send user prompt over NDJSON stdin (keep stdin open for control responses & pooling)
    let mut prompt_written = false;
    let outcome = async {
        let user_msg = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": cfg.prompt
            }
        });
        prompt_written = true;
        write_json_line(&mut rt.stdin, &user_msg)
            .await
            .map_err(StdioReadErr::Io)?;

        // 3. Stream deltas, tool steps, and interactive control requests until `type == "result"`
        while !turn_completed {
            let Some(line) = rt.stream.next_line(&mut budget, &mut raw_stdout).await? else {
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
                    if rt.stream.take_cancelled(&req_id) {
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
                        let _ = write_json_line(&mut rt.stdin, &err_reply).await;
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
                                &mut rt.stream,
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
                                if is_claude_readonly_allowed(tool_name, cfg.platform_mcp) {
                                    Some(build_control_success_reply(
                                        &req_id,
                                        json!({
                                            "behavior": "allow",
                                            "updatedInput": tool_input
                                        }),
                                    ))
                                } else {
                                    let denied_tag = format!("claude_readonly_denied: {tool_name}");
                                    if !denied_actions.contains(&denied_tag) {
                                        denied_actions.push(denied_tag);
                                    }
                                    Some(build_control_success_reply(
                                        &req_id,
                                        json!({
                                            "behavior": "deny",
                                            "message": "Read-only session only allows explicit read-only tools and authorized One Platform MCP tools"
                                        }),
                                    ))
                                }
                            }
                            RuntimePermissionMode::Supervised
                            | RuntimePermissionMode::SandboxAskEscalation => {
                                if should_auto_allow_claude_work_tool(
                                    tool_name,
                                    perm_mode,
                                    cfg.interaction_ctx,
                                ) {
                                    Some(build_control_success_reply(
                                        &req_id,
                                        json!({
                                            "behavior": "allow",
                                            "updatedInput": tool_input
                                        }),
                                    ))
                                } else if let Some(handler) = cfg.interaction_handler {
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
                                        &mut rt.stream,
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
                        let _ = write_json_line(&mut rt.stdin, &reply).await;
                    }
                }
                "control_cancel_request" => {
                    if let Some(cancel_id) = msg.get("request_id").and_then(|v| v.as_str()) {
                        rt.stream.mark_cancelled(cancel_id);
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

        Ok::<(), StdioReadErr>(())
    }
    .await;

    let final_sid = if !decoder.session_id().is_empty() {
        decoder.session_id().to_string()
    } else if !rt.session_id.is_empty() {
        rt.session_id.clone()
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
        Err(StdioReadErr::Cancelled) => {
            let (_, raw_stderr) =
                teardown_claude_runtime(rt, true, Duration::from_millis(300)).await;
            (
                ProviderTurnResult {
                    text: final_text,
                    thinking: final_thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 130,
                    error: "CLI `claude` turn cancelled".to_string(),
                    error_code: "provider.cancelled".to_string(),
                    error_params: json!({ "provider": "claude" }),
                    denied_actions,
                    activity_steps: steps,
                    outcome_unknown: prompt_written,
                    ..Default::default()
                },
                false,
            )
        }
        Err(StdioReadErr::TimedOut) => {
            let (_, raw_stderr) =
                teardown_claude_runtime(rt, true, Duration::from_millis(500)).await;
            (
                ProviderTurnResult {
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
                    outcome_unknown: prompt_written,
                    ..Default::default()
                },
                false,
            )
        }
        Err(StdioReadErr::Io(err_msg)) => {
            let (_, raw_stderr) =
                teardown_claude_runtime(rt, true, Duration::from_millis(500)).await;
            // P0-8: Once `user` has been written in strict mode, NEVER blind cold-retry!
            let retry_warm = !strict_session_mode && was_warm && final_text.is_empty();
            let unknown = prompt_written && strict_session_mode;
            let err_detail = if !raw_stderr.trim().is_empty() {
                format!("{err_msg}\n{}", take_chars(raw_stderr.trim(), 400))
            } else {
                err_msg
            };
            (
                ProviderTurnResult {
                    text: final_text,
                    thinking: final_thinking,
                    session_id: final_sid,
                    raw_stdout,
                    raw_stderr,
                    returncode: 1,
                    error: err_detail,
                    error_code: if unknown {
                        "provider.outcome_unknown".to_string()
                    } else {
                        String::new()
                    },
                    denied_actions,
                    activity_steps: steps,
                    outcome_unknown: unknown,
                    ..Default::default()
                },
                retry_warm,
            )
        }
        Ok(()) => {
            if !turn_completed {
                let (exit_code, raw_stderr) =
                    teardown_claude_runtime(rt, false, Duration::from_millis(1500)).await;
                if final_text.is_empty() || exit_code.is_some_and(|c| c != 0) {
                    let retry_warm = !strict_session_mode && was_warm && final_text.is_empty();
                    let unknown = prompt_written && strict_session_mode;
                    let err_detail = extract_stream_error_diagnostic(&raw_stdout)
                        .or_else(|| {
                            let s = raw_stderr.trim();
                            (!s.is_empty()).then(|| take_chars(s, 400))
                        })
                        .unwrap_or_else(|| {
                            "Claude Code process exited before completing the turn".to_string()
                        });
                    return (
                        ProviderTurnResult {
                            text: final_text,
                            thinking: final_thinking,
                            session_id: final_sid,
                            raw_stdout,
                            raw_stderr,
                            returncode: exit_code.filter(|&c| c != 0).unwrap_or(1),
                            error: err_detail,
                            error_code: if unknown {
                                "provider.outcome_unknown".to_string()
                            } else {
                                String::new()
                            },
                            denied_actions,
                            activity_steps: steps,
                            outcome_unknown: unknown,
                            ..Default::default()
                        },
                        retry_warm,
                    );
                }
                let wire_usage = parse_claude_stream_usage(&raw_stdout);
                return (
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
                        usage: wire_usage,
                        ..Default::default()
                    },
                    false,
                );
            }

            if result_is_error {
                let (_, raw_stderr) =
                    teardown_claude_runtime(rt, false, Duration::from_millis(1500)).await;
                let err_detail = if !result_error_text.is_empty() {
                    result_error_text
                } else {
                    extract_stream_error_diagnostic(&raw_stdout)
                        .unwrap_or_else(|| "Claude Code returned an error result".to_string())
                };
                return (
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
                    },
                    false,
                );
            }

            // Healthy completed turn: return live Claude control process to pool without closing stdin.
            let raw_stderr = if let Some((pool, slot_key)) = pool_slot {
                if !final_sid.is_empty() && rt.is_alive() {
                    let snap = rt.stderr.snapshot();
                    rt.session_id = final_sid.clone();
                    pool.checkin(
                        RuntimeSlotMeta::from_slot(slot_key, "claude"),
                        Box::new(rt),
                    );
                    snap
                } else {
                    let (_, stderr) =
                        teardown_claude_runtime(rt, false, Duration::from_millis(1500)).await;
                    stderr
                }
            } else {
                let (_, stderr) =
                    teardown_claude_runtime(rt, false, Duration::from_millis(1500)).await;
                stderr
            };

            let wire_usage = parse_claude_stream_usage(&raw_stdout);
            (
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
                    usage: wire_usage,
                    ..Default::default()
                },
                false,
            )
        }
    }
}
