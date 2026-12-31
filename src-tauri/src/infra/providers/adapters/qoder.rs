use std::collections::HashMap;
use std::path::Path;

use crate::domain::provider::{
    ModelInfo, ProviderAuthSpec, ProviderCapabilities, ProviderCatalog, ProviderInstallSpec,
    ProviderTurnResult,
};
use crate::domain::runtime_interaction::RuntimePermissionMode;
use crate::domain::usage::TurnUsage;
use crate::infra::mcp::PlatformMcpMount;
use crate::infra::providers::usage_collector::{find_exact_session_file, parse_qoder_session_file};
use crate::infra::providers::acp_client::{
    probe_acp_stdio, run_acp_turn_with_config_controlled, AcpTurnConfig,
};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::cli_executor::{
    collect_provider_env, effective_sandbox_mode, execute_cli_invocation_controlled,
    probe_cli_for_provider, resolve_provider_binary, resolve_turn_cwd, run_cli_sync_with_exe,
    standard_efforts, truncate_windows_cli_prompt, CliInvocation,
};
use crate::infra::providers::cli_locator::resolve_cli_for_provider;

/// Build CLI launch flags for `qodercli --acp`, aligning One's 4-tier permission mode,
/// model, reasoning effort, and One Platform MCP pre-allowlist with ACP stdio mode.
pub fn build_qoder_acp_args(
    cwd_str: &str,
    sandbox_mode: &str,
    model: &str,
    effort: &str,
    platform_mcp: Option<&PlatformMcpMount>,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--acp".to_string(),
        "-w".to_string(),
        cwd_str.to_string(),
    ];

    match RuntimePermissionMode::from_str_lossy(sandbox_mode) {
        RuntimePermissionMode::ReadOnly => {
            // Keep local repo writes & shell strictly disabled via `--disallowed-tools`, while
            // running ACP in `default` mode + pre-allowing read/web/MCP tools so `WebSearch`,
            // `WebFetch`, and user-configured MCP tools never fail with `"Don't ask"` errors
            // and instead flow through One's non-prompting ACP readonly guard.
            args.push("--permission-mode".to_string());
            args.push("default".to_string());
            for tool in ["Read", "Glob", "Grep", "WebSearch", "WebFetch"] {
                args.push("--allowed-tools".to_string());
                args.push(tool.to_string());
            }
            for tool in ["Write", "Edit", "MultiEdit", "NotebookEdit", "Bash"] {
                args.push("--disallowed-tools".to_string());
                args.push(tool.to_string());
            }
        }
        RuntimePermissionMode::Supervised => {
            args.push("--permission-mode".to_string());
            args.push("default".to_string());
        }
        RuntimePermissionMode::SandboxAskEscalation => {
            args.push("--permission-mode".to_string());
            args.push("accept_edits".to_string());
        }
        RuntimePermissionMode::FullAuto => {
            args.push("--dangerously-skip-permissions".to_string());
        }
    }

    if let Some(mcp) =
        platform_mcp.filter(|m| !m.url.trim().is_empty() && !m.allowed_tools.is_empty())
    {
        args.push("--allowed-mcp-server-names".to_string());
        args.push(mcp.server_name.clone());
        for tool in &mcp.allowed_tools {
            args.push("--allowed-tools".to_string());
            args.push(format!("mcp__{}__{tool}", mcp.server_name));
        }
    }

    if !model.is_empty() {
        args.push("-m".to_string());
        args.push(model.to_string());
    }
    if !effort.is_empty() {
        args.push("--reasoning-effort".to_string());
        args.push(effort.to_string());
    }
    args
}

pub struct QoderAdapter;

impl ProviderAdapter for QoderAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "qodercli",
            label: "Qoder",
            cli: "qodercli",
            description: "Qoder CLI",
            accent: "#7c5cff",
            default_emoji: "🔍",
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
            cache_model_catalog: true,
            uses_managed_models: false,
            supports_platform_mcp: true,
            supports_strict_toolless: false,
        }
    }

    fn install_spec(&self) -> Option<ProviderInstallSpec> {
        Some(ProviderInstallSpec {
            strategy: "external_guide".to_string(),
            npm_package: String::new(),
            command_hint: String::new(),
            docs_url: "https://qoder.com".to_string(),
            requires_node: false,
        })
    }

    fn auth_spec(&self) -> Option<ProviderAuthSpec> {
        Some(ProviderAuthSpec {
            fields: Vec::new(),
            supports_oauth_login: false,
            login_args: Vec::new(),
            login_hint: String::new(),
            supports_custom_binary: true,
        })
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        probe_cli_for_provider(self.meta().id, self.meta().cli, ctx)
    }

    fn load_catalog(&self, ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let default_efforts = standard_efforts();
        let mut models = Vec::new();
        let stdout_opt = resolve_cli_for_provider(
            self.meta().id,
            self.meta().cli,
            ctx.custom_binary_path(self.meta().id),
            ctx.runtime_dir,
        )
        .and_then(|(exe, _)| run_cli_sync_with_exe(&exe, &["--list-models"], &[]));
        if let Some(stdout) = stdout_opt {
            for raw_line in stdout.lines() {
                let val = raw_line.trim();
                if val.is_empty()
                    || val.eq_ignore_ascii_case("MODEL")
                    || val.starts_with("Fetching")
                {
                    continue;
                }
                models.push(ModelInfo {
                    id: val.to_string(),
                    label: val.to_string(),
                    efforts: default_efforts.clone(),
                    variant_map: HashMap::new(),
                });
            }
        }
        let default_model = if models.iter().any(|m| m.id == "Auto") {
            "Auto".to_string()
        } else {
            String::new()
        };

        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model,
            default_effort: String::new(),
            models,
            fallback_efforts: default_efforts,
        }
    }

    fn delete_session(&self, session_id: &str, _ctx: &ProbeContext<'_>) -> bool {
        use crate::infra::providers::session_cleanup::{
            is_safe_session_id, remove_exact_session_files,
        };
        let sid = session_id.trim();
        if !is_safe_session_id(sid) {
            return false;
        }
        let exact = format!("{sid}.jsonl");
        let projects_root = crate::shared::paths::home_dir().join(".qoder").join("projects");
        remove_exact_session_files(&projects_root, 3, |name| name == exact) > 0
    }

    fn collect_local_session_usage(
        &self,
        session_id: &str,
        _runtime_dir: Option<&Path>,
        _preferred_isolation_dir: Option<&Path>,
    ) -> Option<TurnUsage> {
        let exact = format!("{session_id}.jsonl");
        let root = crate::shared::paths::home_dir().join(".qoder").join("projects");
        let path = find_exact_session_file(&root, 3, &|name| name == exact)?;
        parse_qoder_session_file(&path)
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
                    "CLI executable `qodercli` was not found on PATH",
                );
            };

            let cwd = resolve_turn_cwd(req.room, req.agent);
            let cwd_str = cwd.to_string_lossy().into_owned();
            let sandbox_mode = effective_sandbox_mode(req.agent);
            let (model, effort) = self.resolve_model_args(
                &req.agent.model,
                &req.agent.reasoning_effort,
                &ProbeContext::default_loopback(),
            );
            let extra_env = collect_provider_env(self.meta().id, req.local_ctx);
            let platform_mcp = req.local_ctx.and_then(|c| c.platform_mcp.as_ref());
            let interaction_handler = req.local_ctx.and_then(|c| c.interaction_handler.as_ref());
            let runtime_pool = req.local_ctx.and_then(|c| c.runtime_pool.as_ref());
            let persistent_slot_key = req
                .local_ctx
                .and_then(|c| c.persistent_slot_key.as_deref());

            // Preferred interactive / pooled path: Qoder CLI native ACP JSON-RPC stdio server (`qodercli --acp`).
            // Supports live streaming, session resume/fork, HTTP platform MCP, and interactive tool approvals.
            if (interaction_handler.is_some() || persistent_slot_key.is_some())
                && probe_acp_stdio(&exe, &["--acp"], &extra_env).await
            {
                let acp_args =
                    build_qoder_acp_args(&cwd_str, sandbox_mode, &model, &effort, platform_mcp);
                return run_acp_turn_with_config_controlled(
                    AcpTurnConfig {
                        provider_id: self.meta().id,
                        exe: &exe,
                        extra_args: &acp_args,
                        cwd: &cwd,
                        prompt: req.prompt,
                        session_id: req.session_id,
                        fork_from_session_id: req.fork_from_session_id,
                        model: &model,
                        effort: &effort,
                        sandbox_mode,
                        timeout_secs: req.timeout_secs,
                        extra_env: &extra_env,
                        platform_mcp,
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
                "--include-partial-messages".to_string(),
                "-w".to_string(),
                cwd_str,
            ];
            if !req.session_id.is_empty() {
                args.push("--resume".to_string());
                args.push(req.session_id.to_string());
            } else if !req.fork_from_session_id.is_empty() {
                args.push("--resume".to_string());
                args.push(req.fork_from_session_id.to_string());
                args.push("--fork-session".to_string());
            }
            match sandbox_mode {
                "readonly" => {
                    // Use non-interactive `dont_ask` paired with explicit read-only + web lookup
                    // allowlist and write/shell denylist so `qoder -p` never stalls or cancels
                    // read/web/One Platform MCP tools due to unavailable interactive prompts.
                    args.push("--permission-mode".to_string());
                    args.push("dont_ask".to_string());
                    for tool in ["Read", "Glob", "Grep", "WebSearch", "WebFetch"] {
                        args.push("--allowed-tools".to_string());
                        args.push(tool.to_string());
                    }
                    for tool in ["Write", "Edit", "MultiEdit", "NotebookEdit", "Bash"] {
                        args.push("--disallowed-tools".to_string());
                        args.push(tool.to_string());
                    }
                }
                "auto" => {
                    args.push("--dangerously-skip-permissions".to_string());
                }
                _ => {
                    args.push("--permission-mode".to_string());
                    args.push("accept_edits".to_string());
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
                args.push("--mcp-config".to_string());
                args.push(mcp_cfg);
                args.push("--allowed-mcp-server-names".to_string());
                args.push(mcp.server_name.clone());
                for tool in &mcp.allowed_tools {
                    args.push("--allowed-tools".to_string());
                    args.push(format!("mcp__{}__{tool}", mcp.server_name));
                }
            }
            if !model.is_empty() {
                args.push("-m".to_string());
                args.push(model);
            }
            if !effort.is_empty() {
                args.push("--reasoning-effort".to_string());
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
