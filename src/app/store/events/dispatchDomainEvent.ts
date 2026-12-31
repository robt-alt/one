import { handleChatDomainEvent } from "@/app/store/events/chatEvents";
import { handlePlatformDomainEvent } from "@/app/store/events/platformEvents";
import { handleWorkDomainEvent } from "@/app/store/events/workEvents";
import type { StoreGet, StoreSet } from "@/app/store/types";
import type { DomainEventPayload } from "@/shared/types/domain";

export async function dispatchDomainEvent(
  payload: DomainEventPayload,
  set: StoreSet,
  get: StoreGet
): Promise<void> {
  switch (payload.event) {
    case "rooms_changed":
    case "room_updated":
    case "room_read":
    case "room_memory_changed":
    case "message_created":
    case "message_updated":
    case "agent_status":
    case "agent_stream":
    case "admin_status":
      handleChatDomainEvent(payload, set, get);
      return;

    case "work_orders_changed":
    case "work_order_updated":
    case "work_unit_progress":
    case "runtime_interaction_opened":
    case "runtime_interaction_resolved":
      handleWorkDomainEvent(payload, set, get);
      return;

    case "agents_changed":
    case "spaces_changed":
    case "workspaces_changed":
    case "project_docs_changed":
    case "project_doc_proposals_changed":
    case "room_docs_changed":
    case "settings_changed":
    case "memories_changed":
    case "skills_changed":
    case "local_runtime_progress":
    case "provider_install_progress":
    case "maintenance_progress":
    case "app_update_progress":
    case "remote_tunnel_status":
    case "remote_nodes_changed":
    case "remote_edge_status":
    case "cloud_auth_changed":
      await handlePlatformDomainEvent(payload, set, get);
      return;

    case "resync_required":
      return;
  }
}
