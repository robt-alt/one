use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::domain::provider::ProviderCatalog;
use crate::domain::settings::{AcpAgentConfig, ProviderUserConfig};
use crate::infra::providers::adapter::ProbeContext;
use crate::infra::providers::ollama::DEFAULT_OLLAMA_URL;
use crate::infra::providers::registry::{all_adapters, find_adapter};

const CACHE_TTL: Duration = Duration::from_secs(300);

static CATALOG_CACHE: LazyLock<Mutex<HashMap<String, (Instant, ProviderCatalog)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn invalidate_provider_catalog_cache(provider_id: &str) {
    if let Ok(mut cache) = CATALOG_CACHE.lock() {
        cache.retain(|k, _| k != provider_id && !k.starts_with(&format!("{provider_id}:")));
    }
}

pub fn get_provider_catalog(provider: &str, refresh: bool) -> ProviderCatalog {
    get_provider_catalog_with_context(provider, refresh, None, DEFAULT_OLLAMA_URL, &[], None)
}

pub fn get_provider_catalog_with_context(
    provider: &str,
    refresh: bool,
    runtime_dir: Option<&Path>,
    ollama_base_url: &str,
    acp_agents: &[AcpAgentConfig],
    provider_configs: Option<&HashMap<String, ProviderUserConfig>>,
) -> ProviderCatalog {
    let Some(adapter) = find_adapter(provider) else {
        return ProviderCatalog {
            provider: provider.to_string(),
            default_model: String::new(),
            default_effort: String::new(),
            models: Vec::new(),
            fallback_efforts: Vec::new(),
        };
    };

    let ctx = ProbeContext {
        sidecar: None,
        runtime_dir,
        ollama_base_url,
        acp_agents,
        provider_configs,
    };
    let caps = adapter.capabilities();
    let cache_key = adapter.catalog_cache_key(&ctx);

    if !refresh && caps.cache_model_catalog {
        if let Ok(cache) = CATALOG_CACHE.lock() {
            if let Some((at, cat)) = cache.get(&cache_key) {
                if at.elapsed() < CACHE_TTL {
                    return cat.clone();
                }
            }
        }
    }

    let catalog = adapter.load_catalog(&ctx);
    if caps.cache_model_catalog {
        if let Ok(mut cache) = CATALOG_CACHE.lock() {
            cache.insert(cache_key, (Instant::now(), catalog.clone()));
        }
    }
    catalog
}

/// Quietly pre-warm `CATALOG_CACHE` for installed providers whose model lists come from
/// slow CLI subprocesses (`cache_model_catalog == true`, e.g. `agy`, `qodercli`).
pub fn warmup_cacheable_provider_catalogs(
    runtime_dir: Option<&Path>,
    ollama_base_url: &str,
    acp_agents: &[AcpAgentConfig],
    provider_configs: Option<&HashMap<String, ProviderUserConfig>>,
) {
    let ctx = ProbeContext {
        sidecar: None,
        runtime_dir,
        ollama_base_url,
        acp_agents,
        provider_configs,
    };
    for adapter in all_adapters() {
        let caps = adapter.capabilities();
        if !caps.cache_model_catalog {
            continue;
        }
        if !adapter.probe(&ctx).installed {
            continue;
        }
        let _ = get_provider_catalog_with_context(
            adapter.meta().id,
            false,
            runtime_dir,
            ollama_base_url,
            acp_agents,
            provider_configs,
        );
    }
}

/// Resolve UI `(model, effort)` selection into concrete arguments via the registered adapter.
pub fn resolve_provider_model_args(provider: &str, model: &str, effort: &str) -> (String, String) {
    let ctx = ProbeContext::default_loopback();
    match find_adapter(provider) {
        Some(adapter) => adapter.resolve_model_args(model, effort, &ctx),
        None => (model.trim().to_string(), effort.trim().to_ascii_lowercase()),
    }
}
