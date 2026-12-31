import type { Agent, Memory, Room, Skill } from "@/shared/types/domain/chat";
import type {
  AcpAgentConfig,
  ProviderInfo,
  ProviderUserConfig,
} from "@/shared/types/domain/providers";
import type {
  ApprovalPolicy,
  RuntimeInteractionRequest,
  WorkOrder,
} from "@/shared/types/domain/work";
import type { Space, SpaceSummary } from "@/shared/types/domain/space";
import type { ProjectDoc, ProjectDocProposal, Workspace } from "@/shared/types/domain/workspace";

export type AutoDistillExperienceMode = "off" | "review" | "auto_save";
export type InterruptionRecoveryMode = "smart_auto" | "manual";

export interface WorkflowExecutionDefaults {
  harness: string;
  model: string;
  reasoning_effort: string;
}

export interface AppSettings {
  locale: string;
  default_workspace: string;
  default_auto_relay: boolean;
  default_max_hops: number;
  default_admin_enabled: boolean;
  default_admin_agent_id: string;
  default_admin_provider: string;
  default_admin_model: string;
  default_admin_effort: string;
  ollama_base_url: string;
  builtin_model_id: string;
  admin_onboarding_completed: boolean;
  doc_citation_ttl_minutes: number;
  auto_cleanup_enabled: boolean;
  log_retention_days: number;
  last_cleanup_at: number;
  user_avatar_url: string;
  default_user_nickname: string;
  work_autonomy_policy: ApprovalPolicy;
  auto_distill_experience_mode?: AutoDistillExperienceMode | string;
  active_space_id?: string;
  max_active_sessions: number;
  default_agent_task_limit: number;
  interruption_recovery_mode: InterruptionRecoveryMode | string;
  workflow_execution_defaults?: WorkflowExecutionDefaults;
  acp_agents: AcpAgentConfig[];
  provider_configs: Record<string, ProviderUserConfig>;
}

export interface SyncDefaultNicknameResult {
  nickname: string;
  synced_rooms: number;
}

export interface StorageCategoryStat {
  key: "database" | "uploads" | "models" | "managed_clis" | "logs_cache" | string;
  bytes: number;
  item_count: number;
}

export interface CleanupRuleEstimate {
  rule_id: string;
  item_count: number;
  reclaimable_bytes: number;
}

export interface StorageReport {
  total_bytes: number;
  reclaimable_bytes: number;
  categories: StorageCategoryStat[];
  rules: CleanupRuleEstimate[];
  last_cleanup_at: number;
  auto_cleanup_enabled: boolean;
  log_retention_days: number;
}

export interface CleanupRuleOutcome {
  rule_id: string;
  removed_count: number;
  freed_bytes: number;
  skipped_reason: string;
}

export interface CleanupReport {
  trigger: string;
  finished_at: number;
  total_removed: number;
  total_freed_bytes: number;
  outcomes: CleanupRuleOutcome[];
}

export interface MaintenanceRunState {
  status: "idle" | "running" | "done" | "error" | string;
  trigger: "manual" | "scheduled" | string;
  current_rule: string;
  completed_rules: number;
  total_rules: number;
  freed_bytes: number;
  removed_count: number;
  error: string;
  report?: CleanupReport | null;
}

export type AppUpdateStatus =
  | "idle"
  | "unconfigured"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "installing"
  | "error"
  | string;

export interface AppUpdateState {
  status: AppUpdateStatus;
  current_version: string;
  platform_target: string;
  configured: boolean;
  trigger: "" | "manual" | "scheduled" | string;
  latest_version: string;
  release_notes: string;
  published_at: number;
  downloaded_bytes: number;
  total_bytes: number;
  percent: number;
  last_checked_at: number;
  error_code: string;
  error_detail: string;
}

export type RuntimeVariant =
  | "macos-arm64-metal"
  | "macos-x64-cpu"
  | "win-x64-gpu"
  | "win-x64-cpu"
  | "linux-x64-cpu";

export interface HardwareProfile {
  os: string;
  arch: string;
  has_gpu: boolean;
  gpu_backend: string;
  gpu_name: string;
  recommended_variant: RuntimeVariant;
  build_variant: RuntimeVariant | null;
  active_variant: RuntimeVariant;
}

export interface ManagedModelInfo {
  id: string;
  label: string;
  filename: string;
  size_bytes: number;
  recommended: boolean;
  tier: string;
  installed: boolean;
  installed_size_bytes: number;
  is_active: boolean;
}

export interface OllamaStatus {
  base_url: string;
  cli_installed: boolean;
  running: boolean;
  models: string[];
  error: string;
}

export interface DownloadTaskState {
  kind: string;
  target_id: string;
  stage: string;
  downloaded_bytes: number;
  total_bytes: number;
  speed_bytes_per_sec: number;
  percent: number;
  message: string;
  error: string;
}

export interface LocalRuntimeStatus {
  hardware: HardwareProfile;
  engine_installed: boolean;
  engine_running: boolean;
  engine_port: number;
  active_model_id: string;
  models: ManagedModelInfo[];
  ollama: OllamaStatus;
  download: DownloadTaskState;
}

export type TransportMode = "tauri" | "remote";

export type ConnectionStatus =
  | "idle"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "auth_required"
  | "offline";

export type MobilePaneView = "list" | "detail";

export interface RemoteConnectionConfig {
  mode: TransportMode;
  serverUrl: string;
  deviceToken: string;
  deviceId: string;
  deviceName: string;
}

export interface RemoteHealthInfo {
  ok: boolean;
  version?: string;
  node_id?: string;
  node_name?: string;
  auth_required?: boolean;
  latency_ms: number;
}

export interface RemotePairResponse {
  device_id: string;
  device_token: string;
  user_id?: string;
  node_name?: string;
}

export interface RemotePairingOffer {
  pairing_code: string;
  pair_url: string;
  expires_at: number;
  qr_data_url?: string;
}

export interface RemoteDeviceInfo {
  id: string;
  device_name: string;
  user_id: string;
  created_at: number;
  last_seen_at: number;
}

export type RemoteTunnelState = "stopped" | "installing" | "starting" | "running" | "error";

export interface RemoteTunnelStatus {
  state: RemoteTunnelState | string;
  mode: "quick" | "named" | string;
  public_url: string;
  binary_found: boolean;
  binary_path: string;
  has_named_token: boolean;
  fixed_public_url: string;
  auto_start: boolean;
  last_error: string;
}

export interface SaveNamedTunnelConfigInput {
  tunnel_token?: string;
  clear_token?: boolean;
  fixed_public_url: string;
  auto_start?: boolean;
}

export interface RemoteNodeInfo {
  node_id: string;
  node_name: string;
  os: string;
  arch: string;
  version: string;
  online: boolean;
  is_local: boolean;
  providers: string[];
  default_cwd: string;
  owner_user_id: string;
  last_seen_at: number;
  active_jobs: number;
}

export type RemoteEdgeWorkerState = "disconnected" | "connecting" | "connected" | "error";

export interface RemoteEdgeWorkerStatus {
  state: RemoteEdgeWorkerState | string;
  hub_url: string;
  hub_name: string;
  node_id: string;
  node_name: string;
  providers: string[];
  last_error: string;
  connected_at: number;
}

export interface JoinHubClusterInput {
  invite?: string;
  hub_url?: string;
  pairing_code?: string;
  node_name?: string;
}

export interface RemoteGatewayStatus {
  running: boolean;
  host: string;
  port: number;
  local_url: string;
  node_id: string;
  node_name: string;
  ws_clients: number;
  has_spa_dist: boolean;
  paired_devices: RemoteDeviceInfo[];
  tunnel?: RemoteTunnelStatus;
  nodes?: RemoteNodeInfo[];
  edge_worker?: RemoteEdgeWorkerStatus;
}

export type CloudAuthMode = "local_only" | "signed_in";

export interface CloudUser {
  id: string;
  email: string;
  display_name: string;
  role_title: string;
  avatar_url: string;
  created_at: number;
  updated_at: number;
}

export interface CloudAuthState {
  mode: CloudAuthMode;
  server_url: string;
  user: CloudUser | null;
  session_id: string;
  access_expires_at: number;
  refresh_expires_at: number;
}

export interface TeamServerHealth {
  ok: boolean;
  service: string;
  version: string;
  instance_name: string;
  allow_signup: boolean;
  mail_delivery_mode: "console" | "resend" | "smtp" | string;
  allowed_email_domains_restricted: boolean;
}

export interface CloudOtpRequestResponse {
  email: string;
  cooldown_secs: number;
  expires_in_secs: number;
  delivery_mode: "console" | "resend" | "smtp" | string;
  dev_code?: string | null;
}

export interface RequestCloudOtpInput {
  server_url: string;
  email: string;
}

export interface VerifyCloudOtpInput {
  server_url: string;
  email: string;
  code: string;
  device_name?: string;
}

export interface UpdateCloudProfileInput {
  display_name?: string;
  role_title?: string;
  avatar_url?: string;
}

export interface CloudUserSessionInfo {
  id: string;
  device_name: string;
  device_os: string;
  created_at: number;
  last_seen_at: number;
  expires_at: number;
  is_current: boolean;
}

export interface CloudTeam {
  id: string;
  name: string;
  description: string;
  owner_user_id: string;
  owner_name: string;
  my_role: "owner" | "admin" | "member";
  member_count: number;
  active_invite_code: string;
  created_at: number;
  updated_at: number;
}

export interface CloudTeamInvite {
  id: string;
  team_id: string;
  code: string;
  max_uses: number;
  used_count: number;
  expires_at: number;
  created_at: number;
}

export interface CloudSharedAgentOffer {
  id: string;
  owner_user_id: string;
  local_agent_id: string;
  name: string;
  role_key: string;
  description: string;
  avatar_emoji: string;
  avatar_color: string;
  allow_clone: boolean;
  allow_full: boolean;
  remote_node_id: string;
  updated_at: number;
}

export interface CloudTeamMember {
  user_id: string;
  team_id: string;
  email: string;
  display_name: string;
  role_title: string;
  avatar_url: string;
  team_role: "owner" | "admin" | "member";
  is_self: boolean;
  online: boolean;
  shared_agents: CloudSharedAgentOffer[];
  joined_at: number;
}

export interface TeamWorkspaceSnapshot {
  teams: CloudTeam[];
  members: CloudTeamMember[];
}

export interface CreateCloudTeamInput {
  name: string;
  description?: string;
}

export interface UpdateCloudTeamInput {
  name?: string;
  description?: string;
}

export interface JoinCloudTeamInput {
  code: string;
}

export interface CreateCloudInviteInput {
  max_uses?: number;
  expires_in_hours?: number;
}

export interface UpdateCloudTeamMemberRoleInput {
  role: "admin" | "member";
}

export interface BootstrapPayload {
  providers: ProviderInfo[];
  default_workspace: string;
  uploads_dir: string;
  settings: AppSettings;
  active_space_id?: string;
  spaces?: Space[];
  space_summaries?: SpaceSummary[];
  workspaces: Workspace[];
  project_docs: ProjectDoc[];
  project_doc_proposals?: ProjectDocProposal[];
  agents: Agent[];
  rooms: Room[];
  memories: Memory[];
  skills: Skill[];
  work_orders: WorkOrder[];
  pending_interactions?: RuntimeInteractionRequest[];
  cloud_auth?: CloudAuthState;
}
