import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { DEFAULT_SPACE_ID } from "@/shared/types/domain";
import type { TasksColumnFilter } from "@/app/store/types";
import { buildTaskProjection } from "@/features/work/taskProjection";
import {
  FolderIcon,
  ListRowsIcon,
  PlusIcon,
  TasksCircleRailIcon,
} from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";

interface TasksSideNavProps {
  onItemActivated?: () => void;
}

/**
 * Unified 01-B secondary menu for Tasks (`收件箱 / 视图 / 急办直达 / 项目`).
 * Single-source component mounted in both the rail hover flyout (`DesktopRailFlyout`)
 * and the optionally pinned left sidebar inside `WorkHubView`.
 */
export const TasksSideNav: React.FC<TasksSideNavProps> = ({ onItemActivated }) => {
  const { t } = useTranslation(["work", "common"]);
  const tab = useAppStore((s) => s.tab);
  const workOrders = useAppStore((s) => s.workOrders);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const rawTaskDrafts = useAppStore((s) => s.taskDrafts);
  const taskDrafts = useMemo(
    () => rawTaskDrafts.filter((d) => (d.spaceId || DEFAULT_SPACE_ID) === activeSpaceId),
    [rawTaskDrafts, activeSpaceId]
  );
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const agents = useAppStore((s) => s.agents);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);

  const tasksColumnFilter = useAppStore((s) => s.tasksColumnFilter);
  const tasksWorkspaceFilter = useAppStore((s) => s.tasksWorkspaceFilter);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);

  const setTasksColumnFilter = useAppStore((s) => s.setTasksColumnFilter);
  const setTasksWorkspaceFilter = useAppStore((s) => s.setTasksWorkspaceFilter);
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const openModal = useAppStore((s) => s.openModal);

  const projection = useMemo(
    () =>
      buildTaskProjection({
        taskDrafts,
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
      humanMembers,
      workOrders,
      rooms,
      workspaces,
      agents,
      pendingInteractions,
      t,
    ]
  );

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const activeBoardCount =
    projection.drafts.length +
    projection.byColumn.queued.length +
    projection.byColumn.needs_me.length +
    projection.byColumn.running.length +
    projection.byColumn.blocked.length;

  const isWorkTab = tab === "work";
  const isBoardView = isWorkTab && !activeWorkOrderId;

  const viewRows: Array<{
    id: TasksColumnFilter;
    label: string;
    count: number;
    lead: React.ReactNode;
  }> = [
    {
      id: "all",
      label: t("work:board.navAllBoard"),
      count: activeBoardCount,
      lead: <TasksCircleRailIcon size={14} />,
    },
    {
      id: "draft",
      label: t("work:board.colDraft"),
      count: projection.drafts.length,
      lead: <span className="tk-nav-dot is-draft" aria-hidden="true" />,
    },
    {
      id: "queued",
      label: t("work:board.colQueued"),
      count: projection.byColumn.queued.length,
      lead: <span className="tk-nav-dot is-queued" aria-hidden="true" />,
    },
    {
      id: "needs_me",
      label: t("work:board.colNeedsMe"),
      count: projection.byColumn.needs_me.length,
      lead: <span className="tk-nav-dot is-needs_me" aria-hidden="true" />,
    },
    {
      id: "running",
      label: t("work:board.colRunning"),
      count: projection.byColumn.running.length,
      lead: <span className="tk-nav-dot is-running" aria-hidden="true" />,
    },
    {
      id: "blocked",
      label: t("work:board.colBlocked"),
      count: projection.byColumn.blocked.length,
      lead: <span className="tk-nav-dot is-blocked" aria-hidden="true" />,
    },
    {
      id: "done",
      label: t("work:board.colDone"),
      count: projection.byColumn.done.length,
      lead: <ListRowsIcon size={13} />,
    },
  ];

  return (
    <div className="tk-sidenav-body">
      <div className="tk-sidenav-scroll">
        <div className="tk-sidenav-group-head">
          <span>{t("work:board.navViews")}</span>
        </div>
        {viewRows.map((row) => (
          <button
            key={row.id}
            type="button"
            className={`tk-sidenav-row ${
              isBoardView && tasksColumnFilter === row.id && !tasksWorkspaceFilter ? "active" : ""
            }`}
            onClick={() => {
              setTasksWorkspaceFilter(null);
              setTasksColumnFilter(row.id);
              onItemActivated?.();
            }}
          >
            <span className="tk-sidenav-row-left">
              <span className="tk-sidenav-lead">{row.lead}</span>
              <span className="tk-sidenav-label">{row.label}</span>
            </span>
            <span className="tk-sidenav-count">{row.count}</span>
          </button>
        ))}

        {projection.urgentDirect.length > 0 && (
          <>
            <div className="tk-sidenav-divider" />
            <div className="tk-sidenav-group-head">
              <span>{t("work:board.navUrgent")}</span>
              <span className="tk-sidenav-count">{projection.urgentDirect.length}</span>
            </div>
            {projection.urgentDirect.map((item) => (
              <button
                key={item.order.id}
                type="button"
                className={`tk-sidenav-row ${activeWorkOrderId === item.order.id ? "active" : ""}`}
                onClick={() => {
                  openWorkOrderInHub(item.order.id);
                  onItemActivated?.();
                }}
              >
                <span className="tk-sidenav-row-left">
                  <span className="tk-sidenav-lead">
                    <span
                      className={`tk-nav-dot ${
                        item.urgency === "blocked" ? "is-blocked" : "is-needs_me"
                      }`}
                      aria-hidden="true"
                    />
                  </span>
                  <span className="tk-sidenav-label">{item.order.title}</span>
                </span>
                <span
                  className={`tk-sidenav-urgent-time ${
                    item.urgency === "blocked" ? "is-danger" : ""
                  }`}
                >
                  {formatTimestamp(item.order.updated_at)}
                </span>
              </button>
            ))}
          </>
        )}

        <div className="tk-sidenav-divider" />
        <div className="tk-sidenav-group-head">
          <span>{t("work:board.navProjects")}</span>
          <button
            type="button"
            className="tk-sidenav-mini-btn"
            title={t("common:shell.knowledgeNewProject")}
            aria-label={t("common:shell.knowledgeNewProject")}
            onClick={() => {
              onItemActivated?.();
              openModal({ type: "workspace", existing: null });
            }}
          >
            <PlusIcon size={12} />
          </button>
        </div>

        {rootWorkspaces.length === 0 ? (
          <div className="tk-sidenav-empty">{t("common:shell.knowledgeEmpty")}</div>
        ) : (
          rootWorkspaces.map((ws) => {
            const count = projection.countsByWorkspace.get(ws.id) || 0;
            const isActive = isBoardView && tasksWorkspaceFilter === ws.id;
            return (
              <button
                key={ws.id}
                type="button"
                className={`tk-sidenav-row ${isActive ? "active" : ""}`}
                onClick={() => {
                  setTasksColumnFilter("all");
                  setTasksWorkspaceFilter(isActive ? null : ws.id);
                  onItemActivated?.();
                }}
              >
                <span className="tk-sidenav-row-left">
                  <span className="tk-sidenav-lead">
                    <FolderIcon size={13.5} />
                  </span>
                  <span className="tk-sidenav-label">{ws.name}</span>
                </span>
                {count > 0 && <span className="tk-sidenav-count">{count}</span>}
              </button>
            );
          })
        )}
      </div>
    </div>
  );
};
