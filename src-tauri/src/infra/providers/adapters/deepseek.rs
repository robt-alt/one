use std::collections::HashMap;
use std::path::PathBuf;

use crate::domain::provider::{
    ModelInfo, ProviderAuthField, ProviderAuthSpec, ProviderCapabilities, ProviderCatalog,
    ProviderInstallSpec, ProviderTurnResult,
};
use crate::infra::providers::acp_client::{run_acp_turn_with_config_controlled, AcpTurnConfig};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::cli_executor::{
    collect_provider_env, effective_sandbox_mode, resolve_provider_binary, resolve_turn_cwd,
};
use crate::infra::providers::cli_locator::resolve_cli_for_provider;
use crate::shared::paths::{expand_tilde, home_dir};

fn has_dsh_env_file_key(ctx: &ProbeContext<'_>) -> bool {
    let dsh_home: PathBuf = ctx
        .env_value("deepseek", "DSH_HOME")
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(|| home_dir().join(".dsh"));
    if let Ok(raw) = std::fs::read_to_string(dsh_home.join(".env")) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') || trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("DEEPSEEK_API_KEY=") {
                if !rest.trim().trim_matches(['"', '\'']).is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

/// Official DeepSeek Harness CLI (`@deepseek-ai/dsh`) driven over standard ACP JSON-RPC stdio.
pub struct DeepSeekAdapter;

impl ProviderAdapter for DeepSeekAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "deepseek",
            label: "DeepSeek (dsh)",
            cli: "dsh",
            description: "DeepSeek Harness CLI (@deepseek-ai/dsh · ACP)",
            accent: "#2563eb",
            default_emoji: "🐋",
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

    fn install_spec(&self) -> Option<ProviderInstallSpec> {
        Some(ProviderInstallSpec {
            strategy: "npm_managed".to_string(),
            npm_package: "@deepseek-ai/dsh".to_string(),
            command_hint: "npm install -g @deepseek-ai/dsh@latest".to_string(),
            docs_url: "https://github.com/deepseek-ai/deepseek-harness".to_string(),
            requires_node: true,
        })
    }

    fn auth_spec(&self) -> Option<ProviderAuthSpec> {
        Some(ProviderAuthSpec {
            fields: vec![
                ProviderAuthField {
                    env_key: "DEEPSEEK_API_KEY".to_string(),
                    label_key: "apiKey".to_string(),
                    secret: true,
                    input_kind: "text".to_string(),
                    required_when_no_oauth: true,
                    placeholder: "sk-...".to_string(),
                    default_value: String::new(),
                },
                ProviderAuthField {
                    env_key: "DEEPSEEK_BASE_URL".to_string(),
                    label_key: "baseUrl".to_string(),
                    secret: false,
                    input_kind: "text".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "https://api.deepseek.com/v1".to_string(),
                    default_value: String::new(),
                },
                ProviderAuthField {
                    env_key: "DSH_HOME".to_string(),
                    label_key: "configDir".to_string(),
                    secret: false,
                    input_kind: "folder".to_string(),
                    required_when_no_oauth: false,
                    placeholder: "~/.dsh".to_string(),
                    default_value: String::new(),
                },
            ],
            supports_oauth_login: false,
            login_args: Vec::new(),
            login_hint: String::new(),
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
        if ctx.env_value("deepseek", "DEEPSEEK_API_KEY").is_some() || has_dsh_env_file_key(ctx) {
            return ProbeOutcome::ready(resolved, managed, "API Key");
        }
        ProbeOutcome::needs_auth(resolved, managed, "DEEPSEEK_API_KEY")
    }

    fn load_catalog(&self, _ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let presets = [
            ("deepseek-chat", "DeepSeek Chat"),
            ("deepseek-reasoner", "DeepSeek Reasoner"),
            ("deepseek-v4-pro", "DeepSeek V4 Pro"),
            ("deepseek-flash", "DeepSeek Flash"),
        ];
        let models = presets
            .into_iter()
            .map(|(id, label)| ModelInfo {
                id: id.to_string(),
                label: label.to_string(),
                efforts: Vec::new(),
                variant_map: HashMap::new(),
            })
            .collect();

        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model: "deepseek-chat".to_string(),
            default_effort: String::new(),
            models,
            fallback_efforts: Vec::new(),
        }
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
                    "CLI executable `dsh` (@deepseek-ai/dsh) was not found",
                );
            };

            let cwd = resolve_turn_cwd(req.room, req.agent);
            let sandbox_mode = effective_sandbox_mode(req.agent);
            let mut extra_env = collect_provider_env(self.meta().id, req.local_ctx);
            let model = req.agent.model.trim();
            if !model.is_empty()
                && !extra_env
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("DEEPSEEK_MODEL"))
            {
                extra_env.push(("DEEPSEEK_MODEL".to_string(), model.to_string()));
            }

            let args = vec!["--profile".to_string(), "acp".to_string()];

            run_acp_turn_with_config_controlled(
                AcpTurnConfig {
                    provider_id: self.meta().id,
                    exe: &exe,
                    extra_args: &args,
                    cwd: &cwd,
                    prompt: req.prompt,
                    session_id: req.session_id,
                    fork_from_session_id: req.fork_from_session_id,
                    model,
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
