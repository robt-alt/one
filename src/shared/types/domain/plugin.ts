export type PluginCapabilityKind = "skill" | "mcp_tool";

export type PluginGrantPolicy =
  | "always"
  | "smart"
  | "manual"
  | "workflow_only"
  | "disabled";

export interface PluginCapability {
  id: string;
  name: string;
  kind: PluginCapabilityKind;
  description: string;
  categories?: string[];
  risk_level: string;
  input_schema: Record<string, unknown>;
  verify_tool?: string | null;
}

export interface PluginSkillEntry {
  id: string;
  name: string;
  description: string;
  categories?: string[];
  instructions: string;
}

export interface InstalledPluginView {
  plugin_id: string;
  version: string;
  name: string;
  description: string;
  source_kind: string;
  source_ref: string;
  status: string;
  space_id: string;
  enabled: boolean;
  config_json: string;
  connection_status: string;
  has_mcp_runtime: boolean;
  mcp_command?: string | null;
  categories?: string[];
  capabilities: PluginCapability[];
  skills?: PluginSkillEntry[];
  workflows?: string[];
  skill_count: number;
  grant_count: number;
  grant_revision?: number;
  installed_at: number;
  updated_at: number;
}

export interface ImportLocalMcpInput {
  space_id?: string | null;
  plugin_id: string;
  name: string;
  version?: string | null;
  description?: string;
  command: string;
  args?: string[];
  env?: Record<string, string>;
  cwd?: string | null;
  timeout_secs?: number | null;
  lifecycle?: McpLifecyclePolicy;
  idle_timeout_secs?: number | null;
  concurrency_mode?: McpConcurrencyMode;
  ownership?: McpProcessOwnership;
  external_endpoint?: string | null;
  source_ref?: string | null;
  categories?: string[];
  capabilities?: PluginCapability[];
  probe_tools?: boolean;
}

export interface AgentPluginGrantRow {
  space_id: string;
  agent_id: string;
  plugin_id: string;
  policy: PluginGrantPolicy;
  updated_at: number;
}

export type AgentDiscoveryMode = "auto_discover" | "categories" | "plugins";

export interface AgentDiscoveryScope {
  space_id: string;
  agent_id: string;
  mode: AgentDiscoveryMode;
  allowed_categories: string[];
  allowed_plugins: string[];
  preferred_ids: string[];
  blocked_ids: string[];
  updated_at: number;
}

export interface SetAgentDiscoveryScopeInput {
  space_id?: string | null;
  agent_id: string;
  mode: AgentDiscoveryMode;
  allowed_categories?: string[];
  allowed_plugins?: string[];
  preferred_ids?: string[];
  blocked_ids?: string[];
}

export type DiscoveryFastPath =
  | { kind: "chitchat_or_empty" }
  | { kind: "explicit_mention" }
  | { kind: "small_authorized_catalog" }
  | { kind: "local_model_predicted" }
  | { kind: "deterministic_fallback"; reason: string };

export interface CapabilityCandidate {
  capability_id: string;
  plugin_id: string;
  plugin_name: string;
  name: string;
  kind: PluginCapabilityKind;
  categories: string[];
  summary: string;
  risk_level: string;
  policy: PluginGrantPolicy;
  preferred: boolean;
  score: number;
  matched_via: string[];
  source: string;
}

export interface IntentDiscoveryResult {
  space_id: string;
  agent_id: string;
  mode: AgentDiscoveryMode;
  path: DiscoveryFastPath;
  predictor_invoked: boolean;
  predictor_latency_ms: number;
  extracted_phrases: string[];
  predicted_category_ids: string[];
  total_authorized_count: number;
  candidates: CapabilityCandidate[];
  fallback_catalog_available: boolean;
}

export type McpLifecyclePolicy = "idle_timeout" | "on_demand" | "persistent";
export type McpConcurrencyMode = "shared" | "exclusive";
export type McpProcessOwnership = "managed_by_one" | "external_attached";

export interface PluginRuntimeStatus {
  space_id: string;
  plugin_id: string;
  plugin_version: string;
  isolation_scope: string;
  lifecycle: McpLifecyclePolicy;
  concurrency_mode: McpConcurrencyMode;
  ownership: McpProcessOwnership;
  state: "running" | "reconnecting" | "stopped" | string;
  pid: number | null;
  active_requests: number;
  spawn_count: number;
  reconnect_count: number;
  idle_elapsed_ms: number | null;
  idle_timeout_ms: number;
  received_notifications: number;
  last_error: string | null;
}

export interface PluginConnectionDiagnostic {
  space_id: string;
  plugin_id: string;
  plugin_name: string;
  status: "healthy" | "offline" | "spawn_failed" | "timeout" | "disabled" | "no_runtime" | string;
  reachable: boolean;
  error_code: string | null;
  summary: string;
  suggestion: string;
  can_reconnect: boolean;
  transport: string;
  endpoint_or_command: string;
  checked_at: number;
}

export type PluginOperationStatus =
  | "running"
  | "completed"
  | "failed"
  | "cancelled"
  | "outcome_unknown";

export interface PluginOperationRecord {
  operation_id: string;
  idempotency_key: string;
  space_id: string;
  agent_id: string;
  plugin_id: string;
  capability_id: string;
  tool_name: string;
  risk_level: string;
  is_write: boolean;
  arguments_json: string;
  status: PluginOperationStatus | string;
  result_text: string | null;
  error_code: string | null;
  error_detail: string | null;
  external_receipt: string | null;
  verify_attempts: number;
  started_at: number;
  updated_at: number;
  finished_at: number | null;
}

export interface GatewayInvokeRequest {
  space_id?: string | null;
  agent_id: string;
  capability_id: string;
  arguments?: Record<string, unknown>;
  idempotency_key?: string | null;
  sync_wait_ms?: number | null;
}

export type GatewayInvocationResponse =
  | {
      outcome: "completed";
      operation_id: string;
      capability_id: string;
      result_text: string;
      idempotent_replay: boolean;
      verified_externally: boolean;
    }
  | {
      outcome: "accepted";
      operation_id: string;
      capability_id: string;
      status: string;
      idempotent_replay: boolean;
      message: string;
    }
  | {
      outcome: "outcome_unknown";
      operation_id: string;
      capability_id: string;
      message: string;
      requires_verification: boolean;
      diagnostic: PluginConnectionDiagnostic | null;
    }
  | {
      outcome: "offline";
      operation_id: string;
      capability_id: string;
      diagnostic: PluginConnectionDiagnostic;
    }
  | {
      outcome: "failed";
      operation_id: string;
      capability_id: string;
      error_code: string;
      error_detail: string;
    }
  | {
      outcome: "cancelled";
      operation_id: string;
      capability_id: string;
    };

// Wave 2D — Slice 2D-3 & 2D-4: D26 Dependency Resolution, D27 Safe Upgrade & Marketplace Index
export interface ResolvedDependencyNode {
  pluginId: string;
  version: string;
  sourceKind: string;
  sourceRef: string;
  action: "reuse_installed" | "install_new" | "install_root" | string;
  requiredBy: string[];
  tracePaths: string[][];
  versionReqs: string[];
  requiredCapabilities: string[];
}

export interface MissingDependencyDetail {
  pluginId: string;
  versionReqs: string[];
  requiredCapabilities: string[];
  requiredBy: string[];
  tracePaths: string[][];
  hint: string;
}

export interface ExistingDependentConstraint {
  parentPluginId: string;
  parentVersion: string;
  versionReq: string;
}

export interface ConflictResolutionOption {
  strategy: "use_compatible_incoming_version" | "coordinated_upgrade" | string;
  summary: string;
  targetVersions: Record<string, string>;
}

export interface VersionConflictDetail {
  depPluginId: string;
  installedVersion: string;
  existingDependents: ExistingDependentConstraint[];
  incomingVersionReqs: string[];
  incomingRequiredBy: string[];
  missingCapabilities: string[];
  compatibleOptions: ConflictResolutionOption[];
  reason: string;
}

export interface DependencyResolutionPlan {
  rootPluginId: string;
  rootVersion: string;
  rootSourceKind: string;
  bundledSkills: string[];
  bundledWorkflows: string[];
  reusedInstalled: ResolvedDependencyNode[];
  toInstall: ResolvedDependencyNode[];
  missing: MissingDependencyDetail[];
  cycles: string[][];
  conflicts: VersionConflictDetail[];
  canInstall: boolean;
}

export interface InstallWithDepsResult {
  rootPluginId: string;
  rootVersion: string;
  rootSourceKind: string;
  installedPlugins: string[];
  reusedPlugins: string[];
  dependencyRefsWritten: number;
  externalExecutionsTriggered: number;
}

export interface UninstallPluginResult {
  pluginId: string;
  uninstalled: boolean;
  blockedByDependents: string[];
  blockedByWorkflows: string[];
  activeRunIds: string[];
  preservedSharedDependencies: string[];
  cleanableOrphanDependencies: string[];
  removedOrphanDependencies: string[];
}

export interface AffectedWorkflowNode {
  spaceId: string;
  workflowId: string;
  workflowName: string;
  stepIds: string[];
}

export interface BreakingFieldImpact {
  spaceId: string;
  workflowId: string;
  workflowName: string;
  producerStepId: string;
  consumerStepId: string;
  removedField: string;
  detail: string;
}

export interface PluginUpgradeImpactReport {
  pluginId: string;
  currentVersion: string;
  candidateVersion: string;
  changelog?: string | null;
  addedCapabilities: string[];
  removedCapabilities: string[];
  newHighRiskPermissions: string[];
  removedOutputFields: string[];
  affectedWorkflows: AffectedWorkflowNode[];
  breakingFieldImpacts: BreakingFieldImpact[];
  activeRunIds: string[];
  dependentPluginsIncompatible: ExistingDependentConstraint[];
  canSwitchImmediately: boolean;
}

export interface UpgradeExecutionResult {
  status:
    | "switched"
    | "staged_pending_active_runs"
    | "blocked_breaking_impact"
    | "rolled_back"
    | string;
  switchedVersions: Record<string, string>;
  activeRunIds: string[];
  breakingFieldImpacts: BreakingFieldImpact[];
  detail: string;
}

export interface MarketplaceCatalogItemView {
  pluginId: string;
  latestVersion: string;
  name: string;
  description: string;
  kind: "plugin" | "skill" | "workflow" | "composite" | string;
  scene: string;
  glyph: string;
  tagKey: string;
  tagGreen: boolean;
  metaSummary: string;
  publisher: string;
  categories: string[];
  changelog?: string | null;
  dependencyIds: string[];
  capabilityCount: number;
  skillCount: number;
  workflowCount: number;
  installed: boolean;
  enabledInSpace: boolean;
  installedVersion?: string | null;
  hasUpdate: boolean;
  hasRollbackSnapshot: boolean;
}

export interface MarketplaceCatalogView {
  sourceUrl: string;
  syncStatus: "synced" | "offline_cache" | "builtin_seed" | string;
  fetchedAt: number;
  offlineNotice?: string | null;
  items: MarketplaceCatalogItemView[];
  availableUpdateCount: number;
}
