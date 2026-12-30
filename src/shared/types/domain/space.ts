import type { Memory, Room } from "@/shared/types/domain/chat";
import type { RuntimeInteractionRequest, WorkOrder } from "@/shared/types/domain/work";
import type { ProjectDoc, ProjectDocProposal, Workspace } from "@/shared/types/domain/workspace";

export const DEFAULT_SPACE_ID = "space_default";

export interface Space {
  id: string;
  name: string;
  icon: string;
  color: string;
  description: string;
  is_default: boolean;
  sort_order: number;
  created_at: number;
  updated_at: number;
}

export interface SpaceSummary {
  space_id: string;
  project_count: number;
  room_count: number;
  work_order_count: number;
  doc_count: number;
  unread_count: number;
  active_work_count: number;
}

export interface CreateSpaceInput {
  name: string;
  icon?: string;
  color?: string;
  description?: string;
  default_cwd?: string;
}

export interface UpdateSpaceInput {
  name?: string;
  icon?: string;
  color?: string;
  description?: string;
}

export interface SpaceSnapshot {
  active_space_id: string;
  spaces: Space[];
  space_summaries: SpaceSummary[];
  workspaces: Workspace[];
  rooms: Room[];
  project_docs: ProjectDoc[];
  project_doc_proposals: ProjectDocProposal[];
  memories: Memory[];
  work_orders: WorkOrder[];
  pending_interactions: RuntimeInteractionRequest[];
}
