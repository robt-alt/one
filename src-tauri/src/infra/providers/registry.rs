use std::collections::HashMap;
use std::path::Path;

use crate::domain::provider::{ProviderCapabilities, ProviderInfo};
use crate::domain::settings::{AcpAgentConfig, ProviderUserConfig};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::{ProbeContext, ProviderAdapter};
use crate::infra::providers::adapters::{
    acp::AcpAdapter, agy::AgyAdapter, builtin::BuiltinAdapter, claude_code::ClaudeCodeAdapter,
    codex::CodexAdapter, deepseek::DeepSeekAdapter, ollama::OllamaAdapter, qoder::QoderAdapter,
};
use crate::infra::providers::ollama::DEFAULT_OLLAMA_URL;

/// Single registration point for all provider adapters.
/// Adding a new CLI or protocol provider only requires adding one entry here.
static ADAPTERS: &[&'static dyn ProviderAdapter] = &[
    &ClaudeCodeAdapter,
    &CodexAdapter,
    &AgyAdapter,
    &DeepSeekAdapter,
    &QoderAdapter,
    &AcpAdapter,
    &OllamaAdapter,
    &BuiltinAdapter,
];

pub fn all_adapters() -> &'static [&'static dyn ProviderAdapter] {
    ADAPTERS
}

pub fn find_adapter(provider_id: &str) -> Option<&'static dyn ProviderAdapter> {
    let needle = provider_id.trim();
    ADAPTERS
        .iter()
        .copied()
        .find(|adapter| adapter.meta().id.eq_ignore_ascii_case(needle))
}

pub fn is_valid_provider(provider_id: &str) -> bool {
    find_adapter(provider_id).is_some()
}

pub fn adapter_capabilities(provider_id: &str) -> Option<ProviderCapabilities> {
    find_adapter(provider_id).map(|adapter| adapter.capabilities())
}

/// Capability-driven default admin provider ID (never hardcoding a provider string in services).
pub fn default_admin_provider_id() -> &'static str {
    ADAPTERS
        .iter()
        .copied()
        .find(|a| a.capabilities().supports_session_resume && a.capabilities().supports_platform_mcp)
        .or_else(|| ADAPTERS.first().copied())
        .map(|a| a.meta().id)
        .unwrap_or("")
}

/// Resolve an effective admin provider from persisted settings, falling back to capability-selected
/// registry default when empty or unrecognized.
pub fn resolve_default_admin_provider(configured: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() && is_valid_provider(trimmed) {
        trimmed.to_string()
    } else {
        default_admin_provider_id().to_string()
    }
}

/// Resolve `(default_emoji, accent)` presentation from the registered `ProviderAdapter` metadata.
pub fn provider_presentation(provider_id: &str) -> (&'static str, &'static str) {
    find_adapter(provider_id)
        .map(|a| {
            let m = a.meta();
            (m.default_emoji, m.accent)
        })
        .unwrap_or(("🧠", "#1456f0"))
}

pub fn provider_supports_platform_mcp(provider_id: &str) -> bool {
    adapter_capabilities(provider_id).is_some_and(|c| c.supports_platform_mcp)
}

/// D37: Returns `true` ONLY when `provider_id` is registered and provably supports strict
/// zero-tool plain-text / JSON completion (unknown or CLI/ACP harnesses fail closed to `false`).
pub fn provider_supports_strict_toolless(provider_id: &str) -> bool {
    adapter_capabilities(provider_id).is_some_and(|c| c.supports_strict_toolless)
}

pub fn probe_provider_info(adapter: &'static dyn ProviderAdapter, ctx: &ProbeContext<'_>) -> ProviderInfo {
    let meta = adapter.meta();
    let probe = adapter.probe(ctx);
    ProviderInfo {
        id: meta.id.to_string(),
        label: meta.label.to_string(),
        cli: meta.cli.to_string(),
        description: meta.description.to_string(),
        accent: meta.accent.to_string(),
        default_emoji: meta.default_emoji.to_string(),
        available: probe.available,
        installed: probe.installed,
        auth_status: probe.auth_status,
        auth_detail: probe.auth_detail,
        managed_install: probe.managed_install,
        resolved_path: probe.resolved_path,
        capabilities: adapter.capabilities(),
        install_spec: adapter.install_spec(),
        auth_spec: adapter.auth_spec(),
    }
}

pub fn list_providers() -> Vec<ProviderInfo> {
    list_providers_with_context(None, None, DEFAULT_OLLAMA_URL, &[], None)
}

pub fn list_providers_with_context(
    sidecar: Option<&BuiltinSidecarManager>,
    runtime_dir: Option<&Path>,
    ollama_base_url: &str,
    acp_agents: &[AcpAgentConfig],
    provider_configs: Option<&HashMap<String, ProviderUserConfig>>,
) -> Vec<ProviderInfo> {
    let resolved_rt_dir = runtime_dir.or_else(|| sidecar.map(|s| s.runtime_dir()));
    let ctx = ProbeContext {
        sidecar,
        runtime_dir: resolved_rt_dir,
        ollama_base_url,
        acp_agents,
        provider_configs,
    };
    ADAPTERS
        .iter()
        .map(|adapter| probe_provider_info(*adapter, &ctx))
        .collect()
}
