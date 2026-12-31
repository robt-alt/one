mod interactions;
mod probe;
mod updates;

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
    RuntimeInteractionRequest, RuntimePermissionMode,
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
use crate::infra::providers::usage_collector::parse_acp_wire_usage;
use crate::infra::providers::{StreamCallback, StreamProgress};
use crate::sessions::OpenedSession;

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
    pub runtime_pool: Option<&'a Arc<PersistentRuntimePool>>,
    pub persistent_slot_key: Option<&'a str>,
    pub on_stream: Option<StreamCallback>,
}

/// Detect ACP / `agy` failures emitted as ordinary assistant text chunks with `stopReason = "end_turn"`
/// instead of JSON-RPC errors (e.g. `⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M557: model not found`).
pub fn is_disguised_acp_executor_error(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 600 {
        return false;
    }
    let stripped = trimmed
        .trim_start_matches('⚠')
        .trim_start_matches('\u{fe0f}')
        .trim_start();
    let lower = stripped.to_ascii_lowercase();
    lower.starts_with("failed to construct executor:")
        || lower.starts_with("error: failed to construct executor:")
}

fn is_retryable_disguised_executor_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("unknown model key")
        || lower.contains("model not found")
        || lower.contains("loadcodeassist")
}

fn compute_acp_fingerprint(cfg: &AcpTurnConfig<'_>) -> String {
    let mut owned: Vec<String> = Vec::new();
    owned.push("acp".to_string());
    owned.push(cfg.provider_id.to_string());
    owned.push(cfg.exe.to_string_lossy().into_owned());
    owned.push(cfg.cwd.to_string_lossy().into_owned());
    owned.push(cfg.sandbox_mode.to_string());
    owned.push(cfg.model.to_string());
    owned.push(cfg.effort.to_string());
    owned.push(format!("args:{}", cfg.extra_args.len()));
    for a in cfg.extra_args {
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

struct AcpPersistentRuntime {
    provider_id: String,
    fingerprint: String,
    session_id: String,
    child: ManagedChild,
    stdin: ManagedStdin,
    stream: BufferedLineStream,
    stderr: StderrRing,
    next_rpc_id: u64,
}

impl PooledRuntime for AcpPersistentRuntime {
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }

    fn runtime_kind(&self) -> &'static str {
        "acp"
    }

    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn is_alive(&mut self) -> bool {
        !self.stream.eof && matches!(self.child.try_wait(), Ok(None))
    }

    fn shutdown_graceful(mut self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let _ = self.stdin.shutdown().await;
            drop(self.stdin);
            if tokio::time::timeout(Duration::from_millis(400), self.child.wait())
                .await
                .is_err()
            {
                let _ = self.child.terminate_tree(Duration::from_millis(200)).await;
            }
        })
    }
}

async fn teardown_acp_runtime(mut rt: AcpPersistentRuntime, force_kill: bool) -> String {
    let _ = rt.stdin.shutdown().await;
    drop(rt.stdin);
    if force_kill
        || tokio::time::timeout(Duration::from_secs(2), rt.child.wait())
            .await
            .is_err()
    {
        let _ = rt.child.terminate_tree(Duration::from_millis(250)).await;
    }
    rt.stderr.flush_after_exit(Duration::from_millis(400)).await
}

enum AcpRetrySignal {
    None,
    WarmPipeFailed,
    DisguisedExecutorError,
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
    stdin: &mut ManagedStdin,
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
                        .filter(|_| {
                            should_prompt_acp_permission(&params, mode, platform_mcp, interaction_ctx)
                        })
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

/// Select preferred ACP mode IDs for `(provider_id, sandbox_mode)`.
/// For `agy` under `ReadOnly`, avoid `"plan"` because AGY's plan mode injects a ~3,700-char
/// `/plan` Implementation Plan template on every turn; `"default"` ("Ask before edits and
/// commands") paired with One's ACP readonly permission handler deterministically rejects all
/// file edits and shell commands without prompt bloat.
fn acp_mode_candidates(provider_id: &str, sandbox_mode: &str) -> &'static [&'static str] {
    match RuntimePermissionMode::from_str_lossy(sandbox_mode) {
        RuntimePermissionMode::ReadOnly => {
            if provider_id.eq_ignore_ascii_case("agy") {
                &["read_only", "readonly", "read-only", "default"]
            } else {
                &["plan", "read_only", "readonly", "read-only"]
            }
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
    }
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
    stdin: &mut ManagedStdin,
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

    // 1. Mode alignment (see `acp_mode_candidates` for per-provider ReadOnly strategy)
    let mode_candidates = acp_mode_candidates(cfg.provider_id, cfg.sandbox_mode);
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
            Err(StdioReadErr::Cancelled) => return Err(StdioReadErr::Cancelled),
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
        runtime_pool: None,
        persistent_slot_key: None,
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
        runtime_pool: None,
        persistent_slot_key: None,
        on_stream,
    })
    .await
}

/// Execute one complete ACP JSON-RPC 2.0 stdio turn from an [`AcpTurnConfig`], supporting
/// persistent subprocess pooling (`PersistentRuntimePool`), `session/load`, `session/fork`,
/// `session/new`, standard mode/model/effort negotiation, live `session/update` streaming,
/// interactive `session/request_permission` pass-through, and transparent 1-shot recovery on
/// dead warm pipes or transient disguised executor errors (e.g. `agy` `loadCodeAssist` EOF).
pub async fn run_acp_turn_with_config(cfg: AcpTurnConfig<'_>) -> ProviderTurnResult {
    run_acp_turn_with_config_controlled(cfg, false, None).await
}

/// Controlled ACP JSON-RPC turn execution enforcing P0-8 strict session/permit gating,
/// cooperative `CancellationToken`, and zero post-`session/prompt` blind cold retries.
pub async fn run_acp_turn_with_config_controlled(
    cfg: AcpTurnConfig<'_>,
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> ProviderTurnResult {
    let effective_strict =
        strict_session_mode || control.is_some_and(|c| c.strict_session_mode);
    let (first_res, signal) =
        run_acp_turn_once(&cfg, true, effective_strict, control).await;
    if effective_strict || first_res.outcome_unknown {
        return first_res;
    }
    match signal {
        AcpRetrySignal::None => first_res,
        AcpRetrySignal::WarmPipeFailed => {
            tracing::warn!(
                "[acp] warm pooled runtime failed on `{}` (slot={:?}); cold-retrying once",
                cfg.provider_id,
                cfg.persistent_slot_key
            );
            let (retry_res, _) =
                run_acp_turn_once(&cfg, false, effective_strict, control).await;
            retry_res
        }
        AcpRetrySignal::DisguisedExecutorError => {
            tracing::warn!(
                "[acp] transient disguised executor error on `{}` ({}); cold-retrying once",
                cfg.provider_id,
                first_res.error
            );
            if let Some(ref cb) = cfg.on_stream {
                cb(StreamProgress::default());
            }
            let (retry_res, _) =
                run_acp_turn_once(&cfg, false, effective_strict, control).await;
            retry_res
        }
    }
}

async fn run_acp_turn_once(
    cfg: &AcpTurnConfig<'_>,
    allow_warm: bool,
    strict_session_mode: bool,
    control: Option<&TurnControl>,
) -> (ProviderTurnResult, AcpRetrySignal) {
    let pool_slot = cfg.runtime_pool.zip(
        cfg.persistent_slot_key
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    );
    let fingerprint = compute_acp_fingerprint(cfg);

    let mut raw_stdout = String::new();
    let mut buf = AcpTurnBuffer::default();
    let mut budget =
        ActiveTimeoutBudget::with_cancel(cfg.timeout_secs, control.map(|c| c.cancel.clone()));
    if control.is_some_and(TurnControl::is_cancelled) {
        return (
            ProviderTurnResult::coded_error(
                cfg.session_id,
                130,
                "provider.cancelled",
                json!({ "provider": cfg.provider_id }),
                format!("ACP agent `{}` cancelled before launch", cfg.provider_id),
            ),
            AcpRetrySignal::None,
        );
    }

    let warm_rt = if allow_warm {
        pool_slot.and_then(|(pool, slot)| {
            pool.checkout::<AcpPersistentRuntime>(slot, &fingerprint, cfg.session_id)
        })
    } else {
        None
    };

    let (mut rt, was_warm) = if let Some(warm) = warm_rt {
        warm.stderr.clear();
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
            .args(cfg.extra_args.iter().cloned())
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
                        error: format!(
                            "Failed to spawn ACP command `{}`: {err}",
                            cfg.exe.display()
                        ),
                        ..Default::default()
                    },
                    AcpRetrySignal::None,
                );
            }
        };

        let Some(stdin) = child.take_stdin() else {
            let _ = child.terminate_tree(Duration::from_millis(150)).await;
            return (
                ProviderTurnResult {
                    session_id: cfg.session_id.to_string(),
                    returncode: 1,
                    error: "Failed to open ACP stdin pipe".to_string(),
                    ..Default::default()
                },
                AcpRetrySignal::None,
            );
        };
        let Some(stdout) = child.take_stdout() else {
            let _ = child.terminate_tree(Duration::from_millis(150)).await;
            return (
                ProviderTurnResult {
                    session_id: cfg.session_id.to_string(),
                    returncode: 1,
                    error: "Failed to open ACP stdout pipe".to_string(),
                    ..Default::default()
                },
                AcpRetrySignal::None,
            );
        };
        let stderr = match child.take_stderr() {
            Some(pipe) => StderrRing::spawn(pipe),
            None => StderrRing::default(),
        };

        let mut rt = AcpPersistentRuntime {
            provider_id: cfg.provider_id.to_string(),
            fingerprint,
            session_id: cfg.session_id.to_string(),
            child,
            stdin,
            stream: BufferedLineStream::new(BufReader::new(stdout).lines()),
            stderr,
            next_rpc_id: 1,
        };

        let cwd_str = cfg.cwd.to_string_lossy().into_owned();
        let init_outcome = async {
            // 1. Handshake (`initialize`)
            let init_id = rt.next_rpc_id;
            rt.next_rpc_id += 1;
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
            write_json_line(&mut rt.stdin, &init_req)
                .await
                .map_err(StdioReadErr::Io)?;
            let init_res = wait_for_rpc_response(
                &mut rt.stream,
                &mut budget,
                &mut rt.stdin,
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
                let load_id = rt.next_rpc_id;
                rt.next_rpc_id += 1;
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
                write_json_line(&mut rt.stdin, &load_req)
                    .await
                    .map_err(StdioReadErr::Io)?;
                match wait_for_rpc_response(
                    &mut rt.stream,
                    &mut budget,
                    &mut rt.stdin,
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
                        let confirmed_sid = res
                            .get("sessionId")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if strict_session_mode {
                            if let Some(got) = confirmed_sid {
                                if got != cfg.session_id.trim() {
                                    return Err(StdioReadErr::Io(format!(
                                        "ACP session/load returned mismatched sessionId `{got}` (expected `{}`)",
                                        cfg.session_id.trim()
                                    )));
                                }
                            }
                        }
                        rt.session_id = cfg.session_id.trim().to_string();
                        session_meta = res;
                        session_ready = true;
                    }
                    Err(StdioReadErr::Cancelled) => return Err(StdioReadErr::Cancelled),
                    Err(StdioReadErr::TimedOut) => return Err(StdioReadErr::TimedOut),
                    Err(StdioReadErr::Io(err)) => {
                        if rt.stream.eof || strict_session_mode {
                            return Err(StdioReadErr::Io(err));
                        }
                    }
                }
            } else if !cfg.session_id.trim().is_empty() && strict_session_mode {
                return Err(StdioReadErr::Io(format!(
                    "ACP agent `{}` does not advertise `loadSession` required for strict resume",
                    cfg.provider_id
                )));
            } else if cfg.session_id.trim().is_empty()
                && !cfg.fork_from_session_id.trim().is_empty()
                && supports_fork_session
            {
                let fork_id = rt.next_rpc_id;
                rt.next_rpc_id += 1;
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
                write_json_line(&mut rt.stdin, &fork_req)
                    .await
                    .map_err(StdioReadErr::Io)?;
                match wait_for_rpc_response(
                    &mut rt.stream,
                    &mut budget,
                    &mut rt.stdin,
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
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if strict_session_mode && sid == cfg.fork_from_session_id.trim() {
                                return Err(StdioReadErr::Io(format!(
                                    "ACP session/fork returned source sessionId `{sid}`; refusing to overwrite source session"
                                )));
                            }
                            rt.session_id = sid.to_string();
                            session_meta = res;
                            session_ready = true;
                        } else if strict_session_mode {
                            return Err(StdioReadErr::Io(
                                "ACP session/fork did not return a new sessionId".to_string(),
                            ));
                        }
                    }
                    Err(StdioReadErr::Cancelled) => return Err(StdioReadErr::Cancelled),
                    Err(StdioReadErr::TimedOut) => return Err(StdioReadErr::TimedOut),
                    Err(StdioReadErr::Io(err)) => {
                        if rt.stream.eof || strict_session_mode {
                            return Err(StdioReadErr::Io(err));
                        }
                    }
                }
            } else if cfg.session_id.trim().is_empty()
                && !cfg.fork_from_session_id.trim().is_empty()
                && strict_session_mode
            {
                return Err(StdioReadErr::Io(format!(
                    "ACP agent `{}` does not advertise `sessionCapabilities.fork` required for strict fork",
                    cfg.provider_id
                )));
            }

            if !session_ready {
                let new_id = rt.next_rpc_id;
                rt.next_rpc_id += 1;
                let new_req = json!({
                    "jsonrpc": "2.0",
                    "id": new_id,
                    "method": "session/new",
                    "params": {
                        "cwd": cwd_str,
                        "mcpServers": mcp_servers
                    }
                });
                write_json_line(&mut rt.stdin, &new_req)
                    .await
                    .map_err(StdioReadErr::Io)?;
                let new_res = wait_for_rpc_response(
                    &mut rt.stream,
                    &mut budget,
                    &mut rt.stdin,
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
                    rt.session_id = sid.to_string();
                }
                session_meta = new_res;
            }

            // 2b. Optional ACP session configuration (mode, model, effort)
            negotiate_acp_session_options(
                &rt.session_id,
                &session_meta,
                cfg,
                &mut rt.next_rpc_id,
                &mut rt.stream,
                &mut budget,
                &mut rt.stdin,
                &mut raw_stdout,
                &mut buf,
            )
            .await?;

            Ok::<(), StdioReadErr>(())
        }
        .await;

        if let Err(err) = init_outcome {
            let sid = rt.session_id.clone();
            let timed_out = matches!(err, StdioReadErr::TimedOut);
            let raw_stderr = teardown_acp_runtime(rt, true).await;
            let (final_thinking, final_text) = buf.merged_thinking_and_text();
            let clean_text = final_text.trim().to_string();
            return match err {
                StdioReadErr::Cancelled => (
                    ProviderTurnResult {
                        text: clean_text,
                        thinking: final_thinking,
                        session_id: sid,
                        raw_stdout,
                        raw_stderr,
                        returncode: 130,
                        error: format!("ACP agent `{}` cancelled during handshake", cfg.provider_id),
                        error_code: "provider.cancelled".to_string(),
                        error_params: json!({ "provider": cfg.provider_id }),
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        ..Default::default()
                    },
                    AcpRetrySignal::None,
                ),
                StdioReadErr::TimedOut => (
                    ProviderTurnResult {
                        text: clean_text,
                        thinking: final_thinking,
                        session_id: sid,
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
                        ..Default::default()
                    },
                    AcpRetrySignal::None,
                ),
                StdioReadErr::Io(rpc_err) => {
                    let _ = timed_out;
                    let err_detail = if !raw_stderr.trim().is_empty() {
                        let snippet: String = raw_stderr.trim().chars().take(400).collect();
                        format!("{rpc_err}\n{snippet}")
                    } else {
                        rpc_err
                    };
                    (
                        ProviderTurnResult {
                            text: String::new(),
                            thinking: final_thinking,
                            session_id: sid,
                            raw_stdout,
                            raw_stderr,
                            returncode: 1,
                            error: err_detail,
                            error_code: if strict_session_mode {
                                "provider.session_unavailable".to_string()
                            } else {
                                String::new()
                            },
                            denied_actions: buf.denied_actions,
                            activity_steps: buf.steps,
                            ..Default::default()
                        },
                        AcpRetrySignal::None,
                    )
                }
            };
        }

        (rt, false)
    };

    // P0-8: Gate `session/prompt` behind verified session identity, cancellation & single-use SendPermit.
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
            provider_scope: cfg.provider_id.to_string(),
            native_id: (!rt.session_id.is_empty()).then(|| rt.session_id.clone()),
            source_native_id: (!cfg.fork_from_session_id.trim().is_empty())
                .then(|| cfg.fork_from_session_id.trim().to_string()),
            handshake_ref: format!(
                "acp:{}:{}:{}",
                cfg.provider_id,
                if was_warm { "warm" } else { "cold" },
                rt.session_id
            ),
            process: Some(rt.child.process_identity()),
            remote_job_id: None,
        };
        if let Err(abort) = ctrl.authorize_prompt_send(opened) {
            let _ = teardown_acp_runtime(rt, true).await;
            return (abort.into_turn_result(cfg.session_id), AcpRetrySignal::None);
        }
    }

    // 3. Send prompt turn (`session/prompt`) and stream live `session/update` chunks
    let mut prompt_written = false;
    let outcome = async {
        let prompt_id = rt.next_rpc_id;
        rt.next_rpc_id += 1;
        let prompt_req = json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "method": "session/prompt",
            "params": {
                "sessionId": rt.session_id,
                "prompt": [
                    {
                        "type": "text",
                        "text": cfg.prompt
                    }
                ]
            }
        });
        prompt_written = true;
        write_json_line(&mut rt.stdin, &prompt_req)
            .await
            .map_err(StdioReadErr::Io)?;
        // Persist the newly opened/forked ACP session ID immediately once `session/prompt` is sent
        // so an interruption on Turn 1 can resume the exact native session on retry.
        if !was_warm && !rt.session_id.is_empty() && rt.session_id != cfg.session_id.trim() {
            if let Some(ref cb) = cfg.on_stream {
                cb(StreamProgress {
                    session_id: Some(rt.session_id.clone()),
                    ..Default::default()
                });
            }
        }
        wait_for_rpc_response(
            &mut rt.stream,
            &mut budget,
            &mut rt.stdin,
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
        .await
    }
    .await;

    let active_session_id = rt.session_id.clone();
    let (final_thinking, final_text) = buf.merged_thinking_and_text();
    let clean_text = final_text.trim().to_string();

    match outcome {
        Err(StdioReadErr::Cancelled) => {
            if !active_session_id.is_empty() {
                let cancel_notif = json!({
                    "jsonrpc": "2.0",
                    "method": "session/cancel",
                    "params": { "sessionId": active_session_id }
                });
                let _ = write_json_line(&mut rt.stdin, &cancel_notif).await;
            }
            let raw_stderr = teardown_acp_runtime(rt, true).await;
            (
                ProviderTurnResult {
                    text: clean_text,
                    thinking: final_thinking,
                    session_id: active_session_id,
                    raw_stdout,
                    raw_stderr,
                    returncode: 130,
                    error: format!("ACP agent `{}` turn cancelled", cfg.provider_id),
                    error_code: "provider.cancelled".to_string(),
                    error_params: json!({ "provider": cfg.provider_id }),
                    denied_actions: buf.denied_actions,
                    activity_steps: buf.steps,
                    outcome_unknown: prompt_written,
                    ..Default::default()
                },
                AcpRetrySignal::None,
            )
        }
        Err(StdioReadErr::TimedOut) => {
            let raw_stderr = teardown_acp_runtime(rt, true).await;
            (
                ProviderTurnResult {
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
                    outcome_unknown: prompt_written,
                    ..Default::default()
                },
                AcpRetrySignal::None,
            )
        }
        Ok(prompt_res) => {
            if is_disguised_acp_executor_error(&clean_text) {
                let raw_stderr = teardown_acp_runtime(rt, false).await;
                // P0-8: In strict mode, NEVER resend based on returned text after `session/prompt`.
                let signal = if !strict_session_mode && is_retryable_disguised_executor_error(&clean_text) {
                    AcpRetrySignal::DisguisedExecutorError
                } else {
                    AcpRetrySignal::None
                };
                return (
                    ProviderTurnResult {
                        text: String::new(),
                        thinking: final_thinking,
                        session_id: active_session_id,
                        raw_stdout,
                        raw_stderr,
                        returncode: 1,
                        error: clean_text,
                        error_code: if prompt_written && strict_session_mode {
                            "provider.outcome_unknown".to_string()
                        } else {
                            String::new()
                        },
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        outcome_unknown: prompt_written && strict_session_mode,
                        ..Default::default()
                    },
                    signal,
                );
            }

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
                let raw_stderr = teardown_acp_runtime(rt, false).await;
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
                return (
                    ProviderTurnResult {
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
                    },
                    AcpRetrySignal::None,
                );
            }

            // Healthy completed turn: return live runtime to pool if opted in, otherwise tear down.
            let raw_stderr = if let Some((pool, slot_key)) = pool_slot {
                if !active_session_id.is_empty() && !abnormal_stop && rt.is_alive() {
                    let snap = rt.stderr.snapshot();
                    pool.checkin(
                        RuntimeSlotMeta::from_slot(slot_key, cfg.provider_id),
                        Box::new(rt),
                    );
                    snap
                } else {
                    teardown_acp_runtime(rt, false).await
                }
            } else {
                teardown_acp_runtime(rt, false).await
            };

            let wire_usage = parse_acp_wire_usage(
                cfg.provider_id,
                &prompt_res,
                buf.context_used,
                buf.context_size,
                buf.cost_usd,
            );
            (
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
                    usage: wire_usage,
                    ..Default::default()
                },
                AcpRetrySignal::None,
            )
        }
        Err(StdioReadErr::Io(rpc_err)) => {
            let raw_stderr = teardown_acp_runtime(rt, true).await;
            if !clean_text.is_empty() {
                (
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
                    },
                    AcpRetrySignal::None,
                )
            } else {
                let err_detail = if !raw_stderr.trim().is_empty() {
                    let snippet: String = raw_stderr.trim().chars().take(400).collect();
                    format!("{rpc_err}\n{snippet}")
                } else {
                    rpc_err
                };
                let signal = if !strict_session_mode && was_warm {
                    AcpRetrySignal::WarmPipeFailed
                } else {
                    AcpRetrySignal::None
                };
                let unknown = prompt_written && strict_session_mode;
                (
                    ProviderTurnResult {
                        text: String::new(),
                        thinking: final_thinking,
                        session_id: active_session_id,
                        raw_stdout,
                        raw_stderr,
                        returncode: 1,
                        error: err_detail,
                        error_code: if unknown {
                            "provider.outcome_unknown".to_string()
                        } else {
                            String::new()
                        },
                        denied_actions: buf.denied_actions,
                        activity_steps: buf.steps,
                        outcome_unknown: unknown,
                        ..Default::default()
                    },
                    signal,
                )
            }
        }
    }
}

#[cfg(test)]
#[path = "acp_client_tests.rs"]
mod tests;
