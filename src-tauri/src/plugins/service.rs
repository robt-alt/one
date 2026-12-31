use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::registry::adapter_capabilities;
use crate::infra::sqlite::{settings_repo::SettingsRepo, vault_repo::VaultRepo, Database};
use crate::plugins::dependencies::{
    self, DependencyResolutionPlan, InstallWithDepsResult, PackageCatalogEntry,
    PluginUpgradeImpactReport, UninstallPluginResult, UpgradeExecutionResult,
};
use crate::plugins::discovery::{
    discover_candidates_for_intent, AuthorizedCapabilityEntry, BuiltinLocalCategoryPredictor,
    IntentDiscoveryOptions, IntentDiscoveryResult, LocalCategoryPredictor,
};
use crate::plugins::gateway::{
    AuthorizedGatewayTarget, GatewayInvocationResponse, PluginConnectionDiagnostic, PluginGateway,
    PluginGatewayConfig, PluginOperationRecord,
};
use crate::plugins::manifest::{
    effective_categories, normalize_categories, validate_manifest, LocalMcpRuntimeSpec,
    McpConcurrencyMode, McpLifecyclePolicy, McpProcessOwnership, PluginCapability,
    PluginCapabilityKind, PluginContributes, PluginDependencySpec, PluginGrantPolicy,
    PluginManifest, PluginSkillEntry,
};
use crate::plugins::marketplace::{self, MarketplaceCatalogView};
use crate::plugins::mcp_stdio::probe_local_mcp_tools;
use crate::plugins::runtime::{
    apply_space_config_to_runtime, McpInstanceKey, PluginRuntimePool, PluginRuntimeStatus,
};
use crate::plugins::store::{
    self, AgentDiscoveryMode, AgentDiscoveryScope, AgentPluginGrantRow, PluginRecord,
    SetAgentDiscoveryScopeInput, SpacePluginRow,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::default_workspace_dir;
use crate::shared::time::now_epoch;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledPluginView {
    pub plugin_id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub source_kind: String,
    pub source_ref: String,
    pub status: String,
    pub space_id: String,
    pub enabled: bool,
    pub config_json: String,
    pub connection_status: String,
    pub has_mcp_runtime: bool,
    pub mcp_command: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub skills: Vec<PluginSkillEntry>,
    #[serde(default)]
    pub workflows: Vec<String>,
    /// External dependencies declared by workflow-only or composite plugins (`A15`).
    #[serde(default)]
    pub dependencies: Vec<PluginDependencySpec>,
    /// Package shape: `"composite"` | `"workflow_only"` | `"mcp_only"` | `"skill_only"` | `"basic"` (`A15`).
    #[serde(default)]
    pub plugin_kind: String,
    pub skill_count: usize,
    pub grant_count: usize,
    #[serde(default)]
    pub grant_revision: i64,
    pub installed_at: f64,
    pub updated_at: f64,
}

/// Full Skill instructions proactively injected into a turn (`Always` policy or explicit `@skill`
/// mention on `Manual` policy — `A36` / `A37`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSkillBody {
    pub capability_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub name: String,
    pub policy: PluginGrantPolicy,
    pub instructions: String,
    pub source: String,
}

/// Lightweight Skill summary surfaced for `Smart` policy without injecting full body (`A36`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSkillSummary {
    pub capability_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub name: String,
    pub description: String,
    pub policy: PluginGrantPolicy,
    pub source: String,
}

/// Explicit unavailable notice when a user explicitly references a disabled/unauthorized Skill (`A37`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableSkillNotice {
    pub skill_ref: String,
    pub reason_code: String,
    pub detail: String,
}

/// Policy-resolved Skill context for a single turn (`A36` / `A37` / `A42`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSkillContext {
    pub space_id: String,
    pub agent_id: String,
    pub grant_revision: i64,
    pub always_injected: Vec<ResolvedSkillBody>,
    pub smart_summaries: Vec<ResolvedSkillSummary>,
    pub manual_injected: Vec<ResolvedSkillBody>,
    pub unavailable_mentions: Vec<UnavailableSkillNotice>,
}

/// Capability-driven Harness + Space + Agent authorization check (`A173` / `A175`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCapabilityAccess {
    pub allowed: bool,
    pub space_id: String,
    pub agent_id: String,
    pub provider_id: String,
    pub plugin_id: String,
    pub supports_platform_mcp: bool,
    pub grant_revision: i64,
    pub missing_condition: Option<String>,
    pub reason_code: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ImportLocalMcpInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub plugin_id: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub lifecycle: McpLifecyclePolicy,
    #[serde(default)]
    pub idle_timeout_secs: Option<u64>,
    #[serde(default)]
    pub concurrency_mode: McpConcurrencyMode,
    #[serde(default)]
    pub ownership: McpProcessOwnership,
    #[serde(default)]
    pub external_endpoint: Option<String>,
    #[serde(default)]
    pub source_ref: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Optional manually supplied capabilities (used when `probe_tools` is false or as fallback).
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    /// When true, probes the local stdio MCP process via `tools/list` on import.
    #[serde(default)]
    pub probe_tools: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredCapability {
    pub capability_id: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub name: String,
    pub kind: PluginCapabilityKind,
    #[serde(default)]
    pub categories: Vec<String>,
    pub description: String,
    pub risk_level: String,
    pub input_schema: Value,
    pub source: String,
}

#[derive(Clone)]
pub struct PluginService {
    db: Database,
    sidecar: Option<BuiltinSidecarManager>,
    runtime_pool: Arc<PluginRuntimePool>,
    gateway: PluginGateway,
}

impl PluginService {
    pub fn new(db: Database) -> Self {
        let runtime_pool = Arc::new(PluginRuntimePool::new());
        let gateway = PluginGateway::new(db.clone(), runtime_pool.clone());
        Self {
            db,
            sidecar: None,
            runtime_pool,
            gateway,
        }
    }

    pub fn with_runtime_pool(db: Database, runtime_pool: Arc<PluginRuntimePool>) -> Self {
        let gateway = PluginGateway::new(db.clone(), runtime_pool.clone());
        Self {
            db,
            sidecar: None,
            runtime_pool,
            gateway,
        }
    }

    pub fn with_gateway_config(mut self, config: PluginGatewayConfig) -> Self {
        self.gateway = PluginGateway::with_config(self.db.clone(), self.runtime_pool.clone(), config);
        self
    }

    pub fn runtime_pool(&self) -> &Arc<PluginRuntimePool> {
        &self.runtime_pool
    }

    pub fn gateway(&self) -> &PluginGateway {
        &self.gateway
    }

    /// Attach One's managed local `llama-server` sidecar so `discover_for_intent` can run
    /// `one-predict` candidate pre-screening with automatic deterministic fallback (`D08` / `A18`).
    pub fn with_local_sidecar(mut self, sidecar: BuiltinSidecarManager) -> Self {
        self.sidecar = Some(sidecar);
        self
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Start the managed MCP idle reaper and restore ONLY space-enabled `Persistent` listeners
    /// (`D09` / `A20` / `A22`). All `IdleTimeout` and `OnDemand` ordinary tools stay dormant!
    pub fn start_runtime_loops_tracked(&self, shutdown: CancellationToken, tracker: &TaskTracker) {
        self.runtime_pool.start_reaper_tracked(shutdown, tracker);
        self.restore_persistent_listeners(Some(tracker));
    }

    /// Restore ONLY enabled `McpLifecyclePolicy::Persistent` listeners across all spaces (`A22`).
    pub fn restore_persistent_listeners(&self, tracker: Option<&TaskTracker>) {
        let persistent_targets: Vec<(McpInstanceKey, LocalMcpRuntimeSpec)> = self
            .db
            .read_snapshot(|conn| {
                let plugins = store::list_plugins_in_tx(conn)?;
                let mut stmt = conn.prepare(
                    "SELECT space_id, plugin_id, config_json FROM one_space_plugins WHERE enabled = 1",
                )?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                let pmap: HashMap<String, PluginRecord> = plugins
                    .into_iter()
                    .map(|p| (p.plugin_id.clone(), p))
                    .collect();

                let mut targets = Vec::new();
                for (space_id, plugin_id, cfg_json) in rows {
                    let Some(rec) = pmap.get(&plugin_id) else {
                        continue;
                    };
                    let Some(ref rt) = rec.manifest.contributes.mcp_runtime else {
                        continue;
                    };
                    if rt.lifecycle == McpLifecyclePolicy::Persistent {
                        let effective_rt = apply_space_config_to_runtime(&space_id, rt, &cfg_json);
                        let key = McpInstanceKey::build(
                            &space_id,
                            &rec.plugin_id,
                            &rec.version,
                            &cfg_json,
                            &effective_rt,
                            None,
                        );
                        targets.push((key, effective_rt));
                    }
                }
                Ok(targets)
            })
            .unwrap_or_default();

        for (key, spec) in persistent_targets {
            self.runtime_pool
                .ensure_persistent_listener(key, spec, tracker);
        }
    }

    pub fn list_runtime_status(&self, space_id: Option<&str>) -> AppResult<Vec<PluginRuntimeStatus>> {
        let filter = match space_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(s.to_string()),
            None => None,
        };
        Ok(self.runtime_pool.status_snapshot(filter.as_deref()))
    }

    pub async fn stop_plugin_runtime(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
    ) -> AppResult<usize> {
        let sp = space_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok(self
            .runtime_pool
            .stop_plugin_instances(sp.as_deref(), plugin_id.trim())
            .await)
    }

    pub async fn shutdown_runtime_pool(&self) {
        self.runtime_pool.shutdown_all().await;
    }

    pub fn shutdown_runtime_pool_blocking(&self) {
        self.runtime_pool.shutdown_all_blocking();
    }

    /// Invoke an authorized external MCP capability through the decoupled `PluginGateway`
    /// with slow-call async acceptance (`operation_id`), write-class `OutcomeUnknown` protection,
    /// and structured offline diagnostics (`A04` / `A06`).
    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_via_gateway_async(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
        capability_id: &str,
        arguments: Value,
        idempotency_key: Option<&str>,
        sync_wait_override: Option<Duration>,
        cancel: Option<CancellationToken>,
    ) -> AppResult<GatewayInvocationResponse> {
        self.invoke_via_gateway_with_context(
            space_id,
            agent_id,
            capability_id,
            arguments,
            idempotency_key,
            sync_wait_override,
            cancel,
            false,
        )
        .await
    }

    /// Context-aware gateway invocation enforcing `PluginGrantPolicy::WorkflowOnly` (`A43`, `A56`, `A108`):
    /// direct chat calls and dynamic Task plans (`workflow_context = false`) are rejected cleanly,
    /// while authorized workflow nodes (`workflow_context = true`) pass subject to live space/grant checks.
    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_via_gateway_with_context(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
        capability_id: &str,
        arguments: Value,
        idempotency_key: Option<&str>,
        sync_wait_override: Option<Duration>,
        cancel: Option<CancellationToken>,
        workflow_context: bool,
    ) -> AppResult<GatewayInvocationResponse> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let cap_ref = capability_id.trim();
        if cap_ref.is_empty() {
            return Err(AppError::validation("capability_id cannot be empty"));
        }

        if cap_ref.starts_with("vault_skill:") || cap_ref.contains(":skill:") {
            let text = self.load_skill_instructions_with_context(
                &resolved_space,
                agent_id,
                cap_ref,
                workflow_context,
            )?;
            return Ok(GatewayInvocationResponse::Completed {
                operation_id: format!("skill:{}", cap_ref),
                capability_id: cap_ref.to_string(),
                result_text: text,
                idempotent_replay: false,
                verified_externally: false,
            });
        }

        let (rec, cap, config_json) = self.resolve_authorized_invocation_with_context(
            &resolved_space,
            agent_id,
            cap_ref,
            workflow_context,
        )?;
        match cap.kind {
            PluginCapabilityKind::Skill => {
                let text = self.load_skill_instructions_with_context(
                    &resolved_space,
                    agent_id,
                    &cap.name,
                    workflow_context,
                )?;
                Ok(GatewayInvocationResponse::Completed {
                    operation_id: format!("skill:{}", cap.id),
                    capability_id: cap.id,
                    result_text: text,
                    idempotent_replay: false,
                    verified_externally: false,
                })
            }
            PluginCapabilityKind::McpTool => {
                let runtime = rec.manifest.contributes.mcp_runtime.clone().ok_or_else(|| {
                    AppError::with_detail(
                        "plugin.missing_mcp_runtime",
                        format!("Plugin `{}` has no configured local MCP runtime", rec.plugin_id),
                    )
                })?;
                let target = AuthorizedGatewayTarget {
                    space_id: resolved_space,
                    agent_id: agent_id.to_string(),
                    record: rec,
                    capability: cap,
                    config_json,
                    runtime,
                };
                self.gateway
                    .invoke(target, arguments, idempotency_key, sync_wait_override, cancel)
                    .await
            }
        }
    }

    /// A101 / A275: Verify that a workflow's per-plugin account binding points to an active,
    /// valid account profile in `space_id`'s plugin config (zero cross-account / cross-space leakage!).
    pub fn verify_account_binding_for_capability(
        &self,
        space_id: &str,
        cap_ref: &str,
        bound_account_id: Option<&str>,
    ) -> AppResult<Option<Value>> {
        self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let space_map: HashMap<String, SpacePluginRow> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id.clone(), r))
                .collect();

            let Some(rec) = plugins.into_iter().find(|p| {
                p.manifest
                    .capabilities
                    .iter()
                    .any(|c| c.id == cap_ref || format!("{}:{}", p.plugin_id, c.name) == cap_ref)
            }) else {
                return Ok(None);
            };
            let Some(sp) = space_map.get(&rec.plugin_id) else {
                return Ok(None);
            };
            let cfg: Value = serde_json::from_str(&sp.config_json).unwrap_or(Value::Null);
            let requires_binding = cfg
                .get("requiresAccountBinding")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let accounts_obj = cfg.get("accounts").and_then(|v| v.as_object());
            let has_accounts = accounts_obj.is_some_and(|m| !m.is_empty());

            if !requires_binding && !has_accounts {
                return Ok(None);
            }
            let Some(acct_id) = bound_account_id.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(AppError::forbidden(format!(
                    "workflow.account_binding_required:Plugin `{}` requires an explicit account binding in space `{space_id}`",
                    rec.plugin_id
                )));
            };
            let Some(acct_map) = accounts_obj else {
                return Err(AppError::forbidden(format!(
                    "workflow.account_binding_required:Space `{space_id}` has no configured accounts for plugin `{}`",
                    rec.plugin_id
                )));
            };
            let Some(profile) = acct_map.get(acct_id) else {
                return Err(AppError::forbidden(format!(
                    "plugin.account_not_found:Account `{acct_id}` not configured for plugin `{}` in space `{space_id}`",
                    rec.plugin_id
                )));
            };
            let status = profile
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("active");
            if !status.eq_ignore_ascii_case("active") {
                return Err(AppError::forbidden(format!(
                    "plugin.account_auth_expired:Account `{acct_id}` on plugin `{}` is `{status}` and needs re-authorization",
                    rec.plugin_id
                )));
            }
            let mut meta = profile.clone();
            if let Some(obj) = meta.as_object_mut() {
                obj.insert("accountId".to_string(), Value::String(acct_id.to_string()));
                obj.insert("pluginId".to_string(), Value::String(rec.plugin_id.clone()));
            }
            Ok(Some(meta))
        })
    }

    /// A43: Enforce composite plugin `workflow_only` policy for plugin-contributed sub-workflows too!
    pub fn check_plugin_workflow_access(
        &self,
        space_id: &str,
        agent_id: &str,
        workflow_id: &str,
        workflow_context: bool,
    ) -> AppResult<()> {
        self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;

            let enabled_map: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();

            for rec in plugins {
                if !rec.manifest.contributes.workflows.iter().any(|w| w == workflow_id) {
                    continue;
                }
                if !enabled_map.get(&rec.plugin_id).copied().unwrap_or(false) {
                    return Err(AppError::forbidden(format!(
                        "plugin.disabled_in_space:Plugin `{}` owning workflow `{workflow_id}` is disabled in space `{space_id}`",
                        rec.plugin_id
                    )));
                }
                let policy = grants
                    .iter()
                    .find(|g| g.plugin_id == rec.plugin_id && g.agent_id == agent_id)
                    .or_else(|| {
                        grants
                            .iter()
                            .find(|g| g.plugin_id == rec.plugin_id && g.agent_id == "*")
                    })
                    .map(|g| g.policy)
                    .unwrap_or(PluginGrantPolicy::Smart);
                if !policy.allows_agent_discovery() {
                    return Err(AppError::forbidden(format!(
                        "plugin.agent_unauthorized:Agent `{agent_id}` is not authorized for workflow `{workflow_id}` (plugin `{}`)",
                        rec.plugin_id
                    )));
                }
                if policy == PluginGrantPolicy::WorkflowOnly && !workflow_context {
                    return Err(AppError::forbidden(format!(
                        "plugin.workflow_only:Workflow `{workflow_id}` from plugin `{}` may only be invoked from an approved workflow node",
                        rec.plugin_id
                    )));
                }
            }
            Ok(())
        })
    }

    pub fn invoke_via_gateway_blocking(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
        capability_id: &str,
        arguments: Value,
        idempotency_key: Option<&str>,
        sync_wait_override: Option<Duration>,
    ) -> AppResult<GatewayInvocationResponse> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let cap_ref = capability_id.trim();
        if cap_ref.is_empty() {
            return Err(AppError::validation("capability_id cannot be empty"));
        }
        if cap_ref.starts_with("vault_skill:") || cap_ref.contains(":skill:") {
            let text = self.load_skill_instructions(&resolved_space, agent_id, cap_ref)?;
            return Ok(GatewayInvocationResponse::Completed {
                operation_id: format!("skill:{}", cap_ref),
                capability_id: cap_ref.to_string(),
                result_text: text,
                idempotent_replay: false,
                verified_externally: false,
            });
        }
        let (rec, cap, config_json) =
            self.resolve_authorized_invocation(&resolved_space, agent_id, cap_ref)?;
        match cap.kind {
            PluginCapabilityKind::Skill => {
                let text = self.load_skill_instructions(&resolved_space, agent_id, &cap.name)?;
                Ok(GatewayInvocationResponse::Completed {
                    operation_id: format!("skill:{}", cap.id),
                    capability_id: cap.id,
                    result_text: text,
                    idempotent_replay: false,
                    verified_externally: false,
                })
            }
            PluginCapabilityKind::McpTool => {
                let runtime = rec.manifest.contributes.mcp_runtime.clone().ok_or_else(|| {
                    AppError::with_detail(
                        "plugin.missing_mcp_runtime",
                        format!("Plugin `{}` has no configured local MCP runtime", rec.plugin_id),
                    )
                })?;
                let target = AuthorizedGatewayTarget {
                    space_id: resolved_space,
                    agent_id: agent_id.to_string(),
                    record: rec,
                    capability: cap,
                    config_json,
                    runtime,
                };
                self.gateway
                    .invoke_blocking(target, arguments, idempotency_key, sync_wait_override)
            }
        }
    }

    pub fn get_plugin_operation(
        &self,
        space_id: Option<&str>,
        operation_id: &str,
    ) -> AppResult<Option<PluginOperationRecord>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.gateway.get_operation(&resolved_space, operation_id.trim())
    }

    pub fn list_plugin_operations(
        &self,
        space_id: Option<&str>,
        status: Option<&str>,
    ) -> AppResult<Vec<PluginOperationRecord>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.gateway.list_operations(&resolved_space, status)
    }

    pub fn cancel_plugin_operation(
        &self,
        space_id: Option<&str>,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.gateway.cancel_operation(&resolved_space, operation_id.trim())
    }

    pub async fn reconcile_plugin_operation_by_id(
        &self,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        self.gateway
            .reconcile_operation_by_id(operation_id.trim())
            .await
    }

    pub async fn reconcile_plugin_operation(
        &self,
        space_id: Option<&str>,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.gateway
            .reconcile_operation(&resolved_space, operation_id.trim())
            .await
    }

    pub fn reconcile_plugin_operation_blocking(
        &self,
        space_id: Option<&str>,
        operation_id: &str,
    ) -> AppResult<PluginOperationRecord> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let gw = self.gateway.clone();
        let op = operation_id.trim().to_string();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) {
                return tokio::task::block_in_place(|| {
                    handle.block_on(gw.reconcile_operation(&resolved_space, &op))
                });
            }
        }
        let handle = self.runtime_pool.runtime_handle();
        handle.block_on(gw.reconcile_operation(&resolved_space, &op))
    }

    pub async fn diagnose_plugin_connection(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
    ) -> AppResult<PluginConnectionDiagnostic> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.gateway
            .diagnose_plugin(&resolved_space, plugin_id.trim())
            .await
    }

    pub async fn reconnect_plugin(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
    ) -> AppResult<PluginConnectionDiagnostic> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.gateway
            .reconnect_plugin(&resolved_space, plugin_id.trim())
            .await
    }

    pub fn resolve_space_id(&self, explicit: Option<&str>) -> AppResult<String> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(raw.to_string());
        }
        self.db
            .read_snapshot(|conn| Ok(Database::active_space_id_in_tx(conn)))
    }

    /// Read the current monotonic `grant_revision` for `space_id` (`A05`).
    pub fn get_space_grant_revision(&self, space_id: Option<&str>) -> AppResult<i64> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::get_space_grant_revision_in_tx(conn, &resolved_space))
    }

    /// List all globally installed plugins projected through `space_id`'s enablement & grants (D84).
    pub fn list_plugins_for_space(
        &self,
        space_id: Option<&str>,
    ) -> AppResult<Vec<InstalledPluginView>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.db.read_snapshot(|conn| {
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, &resolved_space)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, &resolved_space, None)?;
            let grant_rev = store::get_space_grant_revision_in_tx(conn, &resolved_space)?;

            let space_map: HashMap<String, SpacePluginRow> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id.clone(), r))
                .collect();
            let mut grant_counts: HashMap<String, usize> = HashMap::new();
            for g in grants {
                if g.policy != PluginGrantPolicy::Disabled {
                    *grant_counts.entry(g.plugin_id).or_default() += 1;
                }
            }

            Ok(plugins
                .into_iter()
                .map(|rec| {
                    let sp = space_map.get(&rec.plugin_id);
                    let gcount = grant_counts.get(&rec.plugin_id).copied().unwrap_or(0);
                    build_view(rec, &resolved_space, sp, gcount, grant_rev)
                })
                .collect())
        })
    }

    /// Install or idempotently import a local stdio MCP plugin globally, and enable it in the target space.
    pub fn import_local_mcp_plugin(
        &self,
        input: ImportLocalMcpInput,
    ) -> AppResult<InstalledPluginView> {
        let resolved_space = self.resolve_space_id(input.space_id.as_deref())?;
        let transport = if input
            .external_endpoint
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
            && input.command.trim().is_empty()
        {
            "tcp".to_string()
        } else {
            "stdio".to_string()
        };
        let runtime = LocalMcpRuntimeSpec {
            transport,
            command: input.command.trim().to_string(),
            args: input.args.clone(),
            env: input.env.clone(),
            cwd: input.cwd.clone(),
            timeout_secs: input.timeout_secs,
            lifecycle: input.lifecycle,
            idle_timeout_secs: input.idle_timeout_secs,
            concurrency_mode: input.concurrency_mode,
            ownership: input.ownership,
            external_endpoint: input.external_endpoint.clone(),
        };

        let mut capabilities = input.capabilities.clone();
        if input.probe_tools {
            match probe_local_mcp_tools(input.plugin_id.trim(), &runtime) {
                Ok(probed) if !probed.is_empty() => {
                    capabilities = probed;
                }
                Ok(_) => {}
                Err(err) => {
                    if capabilities.is_empty() {
                        return Err(err);
                    }
                }
            }
        }

        let manifest = PluginManifest {
            manifest_version: 1,
            id: input.plugin_id.trim().to_string(),
            version: input
                .version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("1.0.0")
                .to_string(),
            name: input.name.trim().to_string(),
            description: input.description.trim().to_string(),
            categories: normalize_categories(&input.categories),
            contributes: PluginContributes {
                skills: Vec::new(),
                mcp_runtime: Some(runtime.clone()),
                workflows: Vec::new(),
            },
            capabilities,
            dependencies: Vec::new(),
        };
        validate_manifest(&manifest)?;

        let source_ref = input
            .source_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if runtime.args.is_empty() {
                    runtime.command.clone()
                } else {
                    format!("{} {}", runtime.command, runtime.args.join(" "))
                }
            });

        let now = now_epoch();
        let (view, persistent_boot) = self.db.write_tx(|tx| {
            let rec = store::upsert_plugin_idempotent_in_tx(
                tx,
                &manifest,
                "local_mcp",
                &source_ref,
                now,
            )?;
            let sp = store::set_space_plugin_in_tx(
                tx,
                &resolved_space,
                &rec.plugin_id,
                true,
                Some("{}"),
                Some("ready"),
                now,
            )?;
            let grant_rev = store::bump_space_grant_revision_in_tx(tx, &resolved_space, now)?;
            let boot = rec
                .manifest
                .contributes
                .mcp_runtime
                .as_ref()
                .filter(|rt| rt.lifecycle == McpLifecyclePolicy::Persistent)
                .map(|rt| {
                    let effective_rt =
                        apply_space_config_to_runtime(&resolved_space, rt, &sp.config_json);
                    (
                        McpInstanceKey::build(
                            &resolved_space,
                            &rec.plugin_id,
                            &rec.version,
                            &sp.config_json,
                            &effective_rt,
                            None,
                        ),
                        effective_rt,
                    )
                });
            Ok((build_view(rec, &resolved_space, Some(&sp), 0, grant_rev), boot))
        })?;
        if let Some((key, spec)) = persistent_boot {
            self.runtime_pool
                .ensure_persistent_listener(key, spec, None);
        }
        Ok(view)
    }

    /// Install or idempotently import a generic validated `PluginManifest` (e.g. local Skill package or hybrid plugin).
    pub fn install_manifest_plugin(
        &self,
        space_id: Option<&str>,
        manifest: PluginManifest,
        source_kind: &str,
        source_ref: &str,
        enable_in_space: bool,
    ) -> AppResult<InstalledPluginView> {
        validate_manifest(&manifest)?;
        let resolved_space = self.resolve_space_id(space_id)?;
        let now = now_epoch();
        let (view, persistent_boot) = self.db.write_tx(|tx| {
            let rec = store::upsert_plugin_idempotent_in_tx(
                tx,
                &manifest,
                source_kind,
                source_ref,
                now,
            )?;
            let sp = if enable_in_space {
                Some(store::set_space_plugin_in_tx(
                    tx,
                    &resolved_space,
                    &rec.plugin_id,
                    true,
                    Some("{}"),
                    Some("ready"),
                    now,
                )?)
            } else {
                store::get_space_plugin_in_tx(tx, &resolved_space, &rec.plugin_id)?
            };
            let grant_rev = if enable_in_space {
                store::bump_space_grant_revision_in_tx(tx, &resolved_space, now)?
            } else {
                store::get_space_grant_revision_in_tx(tx, &resolved_space)?
            };
            let boot = if enable_in_space {
                rec.manifest
                    .contributes
                    .mcp_runtime
                    .as_ref()
                    .filter(|rt| rt.lifecycle == McpLifecyclePolicy::Persistent)
                    .map(|rt| {
                        let cfg = sp
                            .as_ref()
                            .map(|s| s.config_json.as_str())
                            .unwrap_or("{}");
                        let effective_rt = apply_space_config_to_runtime(&resolved_space, rt, cfg);
                        (
                            McpInstanceKey::build(
                                &resolved_space,
                                &rec.plugin_id,
                                &rec.version,
                                cfg,
                                &effective_rt,
                                None,
                            ),
                            effective_rt,
                        )
                    })
            } else {
                None
            };
            Ok((build_view(rec, &resolved_space, sp.as_ref(), 0, grant_rev), boot))
        })?;
        if let Some((key, spec)) = persistent_boot {
            self.runtime_pool
                .ensure_persistent_listener(key, spec, None);
        }
        Ok(view)
    }

    /// Enable or disable a plugin strictly inside `space_id` without affecting other spaces (D84 / A05 / A273).
    /// Bumps `grant_revision` atomically, evicts stale space instances on disable or config rotation,
    /// and cancels active gateway ops in this space only.
    pub fn set_space_plugin_enabled(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
        enabled: bool,
        config_json: Option<&str>,
    ) -> AppResult<InstalledPluginView> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let now = now_epoch();
        let (view, config_changed, persistent_boot) = self.db.write_tx(|tx| {
            let prev = store::get_space_plugin_in_tx(tx, &resolved_space, plugin_id)?;
            let sp = store::set_space_plugin_in_tx(
                tx,
                &resolved_space,
                plugin_id,
                enabled,
                config_json,
                None,
                now,
            )?;
            let cfg_changed = prev
                .as_ref()
                .is_some_and(|old| old.config_json.trim() != sp.config_json.trim());
            let grant_rev = store::bump_space_grant_revision_in_tx(tx, &resolved_space, now)?;
            let rec = store::get_plugin_in_tx(tx, plugin_id)?
                .ok_or_else(|| AppError::not_found(format!("Plugin `{plugin_id}` not found")))?;
            let grants = store::list_agent_plugin_grants_in_tx(tx, &resolved_space, None)?;
            let gcount = grants
                .into_iter()
                .filter(|g| g.plugin_id == plugin_id && g.policy != PluginGrantPolicy::Disabled)
                .count();
            let boot = if enabled {
                rec.manifest
                    .contributes
                    .mcp_runtime
                    .as_ref()
                    .filter(|rt| rt.lifecycle == McpLifecyclePolicy::Persistent)
                    .map(|rt| {
                        let effective_rt =
                            apply_space_config_to_runtime(&resolved_space, rt, &sp.config_json);
                        (
                            McpInstanceKey::build(
                                &resolved_space,
                                &rec.plugin_id,
                                &rec.version,
                                &sp.config_json,
                                &effective_rt,
                                None,
                            ),
                            effective_rt,
                        )
                    })
            } else {
                None
            };
            Ok((
                build_view(rec, &resolved_space, Some(&sp), gcount, grant_rev),
                cfg_changed,
                boot,
            ))
        })?;

        if !enabled {
            // D09 / A05 / A22 / A273: cancel in-flight ops FIRST (recording `plugin.revoked`
            // cleanly before transport close), then stop instances/listeners in THIS space only!
            let _ = self.gateway.cancel_matching_operations(
                Some(&resolved_space),
                None,
                plugin_id,
                "Plugin disabled in space",
            );
            self.runtime_pool
                .stop_plugin_instances_blocking(Some(&resolved_space), plugin_id);
        } else {
            if config_changed {
                // Space credentials/config changed -> recycle old instance in this space only.
                self.runtime_pool
                    .stop_plugin_instances_blocking(Some(&resolved_space), plugin_id);
            }
            if let Some((key, spec)) = persistent_boot {
                self.runtime_pool
                    .ensure_persistent_listener(key, spec, None);
            }
        }
        Ok(view)
    }

    /// Set a space-scoped Agent whole-package plugin grant policy (D15 / D17 / D84 / A05 / A42).
    /// Bumps `grant_revision` immediately and cancels active gateway ops when revoking to `disabled`.
    pub fn set_agent_plugin_grant(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
        plugin_id: &str,
        policy_raw: &str,
    ) -> AppResult<AgentPluginGrantRow> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let policy = PluginGrantPolicy::parse(policy_raw)?;
        let now = now_epoch();
        let row = self.db.write_tx(|tx| {
            let r = store::set_agent_plugin_grant_in_tx(
                tx,
                &resolved_space,
                agent_id,
                plugin_id,
                policy,
                now,
            )?;
            store::bump_space_grant_revision_in_tx(tx, &resolved_space, now)?;
            Ok(r)
        })?;
        if policy == PluginGrantPolicy::Disabled {
            let _ = self.gateway.cancel_matching_operations(
                Some(&resolved_space),
                Some(agent_id),
                plugin_id,
                "Agent plugin grant revoked",
            );
        }
        Ok(row)
    }

    pub fn list_agent_plugin_grants(
        &self,
        space_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> AppResult<Vec<AgentPluginGrantRow>> {
        let resolved_space = self.resolve_space_id(space_id)?;
        self.db
            .read_snapshot(|conn| store::list_agent_plugin_grants_in_tx(conn, &resolved_space, agent_id))
    }

    pub fn uninstall_plugin(&self, plugin_id: &str) -> AppResult<bool> {
        let _ = self.gateway.cancel_matching_operations(
            None,
            None,
            plugin_id,
            "Plugin uninstalled",
        );
        self.runtime_pool
            .stop_plugin_instances_blocking(None, plugin_id);
        let now = now_epoch();
        self.db.write_tx(|tx| {
            let deleted = store::delete_plugin_in_tx(tx, plugin_id)?;
            if deleted {
                store::bump_all_space_grant_revisions_in_tx(tx, now)?;
            }
            Ok(deleted)
        })
    }

    /// D26 read-only recursive dependency resolution preview (`A12`, `A16`, `A60`–`A62`, `A65`).
    pub fn resolve_plugin_install_plan(
        &self,
        root: &PackageCatalogEntry,
        catalog: &[PackageCatalogEntry],
        extra_local_packages: &[PackageCatalogEntry],
    ) -> AppResult<DependencyResolutionPlan> {
        self.db.read_snapshot(|conn| {
            dependencies::resolve_install_plan_in_tx(conn, root, catalog, extra_local_packages)
        })
    }

    /// D26 atomic one-click package + missing-dependency installation with zero external execution (`A58`, `A60`–`A63`).
    pub fn install_plugin_with_dependencies(
        &self,
        space_id: Option<&str>,
        root: &PackageCatalogEntry,
        catalog: &[PackageCatalogEntry],
        extra_local_packages: &[PackageCatalogEntry],
        enable_in_space: bool,
    ) -> AppResult<InstallWithDepsResult> {
        let resolved_space = self.resolve_space_id(space_id)?;
        dependencies::install_package_with_dependencies(
            &self.db,
            &resolved_space,
            root,
            catalog,
            extra_local_packages,
            enable_in_space,
            None,
        )
    }

    /// D26 safe global uninstall preserving user-owned & shared dependencies (`A16`, `A63`).
    pub fn uninstall_plugin_safe(
        &self,
        plugin_id: &str,
        remove_unused_auto_deps: bool,
    ) -> AppResult<UninstallPluginResult> {
        let res = dependencies::uninstall_plugin_safe(&self.db, plugin_id, remove_unused_auto_deps)?;
        if res.uninstalled {
            let _ = self.gateway.cancel_matching_operations(
                None,
                None,
                plugin_id,
                "Plugin uninstalled",
            );
            self.runtime_pool
                .stop_plugin_instances_blocking(None, plugin_id);
            for orphan in &res.removed_orphan_dependencies {
                self.runtime_pool
                    .stop_plugin_instances_blocking(None, orphan);
            }
        }
        Ok(res)
    }

    /// D27 read-only upgrade impact & breaking-output-field inspection (`A64`, `A66`).
    pub fn inspect_plugin_upgrade(
        &self,
        candidate: &PackageCatalogEntry,
    ) -> AppResult<PluginUpgradeImpactReport> {
        self.db
            .read_snapshot(|conn| dependencies::inspect_plugin_upgrade_in_tx(conn, candidate))
    }

    /// D27 single or coordinated multi-plugin upgrade with in-flight deferral & atomic rollback (`A64`–`A66`).
    pub fn apply_coordinated_plugin_upgrade(
        &self,
        space_id: Option<&str>,
        candidates: &[PackageCatalogEntry],
        allow_breaking_override: bool,
    ) -> AppResult<UpgradeExecutionResult> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let res = dependencies::apply_coordinated_plugin_upgrade(
            &self.db,
            &resolved_space,
            candidates,
            allow_breaking_override,
            false,
        )?;
        if res.status == "switched" {
            for pid in res.switched_versions.keys() {
                self.runtime_pool
                    .stop_plugin_instances_blocking(None, pid);
            }
        }
        Ok(res)
    }

    /// D27 finalize any staged plugin upgrades whose in-flight workflow runs have completed (`A66`).
    pub fn finalize_staged_plugin_upgrades(&self) -> AppResult<Vec<UpgradeExecutionResult>> {
        let results = dependencies::finalize_staged_plugin_upgrades(&self.db)?;
        for res in &results {
            if res.status == "switched" {
                for pid in res.switched_versions.keys() {
                    self.runtime_pool
                        .stop_plugin_instances_blocking(None, pid);
                }
            }
        }
        Ok(results)
    }

    /// D27 atomic rollback of an upgraded plugin to its saved previous snapshot (`A66`).
    pub fn rollback_plugin_upgrade(&self, plugin_id: &str) -> AppResult<PluginRecord> {
        let restored = dependencies::rollback_plugin_upgrade(&self.db, plugin_id)?;
        self.runtime_pool
            .stop_plugin_instances_blocking(None, plugin_id);
        Ok(restored)
    }

    /// Slice 2D-4: Offline-first read of the official marketplace catalog (cache -> built-in seed).
    pub fn list_marketplace_catalog(
        &self,
        space_id: Option<&str>,
        index_url_override: Option<&str>,
    ) -> AppResult<MarketplaceCatalogView> {
        let resolved_space = self.resolve_space_id(space_id)?;
        marketplace::list_marketplace_catalog(&self.db, &resolved_space, index_url_override)
    }

    /// Slice 2D-4: Sync official GitHub static `index.json` with verified offline cache fallback.
    pub async fn sync_marketplace_index(
        &self,
        space_id: Option<&str>,
        index_url_override: Option<&str>,
    ) -> AppResult<MarketplaceCatalogView> {
        let resolved_space = self.resolve_space_id(space_id)?;
        marketplace::sync_marketplace_index(&self.db, &resolved_space, index_url_override).await
    }

    /// Slice 2D-4: Preview D26 recursive dependencies for a marketplace entry before install.
    pub fn preview_marketplace_install(
        &self,
        plugin_id: &str,
        version: Option<&str>,
        index_url_override: Option<&str>,
    ) -> AppResult<DependencyResolutionPlan> {
        marketplace::preview_marketplace_install(&self.db, plugin_id, version, index_url_override)
    }

    /// Slice 2D-4: One-click install a marketplace entry + missing dependencies into `space_id`.
    pub fn install_from_marketplace(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
        version: Option<&str>,
        index_url_override: Option<&str>,
    ) -> AppResult<InstallWithDepsResult> {
        let resolved_space = self.resolve_space_id(space_id)?;
        marketplace::install_from_marketplace(
            &self.db,
            &resolved_space,
            plugin_id,
            version,
            index_url_override,
        )
    }

    /// Slice 2D-4: Inspect upgrade impact against the cached official marketplace index.
    pub fn inspect_marketplace_upgrade(
        &self,
        plugin_id: &str,
        version: Option<&str>,
        index_url_override: Option<&str>,
    ) -> AppResult<PluginUpgradeImpactReport> {
        marketplace::inspect_marketplace_upgrade(&self.db, plugin_id, version, index_url_override)
    }

    /// Slice 2D-4: Upgrade an installed plugin from marketplace with automatic rollback on failure.
    pub fn upgrade_from_marketplace(
        &self,
        space_id: Option<&str>,
        plugin_id: &str,
        version: Option<&str>,
        index_url_override: Option<&str>,
        allow_breaking_override: bool,
    ) -> AppResult<UpgradeExecutionResult> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let res = marketplace::upgrade_from_marketplace(
            &self.db,
            &resolved_space,
            plugin_id,
            version,
            index_url_override,
            allow_breaking_override,
        )?;
        if res.status == "switched" || res.status == "rolled_back" {
            self.runtime_pool
                .stop_plugin_instances_blocking(None, plugin_id);
        }
        Ok(res)
    }

    /// Read `(space_id, agent_id)` discovery scope (`D08` / `A17`).
    /// Newly created personal Agents default to `auto_discover`.
    pub fn get_agent_discovery_scope(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
    ) -> AppResult<AgentDiscoveryScope> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let clean_agent = agent_id.trim();
        if clean_agent.is_empty() {
            return Err(AppError::validation("agent_id cannot be empty"));
        }
        self.db
            .read_snapshot(|conn| store::get_agent_discovery_scope_in_tx(conn, &resolved_space, clean_agent))
    }

    /// Persist `(space_id, agent_id)` discovery scope (`auto_discover` | `categories` | `plugins`,
    /// `preferred_ids`, and `blocked_ids` where `blocked_ids` strictly overrides `preferred_ids`).
    pub fn set_agent_discovery_scope(
        &self,
        input: SetAgentDiscoveryScopeInput,
    ) -> AppResult<AgentDiscoveryScope> {
        let resolved_space = self.resolve_space_id(input.space_id.as_deref())?;
        let mode = AgentDiscoveryMode::parse(&input.mode)?;
        let now = now_epoch();
        let scope = self.db.write_tx(|tx| {
            let s = store::set_agent_discovery_scope_in_tx(
                tx,
                &resolved_space,
                &input.agent_id,
                mode,
                &input.allowed_categories,
                &input.allowed_plugins,
                &input.preferred_ids,
                &input.blocked_ids,
                now,
            )?;
            store::bump_space_grant_revision_in_tx(tx, &resolved_space, now)?;
            Ok(s)
        })?;
        for blocked in &scope.blocked_ids {
            let _ = self.gateway.cancel_matching_operations(
                Some(&resolved_space),
                Some(&scope.agent_id),
                blocked,
                "Plugin blocked by agent discovery scope",
            );
        }
        Ok(scope)
    }

    /// Collect all authorized capabilities (plugins + enabled One Vault Skills) after enforcing
    /// space enablement, Agent grant policy, and Agent discovery scope (`D08` / `A17` / `D84`).
    fn collect_authorized_entries(
        &self,
        space_id: &str,
        agent_id: &str,
    ) -> AppResult<(AgentDiscoveryScope, Vec<AuthorizedCapabilityEntry>)> {
        let (scope, mut out) = self.db.read_snapshot(|conn| {
            let scope = store::get_agent_discovery_scope_in_tx(conn, space_id, agent_id)?;
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;

            let enabled_set: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();

            let mut list = Vec::new();
            for rec in plugins {
                if !enabled_set.get(&rec.plugin_id).copied().unwrap_or(false) {
                    continue;
                }
                let policy = resolve_effective_policy(&grants, &rec.plugin_id, agent_id);
                if !policy.allows_agent_discovery() || policy == PluginGrantPolicy::WorkflowOnly {
                    continue;
                }

                for sk in &rec.manifest.contributes.skills {
                    let cap_id = format!("{}:skill:{}", rec.plugin_id, sk.id);
                    let cats = effective_categories(&sk.categories, &rec.manifest.categories);
                    if !scope.allows(&rec.plugin_id, &cap_id, &cats) {
                        continue;
                    }
                    list.push(AuthorizedCapabilityEntry {
                        capability_id: cap_id,
                        plugin_id: rec.plugin_id.clone(),
                        plugin_name: rec.name.clone(),
                        name: sk.name.clone(),
                        kind: PluginCapabilityKind::Skill,
                        categories: cats,
                        description: sk.description.clone(),
                        risk_level: "read_only".to_string(),
                        policy,
                        source: "plugin".to_string(),
                    });
                }

                for cap in &rec.manifest.capabilities {
                    let cats = effective_categories(&cap.categories, &rec.manifest.categories);
                    if !scope.allows(&rec.plugin_id, &cap.id, &cats) {
                        continue;
                    }
                    list.push(AuthorizedCapabilityEntry {
                        capability_id: cap.id.clone(),
                        plugin_id: rec.plugin_id.clone(),
                        plugin_name: rec.name.clone(),
                        name: cap.name.clone(),
                        kind: cap.kind,
                        categories: cats,
                        description: cap.description.clone(),
                        risk_level: cap.risk_level.clone(),
                        policy,
                        source: "plugin".to_string(),
                    });
                }
            }
            Ok((scope, list))
        })?;

        if let Ok(vault_skills) = VaultRepo::new(self.db.clone()).list_skills(true) {
            let vault_cats = vec!["skills".to_string(), "general".to_string()];
            for sk in vault_skills {
                let cap_id = format!("vault_skill:{}", sk.id);
                if !scope.allows("builtin:vault_skills", &cap_id, &vault_cats) {
                    continue;
                }
                out.push(AuthorizedCapabilityEntry {
                    capability_id: cap_id,
                    plugin_id: "builtin:vault_skills".to_string(),
                    plugin_name: "One Skills".to_string(),
                    name: sk.name,
                    kind: PluginCapabilityKind::Skill,
                    categories: vault_cats.clone(),
                    description: sk.description,
                    risk_level: "read_only".to_string(),
                    policy: PluginGrantPolicy::Smart,
                    source: "vault_skill".to_string(),
                });
            }
        }

        Ok((scope, out))
    }

    /// Run `one-predict` candidate pre-screening for `(space_id, agent_id, user_intent)` using the
    /// managed local small model when configured (falling back seamlessly to deterministic BM25
    /// when offline, timed out, or short-circuited by a zero-LLM fast path).
    pub async fn discover_for_intent(
        &self,
        space_id: Option<&str>,
        agent_id: &str,
        user_intent: &str,
        options: IntentDiscoveryOptions,
    ) -> AppResult<IntentDiscoveryResult> {
        let resolved_space = self.resolve_space_id(space_id)?;
        let predictor = self.sidecar.as_ref().map(|sc| {
            let model_id = SettingsRepo::new(self.db.clone())
                .get(&default_workspace_dir())
                .map(|s| s.builtin_model_id)
                .unwrap_or_default();
            BuiltinLocalCategoryPredictor::new(sc.clone(), model_id)
        });
        self.discover_for_intent_with_predictor(
            &resolved_space,
            agent_id,
            user_intent,
            predictor.as_ref().map(|p| p as &dyn LocalCategoryPredictor),
            options,
        )
        .await
    }

    /// Testable / injectable variant of `discover_for_intent` accepting any `LocalCategoryPredictor`.
    pub async fn discover_for_intent_with_predictor(
        &self,
        space_id: &str,
        agent_id: &str,
        user_intent: &str,
        predictor: Option<&dyn LocalCategoryPredictor>,
        options: IntentDiscoveryOptions,
    ) -> AppResult<IntentDiscoveryResult> {
        let (scope, entries) = self.collect_authorized_entries(space_id, agent_id)?;
        Ok(discover_candidates_for_intent(
            space_id,
            agent_id,
            user_intent,
            &scope,
            &entries,
            predictor,
            options,
        )
        .await)
    }

    /// Discover all capabilities authorized for `(space_id, agent_id)` (D08/D15/D17/D23/D84),
    /// combining enabled `one_plugins` AND enabled legacy `skills` rows, strictly filtered by
    /// `AgentDiscoveryScope` (`auto_discover` | `categories` | `plugins` + `blocked_ids`).
    pub fn discover_authorized_capabilities(
        &self,
        space_id: &str,
        agent_id: &str,
        query: Option<&str>,
    ) -> AppResult<Vec<DiscoveredCapability>> {
        let q = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());

        let (scope, mut out) = self.db.read_snapshot(|conn| {
            let scope = store::get_agent_discovery_scope_in_tx(conn, space_id, agent_id)?;
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;

            let enabled_set: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();

            let mut list = Vec::new();
            for rec in plugins {
                if !enabled_set.get(&rec.plugin_id).copied().unwrap_or(false) {
                    continue;
                }
                let policy = resolve_effective_policy(&grants, &rec.plugin_id, agent_id);
                if !policy.allows_agent_discovery() || policy == PluginGrantPolicy::WorkflowOnly {
                    continue;
                }

                for sk in &rec.manifest.contributes.skills {
                    let cap_id = format!("{}:skill:{}", rec.plugin_id, sk.id);
                    let cats = effective_categories(&sk.categories, &rec.manifest.categories);
                    if !scope.allows(&rec.plugin_id, &cap_id, &cats) {
                        continue;
                    }
                    list.push(DiscoveredCapability {
                        capability_id: cap_id,
                        plugin_id: rec.plugin_id.clone(),
                        plugin_name: rec.name.clone(),
                        name: sk.name.clone(),
                        kind: PluginCapabilityKind::Skill,
                        categories: cats,
                        description: sk.description.clone(),
                        risk_level: "read_only".to_string(),
                        input_schema: json!({"type": "object", "properties": {}}),
                        source: "plugin".to_string(),
                    });
                }

                for cap in &rec.manifest.capabilities {
                    let cats = effective_categories(&cap.categories, &rec.manifest.categories);
                    if !scope.allows(&rec.plugin_id, &cap.id, &cats) {
                        continue;
                    }
                    list.push(DiscoveredCapability {
                        capability_id: cap.id.clone(),
                        plugin_id: rec.plugin_id.clone(),
                        plugin_name: rec.name.clone(),
                        name: cap.name.clone(),
                        kind: cap.kind,
                        categories: cats,
                        description: cap.description.clone(),
                        risk_level: cap.risk_level.clone(),
                        input_schema: cap.input_schema.clone(),
                        source: "plugin".to_string(),
                    });
                }
            }
            Ok((scope, list))
        })?;

        // Project enabled One Vault Skills so all Harnesses share the same Skill pool seamlessly
        if let Ok(vault_skills) = VaultRepo::new(self.db.clone()).list_skills(true) {
            let vault_cats = vec!["skills".to_string(), "general".to_string()];
            for sk in vault_skills {
                let cap_id = format!("vault_skill:{}", sk.id);
                if !scope.allows("builtin:vault_skills", &cap_id, &vault_cats) {
                    continue;
                }
                out.push(DiscoveredCapability {
                    capability_id: cap_id,
                    plugin_id: "builtin:vault_skills".to_string(),
                    plugin_name: "One Skills".to_string(),
                    name: sk.name,
                    kind: PluginCapabilityKind::Skill,
                    categories: vault_cats.clone(),
                    description: sk.description,
                    risk_level: "read_only".to_string(),
                    input_schema: json!({"type": "object", "properties": {}}),
                    source: "vault_skill".to_string(),
                });
            }
        }

        if let Some(needle) = q {
            out.retain(|cap| {
                cap.capability_id.to_ascii_lowercase().contains(&needle)
                    || cap.name.to_ascii_lowercase().contains(&needle)
                    || cap.description.to_ascii_lowercase().contains(&needle)
                    || cap.plugin_name.to_ascii_lowercase().contains(&needle)
                    || cap
                        .categories
                        .iter()
                        .any(|c| c.to_ascii_lowercase().contains(&needle))
            });
        }

        // Preferred items sort ahead deterministically (`blocked_ids` were already removed above).
        out.sort_by(|a, b| {
            let pa = scope.is_preferred(&a.plugin_id, &a.capability_id);
            let pb = scope.is_preferred(&b.plugin_id, &b.capability_id);
            pb.cmp(&pa).then_with(|| a.capability_id.cmp(&b.capability_id))
        });

        Ok(out)
    }

    /// Load full Skill instructions by capability ID, skill ID, or skill name (respecting space,
    /// agent grant policy, and `AgentDiscoveryScope`).
    pub fn load_skill_instructions(
        &self,
        space_id: &str,
        agent_id: &str,
        skill_ref: &str,
    ) -> AppResult<String> {
        self.load_skill_instructions_with_context(space_id, agent_id, skill_ref, false)
    }

    pub fn load_skill_instructions_with_context(
        &self,
        space_id: &str,
        agent_id: &str,
        skill_ref: &str,
        workflow_context: bool,
    ) -> AppResult<String> {
        let wanted = skill_ref.trim();
        if wanted.is_empty() {
            return Err(AppError::validation("skill_ref cannot be empty"));
        }

        // 1. Check space-enabled + agent-authorized plugins
        let (scope, plugin_match) = self.db.read_snapshot(|conn| {
            let scope = store::get_agent_discovery_scope_in_tx(conn, space_id, agent_id)?;
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;

            let enabled_set: HashMap<String, bool> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id, r.enabled))
                .collect();

            for rec in plugins {
                for sk in &rec.manifest.contributes.skills {
                    let full_id = format!("{}:skill:{}", rec.plugin_id, sk.id);
                    if wanted == full_id
                        || wanted == sk.id
                        || wanted.eq_ignore_ascii_case(&sk.name)
                    {
                        if !enabled_set.get(&rec.plugin_id).copied().unwrap_or(false) {
                            return Err(AppError::with_detail(
                                "plugin.disabled_in_space",
                                format!(
                                    "Plugin `{}` is not enabled in space `{space_id}`",
                                    rec.plugin_id
                                ),
                            ));
                        }
                        let policy = resolve_effective_policy(&grants, &rec.plugin_id, agent_id);
                        if !policy.allows_agent_discovery() {
                            return Err(AppError::with_detail(
                                "plugin.agent_unauthorized",
                                format!(
                                    "Agent `{agent_id}` is not authorized to load skill `{full_id}` from plugin `{}` in space `{space_id}`",
                                    rec.plugin_id
                                ),
                            ));
                        }
                        if policy == PluginGrantPolicy::WorkflowOnly && !workflow_context {
                            return Err(AppError::with_detail(
                                "plugin.workflow_only",
                                format!(
                                    "Skill `{full_id}` (plugin `{}`) is workflow-only and cannot be loaded outside an approved workflow",
                                    rec.plugin_id
                                ),
                            ));
                        }
                        let cats = effective_categories(&sk.categories, &rec.manifest.categories);
                        if !scope.allows(&rec.plugin_id, &full_id, &cats) {
                            return Err(AppError::with_detail(
                                "plugin.agent_scope_denied",
                                format!(
                                    "Agent `{agent_id}` is outside allowed discovery scope for skill `{full_id}`"
                                ),
                            ));
                        }
                        return Ok((
                            scope,
                            Some(format!(
                                "# Skill: {}\n(Plugin: {})\n\n{}",
                                sk.name, rec.name, sk.instructions
                            )),
                        ));
                    }
                }
            }
            Ok((scope, None))
        })?;

        if let Some(found) = plugin_match {
            return Ok(found);
        }

        // 2. Fallback to One Vault Skills (checking enabled state & `AgentDiscoveryScope`)
        if let Ok(vault_skills) = VaultRepo::new(self.db.clone()).list_skills(false) {
            let bare_id = wanted.strip_prefix("vault_skill:").unwrap_or(wanted);
            let vault_cats = vec!["skills".to_string(), "general".to_string()];
            if let Some(sk) = vault_skills
                .into_iter()
                .find(|s| s.id == bare_id || s.name.eq_ignore_ascii_case(wanted))
            {
                if !sk.enabled {
                    return Err(AppError::with_detail(
                        "skill.disabled",
                        format!("Skill `{}` is currently disabled", sk.name),
                    ));
                }
                let cap_id = format!("vault_skill:{}", sk.id);
                if !scope.allows("builtin:vault_skills", &cap_id, &vault_cats) {
                    return Err(AppError::with_detail(
                        "plugin.agent_scope_denied",
                        format!(
                            "Agent `{agent_id}` is outside allowed discovery scope for skill `{cap_id}`"
                        ),
                    ));
                }
                return Ok(format!("# Skill: {}\n\n{}", sk.name, sk.instructions));
            }
        }

        Err(AppError::not_found(format!(
            "Authorized skill `{wanted}` not found in space `{space_id}`"
        )))
    }

    /// Resolve per-turn Skill injection & summary context honoring `Always` / `Smart` / `Manual` /
    /// `WorkflowOnly` / `Disabled` grant policies and `@skill` explicit mentions (`A36` / `A37` / `A42`).
    pub fn resolve_turn_skill_context(
        &self,
        space_id: &str,
        agent_id: &str,
        user_intent: &str,
        explicit_skill_refs: &[String],
    ) -> AppResult<TurnSkillContext> {
        self.resolve_turn_skill_context_with_workflow(
            space_id,
            agent_id,
            user_intent,
            explicit_skill_refs,
            false,
        )
    }

    /// Context-aware variant supporting `workflow_context = true` so `WorkflowOnly` composite plugins
    /// activate their Skill ONLY inside approved workflow nodes (`A43`).
    pub fn resolve_turn_skill_context_with_workflow(
        &self,
        space_id: &str,
        agent_id: &str,
        user_intent: &str,
        explicit_skill_refs: &[String],
        workflow_context: bool,
    ) -> AppResult<TurnSkillContext> {
        let mut mention_tokens: Vec<String> = Vec::new();
        let mut seen_mentions: HashSet<String> = HashSet::new();
        for raw in explicit_skill_refs {
            let clean = raw.trim().trim_start_matches('@');
            if !clean.is_empty() && seen_mentions.insert(clean.to_ascii_lowercase()) {
                mention_tokens.push(clean.to_string());
            }
        }
        for tok in extract_at_skill_mentions(user_intent) {
            if seen_mentions.insert(tok.to_ascii_lowercase()) {
                mention_tokens.push(tok);
            }
        }

        let (scope, grant_revision, mut always_injected, mut smart_summaries, mut manual_injected, mut unavailable_mentions, mut matched_mentions) =
            self.db.read_snapshot(|conn| {
                let scope = store::get_agent_discovery_scope_in_tx(conn, space_id, agent_id)?;
                let grant_rev = store::get_space_grant_revision_in_tx(conn, space_id)?;
                let plugins = store::list_plugins_in_tx(conn)?;
                let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
                let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;

                let enabled_set: HashMap<String, bool> = space_rows
                    .into_iter()
                    .map(|r| (r.plugin_id, r.enabled))
                    .collect();

                let mut always = Vec::new();
                let mut smart = Vec::new();
                let mut manual = Vec::new();
                let mut unavail = Vec::new();
                let mut matched: HashSet<String> = HashSet::new();
                let mut injected_cap_ids: HashSet<String> = HashSet::new();

                for rec in plugins {
                    let is_enabled = enabled_set.get(&rec.plugin_id).copied().unwrap_or(false);
                    let policy = resolve_effective_policy(&grants, &rec.plugin_id, agent_id);

                    for sk in &rec.manifest.contributes.skills {
                        let full_id = format!("{}:skill:{}", rec.plugin_id, sk.id);
                        let cats = effective_categories(&sk.categories, &rec.manifest.categories);
                        let explicit_hit = mention_tokens.iter().find(|m| {
                            m.eq_ignore_ascii_case(&full_id)
                                || m.eq_ignore_ascii_case(&sk.id)
                                || m.eq_ignore_ascii_case(&sk.name)
                        });

                        if let Some(hit) = explicit_hit {
                            matched.insert(hit.to_ascii_lowercase());
                            if !is_enabled {
                                unavail.push(UnavailableSkillNotice {
                                    skill_ref: hit.clone(),
                                    reason_code: "plugin.disabled_in_space".to_string(),
                                    detail: format!(
                                        "Skill `{}` belongs to plugin `{}` which is disabled in space `{space_id}`",
                                        sk.name, rec.name
                                    ),
                                });
                                continue;
                            }
                            if !policy.allows_agent_discovery() {
                                unavail.push(UnavailableSkillNotice {
                                    skill_ref: hit.clone(),
                                    reason_code: "plugin.agent_unauthorized".to_string(),
                                    detail: format!(
                                        "Agent `{agent_id}` is not authorized to use Skill `{}` (plugin `{}`)",
                                        sk.name, rec.name
                                    ),
                                });
                                continue;
                            }
                            if policy == PluginGrantPolicy::WorkflowOnly && !workflow_context {
                                unavail.push(UnavailableSkillNotice {
                                    skill_ref: hit.clone(),
                                    reason_code: "plugin.workflow_only".to_string(),
                                    detail: format!(
                                        "Skill `{}` (plugin `{}`) is restricted to workflow execution for agent `{agent_id}`",
                                        sk.name, rec.name
                                    ),
                                });
                                continue;
                            }
                            if !scope.allows(&rec.plugin_id, &full_id, &cats) {
                                unavail.push(UnavailableSkillNotice {
                                    skill_ref: hit.clone(),
                                    reason_code: "plugin.agent_scope_denied".to_string(),
                                    detail: format!(
                                        "Agent `{agent_id}` discovery scope blocks Skill `{}`",
                                        sk.name
                                    ),
                                });
                                continue;
                            }
                        }

                        if !is_enabled || !policy.allows_agent_discovery() || !scope.allows(&rec.plugin_id, &full_id, &cats) {
                            continue;
                        }

                        match policy {
                            PluginGrantPolicy::Always => {
                                if injected_cap_ids.insert(full_id.clone()) {
                                    always.push(ResolvedSkillBody {
                                        capability_id: full_id,
                                        plugin_id: rec.plugin_id.clone(),
                                        plugin_name: rec.name.clone(),
                                        name: sk.name.clone(),
                                        policy,
                                        instructions: sk.instructions.clone(),
                                        source: "plugin".to_string(),
                                    });
                                }
                            }
                            PluginGrantPolicy::Smart => {
                                if explicit_hit.is_some() {
                                    if injected_cap_ids.insert(full_id.clone()) {
                                        manual.push(ResolvedSkillBody {
                                            capability_id: full_id,
                                            plugin_id: rec.plugin_id.clone(),
                                            plugin_name: rec.name.clone(),
                                            name: sk.name.clone(),
                                            policy,
                                            instructions: sk.instructions.clone(),
                                            source: "plugin".to_string(),
                                        });
                                    }
                                } else {
                                    smart.push(ResolvedSkillSummary {
                                        capability_id: full_id,
                                        plugin_id: rec.plugin_id.clone(),
                                        plugin_name: rec.name.clone(),
                                        name: sk.name.clone(),
                                        description: sk.description.clone(),
                                        policy,
                                        source: "plugin".to_string(),
                                    });
                                }
                            }
                            PluginGrantPolicy::Manual => {
                                // A37: Manual policy stays silent unless explicitly invoked via `@skill`,
                                // and is injected at most ONCE per turn!
                                if explicit_hit.is_some() && injected_cap_ids.insert(full_id.clone()) {
                                    manual.push(ResolvedSkillBody {
                                        capability_id: full_id,
                                        plugin_id: rec.plugin_id.clone(),
                                        plugin_name: rec.name.clone(),
                                        name: sk.name.clone(),
                                        policy,
                                        instructions: sk.instructions.clone(),
                                        source: "plugin".to_string(),
                                    });
                                }
                            }
                            PluginGrantPolicy::WorkflowOnly => {
                                if workflow_context && injected_cap_ids.insert(full_id.clone()) {
                                    always.push(ResolvedSkillBody {
                                        capability_id: full_id,
                                        plugin_id: rec.plugin_id.clone(),
                                        plugin_name: rec.name.clone(),
                                        name: sk.name.clone(),
                                        policy,
                                        instructions: sk.instructions.clone(),
                                        source: "plugin".to_string(),
                                    });
                                }
                            }
                            PluginGrantPolicy::Disabled => {}
                        }
                    }
                }

                Ok((scope, grant_rev, always, smart, manual, unavail, matched))
            })?;

        // Merge One Vault Skills (`skills` table) so personal Skills honor the same turn rules
        if let Ok(vault_skills) = VaultRepo::new(self.db.clone()).list_skills(false) {
            let vault_cats = vec!["skills".to_string(), "general".to_string()];
            let mut seen_manual: HashSet<String> = manual_injected
                .iter()
                .map(|m| m.capability_id.clone())
                .collect();
            for sk in vault_skills {
                let cap_id = format!("vault_skill:{}", sk.id);
                let explicit_hit = mention_tokens.iter().find(|m| {
                    m.eq_ignore_ascii_case(&cap_id)
                        || m.eq_ignore_ascii_case(&sk.id)
                        || m.eq_ignore_ascii_case(&sk.name)
                });
                if let Some(hit) = explicit_hit {
                    matched_mentions.insert(hit.to_ascii_lowercase());
                    if !sk.enabled {
                        unavailable_mentions.push(UnavailableSkillNotice {
                            skill_ref: hit.clone(),
                            reason_code: "skill.disabled".to_string(),
                            detail: format!("Skill `{}` is currently disabled", sk.name),
                        });
                        continue;
                    }
                    if !scope.allows("builtin:vault_skills", &cap_id, &vault_cats) {
                        unavailable_mentions.push(UnavailableSkillNotice {
                            skill_ref: hit.clone(),
                            reason_code: "plugin.agent_scope_denied".to_string(),
                            detail: format!(
                                "Agent `{agent_id}` discovery scope blocks Skill `{}`",
                                sk.name
                            ),
                        });
                        continue;
                    }
                    if seen_manual.insert(cap_id.clone()) {
                        manual_injected.push(ResolvedSkillBody {
                            capability_id: cap_id,
                            plugin_id: "builtin:vault_skills".to_string(),
                            plugin_name: "One Skills".to_string(),
                            name: sk.name,
                            policy: PluginGrantPolicy::Manual,
                            instructions: sk.instructions,
                            source: "vault_skill".to_string(),
                        });
                    }
                    continue;
                }
                if sk.enabled && scope.allows("builtin:vault_skills", &cap_id, &vault_cats) {
                    smart_summaries.push(ResolvedSkillSummary {
                        capability_id: cap_id,
                        plugin_id: "builtin:vault_skills".to_string(),
                        plugin_name: "One Skills".to_string(),
                        name: sk.name,
                        description: sk.description,
                        policy: PluginGrantPolicy::Smart,
                        source: "vault_skill".to_string(),
                    });
                }
            }
        }

        // Any explicit `@ref` passed in `explicit_skill_refs` that matched nothing gets a clear notice
        for raw in explicit_skill_refs {
            let clean = raw.trim().trim_start_matches('@');
            if !clean.is_empty() && !matched_mentions.contains(&clean.to_ascii_lowercase()) {
                unavailable_mentions.push(UnavailableSkillNotice {
                    skill_ref: clean.to_string(),
                    reason_code: "skill.not_found".to_string(),
                    detail: format!("Skill `{clean}` is not installed or unavailable"),
                });
            }
        }

        // Keep deterministic ordering across restarts
        always_injected.sort_by(|a, b| a.capability_id.cmp(&b.capability_id));
        smart_summaries.sort_by(|a, b| a.capability_id.cmp(&b.capability_id));
        manual_injected.sort_by(|a, b| a.capability_id.cmp(&b.capability_id));

        Ok(TurnSkillContext {
            space_id: space_id.to_string(),
            agent_id: agent_id.to_string(),
            grant_revision,
            always_injected,
            smart_summaries,
            manual_injected,
            unavailable_mentions,
        })
    }

    /// Evaluate whether `(provider_id, space_id, agent_id)` can invoke `plugin_id` via One Platform
    /// MCP using `ProviderAdapter` capability declarations — ZERO hardcoded provider names (`A173` / `A175`).
    pub fn check_harness_capability_access(
        &self,
        space_id: &str,
        agent_id: &str,
        provider_id: &str,
        plugin_id: &str,
    ) -> AppResult<HarnessCapabilityAccess> {
        let caps = adapter_capabilities(provider_id);
        let supports_platform_mcp = caps.as_ref().is_some_and(|c| c.supports_platform_mcp);

        self.db.read_snapshot(|conn| {
            let grant_revision = store::get_space_grant_revision_in_tx(conn, space_id)?;
            if caps.is_none() {
                return Ok(HarnessCapabilityAccess {
                    allowed: false,
                    space_id: space_id.to_string(),
                    agent_id: agent_id.to_string(),
                    provider_id: provider_id.to_string(),
                    plugin_id: plugin_id.to_string(),
                    supports_platform_mcp: false,
                    grant_revision,
                    missing_condition: Some("unknown_provider".to_string()),
                    reason_code: Some("provider.unsupported".to_string()),
                    detail: format!("Provider `{provider_id}` is not registered in One"),
                });
            }
            if !supports_platform_mcp {
                return Ok(HarnessCapabilityAccess {
                    allowed: false,
                    space_id: space_id.to_string(),
                    agent_id: agent_id.to_string(),
                    provider_id: provider_id.to_string(),
                    plugin_id: plugin_id.to_string(),
                    supports_platform_mcp: false,
                    grant_revision,
                    missing_condition: Some("platform_mcp_support".to_string()),
                    reason_code: Some("harness.platform_mcp_unsupported".to_string()),
                    detail: format!(
                        "Harness `{provider_id}` does not support One Platform MCP tool injection; switch to a Platform-MCP-capable Harness or remove this plugin requirement"
                    ),
                });
            }

            let Some(rec) = store::get_plugin_in_tx(conn, plugin_id)? else {
                return Ok(HarnessCapabilityAccess {
                    allowed: false,
                    space_id: space_id.to_string(),
                    agent_id: agent_id.to_string(),
                    provider_id: provider_id.to_string(),
                    plugin_id: plugin_id.to_string(),
                    supports_platform_mcp: true,
                    grant_revision,
                    missing_condition: Some("plugin_installed".to_string()),
                    reason_code: Some("plugin.not_found".to_string()),
                    detail: format!("Plugin `{plugin_id}` is not installed"),
                });
            };
            let sp = store::get_space_plugin_in_tx(conn, space_id, plugin_id)?;
            if !sp.is_some_and(|r| r.enabled) {
                return Ok(HarnessCapabilityAccess {
                    allowed: false,
                    space_id: space_id.to_string(),
                    agent_id: agent_id.to_string(),
                    provider_id: provider_id.to_string(),
                    plugin_id: plugin_id.to_string(),
                    supports_platform_mcp: true,
                    grant_revision,
                    missing_condition: Some("space_plugin_enabled".to_string()),
                    reason_code: Some("plugin.disabled_in_space".to_string()),
                    detail: format!(
                        "Plugin `{}` is disabled in space `{space_id}`",
                        rec.name
                    ),
                });
            }

            let grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;
            let policy = resolve_effective_policy(&grants, plugin_id, agent_id);
            if !policy.allows_agent_discovery() || policy == PluginGrantPolicy::WorkflowOnly {
                let reason = if policy == PluginGrantPolicy::WorkflowOnly {
                    "plugin.workflow_only"
                } else {
                    "plugin.agent_unauthorized"
                };
                return Ok(HarnessCapabilityAccess {
                    allowed: false,
                    space_id: space_id.to_string(),
                    agent_id: agent_id.to_string(),
                    provider_id: provider_id.to_string(),
                    plugin_id: plugin_id.to_string(),
                    supports_platform_mcp: true,
                    grant_revision,
                    missing_condition: Some("agent_plugin_grant".to_string()),
                    reason_code: Some(reason.to_string()),
                    detail: format!(
                        "Agent `{agent_id}` does not have active direct authorization for plugin `{}` in space `{space_id}`",
                        rec.name
                    ),
                });
            }

            let scope = store::get_agent_discovery_scope_in_tx(conn, space_id, agent_id)?;
            let cats = normalize_categories(&rec.manifest.categories);
            let effective_cats = if cats.is_empty() {
                vec!["general".to_string()]
            } else {
                cats
            };
            if !scope.allows(plugin_id, plugin_id, &effective_cats) {
                return Ok(HarnessCapabilityAccess {
                    allowed: false,
                    space_id: space_id.to_string(),
                    agent_id: agent_id.to_string(),
                    provider_id: provider_id.to_string(),
                    plugin_id: plugin_id.to_string(),
                    supports_platform_mcp: true,
                    grant_revision,
                    missing_condition: Some("agent_discovery_scope".to_string()),
                    reason_code: Some("plugin.agent_scope_denied".to_string()),
                    detail: format!(
                        "Agent `{agent_id}` discovery scope restricts access to plugin `{}`",
                        rec.name
                    ),
                });
            }

            Ok(HarnessCapabilityAccess {
                allowed: true,
                space_id: space_id.to_string(),
                agent_id: agent_id.to_string(),
                provider_id: provider_id.to_string(),
                plugin_id: plugin_id.to_string(),
                supports_platform_mcp: true,
                grant_revision,
                missing_condition: None,
                reason_code: None,
                detail: "Authorized via One Platform MCP".to_string(),
            })
        })
    }

    /// Resolve & authorize a capability invocation inside `space_id` for `agent_id`.
    fn resolve_authorized_invocation(
        &self,
        space_id: &str,
        agent_id: &str,
        cap_ref: &str,
    ) -> AppResult<(PluginRecord, PluginCapability, String)> {
        self.resolve_authorized_invocation_with_context(space_id, agent_id, cap_ref, false)
    }

    fn resolve_authorized_invocation_with_context(
        &self,
        space_id: &str,
        agent_id: &str,
        cap_ref: &str,
        workflow_context: bool,
    ) -> AppResult<(PluginRecord, PluginCapability, String)> {
        let resolved = self.db.read_snapshot(|conn| {
            let scope = store::get_agent_discovery_scope_in_tx(conn, space_id, agent_id)?;
            let plugins = store::list_plugins_in_tx(conn)?;
            let space_rows = store::list_space_plugins_in_tx(conn, space_id)?;
            let all_grants = store::list_agent_plugin_grants_in_tx(conn, space_id, None)?;

            let space_map: HashMap<String, SpacePluginRow> = space_rows
                .into_iter()
                .map(|r| (r.plugin_id.clone(), r))
                .collect();

            for rec in plugins {
                let Some(cap) = rec
                    .manifest
                    .capabilities
                    .iter()
                    .find(|c| c.id == cap_ref || format!("{}:{}", rec.plugin_id, c.name) == cap_ref)
                else {
                    continue;
                };

                let sp = space_map.get(&rec.plugin_id);
                if !sp.is_some_and(|r| r.enabled) {
                    return Err(AppError::with_detail(
                        "plugin.disabled_in_space",
                        format!(
                            "Plugin `{}` is not enabled in space `{space_id}`",
                            rec.plugin_id
                        ),
                    ));
                }
                let policy = all_grants
                    .iter()
                    .find(|g| g.plugin_id == rec.plugin_id && g.agent_id == agent_id)
                    .or_else(|| {
                        all_grants
                            .iter()
                            .find(|g| g.plugin_id == rec.plugin_id && g.agent_id == "*")
                    })
                    .map(|g| g.policy)
                    .unwrap_or(PluginGrantPolicy::Smart);
                if !policy.allows_agent_discovery() {
                    return Err(AppError::with_detail(
                        "plugin.agent_unauthorized",
                        format!(
                            "Agent `{agent_id}` is not authorized to invoke plugin `{}` in space `{space_id}`",
                            rec.plugin_id
                        ),
                    ));
                }
                if policy == PluginGrantPolicy::WorkflowOnly && !workflow_context {
                    return Err(AppError::with_detail(
                        "plugin.workflow_only",
                        format!(
                            "Capability `{cap_ref}` (plugin `{}`) is workflow-only and cannot be invoked outside an authorized workflow node",
                            rec.plugin_id
                        ),
                    ));
                }
                let cats = effective_categories(&cap.categories, &rec.manifest.categories);
                if !scope.allows(&rec.plugin_id, &cap.id, &cats) {
                    return Err(AppError::with_detail(
                        "plugin.agent_scope_denied",
                        format!(
                            "Agent `{agent_id}` discovery scope denies capability `{}` in space `{space_id}`",
                            cap.id
                        ),
                    ));
                }

                let cfg = sp
                    .map(|r| r.config_json.clone())
                    .unwrap_or_else(|| "{}".to_string());
                return Ok(Some((rec.clone(), cap.clone(), cfg)));
            }
            Ok(None)
        })?;

        resolved.ok_or_else(|| {
            AppError::not_found(format!(
                "Capability `{cap_ref}` not found in installed plugins"
            ))
        })
    }

    /// Invoke an authorized capability (`McpTool` or `Skill`) asynchronously via `PluginRuntimePool`
    /// with true multiplexed concurrency and request-scoped cancellation (`D09` / `A20`–`A22`).
    pub async fn invoke_capability_async(
        &self,
        space_id: &str,
        agent_id: &str,
        capability_id: &str,
        arguments: Value,
        cancel: Option<CancellationToken>,
    ) -> AppResult<String> {
        let cap_ref = capability_id.trim();
        if cap_ref.is_empty() {
            return Err(AppError::validation("capability_id cannot be empty"));
        }

        if cap_ref.starts_with("vault_skill:") || cap_ref.contains(":skill:") {
            return self.load_skill_instructions(space_id, agent_id, cap_ref);
        }

        let (rec, cap, config_json) =
            self.resolve_authorized_invocation(space_id, agent_id, cap_ref)?;

        match cap.kind {
            PluginCapabilityKind::Skill => {
                self.load_skill_instructions(space_id, agent_id, &cap.name)
            }
            PluginCapabilityKind::McpTool => {
                let runtime = rec.manifest.contributes.mcp_runtime.ok_or_else(|| {
                    AppError::with_detail(
                        "plugin.missing_mcp_runtime",
                        format!("Plugin `{}` has no configured local MCP runtime", rec.plugin_id),
                    )
                })?;
                let effective_runtime =
                    apply_space_config_to_runtime(space_id, &runtime, &config_json);
                let key = McpInstanceKey::build(
                    space_id,
                    &rec.plugin_id,
                    &rec.version,
                    &config_json,
                    &effective_runtime,
                    Some(agent_id),
                );
                self.runtime_pool
                    .invoke_tool(key, &effective_runtime, &cap.name, arguments, cancel)
                    .await
            }
        }
    }

    /// Invoke an authorized capability (`McpTool` or `Skill`) synchronously through `PluginRuntimePool`.
    pub fn invoke_capability(
        &self,
        space_id: &str,
        agent_id: &str,
        capability_id: &str,
        arguments: Value,
    ) -> AppResult<String> {
        let cap_ref = capability_id.trim();
        if cap_ref.is_empty() {
            return Err(AppError::validation("capability_id cannot be empty"));
        }

        if cap_ref.starts_with("vault_skill:") || cap_ref.contains(":skill:") {
            return self.load_skill_instructions(space_id, agent_id, cap_ref);
        }

        let (rec, cap, config_json) =
            self.resolve_authorized_invocation(space_id, agent_id, cap_ref)?;

        match cap.kind {
            PluginCapabilityKind::Skill => {
                self.load_skill_instructions(space_id, agent_id, &cap.name)
            }
            PluginCapabilityKind::McpTool => {
                let runtime = rec.manifest.contributes.mcp_runtime.ok_or_else(|| {
                    AppError::with_detail(
                        "plugin.missing_mcp_runtime",
                        format!("Plugin `{}` has no configured local MCP runtime", rec.plugin_id),
                    )
                })?;
                let effective_runtime =
                    apply_space_config_to_runtime(space_id, &runtime, &config_json);
                let key = McpInstanceKey::build(
                    space_id,
                    &rec.plugin_id,
                    &rec.version,
                    &config_json,
                    &effective_runtime,
                    Some(agent_id),
                );
                self.runtime_pool
                    .invoke_tool_blocking(key, &effective_runtime, &cap.name, arguments, None)
            }
        }
    }
}

fn extract_at_skill_mentions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            let prev_ok = i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '[' | '（' | '【' | ',' | '，');
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while end < chars.len()
                    && !chars[end].is_whitespace()
                    && !matches!(
                        chars[end],
                        ',' | ';' | '!' | '?' | ')' | ']' | '}' | '，' | '。' | '、' | '；' | '！' | '？' | '）' | '】'
                    )
                {
                    end += 1;
                }
                if end > start {
                    let token: String = chars[start..end].iter().collect();
                    out.push(token);
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn build_view(
    rec: PluginRecord,
    space_id: &str,
    space_row: Option<&SpacePluginRow>,
    grant_count: usize,
    grant_revision: i64,
) -> InstalledPluginView {
    let enabled = space_row.map(|s| s.enabled).unwrap_or(false);
    let config_json = space_row
        .map(|s| s.config_json.clone())
        .unwrap_or_else(|| "{}".to_string());
    let connection_status = space_row
        .map(|s| s.connection_status.clone())
        .unwrap_or_else(|| "ready".to_string());
    let mcp_command = rec
        .manifest
        .contributes
        .mcp_runtime
        .as_ref()
        .map(|rt| {
            if rt.args.is_empty() {
                rt.command.clone()
            } else {
                format!("{} {}", rt.command, rt.args.join(" "))
            }
        });
    let has_mcp = rec.manifest.contributes.mcp_runtime.is_some()
        || !rec.manifest.capabilities.is_empty();
    let skills = rec.manifest.contributes.skills;
    let workflows = rec.manifest.contributes.workflows;
    let dependencies = rec.manifest.dependencies;
    let skill_count = skills.len();
    let kind_count = usize::from(!skills.is_empty())
        + usize::from(has_mcp)
        + usize::from(!workflows.is_empty());
    let plugin_kind = if kind_count >= 2 {
        "composite"
    } else if !workflows.is_empty() {
        "workflow_only"
    } else if has_mcp {
        "mcp_only"
    } else if !skills.is_empty() {
        "skill_only"
    } else {
        "basic"
    }
    .to_string();
    InstalledPluginView {
        plugin_id: rec.plugin_id,
        version: rec.version,
        name: rec.name,
        description: rec.description,
        source_kind: rec.source_kind,
        source_ref: rec.source_ref,
        status: rec.status,
        space_id: space_id.to_string(),
        enabled,
        config_json,
        connection_status,
        has_mcp_runtime: rec.manifest.contributes.mcp_runtime.is_some(),
        mcp_command,
        categories: normalize_categories(&rec.manifest.categories),
        capabilities: rec.manifest.capabilities,
        skills,
        workflows,
        dependencies,
        plugin_kind,
        skill_count,
        grant_count,
        grant_revision,
        installed_at: rec.installed_at,
        updated_at: space_row.map(|s| s.updated_at).unwrap_or(rec.updated_at),
    }
}

/// Resolve the effective `PluginGrantPolicy` for `(plugin_id, agent_id)`:
/// exact `agent_id` grant takes precedence over wildcard `"*"` grant, falling back to `Smart`.
fn resolve_effective_policy(
    grants: &[AgentPluginGrantRow],
    plugin_id: &str,
    agent_id: &str,
) -> PluginGrantPolicy {
    grants
        .iter()
        .find(|g| g.plugin_id == plugin_id && g.agent_id == agent_id)
        .or_else(|| {
            grants
                .iter()
                .find(|g| g.plugin_id == plugin_id && g.agent_id == "*")
        })
        .map(|g| g.policy)
        .unwrap_or(PluginGrantPolicy::Smart)
}
