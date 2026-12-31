import type { DraftStage } from "@/features/work/pipelinePlanner";
import type {
  Agent,
  ApprovalPolicy,
  HumanMember,
  IsolationMode,
  Room,
  RuntimeInteractionRequest,
  WorkOrder,
  WorkPlanState,
  Workspace,
} from "@/shared/types/domain";
import {
  countOrderArtifacts,
  isAwaitingStageGateAction,
  isReadyToDeliverWorkOrder,
  needsHumanDecisionOnOrder,
} from "@/shared/utils/workOrder";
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
export type TaskExecutionMode =
  | "chief_auto"
  | "squad"
  | "single_agent"
  | "borrow_offer"
  | "human_member";
export type TaskDraftSource = "rule" | "chief_model" | "local_predict";

export interface TaskContractItem {
  id: string;
  kind: "goal" | "accept" | "gap";
  text: string;
  defaultHint?: string;
}

export interface TaskDynamicSpawnSpec {
  id: string;
  name: string;
  roleKey: string;
  specialty: string;
  targetSubdir?: string;
  provider?: string;
  ephemeralAgentId?: string;
  promotedAgentId?: string;
}

export interface TaskAlignmentItem {
  id: string;
  title: string;
  summary: string;
  status: "confirmed" | "pending";
  confirmedBy?: string;
  pendingOwner?: string;
  evidenceRef?: string;
}

export interface TaskDiscussionNote {
  id: string;
  authorName: string;
  authorRole?: string;
  authorAvatarText?: string;
  authorAgentId?: string;
  mode: "participants" | "chief" | "dispatch_agent";
  content: string;
  evidenceRef?: string;
  createdAt: number;
  confirmed?: boolean;
}

export interface TaskChildRollup {
  childOrderId: string;
  childTitle: string;
  status: string;
  summary: string;
  artifactCount: number;
  deliveredAt: number;
}

export interface TaskQuestionCard {
  id: string;
  code: string;
  title: string;
  originalProblem: string;
  initiatorName: string;
  deadlineLabel?: string;
  understood: boolean;
  agreed: boolean;
  decided: boolean;
  alignmentItems: TaskAlignmentItem[];
  discussions: TaskDiscussionNote[];
  createdAt: number;
}

export interface TaskOrderMeta {
  orderId: string;
  parentOrderId?: string | null;
  dependsOnOrderIds?: string[];
  rawInput?: string;
  duePreset?: TaskDuePreset;
  expectedTimeLabel?: string;
  promisedTimeLabel?: string;
  urgencyLevel?: TaskUrgencyLevel;
  humanOwnerMemberId?: string;
  humanOwnerName?: string;
  designatedMemberIds?: string[];
  squadId?: string;
  squadAgentIds?: string[];
  planDraft?: WorkPlanState;
  contractItems?: TaskContractItem[];
  dynamicSpawns?: TaskDynamicSpawnSpec[];
  questionCards?: TaskQuestionCard[];
  childRollups?: TaskChildRollup[];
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
  executionMode?: TaskExecutionMode;
  humanOwnerMemberId?: string;
  squadId?: string;
  singleAgentId?: string;
  borrowOfferId?: string;
  borrowMemberId?: string;
  borrowMode?: "clone" | "full";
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
  spaceId?: string;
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
  humanOwnerName: string | null;
  humanOwnerAvatarText?: string;
}

export interface ProjectedTaskCard {
  order: WorkOrder;
  meta?: TaskOrderMeta;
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
  humanOwnerName: string | null;
  humanOwnerAvatarText?: string;
  activeStageTitle: string;
  priorityScore: number;
  parentOrderId: string | null;
  childOrderIds: string[];
  subtasksTotal: number;
  subtasksDone: number;
  dependsOnOrderIds: string[];
  unmetDependencyTitles: string[];
  dynamicSpawnCount: number;
  openQuestionCount: number;
}

export interface TaskProjectionSummary {
  drafts: ProjectedDraftCard[];
  cards: ProjectedTaskCard[];
  byColumn: Record<Exclude<TaskColumnKey, "draft">, ProjectedTaskCard[]>;
  urgentDirect: ProjectedTaskCard[];
  countsByWorkspace: Map<string, number>;
}

/**
 * Read TaskOrderMeta strictly from SQLite-persisted `WorkOrder` fields (single source of truth).
 */
export function resolveOrderMeta(order: WorkOrder): TaskOrderMeta | undefined {
  const dbMeta =
    order.task_meta && typeof order.task_meta === "object"
      ? (order.task_meta as Partial<TaskOrderMeta>)
      : undefined;
  const hasFirstClass =
    Boolean(order.parent_order_id?.trim()) ||
    Boolean(order.depends_on_order_ids?.length) ||
    Boolean(order.raw_input?.trim());
  const hasDbMeta = Boolean(dbMeta && Object.keys(dbMeta).length > 0);

  if (!hasDbMeta && !hasFirstClass) return undefined;

  const merged: TaskOrderMeta = {
    ...(dbMeta || {}),
    orderId: order.id,
  };
  if (order.parent_order_id?.trim()) {
    merged.parentOrderId = order.parent_order_id.trim();
  }
  if (order.depends_on_order_ids && order.depends_on_order_ids.length > 0) {
    merged.dependsOnOrderIds = order.depends_on_order_ids;
  }
  if (order.raw_input?.trim()) {
    merged.rawInput = order.raw_input;
  }
  return merged;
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
  // 待回应：需要我抉择（权限审批/提问、阶段门禁、待验收交付、执行挂起等待）
  if (pendingCount > 0 || needsHumanDecisionOnOrder(order)) {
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
  if (
    pendingCount > 0 ||
    isAwaitingStageGateAction(order) ||
    (order.execution?.waits?.length ?? 0) > 0
  ) {
    return { urgency: "attention", priorityScore: 95 };
  }
  if (isReadyToDeliverWorkOrder(order)) {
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
  humanMembers?: HumanMember[];
  workOrders: WorkOrder[];
  rooms: Room[];
  workspaces: Workspace[];
  agents: Agent[];
  pendingInteractions: RuntimeInteractionRequest[];
  defaultWorkspaceLabel: string;
}): TaskProjectionSummary {
  const {
    taskDrafts = [],
    humanMembers = [],
    workOrders,
    rooms,
    workspaces,
    agents,
    pendingInteractions,
    defaultWorkspaceLabel,
  } = params;

  const roomById = new Map(rooms.map((r) => [r.id, r]));
  const agentById = new Map(agents.map((a) => [a.id, a]));
  const humanMemberById = new Map(humanMembers.map((m) => [m.id, m]));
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

      const draftHumanOwner =
        saved.draft.executionMode === "human_member" && saved.draft.humanOwnerMemberId
          ? humanMemberById.get(saved.draft.humanOwnerMemberId) || null
          : null;

      return {
        id: saved.id,
        saved,
        workspaceId: wsKey,
        workspaceName,
        totalStages: draftHumanOwner ? 0 : saved.draft.stages.length,
        totalUnits: draftHumanOwner ? 0 : totalUnits,
        firstStageTitle: draftHumanOwner ? "" : saved.draft.stages[0]?.title || "",
        assignees: draftHumanOwner ? [] : assignees,
        humanOwnerName: draftHumanOwner?.name || null,
        humanOwnerAvatarText: draftHumanOwner?.avatarText,
      };
    });

  const orderById = new Map(workOrders.map((o) => [o.id, o]));
  const childIdsByParent = new Map<string, string[]>();
  for (const order of workOrders) {
    const meta = resolveOrderMeta(order);
    const pid = meta?.parentOrderId?.trim() || "";
    if (pid && orderById.has(pid) && pid !== order.id) {
      const list = childIdsByParent.get(pid) || [];
      list.push(order.id);
      childIdsByParent.set(pid, list);
    }
  }

  const cards: ProjectedTaskCard[] = [];

  for (const order of workOrders) {
    const meta = resolveOrderMeta(order);
    const sourceRoom = order.source_room_id ? roomById.get(order.source_room_id) || null : null;
    const isSourceRoomDissolved = Boolean(sourceRoom?.dissolved_at);
    const pendingCount = pendingByOrder.get(order.id) || 0;
    const openQuestionCount = (meta?.questionCards || []).filter((q) => !q.decided).length;
    const dependsOnOrderIds = (meta?.dependsOnOrderIds || []).filter((id) => orderById.has(id));
    const unmetDependencyTitles = dependsOnOrderIds
      .map((id) => orderById.get(id))
      .filter(
        (dep): dep is WorkOrder =>
          Boolean(dep) && dep!.status !== "delivered" && dep!.status !== "cancelled"
      )
      .map((dep) => dep.title);

    let column = classifyWorkOrderColumn(order, pendingCount, isSourceRoomDissolved);
    const planStatus = meta?.planDraft?.status;
    if (column !== "done" && order.stages.length === 0 && !meta?.humanOwnerMemberId) {
      if (planStatus === "planning") {
        column = "running";
      } else if (planStatus === "failed") {
        column = "blocked";
      }
    }
    if (
      column !== "done" &&
      unmetDependencyTitles.length > 0 &&
      (order.status === "pending_approval" || order.status === "paused")
    ) {
      column = "queued";
    } else if (column === "running" && openQuestionCount > 0) {
      column = "needs_me";
    }
    const baseUrgency = classifyUrgency(order, column, pendingCount + openQuestionCount);
    const { urgency, priorityScore } =
      column === "blocked" && planStatus === "failed"
        ? { urgency: "blocked" as const, priorityScore: 100 }
        : column === "running" && planStatus === "planning"
          ? { urgency: "active" as const, priorityScore: 55 }
          : baseUrgency;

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

    const parentOrderId =
      meta?.parentOrderId && orderById.has(meta.parentOrderId) && meta.parentOrderId !== order.id
        ? meta.parentOrderId
        : null;
    const childOrderIds = childIdsByParent.get(order.id) || [];
    const subtasksDone = childOrderIds.filter((cid) => {
      const child = orderById.get(cid);
      return child && (child.status === "delivered" || child.status === "cancelled");
    }).length;
    let rolledUpArtifactCount = countOrderArtifacts(order);
    if (order.stages.length === 0 && childOrderIds.length > 0) {
      for (const cid of childOrderIds) {
        const child = orderById.get(cid);
        if (!child) continue;
        rolledUpArtifactCount += countOrderArtifacts(child);
        for (const st of child.stages) {
          for (const u of st.units) {
            if (u.agent_id && !assigneeIds.has(u.agent_id)) {
              assigneeIds.add(u.agent_id);
              const ag = agentById.get(u.agent_id);
              if (ag) assignees.push(ag);
            }
          }
        }
      }
    }
    const dynamicSpawnCount = (meta?.dynamicSpawns || []).filter((sp) => !sp.promotedAgentId).length;

    const liveHumanOwner = meta?.humanOwnerMemberId
      ? humanMemberById.get(meta.humanOwnerMemberId) || null
      : null;
    const humanOwnerName = liveHumanOwner?.name || meta?.humanOwnerName || null;
    const humanOwnerAvatarText =
      liveHumanOwner?.avatarText || (humanOwnerName ? humanOwnerName.slice(0, 1) : undefined);
    const isPureHumanHandoff = Boolean(humanOwnerName) && order.status === "pending_approval";

    const card: ProjectedTaskCard = {
      order,
      meta,
      column,
      urgency,
      workspaceId: rootId || rawWsId,
      workspaceName,
      sourceRoomName: sourceRoom?.name || null,
      isSourceRoomDissolved,
      pendingCount,
      artifactCount: rolledUpArtifactCount,
      completedStages: isPureHumanHandoff ? 0 : completedStages,
      totalStages: isPureHumanHandoff ? 0 : order.stages.length,
      completedUnits: isPureHumanHandoff ? 0 : completedUnits,
      totalUnits: isPureHumanHandoff ? 0 : totalUnits,
      assignees: isPureHumanHandoff ? [] : assignees,
      humanOwnerName,
      humanOwnerAvatarText,
      activeStageTitle: isPureHumanHandoff ? "" : activeStage?.title || "",
      priorityScore,
      parentOrderId,
      childOrderIds,
      subtasksTotal: childOrderIds.length,
      subtasksDone,
      dependsOnOrderIds,
      unmetDependencyTitles,
      dynamicSpawnCount,
      openQuestionCount,
    };

    cards.push(card);
    // Top-level Kanban board rolls up child branches into parent card's `子任务 X/Y` pill (Penpot 01-A spec).
    if (!parentOrderId) {
      byColumn[column].push(card);
      if (column !== "done" && card.workspaceId) {
        countsByWorkspace.set(card.workspaceId, (countsByWorkspace.get(card.workspaceId) || 0) + 1);
      }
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
