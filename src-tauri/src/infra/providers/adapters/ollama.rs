use std::collections::HashMap;

use crate::domain::provider::{
    ModelInfo, ProviderCapabilities, ProviderCatalog, ProviderInstallSpec, ProviderTurnResult,
};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::cli_locator::resolve_cli;
use crate::infra::providers::ollama::{
    list_ollama_models_sync, normalize_ollama_url, run_ollama_chat, DEFAULT_OLLAMA_URL,
};

pub struct OllamaAdapter;

impl ProviderAdapter for OllamaAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "ollama",
            label: "Ollama",
            cli: "ollama",
            description: "Ollama Local Models",
            accent: "#334155",
            default_emoji: "🦙",
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            transport: "local_http".to_string(),
            supports_streaming: true,
            supports_thinking: true,
            supports_session_resume: false,
            supports_native_fork: false,
            supports_images: false,
            supports_reasoning_effort: false,
            supports_json_schema: true,
            cache_model_catalog: false,
            uses_managed_models: false,
            supports_platform_mcp: false,
            supports_strict_toolless: true,
        }
    }

    fn install_spec(&self) -> Option<ProviderInstallSpec> {
        Some(ProviderInstallSpec {
            strategy: "external_guide".to_string(),
            npm_package: String::new(),
            command_hint: String::new(),
            docs_url: "https://ollama.com/download".to_string(),
            requires_node: false,
        })
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        // Fast path: if the `ollama` binary is installed locally, report ready immediately
        // without blocking provider listing on an HTTP probe or `ollama list` subprocess.
        if let Some(cli) = resolve_cli(self.meta().cli) {
            return ProbeOutcome::ready(cli.to_string_lossy().into_owned(), false, "");
        }
        // Only check HTTP reachability when CLI isn't on PATH (e.g. remote/containerized Ollama).
        let url = normalize_ollama_url(ctx.ollama_base_url);
        let reachable = if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let u = url.clone();
            std::thread::spawn(move || rt.block_on(crate::infra::providers::ollama::probe_ollama(&u)))
                .join()
                .map(|s| s.running)
                .unwrap_or(false)
        } else if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            rt.block_on(crate::infra::providers::ollama::probe_ollama(&url)).running
        } else {
            false
        };
        if reachable {
            ProbeOutcome::ready(url, false, "")
        } else {
            ProbeOutcome::default()
        }
    }

    fn catalog_cache_key(&self, ctx: &ProbeContext<'_>) -> String {
        format!("ollama:{}", normalize_ollama_url(ctx.ollama_base_url))
    }

    fn load_catalog(&self, ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let raw_models = list_ollama_models_sync(ctx.ollama_base_url);
        let models: Vec<ModelInfo> = raw_models
            .iter()
            .map(|name| ModelInfo {
                id: name.clone(),
                label: name.clone(),
                efforts: Vec::new(),
                variant_map: HashMap::new(),
            })
            .collect();
        let default_model = raw_models.first().cloned().unwrap_or_default();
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
            let base_url = req
                .local_ctx
                .map(|c| c.ollama_base_url.as_str())
                .unwrap_or(DEFAULT_OLLAMA_URL);
            let schema = req.local_ctx.and_then(|c| c.json_schema.clone());
            if let Some(ctrl) = req.control {
                let opened = crate::sessions::OpenedSession {
                    observed_mode: crate::execution::wire::Mode::Fresh,
                    provider_scope: self.meta().id.to_string(),
                    native_id: None,
                    source_native_id: None,
                    handshake_ref: format!("ollama:{}", req.agent.model.trim()),
                    process: None,
                    remote_job_id: None,
                };
                if let Err(abort) = ctrl.authorize_prompt_send(opened) {
                    return abort.into_turn_result(req.session_id);
                }
            }
            let fut = run_ollama_chat(
                base_url,
                &req.agent.model,
                &req.agent.role_prompt,
                req.prompt,
                schema,
                req.timeout_secs,
                req.on_stream,
            );
            if let Some(ctrl) = req.control {
                let cancel_tok = ctrl.cancel.clone();
                return tokio::select! {
                    biased;
                    _ = cancel_tok.cancelled() => ProviderTurnResult {
                        session_id: req.session_id.to_string(),
                        returncode: 130,
                        error: "Ollama turn cancelled".to_string(),
                        error_code: "provider.cancelled".to_string(),
                        outcome_unknown: true,
                        ..Default::default()
                    },
                    res = fut => res,
                };
            }
            fut.await
        })
    }
}
