import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { WorkDeliveryDock } from "@/features/work/WorkDeliveryDock";
import type { WorkOrder, Workspace } from "@/shared/types/domain";
import { BoltIcon, ChatRailIcon, ChevronRightIcon, FolderIcon } from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";
import {
  countOrderArtifacts,
  isKnowledgeOnlyOrder,
  workStatusBadgeClass,
} from "@/shared/utils/workOrder";
import { buildWorkspaceChildrenMap } from "@/shared/utils/workspaceTree";

type HubFilter = "all" | "pending" | "running" | "ready" | "done";

interface RoomOrderGroup {
  key: string;
  roomId: string;
  label: string;
  isStandalone: boolean;
  isDissolved: boolean;
  orders: WorkOrder[];
  hasRunning: boolean;
  latestUpdatedAt: number;
}

interface WorkspaceSubtreeStat {
  totalOrders: number;
  hasRunning: boolean;
  latestUpdatedAt: number;
}

function getTreeIndentPx(depth: number): number {
  if (depth <= 0) return 0;
  if (depth === 1) return 10;
  if (depth === 2) return 20;
  if (depth === 3) return 28;
  return 28 + (depth - 3) * 8;
}

interface WorkHubViewProps {
  /** Optional mobile single-pane selector ("list" | "detail"). Desktop omits this to keep split view. */
  mobilePane?: "list" | "detail";
  onSelectOrderMobile?: () => void;
}

/**
 * Top-level cross-project Collaboration Workbench (`工作台`) Tab.
 * Mirrors the arbitrary-depth Project -> Sub-project -> ... -> Source Chat hierarchy
 * from the Messages sidebar so every WorkOrder stays under its exact workspace branch.
 */
export const WorkHubView: React.FC<WorkHubViewProps> = ({
  mobilePane,
  onSelectOrderMobile,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const workOrders = useAppStore((s) => s.workOrders);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const workspaces = useAppStore((s) => s.workspaces);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const rooms = useAppStore((s) => s.rooms);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const selectWorkOrder = useAppStore((s) => s.selectWorkOrder);
  const openModal = useAppStore((s) => s.openModal);

  const [filter, setFilter] = useState<HubFilter>("all");
  const [collapsedWorkspaces, setCollapsedWorkspaces] = useState<Record<string, boolean>>({});
  const [collapsedRooms, setCollapsedRooms] = useState<Record<string, boolean>>({});

  const effectiveWorkspaces: Workspace[] = useMemo(() => {
    if (workspaces.length > 0) return workspaces;
    return [
      {
        id: "ws_default",
        name: t("common:labels.defaultWorkspace"),
        cwd: defaultWorkspace,
        description: "",
        parent_id: "",
        is_default: true,
        sort_order: 0,
        created_at: 0,
        updated_at: 0,
      },
    ];
  }, [workspaces, defaultWorkspace, t]);

  const roomById = useMemo(() => new Map(rooms.map((r) => [r.id, r])), [rooms]);

  const pendingCountByOrder = useMemo(() => {
    const map = new Map<string, number>();
    for (const item of pendingInteractions) {
      if (item.order_id) {
        map.set(item.order_id, (map.get(item.order_id) || 0) + 1);
      }
    }
    return map;
  }, [pendingInteractions]);

  const filteredOrders = useMemo(() => {
    return workOrders.filter((o) => {
      const isDissolved = Boolean(o.source_room_id && roomById.get(o.source_room_id)?.dissolved_at);
      const hasPendingInteraction = (pendingCountByOrder.get(o.id) || 0) > 0;
      if (filter === "pending") {
        return (
          !isDissolved &&
          (hasPendingInteraction ||
            o.status === "pending_approval" ||
            o.status === "paused" ||
            o.status === "awaiting_stage_gate" ||
            o.status === "failed")
        );
      }
      if (filter === "running") {
        return (
          !isDissolved &&
          (o.status === "running" ||
            o.status === "awaiting_review" ||
            o.status === "awaiting_rework")
        );
      }
      if (filter === "ready") return !isDissolved && o.status === "ready_to_deliver";
      if (filter === "done") {
        return isDissolved || o.status === "delivered" || o.status === "cancelled";
      }
      return true;
    });
  }, [workOrders, filter, roomById, pendingCountByOrder]);

  const selectedId = useMemo(() => {
    if (activeWorkOrderId && filteredOrders.some((o) => o.id === activeWorkOrderId)) {
      return activeWorkOrderId;
    }
    return filteredOrders[0]?.id || null;
  }, [activeWorkOrderId, filteredOrders]);

  const defaultWsId = (effectiveWorkspaces.find((w) => w.is_default) || effectiveWorkspaces[0]).id;

  const childrenByParent = useMemo(
    () => buildWorkspaceChildrenMap(effectiveWorkspaces),
    [effectiveWorkspaces]
  );

  // Assign each WorkOrder to its exact workspace node (preferring source room's exact workspace
  // so arbitrary nested sub-projects match the Messages sidebar 1:1) and group by source chat.
  const roomGroupsByWs = useMemo(() => {
    const validWsIds = new Set(effectiveWorkspaces.map((w) => w.id));
    const perWsRoomMap = new Map<string, Map<string, RoomOrderGroup>>();
    for (const w of effectiveWorkspaces) {
      perWsRoomMap.set(w.id, new Map());
    }

    for (const ord of filteredOrders) {
      const sourceRoom = ord.source_room_id ? roomById.get(ord.source_room_id) || null : null;
      const rawWsId = sourceRoom?.workspace_id || ord.root_workspace_id || defaultWsId;
      const targetWsId = validWsIds.has(rawWsId) ? rawWsId : defaultWsId;

      const byRoom = perWsRoomMap.get(targetWsId)!;
      const hasSourceRoom = Boolean(ord.source_room_id?.trim());
      const roomKey = hasSourceRoom ? ord.source_room_id.trim() : "__standalone__";
      const roomLabel = sourceRoom?.name
        ? sourceRoom.name
        : hasSourceRoom
          ? t("work:hub.archivedRoomGroup")
          : t("work:hub.standaloneGroup");

      let bucket = byRoom.get(roomKey);
      if (!bucket) {
        bucket = {
          key: `${targetWsId}::${roomKey}`,
          roomId: hasSourceRoom ? roomKey : "",
          label: roomLabel,
          isStandalone: !hasSourceRoom,
          isDissolved: Boolean(sourceRoom?.dissolved_at),
          orders: [],
          hasRunning: false,
          latestUpdatedAt: ord.updated_at,
        };
        byRoom.set(roomKey, bucket);
      }
      bucket.orders.push(ord);
      if (
        !bucket.isDissolved &&
        (ord.status === "running" ||
          ord.status === "awaiting_review" ||
          ord.status === "awaiting_rework")
      ) {
        bucket.hasRunning = true;
      }
      if (ord.updated_at > bucket.latestUpdatedAt) bucket.latestUpdatedAt = ord.updated_at;
    }

    const result = new Map<string, RoomOrderGroup[]>();
    for (const [wsId, byRoom] of perWsRoomMap.entries()) {
      const sorted = Array.from(byRoom.values()).sort((a, b) => {
        if (a.isStandalone !== b.isStandalone) return a.isStandalone ? 1 : -1;
        if (a.hasRunning !== b.hasRunning) return a.hasRunning ? -1 : 1;
        return b.latestUpdatedAt - a.latestUpdatedAt;
      });
      result.set(wsId, sorted);
    }
    return result;
  }, [effectiveWorkspaces, filteredOrders, roomById, defaultWsId, t]);

  // Recursively aggregate counts & running state across arbitrary workspace nesting depth.
  const subtreeStats = useMemo(() => {
    const stats = new Map<string, WorkspaceSubtreeStat>();
    const compute = (ws: Workspace): WorkspaceSubtreeStat => {
      if (stats.has(ws.id)) return stats.get(ws.id)!;
      const ownGroups = roomGroupsByWs.get(ws.id) || [];
      let totalOrders = ownGroups.reduce((sum, g) => sum + g.orders.length, 0);
      let hasRunning = ownGroups.some((g) => g.hasRunning);
      let latestUpdatedAt = ownGroups.reduce(
        (max, g) => Math.max(max, g.latestUpdatedAt),
        0
      );
      for (const child of childrenByParent.get(ws.id) || []) {
        const cs = compute(child);
        totalOrders += cs.totalOrders;
        hasRunning = hasRunning || cs.hasRunning;
        if (cs.latestUpdatedAt > latestUpdatedAt) latestUpdatedAt = cs.latestUpdatedAt;
      }
      const entry = { totalOrders, hasRunning, latestUpdatedAt };
      stats.set(ws.id, entry);
      return entry;
    };
    for (const ws of effectiveWorkspaces) {
      compute(ws);
    }
    return stats;
  }, [effectiveWorkspaces, roomGroupsByWs, childrenByParent]);

  const toggleWorkspace = (wsId: string) =>
    setCollapsedWorkspaces((prev) => ({ ...prev, [wsId]: !prev[wsId] }));

  const toggleRoomGroup = (groupKey: string) =>
    setCollapsedRooms((prev) => ({ ...prev, [groupKey]: !prev[groupKey] }));

  const sortVisibleWorkspaces = (list: Workspace[]): Workspace[] => {
    return list
      .filter((w) => (subtreeStats.get(w.id)?.totalOrders || 0) > 0)
      .sort((a, b) => {
        const sa = subtreeStats.get(a.id);
        const sb = subtreeStats.get(b.id);
        if (Boolean(sa?.hasRunning) !== Boolean(sb?.hasRunning)) {
          return sa?.hasRunning ? -1 : 1;
        }
        return (sb?.latestUpdatedAt || 0) - (sa?.latestUpdatedAt || 0);
      });
  };

  const renderWorkspaceNode = (ws: Workspace, depth: number): React.ReactNode => {
    const stat = subtreeStats.get(ws.id);
    if (!stat || stat.totalOrders === 0) return null;

    const collapsed = Boolean(collapsedWorkspaces[ws.id]);
    const childWorkspaces = sortVisibleWorkspaces(childrenByParent.get(ws.id) || []);
    const ownRoomGroups = roomGroupsByWs.get(ws.id) || [];
    const indentPx = getTreeIndentPx(depth);

    return (
      <div
        key={ws.id}
        className={`wk-hub-project-group ${depth > 0 ? "is-nested" : ""} ${
          collapsed ? "is-collapsed" : ""
        }`}
      >
        <button
          type="button"
          className={`wk-hub-project-head ${depth > 0 ? "is-nested" : ""}`}
          style={depth > 0 ? { paddingLeft: indentPx + 8 } : undefined}
          onClick={() => toggleWorkspace(ws.id)}
        >
          {depth > 0 && (
            <span
              className="wk-hub-tree-guide"
              style={{ left: Math.max(4, indentPx - 1) }}
              aria-hidden="true"
            />
          )}
          <span className={`wk-hub-chevron ${collapsed ? "" : "is-open"}`}>
            <ChevronRightIcon size={11} />
          </span>
          <FolderIcon size={13} className="wk-hub-folder-ico" />
          <span className="wk-hub-project-name">{ws.name}</span>
          {stat.hasRunning && (
            <span className="room-active-bolt is-inline" title={t("work:status.running")}>
              <BoltIcon size={11} />
            </span>
          )}
          <span className="wk-hub-group-cnt">{stat.totalOrders}</span>
        </button>

        {!collapsed && (
          <div className="wk-hub-project-body">
            {childWorkspaces.map((child) => renderWorkspaceNode(child, depth + 1))}

            {ownRoomGroups.map((rg) => {
              const roomCollapsed = Boolean(collapsedRooms[rg.key]);
              const roomIndent = getTreeIndentPx(depth + 1);
              return (
                <div key={rg.key} className="wk-hub-room-group">
                  <button
                    type="button"
                    className="wk-hub-room-head"
                    style={{ paddingLeft: roomIndent + 8 }}
                    onClick={() => toggleRoomGroup(rg.key)}
                  >
                    <span
                      className="wk-hub-tree-guide"
                      style={{ left: Math.max(4, roomIndent - 1) }}
                      aria-hidden="true"
                    />
                    <span className={`wk-hub-chevron ${roomCollapsed ? "" : "is-open"}`}>
                      <ChevronRightIcon size={10} />
                    </span>
                    <ChatRailIcon size={12} />
                    <span className="wk-hub-room-name">{rg.label}</span>
                    {rg.isDissolved && (
                      <span className="room-dissolved-pill">{t("work:detail.dissolvedTag")}</span>
                    )}
                    {rg.hasRunning && (
                      <span
                        className="room-active-bolt is-inline"
                        title={t("work:status.running")}
                      >
                        <BoltIcon size={10} />
                      </span>
                    )}
                    <span className="wk-hub-group-cnt">{rg.orders.length}</span>
                  </button>

                  {!roomCollapsed && (
                    <div
                      className="wk-hub-room-orders"
                      style={{ paddingLeft: roomIndent + 14 }}
                    >
                      {rg.orders.map((ord) => {
                        const arts = countOrderArtifacts(ord);
                        const pendingCnt = pendingCountByOrder.get(ord.id) || 0;
                        return (
                          <button
                            key={ord.id}
                            type="button"
                            className={`wk-hub-item ${selectedId === ord.id ? "active" : ""}`}
                            onClick={() => {
                              selectWorkOrder(ord.id);
                              onSelectOrderMobile?.();
                            }}
                          >
                            <div className="wk-hub-item-top">
                              <span className="wk-hub-item-title">{ord.title}</span>
                              {pendingCnt > 0 ? (
                                <span className="badge warn rti-attention-badge">
                                  {pendingCnt > 1
                                    ? t("common:interaction.floatingBadgeCount", {
                                        count: pendingCnt,
                                      })
                                    : t("common:interaction.floatingBadge")}
                                </span>
                              ) : (
                                <span className={`badge ${workStatusBadgeClass(ord.status)}`}>
                                  {String(
                                    t(`work:status.${ord.status}` as never, {
                                      defaultValue: ord.status,
                                    } as never)
                                  )}
                                </span>
                              )}
                            </div>
                            <div className="wk-hub-item-meta">
                              <span>
                                {isKnowledgeOnlyOrder(ord)
                                  ? t("work:drivers.knowledge_doc")
                                  : t(`work:isolation.${ord.isolation_mode}`)}
                              </span>
                              {arts > 0 && (
                                <span>{t("work:card.artifactsCount", { count: arts })}</span>
                              )}
                              <span className="wk-hub-item-time">
                                {ord.status === "running" && (
                                  <span
                                    className="room-active-bolt is-inline"
                                    title={t("work:status.running")}
                                  >
                                    <BoltIcon size={11} />
                                  </span>
                                )}
                                {formatTimestamp(ord.updated_at)}
                              </span>
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    );
  };

  const visibleRootWorkspaces = sortVisibleWorkspaces(childrenByParent.get("") || []);
  const showListCol = mobilePane !== "detail";
  const showDetailCol = mobilePane !== "list";

  return (
    <div className={`wk-hub ${mobilePane ? `is-mobile-${mobilePane}` : ""}`}>
      {showListCol && (
        <aside className="wk-hub-list-col">
          <div className="wk-hub-head" data-tauri-drag-region>
            <h2>{t("work:hub.title")}</h2>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => openModal({ type: "createWorkOrder" })}
            >
              + {t("work:hub.newOrderBtn")}
            </button>
          </div>

          <div className="wk-hub-tabs">
            {(
              [
                ["all", t("work:hub.filterAll")],
                ["pending", t("work:hub.filterPending")],
                ["running", t("work:hub.filterRunning")],
                ["ready", t("work:hub.filterReady")],
                ["done", t("work:hub.filterDone")],
              ] as Array<[HubFilter, string]>
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                className={`wk-hub-tab ${filter === id ? "active" : ""}`}
                onClick={() => setFilter(id)}
              >
                {label}
              </button>
            ))}
          </div>

          <div className="wk-hub-items">
            {filteredOrders.length === 0 ? (
              <div className="wk-hub-empty">
                <div className="wk-hub-empty-title">{t("work:hub.emptyTitle")}</div>
              </div>
            ) : (
              visibleRootWorkspaces.map((ws) => renderWorkspaceNode(ws, 0))
            )}
          </div>
        </aside>
      )}

      {showDetailCol && (
        <section className="wk-hub-detail-col">
          {selectedId ? (
            <WorkDeliveryDock orderId={selectedId} showJumpToChat />
          ) : (
            <div className="wk-dock-empty">
              <div className="wk-dock-empty-title">{t("work:hub.selectHint")}</div>
            </div>
          )}
        </section>
      )}
    </div>
  );
};
