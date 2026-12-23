import i18n from "@/i18n";
import { formatFileSize } from "@/shared/utils/formatters";
import type { BackgroundTaskItem, TaskSource, TaskStatus } from "@/features/tasks/types";

/**
 * Collects manual and scheduled storage maintenance / cleanup sweeps into the Global Task Center.
 */
export const maintenanceTaskSource: TaskSource = {
  id: "maintenance_cleanup",
  category: "maintenance",
  collect(snapshot, actions) {
    const st = snapshot.maintenanceState;
    if (!st || st.status === "idle") {
      return [];
    }

    const status: TaskStatus =
      st.status === "running"
        ? "running"
        : st.status === "done"
          ? "done"
          : "error";

    const progress =
      status === "done"
        ? 100
        : st.total_rules > 0
          ? Math.min(99, Math.round((st.completed_rules / st.total_rules) * 100))
          : undefined;

    const ruleLabel = st.current_rule
      ? i18n.t(`settings:storage.rules.${st.current_rule}.label` as never, {
          defaultValue: st.current_rule,
        } as never)
      : "";

    let subtitle = "";
    if (status === "running") {
      subtitle = ruleLabel
        ? i18n.t("common:tasks.maintenanceRunningRule", {
            rule: String(ruleLabel),
            done: st.completed_rules,
            total: st.total_rules,
          })
        : i18n.t("common:tasks.maintenanceRunning");
    } else if (status === "done") {
      subtitle =
        st.freed_bytes > 0 || st.removed_count > 0
          ? i18n.t("common:tasks.maintenanceDoneFreed", {
              size: formatFileSize(st.freed_bytes) || "0 B",
              count: st.removed_count,
            })
          : i18n.t("common:tasks.maintenanceDoneClean");
    } else {
      subtitle = st.error || i18n.t("common:tasks.maintenanceFailed");
    }

    const title =
      st.trigger === "scheduled"
        ? i18n.t("common:tasks.maintenanceScheduledTitle")
        : i18n.t("common:tasks.maintenanceManualTitle");

    const item: BackgroundTaskItem = {
      id: "maintenance:cleanup",
      sourceId: "maintenance_cleanup",
      category: "maintenance",
      title,
      subtitle,
      status,
      progress,
      startedAt: status === "running" ? snapshot.maintenanceStartedAt || undefined : undefined,
      icon: "🧹",
      onLocate: () => actions.openSettings(),
      locateLabel: i18n.t("common:tasks.openSettings"),
      onDismiss: status !== "running" ? () => actions.dismissMaintenance() : undefined,
    };

    return [item];
  },
};
