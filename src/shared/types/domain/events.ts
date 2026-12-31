import type { Agent, Message, Room } from "@/shared/types/domain/chat";
import type {
  AppSettings,
  AppUpdateState,
  CloudAuthState,
  DownloadTaskState,
  MaintenanceRunState,
  RemoteEdgeWorkerStatus,
  RemoteNodeInfo,
  RemoteTunnelStatus,
} from "@/shared/types/domain/platform";
import type { ProviderInstallState } from "@/shared/types/domain/providers";
import type { Space, SpaceSummary } from "@/shared/types/domain/space";
import type {
  ExecutionStep,
  LiveWorkUnitProgress,
  RuntimeInteractionRequest,
  WorkOrder,
} from "@/shared/types/domain/work";
import type {
  ProjectDoc,
  ProjectDocProposal,
  RoomDoc,
  Workspace,
} from "@/shared/types/domain/workspace";

export type DomainEventPayload =
  | { event: "agents_changed"; data: { agents: Agent[] } }
  | { event: "rooms_changed"; data: { rooms: Room[] } }
  | { event: "room_updated"; data: { room: Room } }
  | { event: "room_read"; data: { room_id: string; last_read_msg_id: number; unread_count: number } }
  | { event: "room_memory_changed"; data: { room_id: string } }
  | { event: "message_created"; data: { message: Message } }
  | { event: "message_updated"; data: { message: Message } }
  | {
      event: "agent_status";
      data: {
        room_id: string;
        agent_id: string;
        agent_name: string;
        avatar_emoji: string;
        avatar_color: string;
        status: string;
        trace_id?: number;
        parent_msg_id?: number;
        hop?: number;
        replace_msg_id?: number;
        triggered_by_name?: string;
        session_id?: string;
        error?: string;
        status_code?: string;
        status_params?: Record<string, unknown>;
      };
    }
  | {
      event: "agent_stream";
      data: {
        room_id: string;
        agent_id: string;
        trace_id?: number;
        hop?: number;
        text: string;
        thinking?: string;
        activity?: string;
        step_update?: ExecutionStep | null;
      };
    }
  | {
      event: "admin_status";
      data: {
        room_id: string;
        trace_id: number;
        hop: number;
        status: string;
        agent_name: string;
        avatar_emoji: string;
        avatar_color: string;
      };
    }
  | { event: "memories_changed"; data: Record<string, never> }
  | { event: "skills_changed"; data: Record<string, never> }
  | { event: "settings_changed"; data: { settings: AppSettings } }
  | { event: "spaces_changed"; data: { spaces: Space[]; space_summaries: SpaceSummary[] } }
  | { event: "workspaces_changed"; data: { workspaces: Workspace[] } }
  | { event: "project_docs_changed"; data: { docs: ProjectDoc[] } }
  | { event: "project_doc_proposals_changed"; data: { proposals: ProjectDocProposal[] } }
  | { event: "room_docs_changed"; data: { room_id: string; docs: RoomDoc[] } }
  | { event: "local_runtime_progress"; data: { download: DownloadTaskState } }
  | { event: "provider_install_progress"; data: { state: ProviderInstallState } }
  | { event: "maintenance_progress"; data: { state: MaintenanceRunState } }
  | { event: "app_update_progress"; data: { state: AppUpdateState } }
  | { event: "work_orders_changed"; data: { orders: WorkOrder[] } }
  | { event: "work_order_updated"; data: { order: WorkOrder } }
  | { event: "work_unit_progress"; data: LiveWorkUnitProgress }
  | { event: "runtime_interaction_opened"; data: { interaction: RuntimeInteractionRequest } }
  | { event: "runtime_interaction_resolved"; data: { request_id: string; decision: string } }
  | { event: "remote_tunnel_status"; data: { status: RemoteTunnelStatus } }
  | { event: "remote_nodes_changed"; data: { nodes: RemoteNodeInfo[] } }
  | { event: "remote_edge_status"; data: { status: RemoteEdgeWorkerStatus } }
  | { event: "cloud_auth_changed"; data: { auth: CloudAuthState } }
  | { event: "resync_required"; data: { space_id: string; reason: string } };
