pub mod dependencies;
pub mod discovery;
pub mod gateway;
pub mod manifest;
pub mod marketplace;
pub mod mcp_stdio;
pub mod mcp_tools;
pub mod runtime;
pub mod service;
pub mod store;

#[cfg(test)]
mod discovery_tests;
#[cfg(test)]
mod gateway_tests;
#[cfg(test)]
mod marketplace_tests;
#[cfg(test)]
mod revocation_m3_tests;
#[cfg(test)]
mod runtime_tests;
#[cfg(test)]
mod tests;

pub use dependencies::{
    apply_p5_plugin_dependencies_schema, compare_version_strs, compute_package_sha256,
    filter_reviewed_market_catalog, verify_package_entry, AffectedWorkflowNode,
    BreakingFieldImpact, ConflictResolutionOption, DependencyResolutionPlan,
    ExistingDependentConstraint, InstallWithDepsResult, MissingDependencyDetail,
    PackageCatalogEntry, PluginUpgradeImpactReport, ResolvedDependencyNode, SemVer,
    UninstallPluginResult, UpgradeExecutionResult, VersionConflictDetail, VersionReq,
};
pub use discovery::{
    BuiltinLocalCategoryPredictor, CapabilityCandidate, CategoryCatalogItem, CategoryPrediction,
    DiscoveryFastPath, IntentDiscoveryOptions, IntentDiscoveryResult, LocalCategoryPredictor,
    DEFAULT_PREDICTOR_TIMEOUT_MS, DEFAULT_TOP_K_CANDIDATES, SMALL_CATALOG_THRESHOLD,
};
pub use gateway::{
    apply_p2_plugin_gateway_schema, GatewayInvocationResponse, GatewayInvokeRequest,
    PluginConnectionDiagnostic, PluginGateway, PluginGatewayConfig, PluginOperationRecord,
    DEFAULT_GATEWAY_SYNC_WAIT_MS,
};
pub use manifest::{
    effective_categories, normalize_categories, validate_manifest, LocalMcpRuntimeSpec,
    McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership, PluginCapability,
    PluginCapabilityKind, PluginContributes, PluginDependencySpec, PluginGrantPolicy,
    PluginManifest, PluginSkillEntry,
};
pub use marketplace::{
    apply_p5_marketplace_schema, builtin_seed_marketplace_index, import_marketplace_index_json,
    parse_and_verify_index_json, resolve_marketplace_index_url, MarketplaceCatalogItemView,
    MarketplaceCatalogView, MarketplaceIndexDocument, MarketplaceIndexEntry,
    DEFAULT_OFFICIAL_INDEX_URL,
};
pub use mcp_tools::PluginPlatformToolGroup;
pub use runtime::{
    apply_space_config_to_runtime, McpInstanceKey, PluginMcpNotification, PluginRuntimePool,
    PluginRuntimePoolConfig, PluginRuntimeStatus, DEFAULT_MCP_IDLE_TIMEOUT_SECS,
};
pub use service::{
    DiscoveredCapability, HarnessCapabilityAccess, ImportLocalMcpInput, InstalledPluginView,
    PluginService, ResolvedSkillBody, ResolvedSkillSummary, TurnSkillContext,
    UnavailableSkillNotice,
};
pub use store::{
    apply_p1_plugin_schema, AgentDiscoveryMode, AgentDiscoveryScope, AgentPluginGrantRow,
    PluginRecord, SetAgentDiscoveryScopeInput, SpacePluginRow,
};
