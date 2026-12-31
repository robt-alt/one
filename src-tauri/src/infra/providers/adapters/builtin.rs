use std::collections::HashMap;

use crate::domain::provider::{
    ModelInfo, ProviderCapabilities, ProviderCatalog, ProviderTurnResult,
};
use crate::infra::local_runtime::model_catalog::{
    list_managed_models, DEFAULT_MANAGED_MODEL_ID, MANAGED_MODELS,
};
use crate::infra::providers::adapter::{
    BoxFuture, ProbeContext, ProbeOutcome, ProviderAdapter, ProviderMeta, TurnRequest,
};
use crate::infra::providers::builtin_local::run_builtin_chat;

pub struct BuiltinAdapter;

impl ProviderAdapter for BuiltinAdapter {
    fn meta(&self) -> ProviderMeta {
        ProviderMeta {
            id: "builtin",
            label: "One Local (GGUF)",
            cli: "llama-server",
            description: "Built-in Fast Local Router",
            accent: "#0f766e",
            default_emoji: "⚡",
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
            uses_managed_models: true,
            supports_platform_mcp: false,
            supports_strict_toolless: true,
        }
    }

    fn probe(&self, ctx: &ProbeContext<'_>) -> ProbeOutcome {
        let Some(sc) = ctx.sidecar else {
            return ProbeOutcome::default();
        };
        let engine_ok = sc.is_engine_installed();
        let has_model = list_managed_models(sc.models_dir(), "")
            .iter()
            .any(|m| m.installed);
        if engine_ok && has_model {
            ProbeOutcome::ready("managed-llama-server".to_string(), true, "")
        } else {
            ProbeOutcome::default()
        }
    }

    fn load_catalog(&self, _ctx: &ProbeContext<'_>) -> ProviderCatalog {
        let models: Vec<ModelInfo> = MANAGED_MODELS
            .iter()
            .map(|m| ModelInfo {
                id: m.id.to_string(),
                label: m.label.to_string(),
                efforts: Vec::new(),
                variant_map: HashMap::new(),
            })
            .collect();
        ProviderCatalog {
            provider: self.meta().id.to_string(),
            default_model: DEFAULT_MANAGED_MODEL_ID.to_string(),
            default_effort: String::new(),
            models,
            fallback_efforts: Vec::new(),
        }
    }

    fn run_turn<'a>(&'a self, req: TurnRequest<'a>) -> BoxFuture<'a, ProviderTurnResult> {
        Box::pin(async move {
            let Some(ctx) = req.local_ctx else {
                return ProviderTurnResult::coded_error(
                    req.session_id,
                    1,
                    "provider.builtin_uninitialized",
                    serde_json::json!({}),
                    "Built-in local small model runtime is not initialized",
                );
            };
            let chosen_model = if req.agent.model.trim().is_empty() {
                ctx.builtin_default_model.as_str()
            } else {
                req.agent.model.as_str()
            };
            if let Some(ctrl) = req.control {
                let opened = crate::sessions::OpenedSession {
                    observed_mode: crate::execution::wire::Mode::Fresh,
                    provider_scope: self.meta().id.to_string(),
                    native_id: None,
                    source_native_id: None,
                    handshake_ref: format!("builtin:{chosen_model}"),
                    process: None,
                    remote_job_id: None,
                };
                if let Err(abort) = ctrl.authorize_prompt_send(opened) {
                    return abort.into_turn_result(req.session_id);
                }
            }
            let fut = run_builtin_chat(
                &ctx.sidecar,
                chosen_model,
                &req.agent.role_prompt,
                req.prompt,
                ctx.json_schema.clone(),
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
                        error: "Built-in model turn cancelled".to_string(),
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
