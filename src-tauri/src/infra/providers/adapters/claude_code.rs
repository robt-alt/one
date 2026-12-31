use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::domain::provider::{
    ModelInfo, ProviderAuthField, ProviderAuthSpec, ProviderCapabilities, ProviderCatalog,
    ProviderInstallSpec, ProviderTurnResult,
};
use crate::domain::usage::TurnUsage;
use crate::infra::providers::usage_collector::{find_exact_session_file, parse_claude_stream_usage};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::claude_control::{
    run_claude_control_turn_controlled, ClaudeControlTurnConfig,
};
use crate::infra::providers::claude_home::{
    list_claude_project_roots, prepare_scoped_claude_config_dir, ClaudeIsolationOutcome,
};
use crate::infra::providers::cli_executor::{
    collect_provider_env, effective_sandbox_mode, execute_cli_invocation_controlled,
    resolve_provider_binary, resolve_turn_cwd, truncate_windows_cli_prompt, CliInvocation,
};
use crate::infra::providers::cli_locator::{
    build_augmented_path, is_windows_cmd_shim, resolve_cli_for_provider,
};
use crate::shared::paths::{expand_tilde, home_dir};

type ClaudeControlCapCache = HashMap<(PathBuf, Option<SystemTime>), bool>;

fn claude_control_caps_cache() -> &'static StdMutex<ClaudeControlCapCache> {
    static CACHE: OnceLock<StdMutex<ClaudeControlCapCache>> = OnceLock::new();
    CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

/// Offline, cached capability probe checking whether this `claude` binary supports bidirectional
/// `--input-format stream-json --output-format stream-json --verbose --permission-prompt-tool stdio`
/// control handshakes (`initialize` -> `control_response`). Older releases seamlessly fall back
/// to one-shot `claude -p`.
async fn probe_claude_control_stdio(exe: &Path, extra_env: &[(String, String)]) -> bool {
    let mtime = std::fs::metadata(exe).and_then(|m| m.modified()).ok();
    let cache_key = (exe.to_path_buf(), mtime);
    if let Ok(guard) = claude_control_caps_cache().lock() {
        if let Some(&cached) = guard.get(&cache_key) {
            return cached;
        }
    }

    let mut cmd = if is_windows_cmd_shim(exe) {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ])
    .current_dir(std::env::temp_dir())
    .env("PATH", build_augmented_path())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(0x08000000);
    }

    let (supported, completed) = match cmd.spawn() {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                let probe_req = "{\"type\":\"control_request\",\"request_id\":\"one_cap_probe\",\"request\":{\"subtype\":\"initialize\"}}\n";
                let _ = stdin.write_all(probe_req.as_bytes()).await;
                let _ = stdin.shutdown().await;
            }
            match tokio::time::timeout(Duration::from_secs(5), child.wait_with_output()).await {
                Ok(Ok(out)) => {
                    let stdout_s = String::from_utf8_lossy(&out.stdout);
                    (
                        stdout_s.contains("\"control_response\"")
                            && stdout_s.contains("\"one_cap_probe\""),
                        true,
                    )
                }
                _ => (false, false),
            }
        }
        Err(_) => (false, false),
    };

    if completed {
        if let Ok(mut guard) = claude_control_caps_cache().lock() {
            guard.insert(cache_key, supported);
        }
    }
    supported
}

fn has_claude_local_session(ctx: &ProbeContext<'_>) -> bool {
    let config_dir: PathBuf = ctx
        .env_value("claude", "CLAUDE_CONFIG_DIR")
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(|| home_dir().join(".claude"));

    if config_dir.join(".credentials.json").is_file()
        || config_dir.join("credentials.json").is_file()
    {
        return true;
    }

    // Claude Code writes account metadata (`oauthAccount` / `primaryApiKey`) to `~/.claude.json`
    // (or `<CLAUDE_CONFIG_DIR>/.claude.json`) when signed in via macOS Keychain / OAuth.
    let candidates = [config_dir.join(".claude.json"), home_dir().join(".claude.json")];
    for path in candidates {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                let has_oauth = val
                    .get("oauthAccount")
                    .map(|v| !v.is_null())
                    .unwrap_or(false);
                let has_key = val
                    .get("primaryApiKey")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
                if has_oauth || has_key {
                    return true;
                }
            }
        }
    }

    false
}

pub struct ClaudeCodeAdapter;

impl ProviderAdapter for ClaudeCodeAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "claude",
            label: "Claude Code",
            cli: "claude",
            description: "Anthropic Claude Code CLI",
            accent: "#d97757",
            default_emoji: "🟠",
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            transport: "cli".to_string(),
            supports_streaming: true,
            supports_thinking: true,
            supports_session_resume: true,
            supports_native_fork: true,
            supports_images: false,
            supports_reasoning_effort: true,
            supports_json_schema: false,
            cache_model_catalog: false,
            uses_managed_models: false,
            supports_platform_mcp: true,
            supports_strict_toolless: false,
        }
    }

    fn install_spec(&self) -> Option<ProviderInstallSpec> {
        Some(ProviderInstallSpec {
            strategy: "npm_managed".to_string(),
            npm_package: "@anthropic-ai/claude-code".to_string(),
            command_hint: "npm install -g @anthropic-ai/claude-code".to_string(),
            docs_url: "https://docs.anthropic.com/en/docs/claude-code".to_string(),
            requires_node: true,
        })
    }

    fn auth_spec(&self) -> Option<ProviderAuthSpec> {
        Some(ProviderAuthSpec {
            fields: vec![
                ProviderAuthField {
                    env_key: "ANTHROPIC_API_KEY".to_string(),
                    label_key: "apiKey".to_string(),
                    secret: true,
                    input_kind: "text".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "sk-ant-...".to_string(),
                    default_value: String::new(),
                },
                ProviderAuthField {
                    env_key: "ANTHROPIC_BASE_URL".to_string(),
                    label_key: "baseUrl".to_string(),
                    secret: false,
                    input_kind: "text".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "https://api.anthropic.com".to_string(),
                    default_value: String::new(),
                },
                ProviderAuthField {
                    env_key: "CLAUDE_CONFIG_DIR".to_string(),
                    label_key: "configDir".to_string(),
                    secret: false,
                    input_kind: "folder".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "~/.claude".to_string(),
                    default_value: String::new(),
                },
            ],
            supports_oauth_login: true,
            login_args: vec!["auth".to_string(), "login".to_string()],
            login_hint: "claude auth login".to_string(),
            supports_custom_binary: true,
        })
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        let Some((path, managed)) = resolve_cli_for_provider(
            self.meta().id,
            self.meta().cli,
            ctx.custom_binary_path(self.meta().id),
            ctx.runtime_dir,
        ) else {
            return ProbeOutcome::default();
        };

        let resolved = path.to_string_lossy().into_owned();
        if ctx.env_value("claude", "ANTHROPIC_API_KEY").is_some()
            || ctx.env_value("claude", "ANTHROPIC_AUTH_TOKEN").is_some()
        {
            return ProbeOutcome::ready(resolved, managed, "API Key");
        }
        if has_claude_local_session(ctx) {
            return ProbeOutcome::ready(resolved, managed, "OAuth");
        }
        ProbeOutcome::needs_auth(resolved, managed, "ANTHROPIC_API_KEY / OAuth")
    }

    fn load_catalog(&self, _ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let efforts = vec![
            "low".to_string(),
            "medium".to_string(),
            "high".to_string(),
            "max".to_string(),
        ];
        let presets = [
            ("sonnet", "Claude Sonnet (Alias)"),
            ("opus", "Claude Opus (Alias)"),
            ("haiku", "Claude Haiku (Alias)"),
            ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
            ("claude-opus-4-6", "Claude Opus 4.6"),
            ("claude-haiku-4-5", "Claude Haiku 4.5"),
        ];
        let models = presets
            .into_iter()
            .map(|(id, label)| ModelInfo {
                id: id.to_string(),
                label: label.to_string(),
                efforts: efforts.clone(),
                variant_map: HashMap::new(),
            })
            .collect();

        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model: "sonnet".to_string(),
            default_effort: "medium".to_string(),
            models,
            fallback_efforts: efforts,
        }
    }

    fn delete_session(&self, session_id: &str, ctx: &ProbeContext<'_>) -> bool {
        use crate::infra::providers::session_cleanup::{
            is_safe_session_id, remove_exact_session_files,
        };
        let sid = session_id.trim();
        if !is_safe_session_id(sid) {
            return false;
        }
        let exact = format!("{sid}.jsonl");
        let explicit_env: Vec<(String, String)> = ctx
            .env_value("claude", "CLAUDE_CONFIG_DIR")
            .map(|v| vec![("CLAUDE_CONFIG_DIR".to_string(), v)])
            .unwrap_or_default();
        let mut removed = 0usize;
        for projects_root in list_claude_project_roots(ctx.runtime_dir, &explicit_env, None) {
            removed += remove_exact_session_files(&projects_root, 2, |name| name == exact);
        }
        removed > 0
    }

    fn collect_local_session_usage(
        &self,
        session_id: &str,
        runtime_dir: Option<&Path>,
        preferred_isolation_dir: Option<&Path>,
    ) -> Option<TurnUsage> {
        let exact = format!("{session_id}.jsonl");
        for root in list_claude_project_roots(runtime_dir, &[], preferred_isolation_dir) {
            if let Some(path) = find_exact_session_file(&root, 3, &|name| name == exact) {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    if let Some(u) = parse_claude_stream_usage(&content) {
                        return Some(u);
                    }
                }
            }
        }
        None
    }

    fn run_turn<'a>(&'a self, req: TurnRequest<'a>) -> BoxFuture<'a, ProviderTurnResult> {
        Box::pin(async move {
            let Some(exe) = resolve_provider_binary(self.meta().id, self.meta().cli, req.local_ctx)
            else {
                return ProviderTurnResult::coded_error(
                    req.session_id,
                    127,
                    "provider.cli_not_found",
                    serde_json::json!({ "cli": self.meta().cli }),
                    "CLI executable `claude` was not found on PATH",
                );
            };

            let cwd = resolve_turn_cwd(req.room, req.agent);
            let sandbox_mode = effective_sandbox_mode(req.agent);
            let (model, effort) = self.resolve_model_args(
                &req.agent.model,
                &req.agent.reasoning_effort,
                &ProbeContext::default_loopback(),
            );
            let mut extra_env = collect_provider_env(self.meta().id, req.local_ctx);
            if let Some(rt_dir) = req.local_ctx.and_then(|c| c.runtime_dir.as_deref()) {
                match prepare_scoped_claude_config_dir(
                    rt_dir,
                    &home_dir().join(".claude"),
                    req.effective_space_id(),
                    &extra_env,
                    req.strict_session_mode,
                ) {
                    ClaudeIsolationOutcome::Isolated { dir, .. } => {
                        extra_env.push((
                            "CLAUDE_CONFIG_DIR".to_string(),
                            dir.to_string_lossy().into_owned(),
                        ));
                    }
                    ClaudeIsolationOutcome::ExplicitOverride(_)
                    | ClaudeIsolationOutcome::UnisolatedKeychainFallback { .. } => {}
                    ClaudeIsolationOutcome::NeedsIsolatedLogin {
                        dir,
                        isolation_ref,
                        reason,
                    } => {
                        return ProviderTurnResult::coded_error(
                            req.session_id,
                            1,
                            "provider.auth_required",
                            serde_json::json!({
                                "provider": "claude",
                                "isolation_ref": isolation_ref,
                                "isolation_dir": dir.to_string_lossy(),
                                "login_hint": format!("CLAUDE_CONFIG_DIR=\"{}\" claude auth login", dir.display()),
                            }),
                            reason,
                        );
                    }
                }
            }
            let interaction_handler = req.local_ctx.and_then(|c| c.interaction_handler.as_ref());
            let runtime_pool = req.local_ctx.and_then(|c| c.runtime_pool.as_ref());
            let persistent_slot_key = req
                .local_ctx
                .and_then(|c| c.persistent_slot_key.as_deref());

            // Preferred path when interactive approval / user-input or persistent chat pooling is wired:
            // bidirectional Claude Code stdio control protocol (`--input-format stream-json --permission-prompt-tool stdio`).
            if (interaction_handler.is_some() || persistent_slot_key.is_some())
                && probe_claude_control_stdio(&exe, &extra_env).await
            {
                return run_claude_control_turn_controlled(
                    ClaudeControlTurnConfig {
                        exe: &exe,
                        cwd: &cwd,
                        prompt: req.prompt,
                        session_id: req.session_id,
                        fork_from_session_id: req.fork_from_session_id,
                        model: &model,
                        effort: &effort,
                        sandbox_mode,
                        timeout_secs: req.timeout_secs,
                        extra_env: &extra_env,
                        platform_mcp: req.local_ctx.and_then(|c| c.platform_mcp.as_ref()),
                        interaction_handler,
                        interaction_ctx: req.local_ctx.and_then(|c| c.interaction_ctx.as_ref()),
                        runtime_pool,
                        persistent_slot_key,
                        on_stream: req.on_stream,
                    },
                    req.strict_session_mode,
                    req.control,
                )
                .await;
            }

            let safe_prompt = truncate_windows_cli_prompt(req.prompt);

            let mut args: Vec<String> = vec![
                "-p".to_string(),
                safe_prompt,
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
                "--include-partial-messages".to_string(),
            ];

            if !req.session_id.is_empty() {
                args.push("--resume".to_string());
                args.push(req.session_id.to_string());
            } else if !req.fork_from_session_id.is_empty() {
                args.push("--resume".to_string());
                args.push(req.fork_from_session_id.to_string());
                args.push("--fork-session".to_string());
            }

            let mut allowed_tools: Vec<String> = Vec::new();
            match sandbox_mode {
                "readonly" => {
                    // Use non-interactive `dontAsk` paired with an explicit read-only + web lookup
                    // allowlist and write/shell denylist so `claude -p` never injects conflicting
                    // Plan Mode (`ExitPlanMode`) prompts or blocks web/One Platform MCP tools.
                    args.push("--permission-mode".to_string());
                    args.push("dontAsk".to_string());
                    for tool in ["Read", "Glob", "Grep", "WebSearch", "WebFetch"] {
                        allowed_tools.push(tool.to_string());
                    }
                    args.push("--disallowed-tools".to_string());
                    args.push("Edit,Write,MultiEdit,NotebookEdit,Bash".to_string());
                }
                "auto" => {
                    args.push("--dangerously-skip-permissions".to_string());
                }
                _ => {
                    args.push("--permission-mode".to_string());
                    args.push("acceptEdits".to_string());
                }
            }

            if let Some(mcp) = req
                .local_ctx
                .and_then(|c| c.platform_mcp.as_ref())
                .filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
            {
                let mcp_cfg = serde_json::json!({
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

            if !model.is_empty() {
                args.push("--model".to_string());
                args.push(model);
            }
            if !effort.is_empty() {
                args.push("--effort".to_string());
                args.push(effort);
            }

            execute_cli_invocation_controlled(
                CliInvocation {
                    provider_id: self.meta().id,
                    exe,
                    args,
                    cwd,
                    extra_env,
                    stdin_bytes: None,
                    last_msg_file: None,
                    temp_dir: None,
                },
                req.session_id,
                req.timeout_secs,
                req.on_stream,
                req.control,
            )
            .await
        })
    }
}
