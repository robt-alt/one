import type { WorkOrder, WorkOrderStatus, WorkUnitStatus } from "@/shared/types/domain";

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
