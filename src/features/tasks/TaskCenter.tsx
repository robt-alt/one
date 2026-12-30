import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { collectAllTasks } from "@/features/tasks/registry";
import type { BackgroundTaskItem, TaskCollectActions } from "@/features/tasks/types";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { BellIcon } from "@/shared/ui/Icons";
import { computeElapsedSeconds } from "@/shared/utils/formatters";

type TaskFilter = "all" | "running" | "chat" | "install";

const DISMISSED_WORK_ORDERS_KEY = "one_dismissed_task_orders_v1";

function loadDismissedWorkOrders(): Record<string, number> {
  try {
    const raw = localStorage.getItem(DISMISSED_WORK_ORDERS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const clean: Record<string, number> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (typeof v === "number" && Number.isFinite(v)) clean[k] = v;
    }
    return clean;
  } catch {
    return {};
  }
}

function saveDismissedWorkOrders(map: Record<string, number>): void {
  try {
    const entries = Object.entries(map)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 200);
    localStorage.setItem(DISMISSED_WORK_ORDERS_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // ignore storage errors
  }
}

/**
 * Global left-rail Task Center button + floating popover panel.
 * Aggregates every registered `TaskSource` cleanly without knowing about any specific domain.
 */
export const TaskCenterButton: React.FC = () => {
  const { t } = useTranslation("common");
  const rooms = useAppStore((s) => s.rooms);
  const agents = useAppStore((s) => s.agents);
  const providers = useAppStore((s) => s.providers);
  const thinkingByRoom = useAppStore((s) => s.thinkingByRoom);
  const roomBusyStartedAt = useAppStore((s) => s.roomBusyStartedAt);
  const liveTraces = useAppStore((s) => s.liveTraces);
  const adminRoutingByTrace = useAppStore((s) => s.adminRoutingByTrace);
  const providerInstallStates = useAppStore((s) => s.providerInstallStates);
  const providerInstallStartedAt = useAppStore((s) => s.providerInstallStartedAt);
  const downloadState = useAppStore((s) => s.downloadState);
  const maintenanceState = useAppStore((s) => s.maintenanceState);
  const maintenanceStartedAt = useAppStore((s) => s.maintenanceStartedAt);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const appUpdateStartedAt = useAppStore((s) => s.appUpdateStartedAt);
  const workOrders = useAppStore((s) => s.workOrders);
  const workOrderStartedAt = useAppStore((s) => s.workOrderStartedAt);

  const setTab = useAppStore((s) => s.setTab);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openProviderSetup = useAppStore((s) => s.openProviderSetup);
  const dismissProviderInstall = useAppStore((s) => s.dismissProviderInstall);
  const clearDownloadState = useAppStore((s) => s.clearDownloadState);
  const dismissMaintenanceState = useAppStore((s) => s.dismissMaintenanceState);
  const dismissAppUpdateError = useAppStore((s) => s.dismissAppUpdateError);
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const toast = useAppStore((s) => s.toast);

  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<TaskFilter>("all");
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [dismissedWorkOrders, setDismissedWorkOrders] = useState<Record<string, number>>(
    loadDismissedWorkOrders
  );
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);

  const actions = useMemo<TaskCollectActions>(
    () => ({
      openRoom: (roomId) => {
        setOpen(false);
        setTab("messages");
        void selectRoom(roomId);
      },
      stopRoom: async (roomId) => {
        try {
          const stopped = await ipc.stopRoom(roomId);
          toast(t("tasks.stoppedToast", { count: stopped }));
        } catch (e) {
          toast((e as Error).message);
        }
      },
      openProviderSetup: (providerId) => {
        setOpen(false);
        openProviderSetup(providerId);
      },
      dismissProviderInstall: (providerId) => {
        dismissProviderInstall(providerId);
      },
      openSettings: () => {
        setOpen(false);
        setTab("settings");
      },
      cancelLocalDownload: async () => {
        try {
          await ipc.cancelLocalDownload();
          toast(t("tasks.downloadCancelledToast"));
        } catch (e) {
          toast((e as Error).message);
        }
      },
      dismissLocalDownload: () => {
        clearDownloadState();
      },
      dismissMaintenance: () => {
        dismissMaintenanceState();
      },
      dismissAppUpdate: () => {
        dismissAppUpdateError();
      },
      openWorkOrder: (orderId) => {
        setOpen(false);
        openWorkOrderInHub(orderId);
      },
      dismissWorkOrder: (orderId, stamp) => {
        setDismissedWorkOrders((prev) => {
          const next = { ...prev, [orderId]: stamp };
          saveDismissedWorkOrders(next);
          return next;
        });
      },
    }),
    [
      setTab,
      selectRoom,
      openProviderSetup,
      dismissProviderInstall,
      clearDownloadState,
      dismissMaintenanceState,
      dismissAppUpdateError,
      openWorkOrderInHub,
      toast,
      t,
    ]
  );

  const aggregated = useMemo(
    () =>
      collectAllTasks(
        {
          rooms,
          agents,
          providers,
          thinkingByRoom,
          roomBusyStartedAt,
          liveTraces,
          adminRoutingByTrace,
          providerInstallStates,
          providerInstallStartedAt,
          downloadState,
          maintenanceState,
          maintenanceStartedAt,
          appUpdateState,
          appUpdateStartedAt,
          workOrders,
          workOrderStartedAt,
          dismissedWorkOrders,
        },
        actions
      ),
    [
      rooms,
      agents,
      providers,
      thinkingByRoom,
      roomBusyStartedAt,
      liveTraces,
      adminRoutingByTrace,
      providerInstallStates,
      providerInstallStartedAt,
      downloadState,
      maintenanceState,
      maintenanceStartedAt,
      appUpdateState,
      appUpdateStartedAt,
      workOrders,
      workOrderStartedAt,
      dismissedWorkOrders,
      actions,
    ]
  );

  // Tick elapsed seconds only while the panel is visible and tasks are running.
  useEffect(() => {
    if (!open || aggregated.runningCount === 0) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [open, aggregated.runningCount]);

  // Close cleanly on outside pointerdown or Escape (yielding to top-level modals/lightbox).
  useDismissibleLayer([panelRef, triggerRef], open, () => setOpen(false), {
    event: "pointerdown",
    onEscape: () => {
      const { activeModal, lightboxUrl } = useAppStore.getState();
      if (activeModal || lightboxUrl) return;
      setOpen(false);
    },
  });

  const visibleTasks = useMemo(() => {
    return aggregated.tasks.filter((item) => {
      if (filter === "running") return item.status === "running";
      if (filter === "chat") return item.category === "chat";
      if (filter === "install") return item.category === "install" || item.category === "download";
      return true;
    });
  }, [aggregated.tasks, filter]);

  const handleClearFinished = () => {
    for (const item of aggregated.tasks) {
      if (item.status !== "running" && item.onDismiss) {
        item.onDismiss();
      }
    }
  };

  const renderStatusBadge = (item: BackgroundTaskItem) => {
    if (item.status === "running") {
      return <span className="badge primary">{t("tasks.statusRunning")}</span>;
    }
    if (item.status === "done") {
      return <span className="badge ok">{t("tasks.statusDone")}</span>;
    }
    if (item.status === "error") {
      return <span className="badge err">{t("tasks.statusError")}</span>;
    }
    return <span className="badge">{t("tasks.statusCancelled")}</span>;
  };

  const filterTabs: Array<{ id: TaskFilter; label: string }> = [
    { id: "all", label: t("tasks.filterAll") },
    { id: "running", label: t("tasks.filterRunning") },
    { id: "chat", label: t("tasks.filterChat") },
    { id: "install", label: t("tasks.filterInstall") },
  ];

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`rail-btn rail-btn-icon ${open ? "active" : ""} ${
          aggregated.runningCount > 0 ? "has-active-tasks" : ""
        }`}
        title={
          aggregated.runningCount > 0
            ? `${t("tasks.navTooltip")} · ${t("tasks.runningSummary", { count: aggregated.runningCount })}`
            : t("tasks.navTooltip")
        }
        aria-label={t("tasks.navTooltip")}
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <BellIcon size={19} />
        {aggregated.runningCount > 0 ? (
          <span className="rail-task-badge">{aggregated.runningCount}</span>
        ) : aggregated.errorCount > 0 ? (
          <span className="rail-task-dot-err" aria-hidden="true" />
        ) : null}
      </button>

      {open &&
        createPortal(
          <div ref={panelRef} className="task-center-popover" role="dialog" aria-label={t("tasks.title")}>
            <div className="tc-head">
              <div className="tc-head-left">
                <h4>{t("tasks.title")}</h4>
                {aggregated.runningCount > 0 && (
                  <span className="tc-live-pill">
                    <span className="tc-live-dot" aria-hidden="true" />
                    {t("tasks.runningSummary", { count: aggregated.runningCount })}
                  </span>
                )}
              </div>
              <div className="tc-head-right">
                {aggregated.finishedCount > 0 && (
                  <button
                    type="button"
                    className="drawer-text-action"
                    onClick={handleClearFinished}
                  >
                    {t("tasks.clearFinished")}
                  </button>
                )}
                <button
                  type="button"
                  className="icon-only-btn"
                  onClick={() => setOpen(false)}
                  aria-label={t("actions.close")}
                >
                  ✕
                </button>
              </div>
            </div>

            <div className="tc-tabs" role="tablist">
              {filterTabs.map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={filter === tab.id}
                  className={`tc-tab-btn ${filter === tab.id ? "active" : ""}`}
                  onClick={() => setFilter(tab.id)}
                >
                  {tab.label}
                </button>
              ))}
            </div>

            <div className="tc-body">
              {visibleTasks.length === 0 ? (
                <div className="tc-empty">
                  <div className="tc-empty-icon" aria-hidden="true">
                    <BellIcon size={21} />
                  </div>
                  <div className="tc-empty-title">{t("tasks.emptyTitle")}</div>
                </div>
              ) : (
                <div className="tc-list">
                  {visibleTasks.map((item) => {
                    const elapsed =
                      item.status === "running"
                        ? computeElapsedSeconds(item.startedAt, nowMs)
                        : null;
                    const hasDeterminate = typeof item.progress === "number";

                    return (
                      <div key={item.id} className={`tc-card is-${item.status}`}>
                        <div className="tc-card-top">
                          <span className={`tc-cat-icon is-${item.category}`} aria-hidden="true">
                            {item.icon || "⚡"}
                          </span>
                          <div className="tc-card-main">
                            <div className="tc-card-title-row">
                              <span className="tc-card-title">{item.title}</span>
                              {renderStatusBadge(item)}
                            </div>
                            {item.subtitle && (
                              <div className="tc-card-sub" title={item.subtitle}>
                                {item.subtitle}
                              </div>
                            )}
                          </div>
                        </div>

                        {(item.status === "running" || hasDeterminate) && (
                          <div className="tc-progress-row">
                            <div className="ps-progress-track is-thin">
                              <div
                                className={`ps-progress-fill ${
                                  item.status === "running" && !hasDeterminate
                                    ? "is-indeterminate"
                                    : item.status === "done"
                                      ? "is-done"
                                      : item.status === "error"
                                        ? "is-error"
                                        : ""
                                }`}
                                style={
                                  hasDeterminate
                                    ? { width: `${item.progress}%` }
                                    : undefined
                                }
                              />
                            </div>
                            <span className="tc-progress-meta">
                              {hasDeterminate
                                ? `${item.progress}%`
                                : elapsed !== null
                                  ? t("tasks.elapsed", { seconds: elapsed })
                                  : ""}
                            </span>
                          </div>
                        )}

                        <div className="tc-card-actions">
                          {item.onLocate && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={item.onLocate}
                            >
                              {item.locateLabel || t("tasks.viewDetails")}
                            </button>
                          )}
                          {item.onCancel && (
                            <button
                              type="button"
                              className="btn btn-sm btn-danger-ghost"
                              onClick={() => void item.onCancel?.()}
                            >
                              {item.cancelLabel || t("actions.cancel")}
                            </button>
                          )}
                          {item.onDismiss && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={item.onDismiss}
                            >
                              {t("tasks.dismiss")}
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>,
          document.body
        )}
    </>
  );
};
