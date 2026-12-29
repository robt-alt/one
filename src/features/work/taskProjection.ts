import type { DraftStage } from "@/features/work/pipelinePlanner";
import type {
  Agent,
  ApprovalPolicy,
  IsolationMode,
  Room,
  RuntimeInteractionRequest,
  WorkOrder,
  Workspace,
} from "@/shared/types/domain";
import { countOrderArtifacts } from "@/shared/utils/workOrder";
import { buildWorkspacePathMap } from "@/shared/utils/workspaceTree";

/**
 * Six canonical task lifecycle states:
 * - `draft`:    created locally, not yet started
 * - `queued`:   waiting for predecessor / queued to start
 * - `needs_me`: requires my decision (approvals, questions, gates, delivery confirmation)
 * - `running`:  actively executing
 * - `blocked`:  waiting on someone else's decision / external review / failure blocker
 * - `done`:     completed / delivered / archived
 */
export type TaskColumnKey =
  | "draft"
  | "queued"
  | "needs_me"
  | "running"
  | "blocked"
  | "done";

export type TaskUrgencyTone = "blocked" | "attention" | "ready" | "active" | "queued" | "done";
export type TaskDuePreset = "none" | "today" | "tomorrow" | "week";
export type TaskUrgencyLevel = "normal" | "urgent" | "relaxed";
export type TaskExecutionLead = "chief_auto" | "manual";
export type TaskDraftSource = "rule" | "chief_model" | "local_predict";

export interface TaskContractItem {
  id: string;
  kind: "goal" | "accept" | "gap";
  text: string;
  defaultHint?: string;
}

/**
 * Decoupled draft contract passed between Step 1 (`01-F` raw natural-language input)
 * and Step 2 (`01-G` structured contract & horizontal role flow).
 * Designed so Phase 2 local small-model pre-splitting can feed the exact same draft shape.
 */
export interface TaskDraft {
  rawInput: string;
  title: string;
  workspaceId: string;
  duePreset: TaskDuePreset;
  urgencyLevel?: TaskUrgencyLevel;
  executionLead?: TaskExecutionLead;
  squadId?: string;
  designatedMemberIds?: string[];
  designatedAgentIds?: string[];
  contractItems?: TaskContractItem[];
  selectedDocIds: number[];
  stages: DraftStage[];
  isolation: IsolationMode;
  policy: ApprovalPolicy;
  draftSource: TaskDraftSource;
}

export interface SavedTaskDraft {
  id: string;
  draft: TaskDraft;
  sourceRoomId?: string;
  sourceMsgId?: number | null;
  createdAt: number;
  updatedAt: number;
}

export interface ProjectedDraftCard {
  id: string;
  saved: SavedTaskDraft;
  workspaceId: string;
  workspaceName: string;
  totalStages: number;
  totalUnits: number;
  firstStageTitle: string;
  assignees: Agent[];
}

export interface ProjectedTaskCard {
  order: WorkOrder;
  column: Exclude<TaskColumnKey, "draft">;
  urgency: TaskUrgencyTone;
  workspaceId: string;
  workspaceName: string;
  sourceRoomName: string | null;
  isSourceRoomDissolved: boolean;
  pendingCount: number;
  artifactCount: number;
  completedStages: number;
  totalStages: number;
  completedUnits: number;
  totalUnits: number;
  assignees: Agent[];
  activeStageTitle: string;
  priorityScore: number;
}

export interface TaskProjectionSummary {
  drafts: ProjectedDraftCard[];
  cards: ProjectedTaskCard[];
  byColumn: Record<Exclude<TaskColumnKey, "draft">, ProjectedTaskCard[]>;
  urgentDirect: ProjectedTaskCard[];
  countsByWorkspace: Map<string, number>;
}

export function deriveTaskTitleFromRawInput(raw: string, fallback: string): string {
  const firstLine = raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find(Boolean);
  if (!firstLine) return fallback;
  const cleaned = firstLine
    .replace(/^[#>*\-\d.、\s]+/, "")
    .replace(/[。！？?!]+$/, "")
    .trim();
  if (!cleaned) return fallback;
  return cleaned.length > 34 ? `${cleaned.slice(0, 34)}…` : cleaned;
}

/**
 * Rule-based Step 1 -> Step 2 contract extractor (clean fallback before Phase 2 LLM/small-model
 * pre-splitting plugs into the exact same `TaskContractItem[]` slot).
 */
export function deriveTaskContractFromRawInput(
  raw: string,
  labels: { defaultAccept: string; gapTitle: string; gapHint: string }
): TaskContractItem[] {
  const segments = raw
    .split(/[\r\n。！？?!]+/)
    .map((s) => s.replace(/^[#>*\-\d.、\s]+/, "").trim())
    .filter((s) => s.length >= 2);

  const items: TaskContractItem[] = [];
  const acceptRe = /(验收|测试|走查|用例|确保|通过|检查|verify|test|accept|check|qa)/i;

  const goalLines: string[] = [];
  const acceptLines: string[] = [];

  for (const seg of segments) {
    if (acceptRe.test(seg) && goalLines.length > 0) {
      acceptLines.push(seg);
    } else if (goalLines.length === 0) {
      goalLines.push(seg);
    } else if (acceptLines.length === 0) {
      acceptLines.push(seg);
    } else {
      goalLines.push(seg);
    }
  }

  if (goalLines.length > 0) {
    items.push({
      id: "c_goal_1",
      kind: "goal",
      text: goalLines.slice(0, 2).join("；"),
    });
  }

  if (acceptLines.length > 0) {
    items.push({
      id: "c_accept_1",
      kind: "accept",
      text: acceptLines.slice(0, 2).join("；"),
    });
  } else if (goalLines.length > 0) {
    items.push({
      id: "c_accept_default",
      kind: "accept",
      text: labels.defaultAccept,
    });
  }

  if (raw.trim().length < 28 && acceptLines.length === 0) {
    items.push({
      id: "c_gap_1",
      kind: "gap",
      text: labels.gapTitle,
      defaultHint: labels.gapHint,
    });
  }

  return items;
}

export function classifyWorkOrderColumn(
  order: WorkOrder,
  pendingCount: number,
  isSourceRoomDissolved: boolean
): Exclude<TaskColumnKey, "draft"> {
  if (isSourceRoomDissolved || order.status === "delivered" || order.status === "cancelled") {
    return "done";
  }
  // 待回应：需要我抉择（权限审批/提问、阶段门禁、待验收交付）
  if (
    pendingCount > 0 ||
    order.status === "awaiting_stage_gate" ||
    order.status === "ready_to_deliver"
  ) {
    return "needs_me";
  }
  // 已阻塞：需要别人抉择（待审阅/返工）或异常阻塞
  if (
    order.status === "failed" ||
    order.status === "awaiting_review" ||
    order.status === "awaiting_rework"
  ) {
    return "blocked";
  }
  // 待执行：已创建排队待启动，或前置/暂停尚未轮到执行
  if (order.status === "pending_approval" || order.status === "paused") {
    return "queued";
  }
  return "running";
}

function classifyUrgency(
  order: WorkOrder,
  column: Exclude<TaskColumnKey, "draft">,
  pendingCount: number
): { urgency: TaskUrgencyTone; priorityScore: number } {
  if (column === "done") {
    return { urgency: "done", priorityScore: 0 };
  }
  if (order.status === "failed") {
    return { urgency: "blocked", priorityScore: 100 };
  }
  if (pendingCount > 0 || order.status === "awaiting_stage_gate") {
    return { urgency: "attention", priorityScore: 95 };
  }
  if (order.status === "ready_to_deliver") {
    return { urgency: "ready", priorityScore: 85 };
  }
  if (order.status === "awaiting_rework" || order.status === "awaiting_review") {
    return { urgency: "blocked", priorityScore: 75 };
  }
  if (order.status === "running") {
    return { urgency: "active", priorityScore: 55 };
  }
  return { urgency: "queued", priorityScore: 35 };
}

/**
 * Projects saved drafts + `WorkOrder[]` + `Room[]` + `RuntimeInteractionRequest[]`
 * into the canonical 6-state One Task workbench (`草稿 / 待执行 / 待回应 / 执行中 / 已阻塞 / 已完成`).
 */
export function buildTaskProjection(params: {
  taskDrafts?: SavedTaskDraft[];
  workOrders: WorkOrder[];
  rooms: Room[];
  workspaces: Workspace[];
  agents: Agent[];
  pendingInteractions: RuntimeInteractionRequest[];
  defaultWorkspaceLabel: string;
}): TaskProjectionSummary {
  const {
    taskDrafts = [],
    workOrders,
    rooms,
    workspaces,
    agents,
    pendingInteractions,
    defaultWorkspaceLabel,
  } = params;

  const roomById = new Map(rooms.map((r) => [r.id, r]));
  const agentById = new Map(agents.map((a) => [a.id, a]));
  const wsPathById = buildWorkspacePathMap(workspaces);
  const rootWsById = new Map<string, Workspace>();
  const wsById = new Map(workspaces.map((w) => [w.id, w]));

  const resolveRootId = (wsId: string): string => {
    let cur = wsById.get(wsId);
    const seen = new Set<string>();
    while (cur && cur.parent_id && !seen.has(cur.id)) {
      seen.add(cur.id);
      const parent = wsById.get(cur.parent_id);
      if (!parent) break;
      cur = parent;
    }
    return cur?.id || wsId;
  };
  for (const ws of workspaces) {
    if (!ws.parent_id) rootWsById.set(ws.id, ws);
  }

  const pendingByOrder = new Map<string, number>();
  for (const item of pendingInteractions) {
    if (item.order_id) {
      pendingByOrder.set(item.order_id, (pendingByOrder.get(item.order_id) || 0) + 1);
    }
  }

  const byColumn: Record<Exclude<TaskColumnKey, "draft">, ProjectedTaskCard[]> = {
    queued: [],
    needs_me: [],
    running: [],
    blocked: [],
    done: [],
  };
  const countsByWorkspace = new Map<string, number>();

  const drafts: ProjectedDraftCard[] = [...taskDrafts]
    .sort((a, b) => b.updatedAt - a.updatedAt)
    .map((saved) => {
      const rawWsId = saved.draft.workspaceId || "";
      const rootId = rawWsId ? resolveRootId(rawWsId) : "";
      const workspaceName =
        (rawWsId && wsPathById.get(rawWsId)) ||
        (rootId && rootWsById.get(rootId)?.name) ||
        defaultWorkspaceLabel;

      const assigneeIds = new Set<string>();
      const assignees: Agent[] = [];
      let totalUnits = 0;
      for (const st of saved.draft.stages) {
        for (const u of st.units) {
          totalUnits += 1;
          if (u.agentId && !assigneeIds.has(u.agentId)) {
            assigneeIds.add(u.agentId);
            const ag = agentById.get(u.agentId);
            if (ag) assignees.push(ag);
          }
        }
      }

      const wsKey = rootId || rawWsId;
      if (wsKey) {
        countsByWorkspace.set(wsKey, (countsByWorkspace.get(wsKey) || 0) + 1);
      }

      return {
        id: saved.id,
        saved,
        workspaceId: wsKey,
        workspaceName,
        totalStages: saved.draft.stages.length,
        totalUnits,
        firstStageTitle: saved.draft.stages[0]?.title || "",
        assignees,
      };
    });

  const cards: ProjectedTaskCard[] = [];

  for (const order of workOrders) {
    const sourceRoom = order.source_room_id ? roomById.get(order.source_room_id) || null : null;
    const isSourceRoomDissolved = Boolean(sourceRoom?.dissolved_at);
    const pendingCount = pendingByOrder.get(order.id) || 0;
    const column = classifyWorkOrderColumn(order, pendingCount, isSourceRoomDissolved);
    const { urgency, priorityScore } = classifyUrgency(order, column, pendingCount);

    const rawWsId = sourceRoom?.workspace_id || order.root_workspace_id || "";
    const rootId = rawWsId ? resolveRootId(rawWsId) : "";
    const workspaceName =
      (rawWsId && wsPathById.get(rawWsId)) ||
      (rootId && rootWsById.get(rootId)?.name) ||
      defaultWorkspaceLabel;

    let completedStages = 0;
    let completedUnits = 0;
    let totalUnits = 0;
    const assigneeIds = new Set<string>();
    const assignees: Agent[] = [];

    for (const st of order.stages) {
      if (st.status === "completed") completedStages += 1;
      for (const u of st.units) {
        totalUnits += 1;
        if (u.status === "completed" || u.status === "delivered") {
          completedUnits += 1;
        }
        if (u.agent_id && !assigneeIds.has(u.agent_id)) {
          assigneeIds.add(u.agent_id);
          const ag = agentById.get(u.agent_id);
          if (ag) assignees.push(ag);
        }
      }
    }

    const activeStage =
      order.stages[
        Math.min(Math.max(0, order.current_stage_index), Math.max(0, order.stages.length - 1))
      ] || order.stages[0];

    const card: ProjectedTaskCard = {
      order,
      column,
      urgency,
      workspaceId: rootId || rawWsId,
      workspaceName,
      sourceRoomName: sourceRoom?.name || null,
      isSourceRoomDissolved,
      pendingCount,
      artifactCount: countOrderArtifacts(order),
      completedStages,
      totalStages: order.stages.length,
      completedUnits,
      totalUnits,
      assignees,
      activeStageTitle: activeStage?.title || "",
      priorityScore,
    };

    cards.push(card);
    byColumn[column].push(card);

    if (column !== "done" && card.workspaceId) {
      countsByWorkspace.set(card.workspaceId, (countsByWorkspace.get(card.workspaceId) || 0) + 1);
    }
  }

  for (const key of ["queued", "needs_me", "running", "blocked", "done"] as const) {
    byColumn[key].sort(
      (a, b) =>
        b.priorityScore - a.priorityScore ||
        (b.order.updated_at || b.order.created_at) - (a.order.updated_at || a.order.created_at)
    );
  }

  const urgentDirect = [...byColumn.needs_me, ...byColumn.blocked]
    .sort(
      (a, b) =>
        b.priorityScore - a.priorityScore ||
        (b.order.updated_at || b.order.created_at) - (a.order.updated_at || a.order.created_at)
    )
    .slice(0, 3);

  return {
    drafts,
    cards,
    byColumn,
    urgentDirect,
    countsByWorkspace,
  };
}
