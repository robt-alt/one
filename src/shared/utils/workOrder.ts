import type {
  WorkOrder,
  WorkOrderStatus,
  WorkUnitStatus,
  WorkWaitSummary,
} from "@/shared/types/domain";

export function workStatusBadgeClass(status: WorkOrderStatus | WorkUnitStatus | string): string {
  switch (status) {
    case "running":
    case "synthesizing":
    case "preparing":
    case "verifying":
    case "awaiting_review":
      return "primary";
    case "ready_to_deliver":
    case "paused":
    case "awaiting_stage_gate":
    case "awaiting_rework":
    case "pending_approval":
    case "changes_requested":
      return "warn";
    case "delivered":
    case "completed":
      return "ok";
    case "failed":
      return "err";
    default:
      return "";
  }
}

export function countOrderArtifacts(order: WorkOrder): number {
  let total = 0;
  for (const st of order.stages) {
    if (st.stage_kind !== "produce") continue;
    for (const u of st.units) {
      total += u.latest_artifacts.length;
    }
  }
  return total;
}

/** True when every Produce unit in the WorkOrder runs in zero-copy read-only `knowledge_doc` mode. */
export function isKnowledgeOnlyOrder(order: WorkOrder): boolean {
  return !order.stages.some(
    (st) => st.stage_kind === "produce" && st.units.some((u) => u.driver_id !== "knowledge_doc")
  );
}

/** True when delivering this WorkOrder produces a conclusion summary with zero local file edits. */
export function hasZeroDiskArtifactsDelivery(order: WorkOrder): boolean {
  return isKnowledgeOnlyOrder(order) || countOrderArtifacts(order) === 0;
}

export function activeStageProgress(order: WorkOrder): {
  stageTitle: string;
  doneUnits: number;
  totalUnits: number;
} {
  const stage =
    order.stages[order.current_stage_index] || order.stages[order.stages.length - 1];
  if (!stage) {
    return { stageTitle: "", doneUnits: 0, totalUnits: 0 };
  }
  const doneUnits = stage.units.filter(
    (u) => u.status === "completed" || u.status === "delivered"
  ).length;
  return {
    stageTitle: stage.title,
    doneUnits,
    totalUnits: stage.units.length,
  };
}

/** Return the authoritative `execution.available_actions` set when present, or `null` for legacy fallback. */
export function getExecutionActions(order: WorkOrder): Set<string> | null {
  const raw = order.execution?.available_actions;
  return Array.isArray(raw) ? new Set(raw) : null;
}

/** True when this WorkOrder is waiting for explicit stage-gate continuation (never delivery). */
export function isAwaitingStageGateAction(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions) return actions.has("approve_stage_gate");
  return order.status === "awaiting_stage_gate";
}

/** True when this WorkOrder is ready for final delivery (strictly `deliver` action). */
export function isReadyToDeliverWorkOrder(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions) return actions.has("deliver");
  return order.status === "ready_to_deliver";
}

/**
 * True when the user can trigger delivery or final review confirmation on this WorkOrder.
 * Enforces the 4.2 contract: `awaiting_stage_gate` NEVER exposes delivery!
 */
export function canDeliverWorkOrder(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions) return actions.has("deliver") || actions.has("approve_review");
  return order.status === "ready_to_deliver" || order.status === "awaiting_review";
}

/** True when the user can start, resume, continue past a stage gate, or retry this WorkOrder. */
export function canStartOrAdvanceWorkOrder(order: WorkOrder): boolean {
  if (order.status === "failed") return true;
  const actions = getExecutionActions(order);
  if (actions) {
    return (
      actions.has("approve_start") ||
      actions.has("approve_stage_gate") ||
      actions.has("resume") ||
      actions.has("continue_run")
    );
  }
  return (
    order.status === "pending_approval" ||
    order.status === "paused" ||
    order.status === "awaiting_stage_gate"
  );
}

/** True when the user can pause/stop an actively running WorkOrder. */
export function canStopWorkOrder(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions) {
    return actions.has("pause") && (order.status === "running" || order.execution?.status === "running");
  }
  return order.status === "running";
}

/** True when the user can request a rework round on this WorkOrder. */
export function canReworkWorkOrder(order: WorkOrder): boolean {
  if (order.status === "failed" || order.status === "paused") return true;
  const actions = getExecutionActions(order);
  if (actions) {
    return actions.has("rework") || actions.has("approve_stage_gate");
  }
  return (
    order.status === "ready_to_deliver" ||
    order.status === "awaiting_stage_gate" ||
    order.status === "awaiting_review" ||
    order.status === "awaiting_rework"
  );
}

/** True when this WorkOrder requires human decision (stage gate, delivery, or pending execution wait). */
export function needsHumanDecisionOnOrder(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions) {
    return (
      actions.has("approve_stage_gate") ||
      actions.has("deliver") ||
      actions.has("continue_run") ||
      (order.execution?.waits?.length ?? 0) > 0
    );
  }
  return order.status === "awaiting_stage_gate" || order.status === "ready_to_deliver";
}

/** True when this WorkOrder requires user attention in pulse/header counters. */
export function needsOrderAttention(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions) {
    return (
      actions.has("deliver") ||
      actions.has("approve_start") ||
      actions.has("approve_stage_gate") ||
      actions.has("approve_review") ||
      actions.has("rework") ||
      actions.has("continue_run") ||
      (order.execution?.waits?.length ?? 0) > 0
    );
  }
  return (
    order.status === "ready_to_deliver" ||
    order.status === "pending_approval" ||
    order.status === "awaiting_stage_gate" ||
    order.status === "awaiting_review" ||
    order.status === "awaiting_rework"
  );
}

/** True when this WorkOrder is non-terminal (active/waiting/paused/failed). */
export function isActiveWorkOrder(order: WorkOrder): boolean {
  const actions = getExecutionActions(order);
  if (actions && actions.size > 0) return true;
  return order.status !== "delivered" && order.status !== "cancelled";
}

/** Return the primary open execution wait (prioritizing capacity/interruption/dependency waits). */
export function getPrimaryExecutionWait(order: WorkOrder): WorkWaitSummary | null {
  const waits = order.execution?.waits;
  if (!Array.isArray(waits) || waits.length === 0) return null;
  const priority = [
    "interrupted",
    "member_limit",
    "global_limit",
    "session_busy",
    "resource_busy",
    "outcome_unknown",
    "dependency",
    "approval",
  ];
  for (const key of priority) {
    const found = waits.find((w) => w.reason === key);
    if (found) return found;
  }
  return waits[0] || null;
}

/** Map a backend wait reason code to its `work:waits.*` i18n key. */
export function workWaitReasonI18nKey(reason: string): string {
  switch (reason) {
    case "member_limit":
    case "global_limit":
    case "session_busy":
    case "interrupted":
    case "dependency":
    case "resource_busy":
    case "outcome_unknown":
    case "approval":
      return `work:waits.${reason}`;
    default:
      return "work:waits.generic";
  }
}
