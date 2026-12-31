import i18n from "@/i18n";
import { activeStageProgress, isAwaitingStageGateAction } from "@/shared/utils/workOrder";
import type { BackgroundTaskItem, TaskSource, TaskStatus } from "@/features/tasks/types";

/**
 * Collects active, pending-approval, and ready-to-deliver WorkOrders into the Global Task Center.
 */
export const workOrderTaskSource: TaskSource = {
  id: "work_orders",
  category: "execution",
  collect(snapshot, actions) {
    const items: BackgroundTaskItem[] = [];
    const dissolvedRoomIds = new Set(
      snapshot.rooms.filter((r) => Boolean(r.dissolved_at)).map((r) => r.id)
    );
    for (const order of snapshot.workOrders) {
      if (
        order.status === "delivered" ||
        order.status === "cancelled" ||
        (order.source_room_id && dissolvedRoomIds.has(order.source_room_id))
      ) {
        continue;
      }

      const status: TaskStatus =
        order.status === "running" || order.status === "awaiting_review" || order.status === "awaiting_rework"
          ? "running"
          : order.status === "failed"
            ? "error"
            : "done";

      const dismissStamp = Math.max(order.updated_at || 0, order.created_at || 0, 1);
      if (status !== "running") {
        const dismissedAt = snapshot.dismissedWorkOrders[order.id];
        if (typeof dismissedAt === "number" && dismissedAt >= dismissStamp) {
          continue;
        }
      }

      const prog = activeStageProgress(order);
      let subtitle = "";
      if (order.status === "running") {
        subtitle = i18n.t("common:tasks.workOrderRunning", {
          stage: prog.stageTitle,
          done: prog.doneUnits,
          total: prog.totalUnits,
        });
      } else if (order.status === "awaiting_review") {
        subtitle = i18n.t("common:tasks.workOrderReviewing");
      } else if (order.status === "awaiting_rework") {
        subtitle = i18n.t("common:tasks.workOrderReworking", { round: order.rework_count + 1 });
      } else if (order.status === "ready_to_deliver") {
        subtitle = i18n.t("common:tasks.workOrderReady");
      } else if (order.status === "pending_approval") {
        subtitle = i18n.t("common:tasks.workOrderPending");
      } else if (order.status === "paused") {
        subtitle = i18n.t("common:tasks.workOrderPaused");
      } else if (isAwaitingStageGateAction(order)) {
        subtitle = i18n.t("common:tasks.workOrderGate");
      } else if (order.status === "failed") {
        subtitle = i18n.t("common:tasks.workOrderFailed");
      }

      const pct =
        order.status === "running" && prog.totalUnits > 0
          ? Math.min(95, Math.round((prog.doneUnits / prog.totalUnits) * 100))
          : order.status === "ready_to_deliver"
            ? 100
            : undefined;

      items.push({
        id: `work:${order.id}`,
        sourceId: "work_orders",
        category: "execution",
        title: i18n.t("common:tasks.workOrderTitle", { title: order.title }),
        subtitle,
        status,
        progress: pct,
        startedAt:
          order.status === "running" ? snapshot.workOrderStartedAt[order.id] : undefined,
        icon: "🛠️",
        onLocate: () => actions.openWorkOrder(order.id),
        locateLabel: i18n.t("common:tasks.openWork"),
        onDismiss:
          status !== "running"
            ? () => actions.dismissWorkOrder(order.id, dismissStamp)
            : undefined,
      });
    }
    return items;
  },
};
