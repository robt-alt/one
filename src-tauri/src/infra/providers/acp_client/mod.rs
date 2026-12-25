mod interactions;
mod probe;
mod updates;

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
    RuntimeInteractionRequest, RuntimePermissionMode,
};
use crate::infra::mcp::PlatformMcpMount;
use crate::infra::providers::cli_locator::{build_augmented_path, is_windows_cmd_shim};
use crate::infra::providers::stdio_rpc::{
    append_raw_line, format_rpc_error, write_json_line, ActiveTimeoutBudget, BufferedLineStream,
    StdioReadErr,
};
use crate::infra::providers::{StreamCallback, StreamProgress};

pub use interactions::{select_permission_outcome, select_permission_outcome_with_mcp};
pub use probe::{probe_acp_stdio, split_command_tokens};
pub use updates::{apply_acp_session_update, AcpTurnBuffer};

use interactions::{
    build_acp_interaction_request, select_acp_outcome_for_decision, should_prompt_acp_permission,
};
use probe::ACP_PROTOCOL_VERSION;

/// Configuration for executing one ACP JSON-RPC 2.0 stdio turn.
pub struct AcpTurnConfig<'a> {
    pub provider_id: &'a str,
    pub exe: &'a Path,
    pub extra_args: &'a [String],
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

/// Await a human permission decision while concurrently monitoring ACP child stdout so
/// subprocess crashes/EOF or an early JSON-RPC response matching `expected_id` immediately
/// drop the pending interaction (clearing the UI card without deadlocking).
async fn await_acp_interaction(
    handler: &Arc<dyn RuntimeInteractionHandler>,
    ui_req: RuntimeInteractionRequest,
    expected_id: u64,
    stream: &mut BufferedLineStream,
    raw_stdout: &mut String,
) -> Result<Option<crate::domain::runtime_interaction::RuntimeInteractionResponse>, String> {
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
                        let resolved_outer = serde_json::from_str::<Value>(next_line.trim())
                            .ok()
                            .is_some_and(|msg| {
                                msg.get("method").is_none()
                                    && msg.get("id").and_then(|v| v.as_u64()) == Some(expected_id)
                            });
                        stream.queued.push_back(next_line);
                        if resolved_outer {
                            // Agent concluded the active request without waiting for our reply —
                            // drop pending_fut so RAII clears the card and outer loop returns cleanly.
                            return Ok(None);
                        }
                    }
                    Ok(None) => {
                        stream.eof = true;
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

/// Wait for the JSON-RPC response matching `expected_id`, answering agent-initiated requests
/// and optionally streaming `session/update` notifications while waiting.
#[allow(clippy::too_many_arguments)]
async fn wait_for_rpc_response(
    stream: &mut BufferedLineStream,
    budget: &mut ActiveTimeoutBudget,
    stdin: &mut ChildStdin,
    expected_id: u64,
    collect_updates: bool,
    sandbox_mode: &str,
    platform_mcp: Option<&PlatformMcpMount>,
    interaction_handler: Option<&Arc<dyn RuntimeInteractionHandler>>,
    interaction_ctx: Option<&RuntimeInteractionContext>,
    raw_stdout: &mut String,
    buf: &mut AcpTurnBuffer,
    on_stream: &Option<StreamCallback>,
) -> Result<Value, StdioReadErr> {
    while let Some(line) = stream.next_line(budget, raw_stdout).await? {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let has_id = msg.get("id").is_some_and(|v| !v.is_null());
        let method_opt = msg.get("method").and_then(|v| v.as_str());

        if has_id && method_opt.is_none() {
            // JSON-RPC response to one of our requests
            let id_matches = msg
                .get("id")
                .and_then(|v| v.as_u64())
                .map(|id| id == expected_id)
                .unwrap_or(false);
            if id_matches {
                if let Some(err) = msg.get("error") {
                    return Err(StdioReadErr::Io(format_rpc_error("ACP", err)));
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            continue;
        }

        if let Some(method) = method_opt {
            if has_id {
                // Reverse Agent -> Client JSON-RPC request
                let req_id = msg.get("id").cloned().unwrap_or(Value::Null);
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                if method == "session/request_permission" {
                    let mode = RuntimePermissionMode::from_str_lossy(sandbox_mode);
                    let tool_label = params
                        .get("toolCall")
                        .unwrap_or(&params)
                        .get("title")
                        .or_else(|| params.get("toolCall").and_then(|t| t.get("name")))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("tool")
                        .to_string();
                    let outcome_opt = if let Some(handler) = interaction_handler
                        .filter(|_| should_prompt_acp_permission(&params, mode, platform_mcp))
                    {
                        let ui_req = build_acp_interaction_request(&params, interaction_ctx);
                        await_acp_interaction(handler, ui_req, expected_id, stream, raw_stdout)
                            .await
                            .map_err(StdioReadErr::Io)?
                            .map(|resp| {
                                if resp.decision == ApprovalDecision::Deny {
                                    let tag = format!("user_declined: {tool_label}");
                                    if !buf.denied_actions.contains(&tag) {
                                        buf.denied_actions.push(tag);
                                    }
                                }
                                select_acp_outcome_for_decision(&params, resp.decision)
                            })
                    } else {
                        let out = select_permission_outcome_with_mcp(
                            &params,
                            sandbox_mode,
                            platform_mcp,
                        );
                        let rejected = out
                            .get("outcome")
                            .and_then(|o| o.get("optionId"))
                            .and_then(|v| v.as_str())
                            .is_some_and(|oid| {
                                params
                                    .get("options")
                                    .and_then(|v| v.as_array())
                                    .is_some_and(|arr| {
                                        arr.iter().any(|opt| {
                                            opt.get("optionId").and_then(|v| v.as_str())
                                                == Some(oid)
                                                && opt
                                                    .get("kind")
                                                    .and_then(|v| v.as_str())
                                                    .is_some_and(|k| {
                                                        k.to_ascii_lowercase().starts_with("reject")
                                                    })
                                        })
                                    })
                            })
                            || out.get("outcome").and_then(|o| o.get("outcome")).and_then(|v| v.as_str())
                                == Some("cancelled");
                        if rejected && mode == RuntimePermissionMode::ReadOnly {
                            let tag = format!("acp_readonly_denied: {tool_label}");
                            if !buf.denied_actions.contains(&tag) {
                                buf.denied_actions.push(tag);
                            }
                        }
                        Some(out)
                    };
                    if let Some(outcome) = outcome_opt {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": outcome,
                        });
                        let _ = write_json_line(stdin, &reply).await;
                    }
                } else {
                    let reply = json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": -32601,
                            "message": format!("Client method `{method}` is not enabled"),
                        }
                    });
                    let _ = write_json_line(stdin, &reply).await;
                }
            } else if method == "session/update" && collect_updates {
                if let Some(params) = msg.get("params") {
                    if apply_acp_session_update(params, buf) {
                        if let Some(cb) = on_stream {
                            let (thinking, visible) = buf.merged_thinking_and_text();
                            let activity = if !buf.activity.is_empty() {
                                buf.activity.clone()
                            } else if visible.is_empty() && !thinking.is_empty() {
                                "thinking".to_string()
                            } else {
                                String::new()
                            };
                            cb(StreamProgress {
                                text: visible,
                                thinking,
                                activity,
                                step_update: buf.pending_step_update.take(),
                                session_id: None,
                            });
                        }
                    }
                }
            }
        }
    }

    Err(StdioReadErr::Io(format!(
        "ACP process closed stdout before responding to request #{expected_id}"
    )))
}

fn match_config_option_value<'a>(opt_entry: &'a Value, candidates: &[&str]) -> Option<&'a str> {
    let options = opt_entry.get("options").and_then(|v| v.as_array())?;
    for cand in candidates {
        let cand_lc = cand.trim().to_ascii_lowercase();
        if cand_lc.is_empty() {
            continue;
        }
        for item in options {
            let val = item.get("value").and_then(|v| v.as_str()).unwrap_or("");
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !val.is_empty()
                && (val.eq_ignore_ascii_case(&cand_lc) || name.eq_ignore_ascii_case(&cand_lc))
            {
                return Some(val);
            }
        }
    }
    None
}

fn find_advertised_mode_id<'a>(modes_obj: &'a Value, candidates: &[&str]) -> Option<&'a str> {
    let available = modes_obj
        .get("availableModes")
        .or_else(|| modes_obj.get("available_modes"))
        .and_then(|v| v.as_array())?;
    for cand in candidates {
        let cand_lc = cand.trim().to_ascii_lowercase();
        for item in available {
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty()
                && (id.eq_ignore_ascii_case(&cand_lc) || name.eq_ignore_ascii_case(&cand_lc))
            {
                return Some(id);
            }
        }
    }
    None
}

fn find_advertised_model_id(models_obj: &Value, wanted: &str) -> Option<String> {
    let wanted_trim = wanted.trim();
    if wanted_trim.is_empty() {
        return None;
    }
    if let Some(available) = models_obj
        .get("availableModels")
        .or_else(|| models_obj.get("available_models"))
        .and_then(|v| v.as_array())
    {
        for item in available {
            let id = item
                .get("modelId")
                .or_else(|| item.get("model_id"))
                .or_else(|| item.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty()
                && (id.eq_ignore_ascii_case(wanted_trim) || name.eq_ignore_ascii_case(wanted_trim))
            {
                return Some(id.to_string());
            }
        }
    }
    Some(wanted_trim.to_string())
}

/// Best-effort post-session negotiation for mode, model, and thinking effort via standard ACP RPCs
/// (`session/set_config_option`, `session/set_mode`, `session/set_model`).
/// Only invokes methods matching what the server advertised (or explicit model selection for AGY),
/// and ignores JSON-RPC rejection errors while still propagating timeouts or EOF crashes.
#[allow(clippy::too_many_arguments)]
async fn negotiate_acp_session_options(
    session_id: &str,
    session_meta: &Value,
    cfg: &AcpTurnConfig<'_>,
    next_id: &mut u64,
    stream: &mut BufferedLineStream,
    budget: &mut ActiveTimeoutBudget,
    stdin: &mut ChildStdin,
    raw_stdout: &mut String,
    buf: &mut AcpTurnBuffer,
) -> Result<(), StdioReadErr> {
    let mut call_optional = |method: &'static str, params: Value| -> (u64, Value) {
        let id = *next_id;
        *next_id += 1;
        (
            id,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            }),
        )
    };

    let mut pending_calls: Vec<(u64, Value)> = Vec::new();
    let config_opts = session_meta
        .get("configOptions")
        .or_else(|| session_meta.get("config_options"))
        .and_then(|v| v.as_array());

    // 1. Mode alignment (ReadOnly -> plan/readonly without forcing `dont_ask` which hard-errors
    //    on web/MCP tools before ACP permission callbacks, Supervised -> default/ask,
    //    Safe -> accept_edits/default, FullAuto -> auto/yolo)
    let mode_candidates: &[&str] = match RuntimePermissionMode::from_str_lossy(cfg.sandbox_mode) {
        RuntimePermissionMode::ReadOnly => {
            &["plan", "read_only", "readonly", "read-only"]
        }
        RuntimePermissionMode::Supervised => &["default", "ask", "supervised", "standard"],
        RuntimePermissionMode::SandboxAskEscalation => {
            &["accept_edits", "acceptedits", "accept-edits", "code", "default"]
        }
        RuntimePermissionMode::FullAuto => &[
            "bypass_permissions",
            "bypasspermissions",
            "yolo",
            "auto",
            "full_auto",
        ],
    };
    let mut mode_set = false;
    if let Some(opts) = config_opts {
        if let Some(mode_opt) = opts.iter().find(|o| {
            let cat = o.get("category").and_then(|v| v.as_str()).unwrap_or("");
            let id = o.get("id").and_then(|v| v.as_str()).unwrap_or("");
            cat.eq_ignore_ascii_case("mode") || id.eq_ignore_ascii_case("mode")
        }) {
            if let (Some(config_id), Some(target_val)) = (
                mode_opt.get("id").and_then(|v| v.as_str()),
                match_config_option_value(mode_opt, mode_candidates),
            ) {
                let current = mode_opt
                    .get("currentValue")
                    .or_else(|| mode_opt.get("current_value"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !current.eq_ignore_ascii_case(target_val) {
                    pending_calls.push(call_optional(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": target_val
                        }),
                    ));
                }
                mode_set = true;
            }
        }
    }
    if !mode_set {
        if let Some(modes_obj) = session_meta.get("modes") {
            if let Some(target_mode) = find_advertised_mode_id(modes_obj, mode_candidates) {
                let current = modes_obj
                    .get("currentModeId")
                    .or_else(|| modes_obj.get("current_mode_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !current.eq_ignore_ascii_case(target_mode) {
                    pending_calls.push(call_optional(
                        "session/set_mode",
                        json!({
                            "sessionId": session_id,
                            "modeId": target_mode
                        }),
                    ));
                }
            }
        }
    }

    // 2. Model selection
    let wanted_model = cfg.model.trim();
    if !wanted_model.is_empty() {
        let mut model_handled = false;
        if let Some(opts) = config_opts {
            if let Some(model_opt) = opts.iter().find(|o| {
                let cat = o.get("category").and_then(|v| v.as_str()).unwrap_or("");
                let id = o.get("id").and_then(|v| v.as_str()).unwrap_or("");
                cat.eq_ignore_ascii_case("model") || id.eq_ignore_ascii_case("model")
            }) {
                if let Some(config_id) = model_opt.get("id").and_then(|v| v.as_str()) {
                    let resolved = match_config_option_value(model_opt, &[wanted_model])
                        .unwrap_or(wanted_model);
                    let current = model_opt
                        .get("currentValue")
                        .or_else(|| model_opt.get("current_value"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !current.eq_ignore_ascii_case(resolved) {
                        pending_calls.push(call_optional(
                            "session/set_config_option",
                            json!({
                                "sessionId": session_id,
                                "configId": config_id,
                                "value": resolved
                            }),
                        ));
                    }
                    model_handled = true;
                }
            }
        }
        if !model_handled {
            if let Some(models_obj) = session_meta.get("models") {
                if let Some(resolved_model) = find_advertised_model_id(models_obj, wanted_model) {
                    let current = models_obj
                        .get("currentModelId")
                        .or_else(|| models_obj.get("current_model_id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !current.eq_ignore_ascii_case(&resolved_model) {
                        pending_calls.push(call_optional(
                            "session/set_model",
                            json!({
                                "sessionId": session_id,
                                "modelId": resolved_model
                            }),
                        ));
                    }
                }
            } else if cfg.provider_id == "agy" {
                // `agy acp` has no `--model` CLI flag; attempt standard `session/set_model`.
                pending_calls.push(call_optional(
                    "session/set_model",
                    json!({
                        "sessionId": session_id,
                        "modelId": wanted_model
                    }),
                ));
            }
        }
    }

    // 3. Effort / thought level selection (only when advertised via `configOptions`)
    let wanted_effort = cfg.effort.trim();
    if !wanted_effort.is_empty() {
        if let Some(opts) = config_opts {
            if let Some(eff_opt) = opts.iter().find(|o| {
                let cat = o
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let id = o
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                matches!(cat.as_str(), "thought_level" | "reasoning_effort" | "effort")
                    || id.contains("effort")
                    || id.contains("thought")
            }) {
                if let (Some(config_id), Some(target_val)) = (
                    eff_opt.get("id").and_then(|v| v.as_str()),
                    match_config_option_value(eff_opt, &[wanted_effort]),
                ) {
                    let current = eff_opt
                        .get("currentValue")
                        .or_else(|| eff_opt.get("current_value"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !current.eq_ignore_ascii_case(target_val) {
                        pending_calls.push(call_optional(
                            "session/set_config_option",
                            json!({
                                "sessionId": session_id,
                                "configId": config_id,
                                "value": target_val
                            }),
                        ));
                    }
                }
            }
        }
    }

    for (req_id, payload) in pending_calls {
        write_json_line(stdin, &payload)
            .await
            .map_err(StdioReadErr::Io)?;
        match wait_for_rpc_response(
            stream,
            budget,
            stdin,
            req_id,
            false,
            cfg.sandbox_mode,
            cfg.platform_mcp,
            cfg.interaction_handler,
            cfg.interaction_ctx,
            raw_stdout,
            buf,
            &cfg.on_stream,
        )
        .await
        {
            Ok(_) => {}
            Err(StdioReadErr::TimedOut) => return Err(StdioReadErr::TimedOut),
            Err(StdioReadErr::Io(err)) => {
                if stream.eof {
                    return Err(StdioReadErr::Io(err));
                }
                // Best-effort optional config RPC rejected by agent (e.g., -32601); continue turn.
            }
        }
    }
    Ok(())
}

/// Execute one complete ACP JSON-RPC 2.0 stdio turn:
/// `initialize` -> `session/load` / `session/fork` / `session/new` -> optional mode/model setup -> `session/prompt`.
#[allow(clippy::too_many_arguments)]
pub async fn run_acp_turn(
    exe: &Path,
    extra_args: &[String],
    cwd: &Path,
    prompt: &str,
    session_id: &str,
    sandbox_mode: &str,
    timeout_secs: u64,
    extra_env: &[(String, String)],
    platform_mcp: Option<&PlatformMcpMount>,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    run_acp_turn_with_config(AcpTurnConfig {
        provider_id: "acp",
        exe,
        extra_args,
        cwd,
        prompt,
        session_id,
        fork_from_session_id: "",
        model: "",
        effort: "",
        sandbox_mode,
        timeout_secs,
        extra_env,
        platform_mcp,
        interaction_handler: None,
        interaction_ctx: None,
        on_stream,
    })
    .await
}

/// Execute one complete ACP JSON-RPC 2.0 stdio turn with optional interactive permission pass-through.
#[allow(clippy::too_many_arguments)]
pub async fn run_acp_turn_with_interactions(
    exe: &Path,
    extra_args: &[String],
    cwd: &Path,
    prompt: &str,
    session_id: &str,
    sandbox_mode: &str,
    timeout_secs: u64,
    extra_env: &[(String, String)],
    platform_mcp: Option<&PlatformMcpMount>,
    interaction_handler: Option<&Arc<dyn RuntimeInteractionHandler>>,
    interaction_ctx: Option<&RuntimeInteractionContext>,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    run_acp_turn_with_config(AcpTurnConfig {
        provider_id: "acp",
        exe,
        extra_args,
        cwd,
        prompt,
        session_id,
        fork_from_session_id: "",
        model: "",
        effort: "",
        sandbox_mode,
        timeout_secs,
        extra_env,
        platform_mcp,
        interaction_handler,
        interaction_ctx,
        on_stream,
    })
    .await
}

/// Execute one complete ACP JSON-RPC 2.0 stdio turn from an [`AcpTurnConfig`], supporting
/// `session/load`, `session/fork`, `session/new`, standard mode/model/effort negotiation,
/// live `session/update` streaming, and interactive `session/request_permission` pass-through.
pub async fn run_acp_turn_with_config(cfg: AcpTurnConfig<'_>) -> ProviderTurnResult {
    let mut cmd = if is_windows_cmd_shim(cfg.exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(cfg.exe);
        c
    } else {
        Command::new(cfg.exe)
    };
    cmd.args(cfg.extra_args)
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
                error: format!(
                    "Failed to spawn ACP command `{}`: {err}",
                    cfg.exe.display()
                ),
                ..Default::default()
            };
        }
    };

    let Some(mut stdin) = child.stdin.take() else {
        return ProviderTurnResult {
            session_id: cfg.session_id.to_string(),
            returncode: 1,
            error: "Failed to open ACP stdin pipe".to_string(),
            ..Default::default()
        };
    };
    let Some(stdout) = child.stdout.take() else {
        return ProviderTurnResult {
            session_id: cfg.session_id.to_string(),
            returncode: 1,
            error: "Failed to open ACP stdout pipe".to_string(),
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

    let cwd_str = cfg.cwd.to_string_lossy().into_owned();
    let mut stream = BufferedLineStream::new(BufReader::new(stdout).lines());
    let mut raw_stdout = String::new();
    let mut buf = AcpTurnBuffer::default();
    let mut active_session_id = cfg.session_id.to_string();
    let mut budget = ActiveTimeoutBudget::new(cfg.timeout_secs);
    let mut next_rpc_id: u64 = 1;

    let outcome = async {
        // 1. Handshake (`initialize`)
        let init_id = next_rpc_id;
        next_rpc_id += 1;
        let init_req = json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": {
                        "readTextFile": false,
                        "writeTextFile": false
                    },
                    "terminal": false
                },
                "clientInfo": {
                    "name": "one-desktop",
                    "title": "One",
                    "version": "0.1.0"
                }
            }
        });
        write_json_line(&mut stdin, &init_req)
            .await
            .map_err(StdioReadErr::Io)?;
        let init_res = wait_for_rpc_response(
            &mut stream,
            &mut budget,
            &mut stdin,
            init_id,
            false,
            cfg.sandbox_mode,
            cfg.platform_mcp,
            cfg.interaction_handler,
            cfg.interaction_ctx,
            &mut raw_stdout,
            &mut buf,
            &cfg.on_stream,
        )
        .await?;

        let agent_caps = init_res.get("agentCapabilities");
        let supports_load_session = agent_caps
            .and_then(|c| c.get("loadSession").or_else(|| c.get("load_session")))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let supports_fork_session = agent_caps
            .and_then(|c| {
                c.get("sessionCapabilities")
                    .or_else(|| c.get("session_capabilities"))
            })
            .and_then(|sc| sc.get("fork"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let supports_http_mcp = agent_caps
            .and_then(|c| {
                c.get("mcpCapabilities")
                    .or_else(|| c.get("mcp_capabilities"))
            })
            .and_then(|m| m.get("http"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mcp_servers: Vec<Value> = if supports_http_mcp {
            cfg.platform_mcp
                .filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
                .map(|m| {
                    vec![json!({
                        "type": "http",
                        "name": m.server_name,
                        "url": m.url,
                        "headers": []
                    })]
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // 2. Resume via `session/load`, fork via `session/fork`, or open `session/new`
        let mut session_ready = false;
        let mut session_meta = Value::Null;

        if !cfg.session_id.trim().is_empty() && supports_load_session {
            let load_id = next_rpc_id;
            next_rpc_id += 1;
            let load_req = json!({
                "jsonrpc": "2.0",
                "id": load_id,
                "method": "session/load",
                "params": {
                    "sessionId": cfg.session_id.trim(),
                    "cwd": cwd_str,
                    "mcpServers": mcp_servers
                }
            });
            write_json_line(&mut stdin, &load_req)
                .await
                .map_err(StdioReadErr::Io)?;
            match wait_for_rpc_response(
                &mut stream,
                &mut budget,
                &mut stdin,
                load_id,
                false, // Ignore history replay notifications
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
                Ok(res) => {
                    active_session_id = cfg.session_id.trim().to_string();
                    session_meta = res;
                    session_ready = true;
                }
                Err(StdioReadErr::TimedOut) => return Err(StdioReadErr::TimedOut),
                Err(StdioReadErr::Io(err)) => {
                    if stream.eof {
                        return Err(StdioReadErr::Io(err));
                    }
                }
            }
        } else if cfg.session_id.trim().is_empty()
            && !cfg.fork_from_session_id.trim().is_empty()
            && supports_fork_session
        {
            let fork_id = next_rpc_id;
            next_rpc_id += 1;
            let fork_req = json!({
                "jsonrpc": "2.0",
                "id": fork_id,
                "method": "session/fork",
                "params": {
                    "sessionId": cfg.fork_from_session_id.trim(),
                    "cwd": cwd_str,
                    "mcpServers": mcp_servers
                }
            });
            write_json_line(&mut stdin, &fork_req)
                .await
                .map_err(StdioReadErr::Io)?;
            match wait_for_rpc_response(
                &mut stream,
                &mut budget,
                &mut stdin,
                fork_id,
                false,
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
                Ok(res) => {
                    if let Some(sid) = res
                        .get("sessionId")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        active_session_id = sid.to_string();
                        session_meta = res;
                        session_ready = true;
                    }
                }
                Err(StdioReadErr::TimedOut) => return Err(StdioReadErr::TimedOut),
                Err(StdioReadErr::Io(err)) => {
                    if stream.eof {
                        return Err(StdioReadErr::Io(err));
                    }
                }
            }
        }

        if !session_ready {
            let new_id = next_rpc_id;
            next_rpc_id += 1;
            let new_req = json!({
                "jsonrpc": "2.0",
                "id": new_id,
                "method": "session/new",
                "params": {
                    "cwd": cwd_str,
                    "mcpServers": mcp_servers
                }
            });
            write_json_line(&mut stdin, &new_req)
                .await
                .map_err(StdioReadErr::Io)?;
            let new_res = wait_for_rpc_response(
                &mut stream,
                &mut budget,
                &mut stdin,
                new_id,
                false,
                cfg.sandbox_mode,
                cfg.platform_mcp,
                cfg.interaction_handler,
                cfg.interaction_ctx,
                &mut raw_stdout,
                &mut buf,
                &cfg.on_stream,
            )
            .await?;
            if let Some(sid) = new_res
                .get("sessionId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                active_session_id = sid.to_string();
            }
            session_meta = new_res;
        }

        // 2b. Optional ACP session configuration (mode, model, effort)
        negotiate_acp_session_options(
            &active_session_id,
            &session_meta,
            &cfg,
            &mut next_rpc_id,
            &mut stream,
            &mut budget,
            &mut stdin,
            &mut raw_stdout,
            &mut buf,
        )
        .await?;

        // 3. Send prompt turn (`session/prompt`) and stream live `session/update` chunks
        let prompt_id = next_rpc_id;
        let prompt_req = json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "method": "session/prompt",
            "params": {
                "sessionId": active_session_id,
                "prompt": [
                    {
                        "type": "text",
                        "text": cfg.prompt
                    }
                ]
            }
        });
        write_json_line(&mut stdin, &prompt_req)
            .await
            .map_err(StdioReadErr::Io)?;
        // Persist the newly opened/forked ACP session ID immediately once `session/prompt` is sent
        // so an interruption on Turn 1 can resume the exact native session on retry.
        if !active_session_id.is_empty() && active_session_id != cfg.session_id.trim() {
            if let Some(ref cb) = cfg.on_stream {
                cb(StreamProgress {
                    session_id: Some(active_session_id.clone()),
                    ..Default::default()
                });
            }
        }
        let prompt_res = wait_for_rpc_response(
            &mut stream,
            &mut budget,
            &mut stdin,
            prompt_id,
            true,
            cfg.sandbox_mode,
            cfg.platform_mcp,
            cfg.interaction_handler,
            cfg.interaction_ctx,
            &mut raw_stdout,
            &mut buf,
            &cfg.on_stream,
        )
        .await?;

        Ok::<Value, StdioReadErr>(prompt_res)
    }
    .await;

    // Close stdin cleanly to signal EOF before waiting/killing child.
    let _ = stdin.shutdown().await;
    drop(stdin);

    let timed_out = matches!(outcome, Err(StdioReadErr::TimedOut));
    if timed_out
        || tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .is_err()
    {
        let _ = child.kill().await;
    }

    let raw_stderr = stderr_handle.await.unwrap_or_default();
    let (final_thinking, final_text) = buf.merged_thinking_and_text();
    let clean_text = final_text.trim().to_string();

    if timed_out {
        return ProviderTurnResult {
            text: clean_text,
            thinking: final_thinking,
            session_id: active_session_id,
            raw_stdout,
            raw_stderr,
            returncode: 124,
            error: format!(
                "ACP agent `{}` timed out after {}s",
                cfg.provider_id, cfg.timeout_secs
            ),
            error_code: "provider.cli_timeout".to_string(),
            error_params: json!({ "provider": cfg.provider_id, "seconds": cfg.timeout_secs }),
            denied_actions: buf.denied_actions,
            activity_steps: buf.steps,
        };
    }

    match outcome {
        Ok(prompt_res) => {
            let stop_reason = prompt_res
                .get("stopReason")
                .or_else(|| prompt_res.get("stop_reason"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let abnormal_stop = matches!(
                stop_reason.to_ascii_lowercase().as_str(),
                "cancelled" | "canceled" | "refusal" | "error"
            );
            if clean_text.is_empty() && (abnormal_stop || !buf.denied_actions.is_empty()) {
                let err_msg = if !buf.denied_actions.is_empty() {
                    format!(
                        "ACP agent `{}` ended with empty output after denied action(s): {}",
                        cfg.provider_id,
                        buf.denied_actions.join(", ")
                    )
                } else {
                    format!(
                        "ACP agent `{}` terminated with empty output (stopReason={stop_reason})",
                        cfg.provider_id
                    )
                };
                return ProviderTurnResult {
                    text: String::new(),
                    thinking: final_thinking,
                    session_id: active_session_id,
                    raw_stdout,
                    raw_stderr,
                    returncode: 1,
                    error: err_msg,
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    ..Default::default()
                };
            }
            ProviderTurnResult {
                text: clean_text,
                thinking: final_thinking,
                session_id: active_session_id,
                raw_stdout,
                raw_stderr,
                returncode: 0,
                error: String::new(),
                denied_actions: buf.denied_actions,
                activity_steps: buf.steps,
                ..Default::default()
            }
        }
        Err(StdioReadErr::Io(rpc_err)) => {
            if !clean_text.is_empty() {
                ProviderTurnResult {
                    text: clean_text,
                    thinking: final_thinking,
                    session_id: active_session_id,
                    raw_stdout,
                    raw_stderr,
                    returncode: 0,
                    error: String::new(),
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    ..Default::default()
                }
            } else {
                let err_detail = if !raw_stderr.trim().is_empty() {
                    let snippet: String = raw_stderr.trim().chars().take(400).collect();
                    format!("{rpc_err}\n{snippet}")
                } else {
                    rpc_err
                };
                ProviderTurnResult {
                    text: String::new(),
                    thinking: final_thinking,
                    session_id: active_session_id,
                    raw_stdout,
                    raw_stderr,
                    returncode: 1,
                    error: err_detail,
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    ..Default::default()
                }
            }
        }
        Err(StdioReadErr::TimedOut) => unreachable!(),
    }
}
