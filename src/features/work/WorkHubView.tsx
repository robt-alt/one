import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { TaskDetailView } from "@/features/work/TaskDetailView";
import { TaskKanbanBoard } from "@/features/work/TaskKanbanBoard";
import { TasksSideNav } from "@/features/work/TasksSideNav";
import { buildTaskProjection } from "@/features/work/taskProjection";
import { WorkDeliveryDock } from "@/features/work/WorkDeliveryDock";
import { SidebarToggleIcon } from "@/shared/ui/Icons";

interface WorkHubViewProps {
  /** Optional mobile single-pane selector ("list" | "detail"). Desktop omits this for full-stage board/detail flow. */
  mobilePane?: "list" | "detail";
  onSelectOrderMobile?: () => void;
}

/**
 * 01/02 · Tasks Workbench Shell (`features/work/`):
 * - Default desktop view: pure wide 6-column Kanban (`01-A`) or List view; optional pinned left `TasksSideNav` (`01-B`).
 * - Clicking any task card transitions full-page to `TaskDetailView` (`02`) with L1/L2 observability & `← →` history.
 */
export const WorkHubView: React.FC<WorkHubViewProps> = ({
  mobilePane,
  onSelectOrderMobile,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const workOrders = useAppStore((s) => s.workOrders);
  const taskDrafts = useAppStore((s) => s.taskDrafts);
  const taskOrderMetas = useAppStore((s) => s.taskOrderMetas);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const tasksViewMode = useAppStore((s) => s.tasksViewMode);
  const tasksColumnFilter = useAppStore((s) => s.tasksColumnFilter);
  const tasksColumnFocusSeq = useAppStore((s) => s.tasksColumnFocusSeq);
  const tasksWorkspaceFilter = useAppStore((s) => s.tasksWorkspaceFilter);
  const tasksSearchQuery = useAppStore((s) => s.tasksSearchQuery);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);

  const selectWorkOrder = useAppStore((s) => s.selectWorkOrder);
  const setTasksViewMode = useAppStore((s) => s.setTasksViewMode);
  const setTasksColumnFilter = useAppStore((s) => s.setTasksColumnFilter);
  const setTasksWorkspaceFilter = useAppStore((s) => s.setTasksWorkspaceFilter);
  const setTasksSearchQuery = useAppStore((s) => s.setTasksSearchQuery);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);

  const projection = useMemo(
    () =>
      buildTaskProjection({
        taskDrafts,
        taskOrderMetas,
        humanMembers,
        workOrders,
        rooms,
        workspaces,
        agents,
        pendingInteractions,
        defaultWorkspaceLabel: t("common:labels.defaultWorkspace"),
      }),
    [
      taskDrafts,
      taskOrderMetas,
      humanMembers,
      workOrders,
      rooms,
      workspaces,
      agents,
      pendingInteractions,
      t,
    ]
  );

  const selectedCard = useMemo(
    () =>
      activeWorkOrderId
        ? projection.cards.find((c) => c.order.id === activeWorkOrderId) || null
        : null,
    [activeWorkOrderId, projection.cards]
  );

  const handleSelectOrder = (orderId: string) => {
    selectWorkOrder(orderId);
    onSelectOrderMobile?.();
  };

  // Mobile single-pane detail fallback preserves MobileShell navigation untouched.
  if (mobilePane === "detail") {
    const fallbackId = selectedCard?.order.id || projection.cards[0]?.order.id || null;
    return (
      <div className="wk-hub is-mobile-detail">
        <section className="wk-hub-detail-col">
          {fallbackId ? (
            <WorkDeliveryDock orderId={fallbackId} showJumpToChat />
          ) : (
            <div className="wk-dock-empty">
              <div className="wk-dock-empty-title">{t("work:hub.selectHint")}</div>
            </div>
          )}
        </section>
      </div>
    );
  }

  const isSidebarPinned = !mobilePane && pinnedFlyoutTabs.includes("work");

  return (
    <div className="tk-shell">
      {isSidebarPinned && (
        <aside className="tk-sidebar">
          <div className="tk-sidebar-head" data-tauri-drag-region>
            <h2>{t("work:board.title")}</h2>
            <button
              type="button"
              className="side-header-pin-btn"
              title={t("common:shell.collapseSidebar")}
              aria-label={t("common:shell.collapseSidebar")}
              onClick={() => toggleFlyoutPinned("work")}
            >
              <SidebarToggleIcon size={14} />
            </button>
          </div>
          <TasksSideNav />
        </aside>
      )}

      {selectedCard && !mobilePane ? (
        <TaskDetailView
          card={selectedCard}
          allCards={projection.cards}
          onSelectOrder={handleSelectOrder}
        />
      ) : (
        <TaskKanbanBoard
          projection={projection}
          viewMode={tasksViewMode}
          columnFilter={tasksColumnFilter}
          columnFocusSeq={tasksColumnFocusSeq}
          workspaceFilter={tasksWorkspaceFilter}
          searchQuery={tasksSearchQuery}
          onChangeViewMode={setTasksViewMode}
          onChangeColumnFilter={setTasksColumnFilter}
          onChangeWorkspaceFilter={setTasksWorkspaceFilter}
          onChangeSearchQuery={setTasksSearchQuery}
          onSelectOrder={handleSelectOrder}
        />
      )}
    </div>
  );
};
