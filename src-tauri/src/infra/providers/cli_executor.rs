use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::domain::agent::Agent;
use crate::domain::message::Message;
use crate::domain::provider::ProviderTurnResult;
use crate::domain::room::Room;
use crate::execution::wire::Mode;
use crate::infra::process::{ManagedChild, ProcessStdio, ProcessTreeSpec};
use crate::infra::providers::adapter::{ProbeContext, ProbeOutcome, TurnControl};
use crate::infra::providers::cli_locator::{
    build_augmented_path, is_windows_cmd_shim, resolve_cli_for_provider,
};
use crate::infra::providers::output_parser::{
    extract_denied_actions, extract_stream_error_diagnostic, parse_json_or_jsonl,
};
use crate::infra::providers::stream_decoder::{DefaultCliStreamDecoder, StreamEventDecoder};
use crate::infra::providers::{LocalProviderContext, StreamCallback, StreamProgress};
use crate::sessions::OpenedSession;
use crate::shared::paths::{default_workspace_dir, resolve_existing_dir, unbound_workspace_dir};

const EFFORT_ORDER: &[&str] = &["none", "low", "medium", "high", "xhigh", "max", "ultra"];

/// Concrete CLI process specification produced by a CLI-based [`ProviderAdapter`].
pub struct CliInvocation {
    pub provider_id: &'static str,
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub extra_env: Vec<(String, String)>,
    pub stdin_bytes: Option<Vec<u8>>,
    pub last_msg_file: Option<PathBuf>,
    pub temp_dir: Option<tempfile::TempDir>,
}

/// Resolve a provider binary using user overrides, One-managed CLI directory, and system `PATH`.
pub fn resolve_provider_binary(
    provider_id: &str,
    cli_name: &str,
    local_ctx: Option<&LocalProviderContext>,
) -> Option<PathBuf> {
    let custom = local_ctx
        .and_then(|c| c.provider_configs.get(provider_id))
        .map(|cfg| cfg.binary_path.as_str())
        .unwrap_or("");
    let runtime_dir = local_ctx.and_then(|c| c.runtime_dir.as_deref());
    resolve_cli_for_provider(provider_id, cli_name, custom, runtime_dir).map(|(p, _)| p)
}

/// Collect user-configured runtime environment variables scoped to one provider.
pub fn collect_provider_env(
    provider_id: &str,
    local_ctx: Option<&LocalProviderContext>,
) -> Vec<(String, String)> {
    let mut env_pairs = Vec::new();
    if let Some(cfg) = local_ctx.and_then(|c| c.provider_configs.get(provider_id)) {
        for (k, v) in &cfg.env {
            let kt = k.trim();
            let vt = v.trim();
            if !kt.is_empty() && !vt.is_empty() {
                env_pairs.push((kt.to_string(), vt.to_string()));
            }
        }
    }
    env_pairs
}

/// Probe a CLI executable honoring user `binary_path` override and One-managed CLI directories.
pub fn probe_cli_for_provider(
    provider_id: &str,
    cli_name: &str,
    ctx: &ProbeContext<'_>,
) -> ProbeOutcome {
    match resolve_cli_for_provider(
        provider_id,
        cli_name,
        ctx.custom_binary_path(provider_id),
        ctx.runtime_dir,
    ) {
        Some((path, managed)) => ProbeOutcome::ready(path.to_string_lossy().into_owned(), managed, ""),
        None => ProbeOutcome::default(),
    }
}

/// Run a short synchronous CLI helper command (such as listing models or checking version).
pub fn run_cli_sync_with_exe(
    exe: &Path,
    args: &[&str],
    extra_env: &[(String, String)],
) -> Option<String> {
    let mut cmd = if is_windows_cmd_shim(exe) {
        let mut c = StdCommand::new("cmd.exe");
        c.arg("/C").arg(exe);
        c
    } else {
        StdCommand::new(exe)
    };
    cmd.args(args).env("PATH", build_augmented_path());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let output = cmd.output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Resolve the effective working directory for an agent turn.
/// - When the room inherits a bound local directory from its parent project (`room.cwd`),
///   run directly in that directory.
/// - When `room.cwd` is empty (parent project is a pure classification folder with no bound
///   code repo), run in a clean empty neutral directory so CLI agents never attach to an
///   unrelated local codebase.
pub fn resolve_turn_cwd(room: &Room, _agent: &Agent) -> PathBuf {
    if !room.cwd.trim().is_empty() {
        let fallback_ws = default_workspace_dir();
        return resolve_existing_dir(room.cwd.as_str(), &fallback_ws);
    }
    unbound_workspace_dir()
}

pub fn effective_sandbox_mode(agent: &Agent) -> &str {
    if agent.sandbox_mode.trim().is_empty() {
        "safe"
    } else {
        agent.sandbox_mode.as_str()
    }
}

pub fn collect_image_paths(messages: &[Message]) -> Vec<String> {
    let mut imgs = Vec::new();
    for msg in messages {
        for att in &msg.attachments {
            if att.mime.starts_with("image/")
                && !att.path.is_empty()
                && Path::new(&att.path).is_file()
            {
                imgs.push(att.path.clone());
            }
        }
    }
    imgs
}

/// Guard against Windows CreateProcess 32KB command-line argument limits for flag-passed prompts.
pub fn truncate_windows_cli_prompt(prompt: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        if prompt.len() > 28_000 {
            let mut truncated: String = prompt.chars().take(12_000).collect();
            truncated.push_str("\n…[prompt truncated for Windows CLI limit]…\n");
            let total = prompt.chars().count();
            let tail: String = prompt.chars().skip(total.saturating_sub(12_000)).collect();
            truncated.push_str(&tail);
            return truncated;
        }
    }
    prompt.to_string()
}

pub fn sort_efforts(efforts: Vec<String>) -> Vec<String> {
    let unique: HashSet<String> = efforts
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out: Vec<String> = EFFORT_ORDER
        .iter()
        .filter(|e| unique.contains(**e))
        .map(|e| (*e).to_string())
        .collect();
    let known: HashSet<&str> = EFFORT_ORDER.iter().copied().collect();
    let mut rest: Vec<String> = unique
        .into_iter()
        .filter(|e| !known.contains(e.as_str()))
        .collect();
    rest.sort();
    out.extend(rest);
    out
}

pub fn standard_efforts() -> Vec<String> {
    vec![
        "low".to_string(),
        "medium".to_string(),
        "high".to_string(),
        "xhigh".to_string(),
        "max".to_string(),
    ]
}

/// Spawn and stream one isolated non-interactive CLI subprocess cross-platform (macOS & Windows).
/// Execute a CLI invocation using One's default multi-protocol [`StreamEventDecoder`].
pub async fn execute_cli_invocation(
    inv: CliInvocation,
    session_id: &str,
    timeout_secs: u64,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    execute_cli_invocation_controlled(inv, session_id, timeout_secs, on_stream, None).await
}

/// Execute a CLI invocation under an optional [`TurnControl`] envelope (P0-8/P0-9).
pub async fn execute_cli_invocation_controlled(
    inv: CliInvocation,
    session_id: &str,
    timeout_secs: u64,
    on_stream: Option<StreamCallback>,
    control: Option<&TurnControl>,
) -> ProviderTurnResult {
    execute_cli_invocation_with_decoder_controlled(
        inv,
        Box::new(DefaultCliStreamDecoder::new()),
        session_id,
        timeout_secs,
        on_stream,
        control,
    )
    .await
}

/// Execute a CLI invocation using any adapter-provided [`StreamEventDecoder`] implementation,
/// normalizing provider-specific JSONL lines into One's internal `ExecutionStep` stream.
pub async fn execute_cli_invocation_with_decoder(
    inv: CliInvocation,
    decoder: Box<dyn StreamEventDecoder>,
    session_id: &str,
    timeout_secs: u64,
    on_stream: Option<StreamCallback>,
) -> ProviderTurnResult {
    execute_cli_invocation_with_decoder_controlled(
        inv,
        decoder,
        session_id,
        timeout_secs,
        on_stream,
        None,
    )
    .await
}

pub async fn execute_cli_invocation_with_decoder_controlled(
    inv: CliInvocation,
    mut decoder: Box<dyn StreamEventDecoder>,
    session_id: &str,
    timeout_secs: u64,
    on_stream: Option<StreamCallback>,
    control: Option<&TurnControl>,
) -> ProviderTurnResult {
    let CliInvocation {
        provider_id,
        exe,
        args,
        cwd,
        extra_env,
        stdin_bytes,
        last_msg_file,
        temp_dir,
    } = inv;

    // P0-8: For one-shot CLI invocations whose args/stdin contain the prompt payload, authorize
    // SendPermit & cancellation BEFORE spawning the OS process.
    if let Some(ctrl) = control {
        let mode = if session_id.trim().is_empty() {
            Mode::Fresh
        } else {
            Mode::Resume
        };
        let opened = OpenedSession {
            observed_mode: mode,
            provider_scope: provider_id.to_string(),
            native_id: (!session_id.trim().is_empty()).then(|| session_id.trim().to_string()),
            source_native_id: None,
            handshake_ref: format!("cli_oneshot:{provider_id}"),
            process: None,
            remote_job_id: None,
        };
        if let Err(abort) = ctrl.authorize_prompt_send(opened) {
            return abort.into_turn_result(session_id);
        }
    }

    let mut spec = if is_windows_cmd_shim(&exe) {
        let mut s = ProcessTreeSpec::new("cmd.exe");
        s.args.push("/C".to_string());
        s.args.push(exe.to_string_lossy().into_owned());
        s
    } else {
        ProcessTreeSpec::new(&exe)
    };
    spec = spec
        .args(args)
        .cwd(&cwd)
        .env("PATH", build_augmented_path())
        .envs(extra_env)
        .stdin(if stdin_bytes.is_some() {
            ProcessStdio::Piped
        } else {
            ProcessStdio::Null
        })
        .stdout(ProcessStdio::Piped)
        .stderr(ProcessStdio::Piped);

    let mut child = match ManagedChild::spawn(spec) {
        Ok(c) => c,
        Err(err) => {
            return ProviderTurnResult {
                session_id: session_id.to_string(),
                returncode: 1,
                error: format!("Failed to spawn `{provider_id}`: {err}"),
                ..Default::default()
            };
        }
    };

    if let Some(bytes) = stdin_bytes {
        if let Some(mut stdin) = child.take_stdin() {
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        }
    }

    let stdout_pipe = child.take_stdout();
    let stderr_pipe = child.take_stderr();

    let mut stdout_s = String::new();
    let mut stderr_s = String::new();
    let mut emitted_session_id = session_id.trim().to_string();

    enum CliWaitOutcome {
        Finished(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let wait_outcome = {
        let stream_fut = async {
            let stdout_task = async {
                if let Some(out) = stdout_pipe {
                    let mut reader = BufReader::new(out).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        if !stdout_s.is_empty() {
                            stdout_s.push('\n');
                        }
                        stdout_s.push_str(&line);
                        let delta = decoder.feed_line(&line);
                        let discovered_sid = decoder.session_id().trim();
                        let mut fresh_sid = if !discovered_sid.is_empty()
                            && discovered_sid != emitted_session_id
                        {
                            emitted_session_id = discovered_sid.to_string();
                            Some(discovered_sid.to_string())
                        } else {
                            None
                        };
                        if let Some(ref cb) = on_stream {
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
                    }
                }
            };
            let stderr_task = async {
                if let Some(mut err) = stderr_pipe {
                    let _ = err.read_to_string(&mut stderr_s).await;
                }
            };
            tokio::join!(stdout_task, stderr_task);
            child.wait().await
        };

        let cancel_tok = control.map(|c| c.cancel.clone());
        match (timeout_secs > 0, cancel_tok) {
            (true, Some(tok)) => {
                tokio::select! {
                    biased;
                    _ = tok.cancelled() => CliWaitOutcome::Cancelled,
                    res = tokio::time::timeout(Duration::from_secs(timeout_secs), stream_fut) => match res {
                        Ok(st) => CliWaitOutcome::Finished(st),
                        Err(_) => CliWaitOutcome::TimedOut,
                    }
                }
            }
            (true, None) => match tokio::time::timeout(Duration::from_secs(timeout_secs), stream_fut).await {
                Ok(st) => CliWaitOutcome::Finished(st),
                Err(_) => CliWaitOutcome::TimedOut,
            },
            (false, Some(tok)) => {
                tokio::select! {
                    biased;
                    _ = tok.cancelled() => CliWaitOutcome::Cancelled,
                    st = stream_fut => CliWaitOutcome::Finished(st),
                }
            }
            (false, None) => CliWaitOutcome::Finished(stream_fut.await),
        }
    };

    let status_res = match wait_outcome {
        CliWaitOutcome::Finished(res) => res,
        CliWaitOutcome::Cancelled => {
            let _ = child.terminate_tree(Duration::from_millis(400)).await;
            let live_sid = if !decoder.session_id().is_empty() {
                decoder.session_id().to_string()
            } else {
                let (_, parsed_sid) = parse_json_or_jsonl(&stdout_s);
                if !parsed_sid.is_empty() {
                    parsed_sid
                } else {
                    session_id.to_string()
                }
            };
            return ProviderTurnResult {
                text: decoder.best_text(),
                thinking: decoder.thinking_text().to_string(),
                session_id: live_sid,
                raw_stdout: stdout_s,
                raw_stderr: stderr_s,
                returncode: 130,
                error: format!("CLI `{provider_id}` cancelled"),
                error_code: "provider.cancelled".to_string(),
                error_params: serde_json::json!({ "provider": provider_id }),
                denied_actions: Vec::new(),
                activity_steps: decoder.steps().to_vec(),
                usage: None,
                outcome_unknown: true,
                native_turn_id: String::new(),
            };
        }
        CliWaitOutcome::TimedOut => {
            let _ = child.terminate_tree(Duration::from_millis(400)).await;
            let live_sid = if !decoder.session_id().is_empty() {
                decoder.session_id().to_string()
            } else {
                let (_, parsed_sid) = parse_json_or_jsonl(&stdout_s);
                if !parsed_sid.is_empty() {
                    parsed_sid
                } else {
                    session_id.to_string()
                }
            };
            let denied_actions = extract_denied_actions(&stdout_s);
            return ProviderTurnResult {
                text: decoder.best_text(),
                thinking: decoder.thinking_text().to_string(),
                session_id: live_sid,
                raw_stdout: stdout_s,
                raw_stderr: stderr_s,
                returncode: 124,
                error: format!("CLI `{provider_id}` timed out after {timeout_secs}s"),
                error_code: "provider.cli_timeout".to_string(),
                error_params: serde_json::json!({ "provider": provider_id, "seconds": timeout_secs }),
                denied_actions,
                activity_steps: decoder.steps().to_vec(),
                usage: None,
                outcome_unknown: true,
                native_turn_id: String::new(),
            };
        }
    };

    let returncode = match status_res {
        Ok(st) => st.code().unwrap_or(-1),
        Err(err) => {
            return ProviderTurnResult {
                session_id: session_id.to_string(),
                returncode: 1,
                error: format!("Failed waiting for `{provider_id}`: {err}"),
                activity_steps: decoder.steps().to_vec(),
                ..Default::default()
            };
        }
    };

    let (mut parsed_text, parsed_sid) = if !decoder.best_text().is_empty() {
        let sid = if !decoder.session_id().is_empty() {
            decoder.session_id().to_string()
        } else {
            parse_json_or_jsonl(&stdout_s).1
        };
        (decoder.best_text(), sid)
    } else {
        parse_json_or_jsonl(&stdout_s)
    };

    if let Some(ref msg_file) = last_msg_file {
        if let Ok(file_text) = std::fs::read_to_string(msg_file) {
            let trimmed = file_text.trim();
            if !trimmed.is_empty() {
                parsed_text = trimmed.to_string();
            }
        }
    }
    drop(temp_dir);

    let final_sid = if !parsed_sid.is_empty() {
        parsed_sid
    } else {
        session_id.to_string()
    };

    let denied_actions = extract_denied_actions(&stdout_s);
    let activity_steps = decoder.steps().to_vec();

    if returncode != 0 && parsed_text.is_empty() {
        let err_detail = if !stderr_s.trim().is_empty() {
            stderr_s.trim()
        } else {
            stdout_s.trim()
        };
        let snippet: String = err_detail.chars().take(600).collect();
        return ProviderTurnResult {
            text: String::new(),
            thinking: decoder.thinking_text().trim().to_string(),
            session_id: final_sid,
            raw_stdout: stdout_s,
            raw_stderr: stderr_s,
            returncode,
            error: if snippet.is_empty() {
                format!("`{provider_id}` exited with code {returncode}")
            } else {
                snippet
            },
            denied_actions,
            activity_steps,
            ..Default::default()
        };
    }

    if parsed_text.is_empty() {
        if let Some(diag) = extract_stream_error_diagnostic(&stdout_s) {
            return ProviderTurnResult {
                text: String::new(),
                thinking: decoder.thinking_text().trim().to_string(),
                session_id: final_sid,
                raw_stdout: stdout_s,
                raw_stderr: stderr_s,
                returncode,
                error: diag,
                denied_actions,
                activity_steps,
                ..Default::default()
            };
        }
    }

    ProviderTurnResult {
        text: parsed_text,
        thinking: decoder.thinking_text().trim().to_string(),
        session_id: final_sid,
        raw_stdout: stdout_s,
        raw_stderr: stderr_s,
        returncode,
        error: String::new(),
        denied_actions,
        activity_steps,
        ..Default::default()
    }
}
