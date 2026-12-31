import { invoke } from "@tauri-apps/api/core";
import i18n from "@/i18n";
import {
  getActiveTransportMode,
  isTauriRuntime,
  loadRemoteConfig,
  normalizeServerUrl,
  setConnectionStatus,
} from "@/shared/api/runtimeEnv";
import type {
  AcceptProjectDocProposalResult,
  AdoptMemoryToSkillInput,
  AdoptMemoryToSkillResult,
  AdoptSkillDraftInput,
  AdoptSkillDraftResult,
  Agent,
  AgentDiscoveryScope,
  AgentIdentityTemplate,
  AgentJournal,
  AgentPluginGrantRow,
  AppSettings,
  AppUpdateState,
  ArtifactPreview,
  AskWorkOrderAgentInput,
  AskWorkOrderAgentResult,
  Attachment,
  BootstrapPayload,
  CloudAuthState,
  CloudOtpRequestResponse,
  CloudTeam,
  CloudTeamInvite,
  CloudTeamMember,
  CloudUserSessionInfo,
  CreateCloudInviteInput,
  CreateCloudTeamInput,
  CreateMilestoneInput,
  CreateSpaceInput,
  CreateWorkOrderInput,
  DeliverWorkOrderInput,
  DependencyResolutionPlan,
  DissolveRoomResult,
  DocRevisionSummary,
  DocStructuredDiff,
  DownloadTaskState,
  ExplicitSkillSaveInput,
  ExplicitSkillSaveResult,
  GatewayInvocationResponse,
  GatewayInvokeRequest,
  HarnessConversation,
  HarnessPreview,
  HarnessSourceMeta,
  ImportLocalMcpInput,
  InstallWithDepsResult,
  InstalledPluginView,
  IntentDiscoveryResult,
  JoinCloudTeamInput,
  JoinHubClusterInput,
  LocalFilePreview,
  LocalRuntimeStatus,
  MaintenanceRunState,
  MarketplaceCatalogView,
  Memory,
  MemoryReviewAction,
  Message,
  MessageReference,
  OllamaStatus,
  PartialRunSelection,
  PluginConnectionDiagnostic,
  PluginOperationRecord,
  PluginRuntimeStatus,
  PluginUpgradeImpactReport,
  ProjectDoc,
  ProjectDocProposal,
  PromoteRoomDocResult,
  ProviderCatalog,
  ProviderInfo,
  ProviderInstallState,
  ProviderTestResult,
  ProviderUserConfig,
  QuickLaunchWorkOrderInput,
  RemoteDeviceInfo,
  RemoteEdgeWorkerStatus,
  RemoteGatewayStatus,
  RemoteHealthInfo,
  RemoteNodeInfo,
  RemotePairResponse,
  RemotePairingOffer,
  RemoteTunnelStatus,
  RequestCloudOtpInput,
  SaveNamedTunnelConfigInput,
  ReworkWorkOrderInput,
  Room,
  RoomDoc,
  RoomMilestone,
  ScheduleRule,
  SetAgentDiscoveryScopeInput,
  RuntimeInteractionRequest,
  RuntimeInteractionResponse,
  Skill,
  SkillDraftDiffPreview,
  SkillEvolutionDraft,
  Space,
  SpaceSnapshot,
  SpaceSummary,
  StorageReport,
  SyncDefaultNicknameResult,
  TeamServerHealth,
  TeamWorkspaceSnapshot,
  TopicIndexItem,
  UpdateCloudProfileInput,
  UpdateCloudTeamInput,
  UpdateCloudTeamMemberRoleInput,
  UpdateMilestoneInput,
  UpdateSpaceInput,
  UpdateWorkOrderMetaInput,
  VerifyCloudOtpInput,
  WorkArtifact,
  WorkDeliveryResult,
  WorkOrder,
  WorkRosterSnapshot,
  WorkSnapshotPayload,
  WorkflowDefinition,
  WorkflowRun,
  WorkflowRunConfirmAction,
  Workspace,
  UninstallPluginResult,
  UpgradeExecutionResult,
} from "@/shared/types/domain";

export interface StructuredAppError {
  code?: string;
  params?: Record<string, unknown>;
  detail?: string;
}

/** Translate structured Rust `AppError` into the active UI locale. */
export function formatAppError(err: unknown): string {
  if (err && typeof err === "object") {
    const e = err as StructuredAppError;
    if (e.code) {
      const key = `errors:${e.code}` as const;
      if (i18n.exists(key)) {
        const params: Record<string, unknown> = { ...(e.params || {}), detail: e.detail || "" };
        if (typeof params.role_key === "string" && params.role_key.trim()) {
          const roleKey = params.role_key.trim().toLowerCase();
          params.role = String(
            i18n.t(`common:roles.${roleKey}.label` as never, {
              defaultValue: typeof params.role === "string" ? params.role : roleKey,
            } as never)
          );
        }
        return String(i18n.t(key as never, params as never));
      }
      return e.detail || e.code;
    }
    if ("message" in err && typeof (err as { message: unknown }).message === "string") {
      return (err as { message: string }).message;
    }
  }
  return typeof err === "string" ? err : String(err);
}

function generateClientMsgId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `cmsg_${crypto.randomUUID()}`;
  }
  return `cmsg_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 10)}`;
}

async function parseErrorPayload(res: Response): Promise<unknown> {
  const text = await res.text().catch(() => "");
  if (!text) return { message: `HTTP ${res.status} ${res.statusText}` };
  try {
    const parsed = JSON.parse(text) as { error?: unknown; code?: string; detail?: string; message?: string };
    return parsed.error ?? parsed;
  } catch {
    return { message: text };
  }
}

function handleWebOnlyFallback<T>(cmd: string, args?: Record<string, unknown>): { handled: boolean; value?: T } {
  if (cmd === "cmd_open_link") {
    const href = typeof args?.href === "string" ? args.href.trim() : "";
    if (/^https?:\/\//i.test(href)) {
      window.open(href, "_blank", "noopener,noreferrer");
    }
    return { handled: true, value: undefined as unknown as T };
  }
  if (cmd === "cmd_pick_folder" || cmd === "cmd_pick_file") {
    return {
      handled: true,
      value: { cancelled: true, path: "" } as unknown as T,
    };
  }
  if (cmd === "cmd_get_app_update_state" || cmd === "cmd_check_app_update") {
    return {
      handled: true,
      value: {
        status: "unconfigured",
        current_version: "web",
        platform_target: "web",
        configured: false,
        trigger: "",
        latest_version: "",
        release_notes: "",
        published_at: 0,
        downloaded_bytes: 0,
        total_bytes: 0,
        percent: 0,
        last_checked_at: 0,
        error_code: "",
        error_detail: "",
      } as unknown as T,
    };
  }
  return { handled: false };
}

let clientActiveSpaceId = "";

/**
 * Update the per-client active space sent via `X-One-Space-Id` on remote RPC requests
 * and notify the local desktop `CoreProxy` WebSocket bridge so multi-window/device spaces
 * stay strictly isolated (D91).
 */
export function setClientActiveSpaceId(spaceId: string): void {
  clientActiveSpaceId = (spaceId || "").trim();
  if (isTauriRuntime() && getActiveTransportMode() === "tauri") {
    void invoke("cmd_set_proxy_active_space", { spaceId: clientActiveSpaceId }).catch(() => {});
  }
}

export function getClientActiveSpaceId(): string {
  return clientActiveSpaceId;
}

async function callRemoteRpc<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const fallback = handleWebOnlyFallback<T>(cmd, args);
  if (fallback.handled) {
    return fallback.value as T;
  }

  const cfg = loadRemoteConfig();
  if (!cfg.serverUrl) {
    setConnectionStatus("auth_required");
    throw new Error(i18n.t("common:remote.errNoServer"));
  }

  const headers: Record<string, string> = {
    "Content-Type": "application/json",
  };
  if (cfg.deviceToken) {
    headers.Authorization = `Bearer ${cfg.deviceToken}`;
  }
  if (clientActiveSpaceId) {
    headers["X-One-Space-Id"] = clientActiveSpaceId;
  }

  let bodyPayload: Record<string, unknown> = args ? { ...args } : {};
  if (cmd === "cmd_send_message" && bodyPayload.input && typeof bodyPayload.input === "object") {
    const inp = bodyPayload.input as Record<string, unknown>;
    if (!inp.client_msg_id) {
      bodyPayload = {
        ...bodyPayload,
        input: { ...inp, client_msg_id: generateClientMsgId() },
      };
    }
  }

  let res: Response;
  try {
    res = await fetch(`${cfg.serverUrl}/api/rpc/${encodeURIComponent(cmd)}`, {
      method: "POST",
      headers,
      body: JSON.stringify(bodyPayload),
    });
  } catch (networkErr) {
    setConnectionStatus(navigator.onLine ? "reconnecting" : "offline", String(networkErr));
    throw new Error(i18n.t("common:remote.errNetwork"));
  }

  if (res.status === 401) {
    const payload = await parseErrorPayload(res);
    setConnectionStatus("auth_required", formatAppError(payload));
    throw new Error(i18n.t("common:remote.errUnauthorized"));
  }

  if (res.status === 403) {
    // 403 indicates scope/local-only/admin restriction for an authenticated device;
    // preserve pairing credentials instead of forcing re-pairing.
    const payload = await parseErrorPayload(res);
    throw new Error(formatAppError(payload));
  }

  if (!res.ok) {
    const payload = await parseErrorPayload(res);
    throw new Error(formatAppError(payload));
  }

  if (res.status === 204) {
    return undefined as unknown as T;
  }
  const text = await res.text();
  if (!text) return undefined as unknown as T;
  return JSON.parse(text) as T;
}

const LOCAL_DESKTOP_SHELL_COMMANDS = new Set([
  "cmd_open_link",
  "cmd_open_provider_docs",
]);

/** Commands handled directly by the native Tauri desktop thin shell (zero business SQLite). */
const NATIVE_TAURI_COMMANDS = new Set([
  "cmd_pick_folder",
  "cmd_pick_file",
  "cmd_open_link",
  "cmd_read_local_file_preview",
  "cmd_open_work_externally",
  "cmd_launch_provider_login",
  "cmd_open_provider_docs",
  "cmd_get_app_update_state",
  "cmd_check_app_update",
  "cmd_install_app_update",
]);

async function invokeCoreProxy<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>("cmd_core_proxy", {
    cmd,
    args: args ?? {},
    spaceId: clientActiveSpaceId || null,
  });
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  // Desktop-shell OS actions (external URLs / provider docs) execute locally when running inside
  // Tauri even if connected to a remote `one-daemon`, while host-filesystem / host-CLI launchers
  // (`cmd_open_work_externally`, `cmd_launch_provider_login`) stay blocked over remote RPC (403).
  if (
    isTauriRuntime() &&
    (getActiveTransportMode() === "tauri" || LOCAL_DESKTOP_SHELL_COMMANDS.has(cmd))
  ) {
    try {
      if (NATIVE_TAURI_COMMANDS.has(cmd)) {
        return await invoke<T>(cmd, args);
      }
      return await invokeCoreProxy<T>(cmd, args);
    } catch (err) {
      throw new Error(formatAppError(err));
    }
  }
  return callRemoteRpc<T>(cmd, args);
}

export interface CoreConnectionState {
  status: string;
  boot_instance: string;
  pid: number;
  base_url: string;
  local_endpoint: string;
  detail: string;
}

/** Desktop thin-shell connection controls for local `one-daemon` Core (`D86`). */
export const coreApi = {
  async getConnectionState(): Promise<CoreConnectionState | null> {
    if (!isTauriRuntime() || getActiveTransportMode() !== "tauri") return null;
    try {
      return await invoke<CoreConnectionState>("cmd_get_core_connection_state");
    } catch {
      return null;
    }
  },
  async reconnect(): Promise<CoreConnectionState> {
    try {
      return await invoke<CoreConnectionState>("cmd_reconnect_core");
    } catch (err) {
      throw new Error(formatAppError(err));
    }
  },
  async stopLocalCore(): Promise<CoreConnectionState> {
    try {
      return await invoke<CoreConnectionState>("cmd_stop_local_core");
    } catch (err) {
      throw new Error(formatAppError(err));
    }
  },
};

/** Remote `one-daemon` connectivity, health probe, device pairing & short-lived WS ticket helpers. */
export const remoteApi = {
  async testHealth(serverUrl: string): Promise<RemoteHealthInfo> {
    const base = normalizeServerUrl(serverUrl);
    if (!base) {
      throw new Error(i18n.t("common:remote.errNoServer"));
    }
    const started = performance.now();
    const res = await fetch(`${base}/api/health`, { method: "GET" });
    const latency_ms = Math.max(1, Math.round(performance.now() - started));
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    const data = (await res.json().catch(() => ({}))) as Partial<RemoteHealthInfo>;
    return {
      ok: data.ok !== false,
      version: data.version,
      node_id: data.node_id,
      node_name: data.node_name,
      auth_required: data.auth_required,
      latency_ms,
    };
  },

  async pairDevice(
    serverUrl: string,
    pairingCode: string,
    deviceName: string
  ): Promise<RemotePairResponse> {
    const base = normalizeServerUrl(serverUrl);
    if (!base) throw new Error(i18n.t("common:remote.errNoServer"));
    const res = await fetch(`${base}/api/auth/pair`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        pairing_code: pairingCode.trim(),
        device_name: deviceName.trim(),
      }),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemotePairResponse;
  },

  async fetchWsTicket(): Promise<string> {
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = {};
    if (cfg.deviceToken) {
      headers.Authorization = `Bearer ${cfg.deviceToken}`;
    }
    const res = await fetch(`${cfg.serverUrl}/api/auth/ws-ticket`, {
      method: "POST",
      headers,
    });
    if (res.status === 401) {
      throw new Error("401 Unauthorized");
    }
    if (res.status === 403) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    const data = (await res.json()) as { ticket?: string };
    if (!data.ticket) {
      throw new Error(i18n.t("common:remote.errInvalidTicket"));
    }
    return data.ticket;
  },

  async getGatewayStatus(): Promise<RemoteGatewayStatus | null> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteGatewayStatus>("cmd_get_remote_gateway_status");
      } catch {
        return null;
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl || !cfg.deviceToken) return null;
    try {
      const headers: Record<string, string> = {
        Authorization: `Bearer ${cfg.deviceToken}`,
      };
      const [healthRes, devRes, tunnelRes, nodesRes, edgeRes] = await Promise.all([
        fetch(`${cfg.serverUrl}/api/health`),
        fetch(`${cfg.serverUrl}/api/auth/devices`, { headers }),
        fetch(`${cfg.serverUrl}/api/tunnel/status`, { headers }).catch(() => null),
        fetch(`${cfg.serverUrl}/api/nodes`, { headers }).catch(() => null),
        fetch(`${cfg.serverUrl}/api/edge/status`, { headers }).catch(() => null),
      ]);
      const health = (await healthRes.json().catch(() => ({}))) as Partial<RemoteHealthInfo> & {
        gateway_port?: number;
      };
      const devData = (await devRes.json().catch(() => ({ devices: [] }))) as {
        devices?: RemoteDeviceInfo[];
      };
      const tunnel =
        tunnelRes && tunnelRes.ok
          ? ((await tunnelRes.json().catch(() => undefined)) as RemoteTunnelStatus | undefined)
          : undefined;
      const nodesData =
        nodesRes && nodesRes.ok
          ? ((await nodesRes.json().catch(() => ({ nodes: [] }))) as { nodes?: RemoteNodeInfo[] })
          : { nodes: [] };
      const edgeWorker =
        edgeRes && edgeRes.ok
          ? ((await edgeRes.json().catch(() => undefined)) as RemoteEdgeWorkerStatus | undefined)
          : undefined;
      return {
        running: health.ok !== false,
        host: "127.0.0.1",
        port: health.gateway_port || 18765,
        local_url: cfg.serverUrl,
        node_id: health.node_id || "",
        node_name: health.node_name || "one-daemon",
        ws_clients: 1,
        has_spa_dist: true,
        paired_devices: devData.devices || [],
        tunnel,
        nodes: nodesData.nodes || [],
        edge_worker: edgeWorker,
      };
    } catch {
      return null;
    }
  },

  async createPairingOffer(publicBaseUrl?: string): Promise<RemotePairingOffer> {
    const cleanPublic = publicBaseUrl ? normalizeServerUrl(publicBaseUrl) : "";
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemotePairingOffer>("cmd_create_pairing_offer", {
          publicBaseUrl: cleanPublic || null,
        });
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    const base = normalizeServerUrl(cfg.serverUrl);
    if (!base) {
      throw new Error(i18n.t("common:remote.errDaemonNotConfigured"));
    }
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) {
      headers.Authorization = `Bearer ${cfg.deviceToken}`;
    }
    const res = await fetch(`${base}/api/auth/pairing-offer`, {
      method: "POST",
      headers,
      body: JSON.stringify({ public_base_url: cleanPublic || base }),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemotePairingOffer;
  },

  async revokeDevice(deviceId: string): Promise<boolean> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<boolean>("cmd_revoke_remote_device", { deviceId });
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) {
      headers.Authorization = `Bearer ${cfg.deviceToken}`;
    }
    const res = await fetch(`${cfg.serverUrl}/api/auth/devices/revoke`, {
      method: "POST",
      headers,
      body: JSON.stringify({ device_id: deviceId }),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    const data = (await res.json().catch(() => ({ revoked: true }))) as { revoked?: boolean };
    return Boolean(data.revoked);
  },

  async listNodes(): Promise<RemoteNodeInfo[]> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteNodeInfo[]>("cmd_list_remote_nodes");
      } catch {
        return [];
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl || !cfg.deviceToken) return [];
    try {
      const res = await fetch(`${cfg.serverUrl}/api/nodes`, {
        headers: { Authorization: `Bearer ${cfg.deviceToken}` },
      });
      if (!res.ok) return [];
      const data = (await res.json().catch(() => ({ nodes: [] }))) as { nodes?: RemoteNodeInfo[] };
      return data.nodes || [];
    } catch {
      return [];
    }
  },

  async removeNode(nodeId: string): Promise<boolean> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<boolean>("cmd_remove_remote_node", { nodeId });
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) headers.Authorization = `Bearer ${cfg.deviceToken}`;
    const res = await fetch(`${cfg.serverUrl}/api/nodes/remove`, {
      method: "POST",
      headers,
      body: JSON.stringify({ node_id: nodeId }),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    const data = (await res.json().catch(() => ({ removed: true }))) as { removed?: boolean };
    return Boolean(data.removed);
  },

  async getEdgeWorkerStatus(): Promise<RemoteEdgeWorkerStatus | null> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteEdgeWorkerStatus>("cmd_get_edge_worker_status");
      } catch {
        return null;
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl || !cfg.deviceToken) return null;
    try {
      const res = await fetch(`${cfg.serverUrl}/api/edge/status`, {
        headers: { Authorization: `Bearer ${cfg.deviceToken}` },
      });
      if (!res.ok) return null;
      return (await res.json()) as RemoteEdgeWorkerStatus;
    } catch {
      return null;
    }
  },

  async joinHubCluster(input: JoinHubClusterInput): Promise<RemoteEdgeWorkerStatus> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteEdgeWorkerStatus>("cmd_join_hub_cluster", { input });
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) headers.Authorization = `Bearer ${cfg.deviceToken}`;
    const res = await fetch(`${cfg.serverUrl}/api/edge/join`, {
      method: "POST",
      headers,
      body: JSON.stringify(input),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemoteEdgeWorkerStatus;
  },

  async leaveHubCluster(): Promise<RemoteEdgeWorkerStatus> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteEdgeWorkerStatus>("cmd_leave_hub_cluster");
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) headers.Authorization = `Bearer ${cfg.deviceToken}`;
    const res = await fetch(`${cfg.serverUrl}/api/edge/leave`, {
      method: "POST",
      headers,
      body: "{}",
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemoteEdgeWorkerStatus;
  },

  async getTunnelStatus(): Promise<RemoteTunnelStatus | null> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteTunnelStatus>("cmd_get_remote_tunnel_status");
      } catch {
        return null;
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl || !cfg.deviceToken) return null;
    try {
      const res = await fetch(`${cfg.serverUrl}/api/tunnel/status`, {
        headers: { Authorization: `Bearer ${cfg.deviceToken}` },
      });
      if (!res.ok) return null;
      return (await res.json()) as RemoteTunnelStatus;
    } catch {
      return null;
    }
  },

  async startTunnel(mode?: "quick" | "named"): Promise<RemoteTunnelStatus> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteTunnelStatus>("cmd_start_remote_tunnel", {
          mode: mode || null,
        });
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) headers.Authorization = `Bearer ${cfg.deviceToken}`;
    const res = await fetch(`${cfg.serverUrl}/api/tunnel/start`, {
      method: "POST",
      headers,
      body: JSON.stringify({ mode: mode || null }),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemoteTunnelStatus;
  },

  async stopTunnel(): Promise<RemoteTunnelStatus> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteTunnelStatus>("cmd_stop_remote_tunnel");
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) headers.Authorization = `Bearer ${cfg.deviceToken}`;
    const res = await fetch(`${cfg.serverUrl}/api/tunnel/stop`, {
      method: "POST",
      headers,
      body: "{}",
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemoteTunnelStatus;
  },

  async saveNamedTunnelConfig(input: SaveNamedTunnelConfigInput): Promise<RemoteTunnelStatus> {
    if (getActiveTransportMode() === "tauri" && isTauriRuntime()) {
      try {
        return await invokeCoreProxy<RemoteTunnelStatus>("cmd_save_named_tunnel_config", { input });
      } catch (err) {
        throw new Error(formatAppError(err));
      }
    }
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl) throw new Error(i18n.t("common:remote.errNoServer"));
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (cfg.deviceToken) headers.Authorization = `Bearer ${cfg.deviceToken}`;
    const res = await fetch(`${cfg.serverUrl}/api/tunnel/config`, {
      method: "POST",
      headers,
      body: JSON.stringify(input),
    });
    if (!res.ok) {
      const payload = await parseErrorPayload(res);
      throw new Error(formatAppError(payload));
    }
    return (await res.json()) as RemoteTunnelStatus;
  },
};

export const ipc = {
  bootstrap: () => call<BootstrapPayload>("cmd_bootstrap"),
  listProviders: () => call<ProviderInfo[]>("cmd_list_providers"),
  getProviderModels: (provider: string, refresh = false) =>
    call<ProviderCatalog>("cmd_get_provider_models", { provider, refresh }),
  saveProviderConfig: (providerId: string, config: ProviderUserConfig) =>
    call<ProviderInfo>("cmd_save_provider_config", { providerId, config }),
  installProvider: (providerId: string) =>
    call<ProviderInstallState>("cmd_install_provider", { providerId }),
  uninstallProvider: (providerId: string) =>
    call<ProviderInstallState>("cmd_uninstall_provider", { providerId }),
  getProviderInstallState: (providerId: string) =>
    call<ProviderInstallState>("cmd_get_provider_install_state", { providerId }),
  launchProviderLogin: (providerId: string) =>
    call<string>("cmd_launch_provider_login", { providerId }),
  openProviderDocs: (providerId: string) =>
    call<void>("cmd_open_provider_docs", { providerId }),
  testProvider: (providerId: string) =>
    call<ProviderTestResult>("cmd_test_provider", { providerId }),

  // Workspaces
  // Top-level Isolated Spaces
  listSpaces: () => call<Space[]>("cmd_list_spaces"),
  listSpaceSummaries: () => call<SpaceSummary[]>("cmd_list_space_summaries"),
  createSpace: (input: CreateSpaceInput) => call<Space>("cmd_create_space", { input }),
  updateSpace: (spaceId: string, patch: UpdateSpaceInput) =>
    call<Space>("cmd_update_space", { spaceId, patch }),
  switchSpace: (spaceId: string) => call<SpaceSnapshot>("cmd_switch_space", { spaceId }),
  deleteSpace: (spaceId: string) => call<SpaceSnapshot>("cmd_delete_space", { spaceId }),

  // Workspaces (Projects inside the active Space)
  listWorkspaces: () => call<Workspace[]>("cmd_list_workspaces"),
  createWorkspace: (input: {
    name: string;
    cwd: string;
    description?: string;
    parent_id?: string;
    setup_cmd?: string;
    verify_cmd?: string;
  }) => call<Workspace>("cmd_create_workspace", { input }),
  updateWorkspace: (
    workspaceId: string,
    patch: {
      name?: string;
      cwd?: string;
      description?: string;
      parent_id?: string;
      setup_cmd?: string;
      verify_cmd?: string;
    }
  ) => call<Workspace>("cmd_update_workspace", { workspaceId, patch }),
  deleteWorkspace: (workspaceId: string) =>
    call<boolean>("cmd_delete_workspace", { workspaceId }),

  // Project Space Documents
  listProjectDocs: (workspaceId?: string) =>
    call<ProjectDoc[]>("cmd_list_project_docs", { workspaceId: workspaceId || null }),
  createProjectDoc: (input: {
    workspace_id: string;
    parent_id?: number | null;
    node_type?: "doc" | "folder";
    title: string;
    category?: string;
    summary?: string;
    content?: string;
    source_room_id?: string;
    source_room_name?: string;
    source_msg_id?: number | null;
    author_name?: string;
  }) => call<ProjectDoc>("cmd_create_project_doc", { input }),
  createProjectDocDraft: (input: {
    workspace_id: string;
    parent_id?: number | null;
    node_type?: string;
    title: string;
    category?: string;
    summary?: string;
    content?: string;
    source_room_id?: string;
    source_room_name?: string;
    source_msg_id?: number | null;
    author_name?: string;
  }) => call<ProjectDoc>("cmd_create_project_doc_draft", { input }),
  updateProjectDoc: (
    docId: number,
    patch: {
      parent_id?: number | null;
      sort_order?: number;
      title?: string;
      category?: string;
      context_weight?: string;
      summary?: string;
      content?: string;
      source_room_id?: string;
      source_room_name?: string;
      source_msg_id?: number | null;
      author_name?: string;
      bump_version?: boolean;
    }
  ) => call<ProjectDoc>("cmd_update_project_doc", { docId, patch }),
  saveProjectDocDraft: (
    docId: number,
    patch: {
      parent_id?: number | null;
      title?: string;
      category?: string;
      context_weight?: string;
      summary?: string;
      content?: string;
    }
  ) => call<ProjectDoc>("cmd_save_project_doc_draft", { docId, patch }),
  publishProjectDoc: (
    docId: number,
    patch: {
      parent_id?: number | null;
      title?: string;
      category?: string;
      context_weight?: string;
      summary?: string;
      content?: string;
    }
  ) => call<ProjectDoc>("cmd_publish_project_doc", { docId, patch }),
  discardProjectDocDraft: (docId: number) =>
    call<ProjectDoc | null>("cmd_discard_project_doc_draft", { docId }),
  deleteProjectDoc: (docId: number) => call<boolean>("cmd_delete_project_doc", { docId }),
  listProjectDocRevisions: (docId: number) =>
    call<DocRevisionSummary[]>("cmd_list_project_doc_revisions", { docId }),
  diffProjectDocRevisions: (docId: number, fromVersion: number, toVersion: number) =>
    call<DocStructuredDiff>("cmd_diff_project_doc_revisions", {
      docId,
      fromVersion,
      toVersion,
    }),
  listProjectDocProposals: (docId?: number | null, status?: string | null) =>
    call<ProjectDocProposal[]>("cmd_list_project_doc_proposals", {
      docId: docId ?? null,
      status: status ?? null,
    }),
  diffProjectDocProposal: (proposalId: number) =>
    call<DocStructuredDiff>("cmd_diff_project_doc_proposal", { proposalId }),
  acceptProjectDocProposal: (proposalId: number) =>
    call<AcceptProjectDocProposalResult>("cmd_accept_project_doc_proposal", { proposalId }),
  rejectProjectDocProposal: (proposalId: number) =>
    call<ProjectDocProposal>("cmd_reject_project_doc_proposal", { proposalId }),

  // Room-Scoped Collaborative Documents (strictly isolated to room until user confirms promotion)
  listRoomDocs: (roomId: string, limit = 100) =>
    call<RoomDoc[]>("cmd_list_room_docs", { roomId, limit }),
  createRoomDoc: (
    roomId: string,
    input: {
      title: string;
      category?: string;
      summary?: string;
      content?: string;
      author_agent_id?: string;
      author_name?: string;
      source_msg_id?: number | null;
      parent_doc_id?: number | null;
      relation?: string;
    }
  ) => call<RoomDoc>("cmd_create_room_doc", { roomId, input }),
  updateRoomDoc: (
    roomId: string,
    docId: number,
    patch: {
      title?: string;
      category?: string;
      summary?: string;
      content?: string;
      author_agent_id?: string;
      author_name?: string;
      parent_doc_id?: number | null;
      relation?: string;
      bump_version?: boolean;
    }
  ) => call<RoomDoc>("cmd_update_room_doc", { roomId, docId, patch }),
  deleteRoomDoc: (roomId: string, docId: number) =>
    call<boolean>("cmd_delete_room_doc", { roomId, docId }),
  promoteRoomDoc: (
    roomId: string,
    docId: number,
    input: {
      workspace_id?: string;
      parent_id?: number | null;
      target_project_doc_id?: number | null;
      title?: string;
      category?: string;
      summary?: string;
      author_name?: string;
    }
  ) => call<PromoteRoomDocResult>("cmd_promote_room_doc", { roomId, docId, input }),
  listRoomDocRevisions: (roomId: string, docId: number) =>
    call<DocRevisionSummary[]>("cmd_list_room_doc_revisions", { roomId, docId }),
  diffRoomDocRevisions: (
    roomId: string,
    docId: number,
    fromVersion: number,
    toVersion: number
  ) =>
    call<DocStructuredDiff>("cmd_diff_room_doc_revisions", {
      roomId,
      docId,
      fromVersion,
      toVersion,
    }),

  // Agents
  listAgents: () => call<Agent[]>("cmd_list_agents"),
  createAgent: (input: Partial<Agent> & { name: string; provider: string }) =>
    call<Agent>("cmd_create_agent", { input }),
  updateAgent: (agentId: string, patch: Partial<Agent>) =>
    call<Agent>("cmd_update_agent", { agentId, patch }),
  deleteAgent: (agentId: string) => call<boolean>("cmd_delete_agent", { agentId }),
  openOrCreateDm: (agentId: string, workspaceId?: string) =>
    call<Room>("cmd_open_or_create_dm", { agentId, workspaceId: workspaceId || null }),
  listOrderEphemeralAgents: (orderId: string) =>
    call<Agent[]>("cmd_list_order_ephemeral_agents", { orderId }),
  promoteEphemeralAgent: (agentId: string, name?: string) =>
    call<Agent>("cmd_promote_ephemeral_agent", { agentId, name: name || null }),
  listAgentTemplates: (locale?: string) =>
    call<AgentIdentityTemplate[]>("cmd_list_agent_templates", { locale: locale || null }),

  // Rooms
  listRooms: () => call<Room[]>("cmd_list_rooms"),
  getRoom: (roomId: string) => call<Room>("cmd_get_room", { roomId }),
  openOrCreateSelfMemo: () => call<Room>("cmd_open_or_create_self_memo"),
  createRoom: (input: Record<string, unknown>) => call<Room>("cmd_create_room", { input }),
  updateRoom: (roomId: string, patch: Record<string, unknown>) =>
    call<Room>("cmd_update_room", { roomId, patch }),
  deleteRoom: (roomId: string) => call<boolean>("cmd_delete_room", { roomId }),
  dissolveRoom: (roomId: string) => call<DissolveRoomResult>("cmd_dissolve_room", { roomId }),
  markRoomRead: (roomId: string, upToMsgId = 0) =>
    call<Room>("cmd_mark_room_read", { roomId, upToMsgId }),
  addRoomMember: (roomId: string, agentId: string) =>
    call<Room>("cmd_add_room_member", { roomId, agentId }),
  removeRoomMember: (roomId: string, agentId: string) =>
    call<Room>("cmd_remove_room_member", { roomId, agentId }),
  setMemberNickname: (roomId: string, agentId: string, nickname: string) =>
    call<Room>("cmd_set_member_nickname", { roomId, agentId, nickname }),
  setRoomRoleLead: (roomId: string, agentId: string) =>
    call<Room>("cmd_set_room_role_lead", { roomId, agentId }),
  concludeRoleHuddle: (roomId: string) =>
    call<Room>("cmd_conclude_role_huddle", { roomId }),
  openPeerReviewHuddle: (roomId: string, msgId: number) =>
    call<Room>("cmd_open_peer_review_huddle", { roomId, msgId }),
  resetMemberSession: (roomId: string, agentId: string) =>
    call<Room>("cmd_reset_member_session", { roomId, agentId }),
  stopRoom: (roomId: string) => call<number>("cmd_stop_room", { roomId }),
  triggerMember: (roomId: string, agentId: string) =>
    call<boolean>("cmd_trigger_member", { roomId, agentId }),
  retryFailedMessage: (roomId: string, msgId: number) =>
    call<boolean>("cmd_retry_failed_message", { roomId, msgId }),

  // Room Memory & Milestones
  listRoomMilestones: (roomId: string) =>
    call<RoomMilestone[]>("cmd_list_room_milestones", { roomId }),
  createRoomMilestone: (roomId: string, input: CreateMilestoneInput) =>
    call<RoomMilestone>("cmd_create_room_milestone", { roomId, input }),
  updateRoomMilestone: (milestoneId: string, input: UpdateMilestoneInput) =>
    call<RoomMilestone>("cmd_update_room_milestone", { milestoneId, input }),
  deleteRoomMilestone: (milestoneId: string) =>
    call<boolean>("cmd_delete_room_milestone", { milestoneId }),

  // Personal Stage Reports & Weekly Rollups
  listRoomJournals: (roomId: string, agentId?: string | null, kind?: string | null) =>
    call<AgentJournal[]>("cmd_list_room_journals", {
      roomId,
      agentId: agentId || null,
      kind: kind || null,
    }),
  generateMemberStageReport: (roomId: string, agentId: string) =>
    call<AgentJournal>("cmd_generate_member_stage_report", { roomId, agentId }),
  generateRoomWeeklyRollup: (roomId: string, agentId?: string | null) =>
    call<AgentJournal[]>("cmd_generate_room_weekly_rollup", {
      roomId,
      agentId: agentId || null,
    }),
  deleteRoomJournal: (journalId: string) =>
    call<boolean>("cmd_delete_room_journal", { journalId }),
  updateRoomJournalDocs: (journalId: string, roomDocIds: number[]) =>
    call<AgentJournal>("cmd_update_room_journal_docs", { journalId, roomDocIds }),
  rolloverMemberSessionWithMemory: (roomId: string, agentId: string) =>
    call<Room>("cmd_rollover_member_session_with_memory", { roomId, agentId }),
  resolveGoalShift: (roomId: string, promptMsgId: number, action: "switch" | "keep") =>
    call<Room>("cmd_resolve_goal_shift", { roomId, promptMsgId, action }),

  // Messages & Topics
  listMessages: (roomId: string, afterId = 0, limit = 200) =>
    call<Message[]>("cmd_list_messages", { roomId, afterId, limit }),
  sendMessage: (
    roomId: string,
    input: {
      content: string;
      attachments?: Attachment[];
      references?: MessageReference[];
      trigger_all?: boolean;
    }
  ) => call<Message>("cmd_send_message", { roomId, input }),
  listRoomTopics: (roomId: string, limit = 24) =>
    call<TopicIndexItem[]>("cmd_list_room_topics", { roomId, limit }),
  getTopicMessages: (roomId: string, topicId: number) =>
    call<Message[]>("cmd_get_topic_messages", { roomId, topicId }),

  // Vault
  listMemories: (scope?: string, agentId?: string) =>
    call<Memory[]>("cmd_list_memories", { scope: scope || null, agentId: agentId || null }),
  createMemory: (input: Record<string, unknown>) => call<Memory>("cmd_create_memory", { input }),
  updateMemory: (memId: string, patch: Record<string, unknown>) =>
    call<Memory>("cmd_update_memory", { memId, patch }),
  reviewMemory: (
    memId: string,
    action: MemoryReviewAction,
    rootWorkspaceId?: string | null
  ) =>
    call<Memory>("cmd_review_memory", {
      memId,
      action,
      rootWorkspaceId: rootWorkspaceId || null,
    }),
  adoptMemoryToSkill: (input: AdoptMemoryToSkillInput) =>
    call<AdoptMemoryToSkillResult>("cmd_adopt_memory_to_skill", { input }),
  deleteMemory: (memId: string) => call<boolean>("cmd_delete_memory", { memId }),
  listSkills: () => call<Skill[]>("cmd_list_skills"),
  createSkill: (input: Record<string, unknown>) => call<Skill>("cmd_create_skill", { input }),
  updateSkill: (skillId: string, patch: Record<string, unknown>) =>
    call<Skill>("cmd_update_skill", { skillId, patch }),
  deleteSkill: (skillId: string) => call<boolean>("cmd_delete_skill", { skillId }),
  listSkillEvolutionDrafts: (opts?: { spaceId?: string | null; status?: string | null }) =>
    call<SkillEvolutionDraft[]>("cmd_list_skill_evolution_drafts", {
      spaceId: opts?.spaceId ?? null,
      status: opts?.status ?? null,
    }),
  previewSkillEvolutionDraft: (draftId: string) =>
    call<SkillDraftDiffPreview>("cmd_preview_skill_evolution_draft", { draftId }),
  adoptSkillEvolutionDraft: (input: AdoptSkillDraftInput) =>
    call<AdoptSkillDraftResult>("cmd_adopt_skill_evolution_draft", { input }),
  dismissSkillEvolutionDraft: (draftId: string) =>
    call<SkillEvolutionDraft>("cmd_dismiss_skill_evolution_draft", { draftId }),
  saveExplicitSkillMethod: (input: ExplicitSkillSaveInput) =>
    call<ExplicitSkillSaveResult>("cmd_save_explicit_skill_method", { input }),

  // Settings & Migration
  getSettings: () => call<AppSettings>("cmd_get_settings"),
  updateSettings: (patch: Partial<AppSettings>) => call<AppSettings>("cmd_update_settings", { patch }),
  applyAdminToAll: () => call<number>("cmd_apply_admin_to_all"),
  setDefaultUserNickname: (nickname: string) =>
    call<SyncDefaultNicknameResult>("cmd_set_default_user_nickname", { nickname }),
  importLegacyData: (sourceDir: string) =>
    call<{ migrated: boolean; source_dir: string; copied_files: number }>("cmd_import_legacy_data", {
      sourceDir,
    }),

  // Harness Importer
  listHarnessSessions: (source = "all", query = "", limit = 100) =>
    call<{ items: HarnessConversation[]; sources: HarnessSourceMeta[] }>("cmd_list_harness_sessions", {
      source,
      query,
      limit,
    }),
  previewHarnessSession: (source: string, sessionId: string, limit = 14) =>
    call<HarnessPreview>("cmd_preview_harness_session", { source, sessionId, limit }),
  importHarnessSession: (input: {
    source: string;
    session_id: string;
    agent_id?: string;
    room_name?: string;
    workspace_id?: string;
    workspace_cwd?: string;
  }) => call<Room>("cmd_import_harness_session", { input }),

  // Native Desktop Files & Folder Picker
  pickFolder: (initialDir?: string, title?: string) =>
    call<{ cancelled: boolean; path: string }>("cmd_pick_folder", {
      initialDir: initialDir || null,
      title: title || null,
    }),
  pickFile: (initialPath?: string, title?: string) =>
    call<{ cancelled: boolean; path: string }>("cmd_pick_file", {
      initialPath: initialPath || null,
      title: title || null,
    }),
  uploadFileBytes: (name: string, base64Data: string, mime?: string) =>
    call<Attachment>("cmd_upload_file_bytes", { name, base64Data, mime: mime || null }),
  uploadFilePath: (sourcePath: string) =>
    call<Attachment>("cmd_upload_file_path", { sourcePath }),
  openLink: (href: string, baseCwd?: string, appTarget?: string) =>
    call<void>("cmd_open_link", {
      href,
      baseCwd: baseCwd || null,
      appTarget: appTarget || null,
    }),
  readLocalFilePreview: (href: string, baseCwd?: string) =>
    call<LocalFilePreview>("cmd_read_local_file_preview", {
      href,
      baseCwd: baseCwd || null,
    }),

  // Local Small Model Runtime & Ollama
  getLocalRuntimeStatus: () => call<LocalRuntimeStatus>("cmd_get_local_runtime_status"),
  testOllama: (baseUrl?: string) =>
    call<OllamaStatus>("cmd_test_ollama", { baseUrl: baseUrl || null }),
  startBuiltinSetup: (modelId?: string, bindAdmin = true) =>
    call<DownloadTaskState>("cmd_start_builtin_setup", {
      modelId: modelId || null,
      bindAdmin,
    }),
  startOllamaPull: (modelName: string, bindAdmin = false) =>
    call<DownloadTaskState>("cmd_start_ollama_pull", { modelName, bindAdmin }),
  cancelLocalDownload: () => call<boolean>("cmd_cancel_local_download"),
  deleteManagedModel: (modelId: string) =>
    call<LocalRuntimeStatus>("cmd_delete_managed_model", { modelId }),
  configureAdmin: (input: {
    provider: string;
    model?: string;
    effort?: string;
    mark_onboarded?: boolean;
  }) => call<AppSettings>("cmd_configure_admin", { input }),
  completeAdminOnboarding: () => call<AppSettings>("cmd_complete_admin_onboarding"),

  // Storage & Scheduled Maintenance
  getStorageReport: () => call<StorageReport>("cmd_get_storage_report"),
  runCleanup: () => call<MaintenanceRunState>("cmd_run_cleanup"),
  getMaintenanceState: () => call<MaintenanceRunState>("cmd_get_maintenance_state"),

  // Desktop App Auto-Updater
  getAppUpdateState: () => call<AppUpdateState>("cmd_get_app_update_state"),
  checkAppUpdate: (silent?: boolean) =>
    call<AppUpdateState>("cmd_check_app_update", silent ? { silent: true } : undefined),
  installAppUpdate: () => call<AppUpdateState>("cmd_install_app_update"),

  // P2 Universal Work Execution Layer
  listWorkOrders: () => call<WorkOrder[]>("cmd_list_work_orders"),
  getWorkOrder: (orderId: string) => call<WorkOrder>("cmd_get_work_order", { orderId }),
  createWorkOrder: (input: CreateWorkOrderInput) =>
    call<WorkOrder>("cmd_create_work_order", { input }),
  updateWorkOrderMeta: (orderId: string, patch: UpdateWorkOrderMetaInput) =>
    call<WorkOrder>("cmd_update_work_order_meta", { orderId, patch }),
  previewWorkRoster: (workspaceId?: string, squadAgentIds?: string[]) =>
    call<WorkRosterSnapshot>("cmd_preview_work_roster", {
      workspaceId: workspaceId || null,
      squadAgentIds: squadAgentIds && squadAgentIds.length > 0 ? squadAgentIds : null,
    }),
  planWorkOrder: (orderId: string) =>
    call<WorkOrder>("cmd_plan_work_order", { orderId }),
  askWorkOrderAgent: (input: AskWorkOrderAgentInput) =>
    call<AskWorkOrderAgentResult>("cmd_ask_work_order_agent", { input }),
  quickLaunchWorkOrder: (input: QuickLaunchWorkOrderInput) =>
    call<WorkOrder>("cmd_quick_launch_work_order", { input }),
  approveWorkOrder: (orderId: string) =>
    call<WorkOrder>("cmd_approve_work_order", { orderId }),
  retryWorkOrderWithMode: (
    orderId: string,
    mode: "blank_sandbox" | "in_place",
    targetSubdir?: string
  ) =>
    call<WorkOrder>("cmd_retry_work_order_with_mode", {
      orderId,
      mode,
      targetSubdir: targetSubdir || null,
    }),
  reworkWorkOrder: (orderId: string, input: ReworkWorkOrderInput) =>
    call<WorkOrder>("cmd_rework_work_order", { orderId, input }),
  appendWorkReviewStage: (orderId: string, agentIds: string[]) =>
    call<WorkOrder>("cmd_append_work_review_stage", { orderId, agentIds }),
  readWorkArtifactPreview: (
    orderId: string,
    unitId: string,
    relativePath: string,
    checkpointId?: string | null
  ) =>
    call<ArtifactPreview>("cmd_read_work_artifact_preview", {
      orderId,
      unitId,
      relativePath,
      checkpointId: checkpointId || null,
    }),
  listCheckpointArtifacts: (checkpointId: string) =>
    call<WorkArtifact[]>("cmd_list_checkpoint_artifacts", { checkpointId }),
  restoreWorkCheckpoint: (orderId: string, unitId: string, checkpointId: string) =>
    call<WorkOrder>("cmd_restore_work_checkpoint", { orderId, unitId, checkpointId }),
  deliverWorkOrder: (orderId: string, input: DeliverWorkOrderInput) =>
    call<WorkDeliveryResult>("cmd_deliver_work_order", { orderId, input }),
  stopWorkOrder: (orderId: string) => call<WorkOrder>("cmd_stop_work_order", { orderId }),
  cancelWorkOrder: (orderId: string, cleanupSandboxes = true) =>
    call<WorkOrder>("cmd_cancel_work_order", { orderId, cleanupSandboxes }),
  deleteWorkOrder: (orderId: string) =>
    call<boolean>("cmd_delete_work_order", { orderId }),
  openWorkExternally: (
    orderId: string,
    unitId: string,
    relativePath?: string | null,
    appTarget = "default"
  ) =>
    call<void>("cmd_open_work_externally", {
      orderId,
      unitId,
      relativePath: relativePath || null,
      appTarget,
    }),
  getWorkSnapshot: (spaceId?: string) =>
    call<WorkSnapshotPayload>("cmd_get_work_snapshot", {
      spaceId: spaceId || null,
    }),
  pauseWorkOrderTree: (orderId: string, mode: "graceful" | "immediate" = "graceful", spaceId?: string) =>
    call<string>("cmd_pause_work_order_tree", {
      orderId,
      mode,
      spaceId: spaceId || null,
    }),
  resumeWorkOrderPause: (orderId: string, pauseId: string, spaceId?: string) =>
    call<string[]>("cmd_resume_work_order_pause", {
      orderId,
      pauseId,
      spaceId: spaceId || null,
    }),
  answerExecutionWait: (
    runId: string,
    waitId: string,
    action: string,
    opts?: { spaceId?: string; feedback?: string; requestId?: string }
  ) =>
    call<{ request_id: string; run_id: string; plan_version: number; revision: number }>(
      "cmd_answer_execution_wait",
      {
        runId,
        waitId,
        action,
        spaceId: opts?.spaceId || null,
        feedback: opts?.feedback || null,
        requestId: opts?.requestId || null,
      }
    ),

  // Runtime Interactive Approval & UserInput Pass-Through
  listPendingInteractions: () =>
    call<RuntimeInteractionRequest[]>("cmd_list_pending_interactions"),
  respondRuntimeInteraction: (requestId: string, response: RuntimeInteractionResponse) =>
    call<boolean>("cmd_respond_runtime_interaction", { requestId, response }),

  // Cloud / Team Server Authentication (Local-Only vs Signed-In Team Interconnection)
  getCloudAuthState: () => call<CloudAuthState>("cmd_get_cloud_auth_state"),
  probeTeamServer: (serverUrl: string) =>
    call<TeamServerHealth>("cmd_probe_team_server", { serverUrl }),
  requestCloudOtp: (input: RequestCloudOtpInput) =>
    call<CloudOtpRequestResponse>("cmd_request_cloud_otp", { input }),
  verifyCloudOtp: (input: VerifyCloudOtpInput) =>
    call<CloudAuthState>("cmd_verify_cloud_otp", { input }),
  refreshCloudSession: () => call<CloudAuthState>("cmd_refresh_cloud_session"),
  updateCloudProfile: (input: UpdateCloudProfileInput) =>
    call<CloudAuthState>("cmd_update_cloud_profile", { input }),
  listCloudSessions: () => call<CloudUserSessionInfo[]>("cmd_list_cloud_sessions"),
  revokeCloudSession: (sessionId: string) =>
    call<CloudAuthState>("cmd_revoke_cloud_session", { sessionId }),
  cloudLogout: () => call<CloudAuthState>("cmd_cloud_logout"),

  // Phase 2: Real Multi-Team CRUD, Invites & Member Directory
  cloudGetTeamSnapshot: () => call<TeamWorkspaceSnapshot>("cmd_cloud_get_team_snapshot"),
  cloudCreateTeam: (input: CreateCloudTeamInput) =>
    call<CloudTeam>("cmd_cloud_create_team", { input }),
  cloudUpdateTeam: (teamId: string, input: UpdateCloudTeamInput) =>
    call<CloudTeam>("cmd_cloud_update_team", { teamId, input }),
  cloudDeleteTeam: (teamId: string) => call<void>("cmd_cloud_delete_team", { teamId }),
  cloudListTeamInvites: (teamId: string) =>
    call<CloudTeamInvite[]>("cmd_cloud_list_team_invites", { teamId }),
  cloudCreateTeamInvite: (teamId: string, input?: CreateCloudInviteInput) =>
    call<CloudTeamInvite>("cmd_cloud_create_team_invite", {
      teamId,
      input: input || {},
    }),
  cloudRevokeTeamInvite: (teamId: string, inviteId: string) =>
    call<void>("cmd_cloud_revoke_team_invite", { teamId, inviteId }),
  cloudJoinTeam: (input: JoinCloudTeamInput) =>
    call<CloudTeam>("cmd_cloud_join_team", { input }),
  cloudListTeamMembers: (teamId: string) =>
    call<CloudTeamMember[]>("cmd_cloud_list_team_members", { teamId }),
  cloudUpdateTeamMemberRole: (
    teamId: string,
    userId: string,
    input: UpdateCloudTeamMemberRoleInput
  ) =>
    call<CloudTeamMember[]>("cmd_cloud_update_team_member_role", {
      teamId,
      userId,
      input,
    }),
  cloudRemoveTeamMember: (teamId: string, userId: string) =>
    call<void>("cmd_cloud_remove_team_member", { teamId, userId }),

  // P1 Plugins & Local MCP Catalog
  listPlugins: (spaceId?: string | null) =>
    call<InstalledPluginView[]>("cmd_list_plugins", { spaceId: spaceId ?? null }),
  importLocalMcpPlugin: (input: ImportLocalMcpInput) =>
    call<InstalledPluginView>("cmd_import_local_mcp_plugin", { input }),
  setSpacePluginEnabled: (
    pluginId: string,
    enabled: boolean,
    opts?: { spaceId?: string | null; configJson?: string | null }
  ) =>
    call<InstalledPluginView>("cmd_set_space_plugin_enabled", {
      spaceId: opts?.spaceId ?? null,
      pluginId,
      enabled,
      configJson: opts?.configJson ?? null,
    }),
  setAgentPluginGrant: (
    agentId: string,
    pluginId: string,
    policy: string,
    spaceId?: string | null
  ) =>
    call<AgentPluginGrantRow>("cmd_set_agent_plugin_grant", {
      spaceId: spaceId ?? null,
      agentId,
      pluginId,
      policy,
    }),
  listAgentPluginGrants: (opts?: { spaceId?: string | null; agentId?: string | null }) =>
    call<AgentPluginGrantRow[]>("cmd_list_agent_plugin_grants", {
      spaceId: opts?.spaceId ?? null,
      agentId: opts?.agentId ?? null,
    }),
  uninstallPlugin: (pluginId: string) =>
    call<boolean>("cmd_uninstall_plugin", { pluginId }),
  getAgentDiscoveryScope: (agentId: string, spaceId?: string | null) =>
    call<AgentDiscoveryScope>("cmd_get_agent_discovery_scope", {
      spaceId: spaceId ?? null,
      agentId,
    }),
  setAgentDiscoveryScope: (input: SetAgentDiscoveryScopeInput) =>
    call<AgentDiscoveryScope>("cmd_set_agent_discovery_scope", { input }),
  discoverCapabilitiesForIntent: (
    agentId: string,
    intent: string,
    opts?: { spaceId?: string | null; topK?: number | null; allowLocalPredictor?: boolean | null }
  ) =>
    call<IntentDiscoveryResult>("cmd_discover_capabilities_for_intent", {
      spaceId: opts?.spaceId ?? null,
      agentId,
      intent,
      topK: opts?.topK ?? null,
      allowLocalPredictor: opts?.allowLocalPredictor ?? null,
    }),
  listPluginRuntimeStatus: (spaceId?: string | null) =>
    call<PluginRuntimeStatus[]>("cmd_list_plugin_runtime_status", {
      spaceId: spaceId ?? null,
    }),
  stopPluginRuntime: (pluginId: string, spaceId?: string | null) =>
    call<number>("cmd_stop_plugin_runtime", {
      spaceId: spaceId ?? null,
      pluginId,
    }),
  invokePluginGateway: (input: GatewayInvokeRequest) =>
    call<GatewayInvocationResponse>("cmd_invoke_plugin_gateway", { input }),
  getPluginOperation: (operationId: string, spaceId?: string | null) =>
    call<PluginOperationRecord | null>("cmd_get_plugin_operation", {
      spaceId: spaceId ?? null,
      operationId,
    }),
  listPluginOperations: (opts?: { spaceId?: string | null; status?: string | null }) =>
    call<PluginOperationRecord[]>("cmd_list_plugin_operations", {
      spaceId: opts?.spaceId ?? null,
      status: opts?.status ?? null,
    }),
  cancelPluginOperation: (operationId: string, spaceId?: string | null) =>
    call<PluginOperationRecord>("cmd_cancel_plugin_operation", {
      spaceId: spaceId ?? null,
      operationId,
    }),
  reconcilePluginOperation: (operationId: string, spaceId?: string | null) =>
    call<PluginOperationRecord>("cmd_reconcile_plugin_operation", {
      spaceId: spaceId ?? null,
      operationId,
    }),
  diagnosePluginConnection: (pluginId: string, spaceId?: string | null) =>
    call<PluginConnectionDiagnostic>("cmd_diagnose_plugin_connection", {
      spaceId: spaceId ?? null,
      pluginId,
    }),
  reconnectPlugin: (pluginId: string, spaceId?: string | null) =>
    call<PluginConnectionDiagnostic>("cmd_reconnect_plugin", {
      spaceId: spaceId ?? null,
      pluginId,
    }),
  getSpaceGrantRevision: (spaceId?: string | null) =>
    call<number>("cmd_get_space_grant_revision", {
      spaceId: spaceId ?? null,
    }),
  uninstallPluginSafe: (pluginId: string, removeUnusedAutoDeps = false) =>
    call<UninstallPluginResult>("cmd_uninstall_plugin_safe", {
      pluginId,
      removeUnusedAutoDeps,
    }),
  rollbackPluginUpgrade: (pluginId: string) =>
    call<unknown>("cmd_rollback_plugin_upgrade", { pluginId }),
  // P5 Marketplace Static Index, Dependency Preview, One-Click Install & Upgrade
  listMarketplaceCatalog: (spaceId?: string | null, indexUrl?: string | null) =>
    call<MarketplaceCatalogView>("cmd_list_marketplace_catalog", {
      spaceId: spaceId ?? null,
      indexUrl: indexUrl ?? null,
    }),
  syncMarketplaceIndex: (spaceId?: string | null, indexUrl?: string | null) =>
    call<MarketplaceCatalogView>("cmd_sync_marketplace_index", {
      spaceId: spaceId ?? null,
      indexUrl: indexUrl ?? null,
    }),
  previewMarketplaceInstall: (
    pluginId: string,
    opts?: { version?: string | null; indexUrl?: string | null }
  ) =>
    call<DependencyResolutionPlan>("cmd_preview_marketplace_install", {
      pluginId,
      version: opts?.version ?? null,
      indexUrl: opts?.indexUrl ?? null,
    }),
  installFromMarketplace: (
    pluginId: string,
    opts?: { spaceId?: string | null; version?: string | null; indexUrl?: string | null }
  ) =>
    call<InstallWithDepsResult>("cmd_install_from_marketplace", {
      spaceId: opts?.spaceId ?? null,
      pluginId,
      version: opts?.version ?? null,
      indexUrl: opts?.indexUrl ?? null,
    }),
  inspectMarketplaceUpgrade: (
    pluginId: string,
    opts?: { version?: string | null; indexUrl?: string | null }
  ) =>
    call<PluginUpgradeImpactReport>("cmd_inspect_marketplace_upgrade", {
      pluginId,
      version: opts?.version ?? null,
      indexUrl: opts?.indexUrl ?? null,
    }),
  upgradeFromMarketplace: (
    pluginId: string,
    opts?: {
      spaceId?: string | null;
      version?: string | null;
      indexUrl?: string | null;
      allowBreakingOverride?: boolean;
    }
  ) =>
    call<UpgradeExecutionResult>("cmd_upgrade_from_marketplace", {
      spaceId: opts?.spaceId ?? null,
      pluginId,
      version: opts?.version ?? null,
      indexUrl: opts?.indexUrl ?? null,
      allowBreakingOverride: opts?.allowBreakingOverride ?? false,
    }),

  // P3/P4 Workflows & Local Cron Schedules
  listWorkflows: (spaceId?: string | null) =>
    call<WorkflowDefinition[]>("cmd_list_workflows", { spaceId: spaceId ?? null }),
  saveWorkflow: (workflow: WorkflowDefinition, expectedDefinitionVersion?: number | null) =>
    call<WorkflowDefinition>("cmd_save_workflow", {
      workflow,
      expectedDefinitionVersion: expectedDefinitionVersion ?? null,
    }),
  applyWorkflowNlPatch: (
    input: import("../types/domain/automation").ApplyWorkflowNlPatchInput
  ) =>
    call<import("../types/domain/automation").ApplyWorkflowNlPatchResult>(
      "cmd_apply_workflow_nl_patch",
      { input }
    ),
  publishWorkflow: (workflowId: string, spaceId?: string | null) =>
    call<WorkflowDefinition>("cmd_publish_workflow", {
      spaceId: spaceId ?? null,
      workflowId,
    }),
  deleteWorkflow: (workflowId: string, spaceId?: string | null) =>
    call<boolean>("cmd_delete_workflow", { spaceId: spaceId ?? null, workflowId }),
  previewWorkflowPlan: (input: {
    spaceId?: string | null;
    workflowId: string;
    partial?: PartialRunSelection | null;
    initialInput?: string | null;
  }) =>
    call<import("../types/domain/automation").WorkflowPlanPreview>(
      "cmd_preview_workflow_plan",
      { input }
    ),
  startWorkflowRun: (input: {
    spaceId?: string | null;
    workflowId: string;
    triggerLabel?: string | null;
    partial?: PartialRunSelection | null;
    initialInput?: string | null;
  }) => call<WorkflowRun>("cmd_start_workflow_run", { input }),
  listWorkflowRuns: (spaceId?: string | null) =>
    call<WorkflowRun[]>("cmd_list_workflow_runs", { spaceId: spaceId ?? null }),
  getWorkflowRun: (runId: string, spaceId?: string | null) =>
    call<WorkflowRun | null>("cmd_get_workflow_run", {
      spaceId: spaceId ?? null,
      runId,
    }),
  submitWorkflowConfirm: (
    runId: string,
    payload: {
      waitId?: string;
      materialSetId?: string;
      expectedRevision?: number;
      decision?: "approve" | "reject" | "rework";
      reworkTargetNodeIds?: string[];
      draftTitle: string;
      draftBody: string;
      actions: WorkflowRunConfirmAction[];
    },
    spaceId?: string | null
  ) =>
    call<WorkflowRun>("cmd_submit_workflow_confirm", {
      spaceId: spaceId ?? null,
      runId,
      payload,
    }),
  analyzeWorkflowBindings: (workflowId: string, spaceId?: string | null) =>
    call<Record<string, unknown>>("cmd_analyze_workflow_bindings", {
      spaceId: spaceId ?? null,
      workflowId,
    }),
  inspectHybridRecovery: (runId: string, spaceId?: string | null) =>
    call<Record<string, unknown>>("cmd_inspect_hybrid_recovery", {
      spaceId: spaceId ?? null,
      runId,
    }),
  listWorkflowRunArtifacts: (runId: string, spaceId?: string | null) =>
    call<import("../types/domain/automation").WorkflowArtifactRecord[]>(
      "cmd_list_workflow_run_artifacts",
      { spaceId: spaceId ?? null, runId }
    ),
  getWorkflowRecoveryBudget: (rootRunId: string, spaceId?: string | null) =>
    call<import("../types/domain/automation").WorkflowRecoveryBudgetStatus>(
      "cmd_get_workflow_recovery_budget",
      { spaceId: spaceId ?? null, rootRunId }
    ),
  grantWorkflowRecoveryRounds: (
    rootRunId: string,
    requestId: string,
    extraRounds: number,
    spaceId?: string | null
  ) =>
    call<import("../types/domain/automation").WorkflowRecoveryBudgetStatus>(
      "cmd_grant_workflow_recovery_rounds",
      { spaceId: spaceId ?? null, rootRunId, requestId, extraRounds }
    ),
  resumeWorkflowRun: (runId: string, spaceId?: string | null) =>
    call<WorkflowRun>("cmd_resume_workflow_run", { spaceId: spaceId ?? null, runId }),
  cancelWorkflowRun: (runId: string, spaceId?: string | null) =>
    call<WorkflowRun>("cmd_cancel_workflow_run", { spaceId: spaceId ?? null, runId }),
  discardWorkflowRun: (runId: string, spaceId?: string | null) =>
    call<boolean>("cmd_discard_workflow_run", { spaceId: spaceId ?? null, runId }),
  listSchedules: (spaceId?: string | null) =>
    call<ScheduleRule[]>("cmd_list_schedules", { spaceId: spaceId ?? null }),
  saveSchedule: (input: Record<string, unknown>) =>
    call<ScheduleRule>("cmd_save_schedule", { input }),
  toggleSchedule: (scheduleId: string, enabled: boolean, spaceId?: string | null) =>
    call<ScheduleRule>("cmd_toggle_schedule", {
      spaceId: spaceId ?? null,
      scheduleId,
      enabled,
    }),
  deleteSchedule: (scheduleId: string, spaceId?: string | null) =>
    call<boolean>("cmd_delete_schedule", { spaceId: spaceId ?? null, scheduleId }),
  triggerScheduleOnce: (
    scheduleId: string,
    opts?: { spaceId?: string | null; isCatchUp?: boolean }
  ) =>
    call<{
      schedule: ScheduleRule;
      workflowRunId?: string | null;
      targetOrderId?: string | null;
      targetTurnId?: string | null;
      replySummary?: string | null;
      message: string;
    }>(
      "cmd_trigger_schedule_once",
      {
        spaceId: opts?.spaceId ?? null,
        scheduleId,
        isCatchUp: opts?.isCatchUp ?? false,
      }
    ),
  cloneWorkflow: (input: Record<string, unknown>) =>
    call<{ workflow: WorkflowDefinition; isCrossSpace: boolean; unboundAccountPlugins: string[] }>(
      "cmd_clone_workflow",
      { input }
    ),
  listWorkflowDrafts: (spaceId?: string | null, status?: string | null) =>
    call<import("../types/domain/automation").AiWorkflowDraft[]>("cmd_list_workflow_drafts", {
      spaceId: spaceId ?? null,
      status: status ?? "pending",
    }),
  adoptWorkflowDraft: (input: {
    spaceId?: string | null;
    draftId: string;
    adoptionRequestId?: string;
  }) =>
    call<{ workflow: WorkflowDefinition; newlyAdopted: boolean }>("cmd_adopt_workflow_draft", {
      input,
    }),
  dismissWorkflowDraft: (draftId: string, spaceId?: string | null) =>
    call<unknown>("cmd_dismiss_workflow_draft", { spaceId: spaceId ?? null, draftId }),
};
