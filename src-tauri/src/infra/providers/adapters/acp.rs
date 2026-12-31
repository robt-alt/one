use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::domain::provider::{
    ModelInfo, ProviderCapabilities, ProviderCatalog, ProviderTurnResult,
};
use crate::domain::settings::AcpAgentConfig;
use crate::infra::providers::acp_client::{
    run_acp_turn_with_config_controlled, split_command_tokens, AcpTurnConfig,
};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::cli_executor::{effective_sandbox_mode, resolve_turn_cwd};
use crate::infra::providers::cli_locator::resolve_cli;
use crate::shared::paths::expand_tilde;

struct BuiltinAcpPreset {
    id: &'static str,
    label: &'static str,
    command: &'static str,
    args: &'static [&'static str],
}

/// Well-known ACP-compatible CLIs auto-discovered when installed on the user's machine.
const BUILTIN_ACP_PRESETS: &[BuiltinAcpPreset] = &[
    BuiltinAcpPreset {
        id: "claude-code-acp",
        label: "Claude Code (ACP)",
        command: "claude-code-acp",
        args: &[],
    },
    BuiltinAcpPreset {
        id: "gemini-acp",
        label: "Gemini CLI (ACP)",
        command: "gemini",
        args: &["--experimental-acp"],
    },
    BuiltinAcpPreset {
        id: "opencode-acp",
        label: "OpenCode (ACP)",
        command: "opencode",
        args: &["acp"],
    },
    BuiltinAcpPreset {
        id: "codex-acp",
        label: "Codex (ACP)",
        command: "codex-acp",
        args: &[],
    },
    BuiltinAcpPreset {
        id: "goose-acp",
        label: "Goose (ACP)",
        command: "goose",
        args: &["acp"],
    },
    BuiltinAcpPreset {
        id: "deepseek-dsh-acp",
        label: "DeepSeek Harness (ACP)",
        command: "dsh",
        args: &["--profile", "acp"],
    },
    BuiltinAcpPreset {
        id: "agy-acp",
        label: "Antigravity (ACP)",
        command: "agy",
        args: &["acp", "--stdio"],
    },
];

#[derive(Debug, Clone)]
pub struct ResolvedAcpProfile {
    pub id: String,
    pub label: String,
    pub command: String,
    pub args: Vec<String>,
    pub exe: Option<PathBuf>,
}

/// Resolve an ACP executable whether configured as a PATH binary name or an explicit/tilde path.
pub fn resolve_acp_executable(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.starts_with('~') {
        let p = expand_tilde(trimmed);
        return if p.is_file() { Some(p) } else { None };
    }
    resolve_cli(trimmed)
}

/// Combine user-configured ACP agents with auto-discovered installed ACP CLI presets.
pub fn resolve_acp_profiles(custom: &[AcpAgentConfig]) -> Vec<ResolvedAcpProfile> {
    let mut seen_ids = HashSet::new();
    let mut profiles = Vec::new();

    for cfg in custom {
        if cfg.command.trim().is_empty() || !seen_ids.insert(cfg.id.clone()) {
            continue;
        }
        let exe = resolve_acp_executable(&cfg.command);
        profiles.push(ResolvedAcpProfile {
            id: cfg.id.clone(),
            label: cfg.label.clone(),
            command: cfg.command.clone(),
            args: cfg.args.clone(),
            exe,
        });
    }

    for preset in BUILTIN_ACP_PRESETS {
        if seen_ids.contains(preset.id) {
            continue;
        }
        if let Some(exe) = resolve_acp_executable(preset.command) {
            seen_ids.insert(preset.id.to_string());
            profiles.push(ResolvedAcpProfile {
                id: preset.id.to_string(),
                label: preset.label.to_string(),
                command: preset.command.to_string(),
                args: preset.args.iter().map(|s| (*s).to_string()).collect(),
                exe: Some(exe),
            });
        }
    }

    profiles
}

struct AcpResolveError {
    code: &'static str,
    params: serde_json::Value,
    detail: String,
}

fn select_target_profile(
    requested: &str,
    custom: &[AcpAgentConfig],
) -> Result<(PathBuf, Vec<String>), AcpResolveError> {
    let trimmed = requested.trim();
    let profiles = resolve_acp_profiles(custom);

    if trimmed.is_empty() {
        if let Some(first) = profiles.iter().find(|p| p.exe.is_some()) {
            return Ok((first.exe.clone().unwrap(), first.args.clone()));
        }
        return Err(AcpResolveError {
            code: "provider.acp_not_configured",
            params: serde_json::json!({}),
            detail: "No available ACP CLI detected on PATH or in Settings".to_string(),
        });
    }

    // 1. Exact match against user-configured or auto-discovered profile id / label
    if let Some(matched) = profiles
        .iter()
        .find(|p| p.id == trimmed || p.label == trimmed)
    {
        if let Some(ref exe) = matched.exe {
            return Ok((exe.clone(), matched.args.clone()));
        }
        return Err(AcpResolveError {
            code: "provider.acp_cli_not_found",
            params: serde_json::json!({ "command": matched.command, "label": matched.label }),
            detail: format!(
                "ACP CLI `{}` ({}) was not found on PATH or at the configured path",
                matched.command, matched.label
            ),
        });
    }

    // 2. Match against built-in preset table even if not currently installed (gives clearer error)
    if let Some(preset) = BUILTIN_ACP_PRESETS
        .iter()
        .find(|p| p.id == trimmed || p.label == trimmed)
    {
        if let Some(exe) = resolve_acp_executable(preset.command) {
            return Ok((exe, preset.args.iter().map(|s| (*s).to_string()).collect()));
        }
        return Err(AcpResolveError {
            code: "provider.acp_cli_not_found",
            params: serde_json::json!({ "command": preset.command, "label": preset.label }),
            detail: format!(
                "ACP CLI `{}` ({}) was not found on PATH",
                preset.command, preset.label
            ),
        });
    }

    // 3. Fallback: treat `requested` as a direct command line (e.g. `my-agent --acp`)
    let tokens = split_command_tokens(trimmed);
    let Some((cmd, rest)) = tokens.split_first() else {
        return Err(AcpResolveError {
            code: "provider.acp_command_empty",
            params: serde_json::json!({}),
            detail: "ACP command configuration is empty".to_string(),
        });
    };
    let Some(exe) = resolve_acp_executable(cmd) else {
        return Err(AcpResolveError {
            code: "provider.acp_executable_not_found",
            params: serde_json::json!({ "command": cmd }),
            detail: format!("ACP executable `{cmd}` was not found"),
        });
    };
    Ok((exe, rest.to_vec()))
}

pub struct AcpAdapter;

impl ProviderAdapter for AcpAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "acp",
            label: "ACP (Universal)",
            cli: "acp",
            description: "Agent Client Protocol (JSON-RPC stdio)",
            accent: "#0284c7",
            default_emoji: "🔌",
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            transport: "acp".to_string(),
            supports_streaming: true,
            supports_thinking: true,
            supports_session_resume: true,
            supports_native_fork: false,
            supports_images: false,
            supports_reasoning_effort: false,
            supports_json_schema: false,
            cache_model_catalog: false,
            uses_managed_models: false,
            supports_platform_mcp: false,
            supports_strict_toolless: false,
        }
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        let profiles = resolve_acp_profiles(ctx.acp_agents);
        let available_profiles: Vec<&ResolvedAcpProfile> =
            profiles.iter().filter(|p| p.exe.is_some()).collect();
        if let Some(first) = available_profiles.first() {
            let first_path = first
                .exe
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let resolved_path = if available_profiles.len() == 1 {
                format!("{} ({})", first.label, first_path)
            } else {
                format!(
                    "{} (+{}): {}",
                    first.label,
                    available_profiles.len() - 1,
                    first_path
                )
            };
            ProbeOutcome::ready(resolved_path, false, "")
        } else {
            ProbeOutcome::default()
        }
    }

    fn load_catalog(&self, ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let profiles = resolve_acp_profiles(ctx.acp_agents);
        let default_model = profiles
            .iter()
            .find(|p| p.exe.is_some())
            .or_else(|| profiles.first())
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let models: Vec<ModelInfo> = profiles
            .into_iter()
            .map(|p| ModelInfo {
                id: p.id,
                label: p.label,
                efforts: Vec::new(),
                variant_map: HashMap::new(),
            })
            .collect();

        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model,
            default_effort: String::new(),
            models,
            fallback_efforts: Vec::new(),
        }
    }

    fn run_turn<'a>(&'a self, req: TurnRequest<'a>) -> BoxFuture<'a, ProviderTurnResult> {
        Box::pin(async move {
            let custom_agents: &[AcpAgentConfig] = req
                .local_ctx
                .map(|c| c.acp_agents.as_slice())
                .unwrap_or(&[]);

            let (exe, args) = match select_target_profile(&req.agent.model, custom_agents) {
                Ok(pair) => pair,
                Err(err) => {
                    return ProviderTurnResult::coded_error(
                        req.session_id,
                        127,
                        err.code,
                        err.params,
                        err.detail,
                    );
                }
            };

            let cwd = resolve_turn_cwd(req.room, req.agent);
            let sandbox_mode = effective_sandbox_mode(req.agent);

            let extra_env =
                crate::infra::providers::cli_executor::collect_provider_env(self.meta().id, req.local_ctx);

            run_acp_turn_with_config_controlled(
                AcpTurnConfig {
                    provider_id: self.meta().id,
                    exe: &exe,
                    extra_args: &args,
                    cwd: &cwd,
                    prompt: req.prompt,
                    session_id: req.session_id,
                    fork_from_session_id: req.fork_from_session_id,
                    model: "",
                    effort: &req.agent.reasoning_effort,
                    sandbox_mode,
                    timeout_secs: req.timeout_secs,
                    extra_env: &extra_env,
                    platform_mcp: req.local_ctx.and_then(|c| c.platform_mcp.as_ref()),
                    interaction_handler: req.local_ctx.and_then(|c| c.interaction_handler.as_ref()),
                    interaction_ctx: req.local_ctx.and_then(|c| c.interaction_ctx.as_ref()),
                    runtime_pool: req.local_ctx.and_then(|c| c.runtime_pool.as_ref()),
                    persistent_slot_key: req
                        .local_ctx
                        .and_then(|c| c.persistent_slot_key.as_deref()),
                    on_stream: req.on_stream,
                },
                req.strict_session_mode,
                req.control,
            )
            .await
        })
    }
}
