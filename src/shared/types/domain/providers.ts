export interface ProviderCapabilities {
  transport: "cli" | "local_http" | "acp" | string;
  supports_streaming: boolean;
  supports_thinking: boolean;
  supports_session_resume: boolean;
  supports_native_fork: boolean;
  supports_images: boolean;
  supports_reasoning_effort: boolean;
  supports_json_schema: boolean;
  cache_model_catalog: boolean;
  uses_managed_models: boolean;
  supports_platform_mcp?: boolean;
}

export interface ProviderInstallSpec {
  strategy: "none" | "npm_managed" | "external_guide" | string;
  npm_package: string;
  command_hint: string;
  docs_url: string;
  requires_node: boolean;
}

export interface ProviderAuthField {
  env_key: string;
  label_key: string;
  secret: boolean;
  input_kind?: "text" | "folder" | "file" | string;
  required_when_no_oauth: boolean;
  placeholder: string;
  default_value: string;
}

export interface ProviderAuthSpec {
  fields: ProviderAuthField[];
  supports_oauth_login: boolean;
  login_args: string[];
  login_hint: string;
  supports_custom_binary: boolean;
}

export interface ProviderInfo {
  id: string;
  label: string;
  cli: string;
  description: string;
  accent: string;
  default_emoji: string;
  available: boolean;
  installed: boolean;
  auth_status: "ready" | "needs_auth" | "not_installed" | "unknown" | string;
  auth_detail: string;
  managed_install: boolean;
  resolved_path: string;
  capabilities: ProviderCapabilities;
  install_spec?: ProviderInstallSpec;
  auth_spec?: ProviderAuthSpec;
}

export interface ProviderInstallState {
  provider_id: string;
  action?: "install" | "uninstall" | string;
  status: "idle" | "running" | "done" | "error" | string;
  step: string;
  logs: string[];
  error_code?: string;
  error: string;
}

export interface ProviderTestResult {
  ok: boolean;
  installed: boolean;
  auth_status: string;
  resolved_path: string;
  version: string;
  detail: string;
}

export interface ProviderUserConfig {
  binary_path: string;
  env: Record<string, string>;
}

export interface ModelInfo {
  id: string;
  label: string;
  efforts: string[];
  variant_map?: Record<string, string>;
}

export interface ProviderCatalog {
  provider: string;
  default_model: string;
  default_effort: string;
  models: ModelInfo[];
  fallback_efforts: string[];
}

export interface AcpAgentConfig {
  id: string;
  label: string;
  command: string;
  args: string[];
}

export interface HarnessSourceMeta {
  source: string;
  label: string;
  provider: string;
  supports_native_fork: boolean;
  clone_mode: string;
}

export interface HarnessConversation {
  source: string;
  label: string;
  provider: string;
  supports_native_fork: boolean;
  clone_mode: string;
  session_id: string;
  title: string;
  cwd: string;
  project_name: string;
  updated_at: number;
  preview: string;
  already_imported: boolean;
}

export interface HarnessMessage {
  role: "user" | "assistant";
  content: string;
  created_at: number;
}

export interface HarnessPreview {
  source: string;
  label: string;
  provider: string;
  supports_native_fork: boolean;
  clone_mode: string;
  session_id: string;
  title: string;
  cwd: string;
  project_name: string;
  total_messages: number;
  messages: HarnessMessage[];
}
