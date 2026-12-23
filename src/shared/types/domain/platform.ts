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
import type { ProjectDoc, Workspace } from "@/shared/types/domain/workspace";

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

export interface BootstrapPayload {
  providers: ProviderInfo[];
  default_workspace: string;
  uploads_dir: string;
  settings: AppSettings;
  workspaces: Workspace[];
  project_docs: ProjectDoc[];
  agents: Agent[];
  rooms: Room[];
  memories: Memory[];
  skills: Skill[];
  work_orders: WorkOrder[];
  pending_interactions?: RuntimeInteractionRequest[];
}
