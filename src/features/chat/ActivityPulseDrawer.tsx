import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { PulseDrawerTab } from "@/app/store/types";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { useResizablePane } from "@/shared/hooks/useResizablePane";
import { useViewportMode } from "@/shared/hooks/useViewportMode";
import type { Memory, MemoryReviewAction, WorkOrder } from "@/shared/types/domain";
import { ArrowUpRightIcon } from "@/shared/ui/Icons";
import { RuntimeInteractionBanner } from "@/shared/ui/RuntimeInteractionBanner";
import { formatTimestamp } from "@/shared/utils/formatters";
import { getHuddleStatus, isLiveHuddle } from "@/shared/utils/huddle";

interface ActivityPulseDrawerProps {
  open: boolean;
  onClose: () => void;
}

/**
 * Right-docked Global Activity Pulse panel (04-D / 04-E).
 * Uses a lockstep collapsible width slot on desktop so the chat column glides smoothly
 * alongside the drawer instead of snapping or reflowing abruptly.
 */
export const ActivityPulseDrawer: React.FC<ActivityPulseDrawerProps> = ({ open, onClose }) => {
  const { t } = useTranslation(["chat", "vault", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const workOrders = useAppStore((s) => s.workOrders);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const memories = useAppStore((s) => s.memories);
  const activeModal = useAppStore((s) => s.activeModal);
  const lightboxUrl = useAppStore((s) => s.lightboxUrl);
  const storePulseTab = useAppStore((s) => s.pulseDrawerTab);

  const setTab = useAppStore((s) => s.setTab);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const openProjectVault = useAppStore((s) => s.openProjectVault);
  const toast = useAppStore((s) => s.toast);

  const [busyId, setBusyId] = useState<string | null>(null);
  const [mounted, setMounted] = useState<boolean>(open);
  const { isMobile } = useViewportMode();

  const pulsePane = useResizablePane({
    storageKey: "one_pulse_dock_width_v1",
    direction: "x-left",
    defaultSize: 400,
    minSize: 320,
    getMaxSize: () => Math.min(680, Math.floor(window.innerWidth * 0.56), window.innerWidth - 460),
  });

  useEffect(() => {
    if (open) {
      setMounted(true);
      return;
    }
    const timer = window.setTimeout(() => setMounted(false), 240);
    return () => window.clearTimeout(timer);
  }, [open]);

  useEscapeKey(open, () => {
    if (activeModal || lightboxUrl) return;
    onClose();
  });

  const roomById = useMemo(() => new Map(rooms.map((r) => [r.id, r])), [rooms]);
  const rootById = useMemo(
    () => new Map(workspaces.filter((w) => !w.parent_id).map((w) => [w.id, w.name])),
    [workspaces]
  );

  const awaitingHuddles = useMemo(
    () =>
      rooms
        .filter(
          (r) =>
            Boolean(r.parent_room_id) && isLiveHuddle(r) && getHuddleStatus(r) === "awaiting_human"
        )
        .sort((a, b) => b.updated_at - a.updated_at),
    [rooms]
  );

  const activeWorkOrders = useMemo(() => {
    const dissolvedIds = new Set(rooms.filter((r) => Boolean(r.dissolved_at)).map((r) => r.id));
    const priority = (o: WorkOrder): number => {
      if (o.status === "ready_to_deliver") return 0;
      if (
        o.status === "pending_approval" ||
        o.status === "awaiting_stage_gate" ||
        o.status === "awaiting_review" ||
        o.status === "awaiting_rework"
      ) {
        return 1;
      }
      if (o.status === "running") return 2;
      return 3;
    };
    return workOrders
      .filter(
        (o) =>
          !(o.source_room_id && dissolvedIds.has(o.source_room_id)) &&
          o.status !== "delivered" &&
          o.status !== "cancelled"
      )
      .sort((a, b) => priority(a) - priority(b) || b.updated_at - a.updated_at);
  }, [workOrders, rooms]);

  const pendingLessons = useMemo(
    () =>
      memories
        .filter((m) => m.status === "pending")
        .sort((a, b) => b.updated_at - a.updated_at),
    [memories]
  );

  const approvalCount = pendingInteractions.length + awaitingHuddles.length;
  const totalCount = approvalCount + activeWorkOrders.length + pendingLessons.length;

  const [activeTab, setActiveTab] = useState<PulseDrawerTab>(() => {
    if (storePulseTab) return storePulseTab;
    if (approvalCount > 0) return "approvals";
    if (activeWorkOrders.length > 0) return "tasks";
    if (pendingLessons.length > 0) return "lessons";
    return "approvals";
  });

  useEffect(() => {
    if (storePulseTab) setActiveTab(storePulseTab);
  }, [storePulseTab]);

  const handleDeliverOrder = async (order: WorkOrder) => {
    if (busyId) return;
    setBusyId(order.id);
    try {
      await ipc.deliverWorkOrder(order.id, {});
      toast(t("chat:pulse.deliveredToast", { title: order.title }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const handleReviewLesson = async (
    mem: Memory,
    action: MemoryReviewAction,
    targetRootId?: string | null
  ) => {
    if (busyId) return;
    setBusyId(mem.id);
    try {
      await ipc.reviewMemory(mem.id, action, targetRootId);
      if (action === "approve_project") toast(t("vault:memories.approvedProjectToast"));
      else if (action === "approve_global") toast(t("vault:memories.approvedGlobalToast"));
      else toast(t("vault:memories.dismissedToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyId(null);
    }
  };

  const drawerInner = (
    <>
      <header className="pulse-dock-head">
        <div className="pulse-dock-title-wrap">
          <h2>{t("chat:pulse.title")}</h2>
          <span className="pulse-total-pill">{t("chat:pulse.totalCount", { count: totalCount })}</span>
        </div>

        <div className="pulse-dock-head-actions">
          <button
            type="button"
            className="pulse-link-btn"
            onClick={() => {
              onClose();
              setTab("work");
            }}
          >
            <span>{t("chat:pulse.openWorkPage")}</span>
            <ArrowUpRightIcon size={11} />
          </button>
          <button
            type="button"
            className="icon-only-btn"
            aria-label={t("common:actions.close")}
            onClick={onClose}
          >
            ✕
          </button>
        </div>
      </header>

      <nav className="pulse-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "approvals"}
          className={`pulse-tab-btn ${activeTab === "approvals" ? "active" : ""}`}
          onClick={() => setActiveTab("approvals")}
        >
          {approvalCount > 0 && <span className="pulse-tab-dot is-urgent" aria-hidden="true" />}
          <span>{t("chat:pulse.tabApprovals")}</span>
          <span className="pulse-tab-count">{approvalCount}</span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "tasks"}
          className={`pulse-tab-btn ${activeTab === "tasks" ? "active" : ""}`}
          onClick={() => setActiveTab("tasks")}
        >
          {activeWorkOrders.length > 0 && <span className="pulse-tab-dot is-ok" aria-hidden="true" />}
          <span>{t("chat:pulse.tabTasks")}</span>
          <span className="pulse-tab-count">{activeWorkOrders.length}</span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "lessons"}
          className={`pulse-tab-btn ${activeTab === "lessons" ? "active" : ""}`}
          onClick={() => setActiveTab("lessons")}
        >
          <span>{t("chat:pulse.tabLessons")}</span>
          <span className="pulse-tab-count">{pendingLessons.length}</span>
        </button>
      </nav>

      <div className="pulse-dock-body">
        <div key={activeTab} className="pulse-tab-pane">
        {activeTab === "approvals" && (
          <>
            {approvalCount === 0 ? (
              <div className="pulse-empty">{t("chat:pulse.emptyApprovals")}</div>
            ) : (
              <div className="pulse-stack">
                {pendingInteractions.length > 0 && (
                  <RuntimeInteractionBanner items={pendingInteractions} variant="chat" />
                )}

                {awaitingHuddles.map((huddle) => {
                  const parent = huddle.parent_room_id
                    ? roomById.get(huddle.parent_room_id)
                    : undefined;
                  return (
                    <article key={huddle.id} className="pulse-card is-attention">
                      <div className="pulse-card-top">
                        <span className="badge warn">{t("chat:pulse.huddleAwaitingTag")}</span>
                        <span className="pulse-card-time">{formatTimestamp(huddle.updated_at)}</span>
                      </div>
                      <h3 className="pulse-card-title">{huddle.name}</h3>
                      {parent && <p className="pulse-card-sub">{parent.name}</p>}
                      <div className="pulse-card-ops">
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          onClick={() => {
                            onClose();
                            void selectRoom(huddle.id);
                          }}
                        >
                          {t("chat:pulse.jumpToHuddle")}
                        </button>
                      </div>
                    </article>
                  );
                })}
              </div>
            )}
          </>
        )}

        {activeTab === "tasks" && (
          <>
            {activeWorkOrders.length === 0 ? (
              <div className="pulse-empty">{t("chat:pulse.emptyTasks")}</div>
            ) : (
              <div className="pulse-stack">
                {activeWorkOrders.map((order) => {
                  const isReady = order.status === "ready_to_deliver";
                  const isRunning = order.status === "running";
                  const srcRoom = order.source_room_id
                    ? roomById.get(order.source_room_id)
                    : undefined;
                  const isBusy = busyId === order.id;

                  return (
                    <article
                      key={order.id}
                      className={`pulse-card ${isReady ? "is-ready" : ""}`}
                    >
                      <div className="pulse-card-top">
                        <span className={`badge ${isReady ? "ok" : isRunning ? "primary" : "warn"}`}>
                          {isReady
                            ? t("chat:pulse.readyToDeliverBadge")
                            : isRunning
                              ? t("chat:pulse.runningBadge")
                              : t("chat:pulse.awaitingBadge")}
                        </span>
                        <span className="pulse-card-time">{formatTimestamp(order.updated_at)}</span>
                      </div>
                      <h3 className="pulse-card-title">{order.title}</h3>
                      {srcRoom && <p className="pulse-card-sub">{srcRoom.name}</p>}
                      <div className="pulse-card-ops">
                        {isReady && (
                          <button
                            type="button"
                            className="btn btn-sm btn-primary"
                            disabled={isBusy}
                            onClick={() => void handleDeliverOrder(order)}
                          >
                            {isBusy
                              ? t("chat:pulse.deliveringBtn")
                              : t("chat:pulse.deliverNowBtn")}
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => {
                            onClose();
                            openWorkOrderInHub(order.id);
                          }}
                        >
                          {t("chat:pulse.openOrderDetail")}
                        </button>
                        {srcRoom && (
                          <button
                            type="button"
                            className="pulse-link-btn"
                            onClick={() => {
                              onClose();
                              void selectRoom(srcRoom.id);
                            }}
                          >
                            {t("chat:pulse.jumpToRoom")}
                          </button>
                        )}
                      </div>
                    </article>
                  );
                })}
              </div>
            )}
          </>
        )}

        {activeTab === "lessons" && (
          <>
            {pendingLessons.length === 0 ? (
              <div className="pulse-empty">{t("chat:pulse.emptyLessons")}</div>
            ) : (
              <div className="pulse-stack">
                {pendingLessons.map((mem) => {
                  const isBusy = busyId === mem.id;
                  const wsName = mem.root_workspace_id
                    ? rootById.get(mem.root_workspace_id)
                    : "";
                  return (
                    <article key={mem.id} className="pulse-card">
                      <div className="pulse-card-top">
                        {wsName && <span className="badge">{wsName}</span>}
                        <span className="pulse-card-time">{formatTimestamp(mem.updated_at)}</span>
                      </div>
                      <h3 className="pulse-card-title">{mem.title}</h3>
                      <p className="pulse-card-desc">{mem.content}</p>
                      <div className="pulse-card-ops">
                        {mem.root_workspace_id && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={isBusy}
                            onClick={() =>
                              void handleReviewLesson(mem, "approve_project", mem.root_workspace_id)
                            }
                          >
                            {t("vault:memories.approveProjectBtn")}
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn btn-sm btn-primary"
                          disabled={isBusy}
                          onClick={() => void handleReviewLesson(mem, "approve_global")}
                        >
                          {t("vault:memories.approveGlobalBtn")}
                        </button>
                        <button
                          type="button"
                          className="pulse-link-btn is-danger"
                          disabled={isBusy}
                          onClick={() => void handleReviewLesson(mem, "dismiss")}
                        >
                          {t("vault:memories.dismissBtn")}
                        </button>
                      </div>
                    </article>
                  );
                })}
                <button
                  type="button"
                  className="pulse-footer-jump"
                  onClick={() => {
                    onClose();
                    openProjectVault(null);
                  }}
                >
                  <span>{t("common:shell.knowledgeExperiences")}</span>
                  <ArrowUpRightIcon size={12} />
                </button>
              </div>
            )}
          </>
        )}
        </div>
      </div>
    </>
  );

  if (isMobile) {
    if (!open) return null;
    return (
      <aside
        className="pulse-dock is-mobile-overlay"
        role="complementary"
        aria-label={t("chat:pulse.title")}
      >
        {drawerInner}
      </aside>
    );
  }

  return (
    <div
      className={`pulse-dock-slot ${open ? "is-open" : ""} ${pulsePane.dragging ? "is-dragging" : ""}`}
      style={{ width: open ? pulsePane.size : 0 }}
      aria-hidden={!open}
    >
      {mounted && (
        <aside
          className="pulse-dock"
          role="complementary"
          aria-label={t("chat:pulse.title")}
          style={{ width: pulsePane.size }}
        >
          <div
            className={`resize-handle-x is-left ${pulsePane.dragging ? "active" : ""}`}
            role="separator"
            aria-orientation="vertical"
            {...pulsePane.handleProps}
          />
          {drawerInner}
        </aside>
      )}
    </div>
  );
};
