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
  risk_level: string;
  input_schema: Record<string, unknown>;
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
  capabilities: PluginCapability[];
  skill_count: number;
  grant_count: number;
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
  source_ref?: string | null;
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
