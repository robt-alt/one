import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { sortRoomsInWorkspace } from "@/features/workspaces/roomOrder";
import { useWorkspaceRoomDrag } from "@/features/workspaces/useWorkspaceRoomDrag";
import {
  WorkspaceHuddleChildren,
  WorkspaceHuddleTogglePill,
} from "@/features/workspaces/WorkspaceHuddleChildren";
import { SelfMemoRoomRow, WorkspaceRoomRow } from "@/features/workspaces/WorkspaceRoomItem";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import type { Room, Workspace } from "@/shared/types/domain";
import { RoomAvatar } from "@/shared/ui/Avatar";
import { BoltIcon, ChatRailIcon, ChevronRightIcon, FolderIcon, PlusIcon } from "@/shared/ui/Icons";
import { formatUnreadBadge } from "@/shared/utils/formatters";
import { isLiveHuddle, sortHuddles } from "@/shared/utils/huddle";
import { buildWorkspaceChildrenMap, buildWorkspacePathMap } from "@/shared/utils/workspaceTree";

function getIndentPx(depth: number): number {
  if (depth <= 0) return 0;
  if (depth === 1) return 10;
  if (depth === 2) return 20;
  if (depth === 3) return 28;
  return 34;
}

interface WorkspaceTreeProps {
  onItemActivated?: () => void;
}

export const WorkspaceTree: React.FC<WorkspaceTreeProps> = ({ onItemActivated }) => {
  const { t } = useTranslation(["workspace", "chat", "common"]);
  const ready = useAppStore((s) => s.ready);
  const bootstrapError = useAppStore((s) => s.bootstrapError);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const collapsedWorkspaces = useAppStore((s) => s.collapsedWorkspaces);
  const thinkingByRoom = useAppStore((s) => s.thinkingByRoom);
  const adminRoutingByTrace = useAppStore((s) => s.adminRoutingByTrace);
  const workOrders = useAppStore((s) => s.workOrders);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);

  const toggleWorkspaceCollapsed = useAppStore((s) => s.toggleWorkspaceCollapsed);
  const expandWorkspaces = useAppStore((s) => s.expandWorkspaces);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const clearActiveRoom = useAppStore((s) => s.clearActiveRoom);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);
  const openModal = useAppStore((s) => s.openModal);

  const [addMenuWsId, setAddMenuWsId] = useState<string | null>(null);
  const [expandedDissolvedWs, setExpandedDissolvedWs] = useState<Record<string, boolean>>({});
  const [huddleExpandedOverride, setHuddleExpandedOverride] = useState<Record<string, boolean>>({});
  const menuContainerRef = useRef<HTMLDivElement | null>(null);
  const closeAddMenu = useCallback(() => setAddMenuWsId(null), []);

  useDismissibleLayer(menuContainerRef, Boolean(addMenuWsId), closeAddMenu);

  const effectiveWorkspaces: Workspace[] = useMemo(() => {
    if (workspaces.length) return workspaces;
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

  const q = searchQuery.trim().toLowerCase();
  const defaultWsId = (effectiveWorkspaces.find((w) => w.is_default) || effectiveWorkspaces[0]).id;

  // Auto-expand the dissolved subgroup or parent huddle tree once when navigating to a room,
  // without overriding explicit user collapse clicks while that room remains active.
  const lastAutoExpandedRoomRef = useRef<string | null>(null);
  useEffect(() => {
    if (!activeRoomId || lastAutoExpandedRoomRef.current === activeRoomId) return;
    const active = rooms.find((r) => r.id === activeRoomId);
    if (!active) return;
    lastAutoExpandedRoomRef.current = activeRoomId;
    const parentId = (active.parent_room_id || "").trim();
    if (parentId) {
      if (isLiveHuddle(active)) {
        setHuddleExpandedOverride((prev) =>
          prev[parentId] === true ? prev : { ...prev, [parentId]: true }
        );
      }
      const parent = rooms.find((r) => r.id === parentId);
      if (parent?.dissolved_at) {
        const wsIds = new Set(effectiveWorkspaces.map((w) => w.id));
        const targetWsId = wsIds.has(parent.workspace_id) ? parent.workspace_id : defaultWsId;
        setExpandedDissolvedWs((prev) =>
          prev[targetWsId] ? prev : { ...prev, [targetWsId]: true }
        );
      }
      return;
    }
    if (!active.dissolved_at) return;
    const wsIds = new Set(effectiveWorkspaces.map((w) => w.id));
    const targetWsId = wsIds.has(active.workspace_id) ? active.workspace_id : defaultWsId;
    setExpandedDissolvedWs((prev) => (prev[targetWsId] ? prev : { ...prev, [targetWsId]: true }));
  }, [activeRoomId, rooms, effectiveWorkspaces, defaultWsId]);

  const childrenByParent = useMemo(
    () => buildWorkspaceChildrenMap(effectiveWorkspaces),
    [effectiveWorkspaces]
  );

  const wsPathById = useMemo(
    () => buildWorkspacePathMap(effectiveWorkspaces),
    [effectiveWorkspaces]
  );

  const selfMemoRooms = useMemo(() => {
    return rooms
      .filter((r) => r.kind === "self")
      .filter((r) => {
        if (!q) return true;
        return (
          r.name.toLowerCase().includes(q) ||
          t("chat:selfMemo.badge").toLowerCase().includes(q)
        );
      })
      .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at - a.updated_at);
  }, [rooms, q, t]);

  const huddlesByParent = useMemo(() => {
    const map = new Map<string, Room[]>();
    for (const r of rooms) {
      const pid = (r.parent_room_id || "").trim();
      if (!pid) continue;
      const list = map.get(pid) || [];
      list.push(r);
      map.set(pid, list);
    }
    for (const [pid, list] of map.entries()) {
      map.set(pid, sortHuddles(list));
    }
    return map;
  }, [rooms]);

  const roomsByWsRef = useRef<Map<string, Room[]>>(new Map());
  const { roomOrderMap, activeDrag, ghostRef, justDraggedRef, startRoomDrag } =
    useWorkspaceRoomDrag({
      searchQuery: q,
      roomsByWsRef,
      onDragStart: closeAddMenu,
    });

  const roomsByWs = useMemo(() => {
    const map = new Map<string, Room[]>();
    effectiveWorkspaces.forEach((w) => map.set(w.id, []));

    const filtered = rooms
      .filter((r) => r.kind !== "self" && !(r.parent_room_id || "").trim())
      .filter((r) => {
        if (!q) return true;
        const wsPath = (wsPathById.get(r.workspace_id) || "").toLowerCase();
        if (r.name.toLowerCase().includes(q) || wsPath.includes(q)) return true;
        const childHuddles = huddlesByParent.get(r.id) || [];
        return childHuddles.some((h) => h.name.toLowerCase().includes(q));
      });

    for (const r of filtered) {
      const tid = map.has(r.workspace_id) ? r.workspace_id : defaultWsId;
      map.get(tid)!.push(r);
    }

    for (const [wsId, list] of map.entries()) {
      map.set(wsId, sortRoomsInWorkspace(wsId, list, roomOrderMap));
    }
    return map;
  }, [effectiveWorkspaces, rooms, q, defaultWsId, wsPathById, roomOrderMap, huddlesByParent]);
  roomsByWsRef.current = roomsByWs;

  const activeRoomIds = useMemo(() => {
    const ids = new Set<string>();
    for (const [rid, agents] of Object.entries(thinkingByRoom)) {
      if (agents && agents.length > 0) ids.add(rid);
    }
    for (const routing of Object.values(adminRoutingByTrace)) {
      if (routing?.room_id) ids.add(routing.room_id);
    }
    for (const ord of workOrders) {
      if (ord.status === "running" && ord.source_room_id) {
        ids.add(ord.source_room_id);
      }
    }
    return ids;
  }, [thinkingByRoom, adminRoutingByTrace, workOrders]);

  const subtreeStats = useMemo(() => {
    type SubtreeStat = { totalRooms: number; totalUnread: number; busy: boolean; visible: boolean };
    const stats = new Map<string, SubtreeStat>();

    const compute = (ws: Workspace): SubtreeStat => {
      if (stats.has(ws.id)) return stats.get(ws.id)!;
      const ownRooms = roomsByWs.get(ws.id) || [];
      const activeOwnRooms = ownRooms.filter((r) => !r.dissolved_at);
      let totalRooms = activeOwnRooms.length;
      let totalUnread = activeOwnRooms.reduce((sum, r) => {
        const childUnread = (huddlesByParent.get(r.id) || [])
          .filter((h) => !h.dissolved_at)
          .reduce((cs, h) => cs + Math.max(0, Number(h.unread_count || 0)), 0);
        return sum + Math.max(0, Number(r.unread_count || 0)) + childUnread;
      }, 0);
      let busy = activeOwnRooms.some(
        (r) =>
          activeRoomIds.has(r.id) ||
          (huddlesByParent.get(r.id) || []).some((h) => !h.dissolved_at && activeRoomIds.has(h.id))
      );
      let anyChildVisible = false;

      for (const child of childrenByParent.get(ws.id) || []) {
        const cs = compute(child);
        totalRooms += cs.totalRooms;
        totalUnread += cs.totalUnread;
        busy = busy || cs.busy;
        anyChildVisible = anyChildVisible || cs.visible;
      }

      const selfMatch = !q || ws.name.toLowerCase().includes(q) || ownRooms.length > 0;
      const entry = {
        totalRooms,
        totalUnread,
        busy,
        visible: !q || selfMatch || anyChildVisible,
      };
      stats.set(ws.id, entry);
      return entry;
    };

    for (const ws of effectiveWorkspaces) {
      compute(ws);
    }
    return stats;
  }, [effectiveWorkspaces, roomsByWs, childrenByParent, activeRoomIds, huddlesByParent, q]);

  const pendingChatByRoom = useMemo(() => {
    const map = new Map<string, number>();
    for (const item of pendingInteractions) {
      if (!item.order_id && item.room_id) {
        map.set(item.room_id, (map.get(item.room_id) || 0) + 1);
      }
    }
    return map;
  }, [pendingInteractions]);

  const openAddChat = (wsId: string) => {
    setAddMenuWsId(null);
    expandWorkspaces([wsId]);
    startNewChiefChat(wsId);
    onItemActivated?.();
  };

  const openAddSubProject = (ws: Workspace) => {
    setAddMenuWsId(null);
    if (ws.is_default) {
      openModal({ type: "workspace", existing: null });
      return;
    }
    expandWorkspaces([ws.id]);
    openModal({ type: "workspace", existing: null, initialParentId: ws.id });
  };

  const renderRoom = (r: Room, wsId: string) => {
    const isDragging = activeDrag?.room.id === r.id;
    const dropPos =
      activeDrag &&
      activeDrag.wsId === wsId &&
      activeDrag.targetRoomId === r.id &&
      activeDrag.room.id !== r.id
        ? activeDrag.position
        : null;

    const allChildHuddles = huddlesByParent.get(r.id) || [];
    const liveChildHuddles = allChildHuddles.filter(isLiveHuddle);
    // Keep the left sidebar focused strictly on live huddles (`active` / `awaiting_human`);
    // archived/terminated huddles live in the main group's Huddles history drawer (and still
    // surface during explicit sidebar title search).
    const visibleChildHuddles = q
      ? allChildHuddles.filter((h) => h.name.toLowerCase().includes(q))
      : liveChildHuddles;
    const awaitingCount = liveChildHuddles.filter(
      (h) => h.huddle_status === "awaiting_human"
    ).length;
    const activeHuddleCount = liveChildHuddles.length - awaitingCount;
    const hasLiveHuddle = liveChildHuddles.length > 0;
    const huddlesExpanded =
      (Boolean(q) && visibleChildHuddles.length > 0) ||
      (hasLiveHuddle &&
        (r.id in huddleExpandedOverride ? huddleExpandedOverride[r.id] : true));

    return (
      <WorkspaceRoomRow
        key={r.id}
        room={r}
        isActive={r.id === activeRoomId}
        busyCount={thinkingByRoom[r.id]?.length || 0}
        isActiveExec={activeRoomIds.has(r.id)}
        pendingApprovalCount={pendingChatByRoom.get(r.id) || 0}
        isDragging={isDragging}
        dropPos={dropPos}
        onPointerDown={(e) => startRoomDrag(e, r, wsId)}
        onClick={() => {
          if (justDraggedRef.current) return;
          if (r.id === activeRoomId) clearActiveRoom();
          else void selectRoom(r.id);
          onItemActivated?.();
        }}
        extraSubIcons={
          hasLiveHuddle ? (
            <WorkspaceHuddleTogglePill
              totalCount={liveChildHuddles.length}
              awaitingCount={awaitingCount}
              activeCount={activeHuddleCount}
              expanded={huddlesExpanded}
              onToggle={() =>
                setHuddleExpandedOverride((prev) => ({
                  ...prev,
                  [r.id]: !huddlesExpanded,
                }))
              }
            />
          ) : undefined
        }
      >
        {huddlesExpanded && visibleChildHuddles.length > 0 ? (
          <WorkspaceHuddleChildren
            huddles={visibleChildHuddles}
            activeRoomId={activeRoomId}
            activeRoomIds={activeRoomIds}
            onSelectRoom={(id) => void selectRoom(id)}
          />
        ) : undefined}
      </WorkspaceRoomRow>
    );
  };

  const renderWorkspaceNode = (ws: Workspace, depth: number): React.ReactNode => {
    const stat = subtreeStats.get(ws.id);
    if (q && stat && !stat.visible) return null;

    const wsRooms = roomsByWs.get(ws.id) || [];
    const activeWsRooms = wsRooms.filter((r) => !r.dissolved_at);
    const dissolvedWsRooms = wsRooms
      .filter((r) => Boolean(r.dissolved_at))
      .sort(
        (a, b) =>
          (b.dissolved_at || b.updated_at || 0) - (a.dissolved_at || a.updated_at || 0)
      );
    const childWorkspaces = (childrenByParent.get(ws.id) || []).filter(
      (c) => !q || subtreeStats.get(c.id)?.visible
    );
    const collapsed = !q && collapsedWorkspaces.includes(ws.id);
    const menuOpen = addMenuWsId === ws.id;
    const isEmpty =
      activeWsRooms.length === 0 && dissolvedWsRooms.length === 0 && childWorkspaces.length === 0;
    const dissolvedOpen = Boolean(q) || Boolean(expandedDissolvedWs[ws.id]);
    const indentPx = getIndentPx(depth);

    return (
      <div
        key={ws.id}
        className={`ws-group ${depth > 0 ? "nested" : ""} ${collapsed ? "collapsed" : ""}`}
      >
        <div
          className={`ws-group-header ${menuOpen ? "menu-open" : ""}`}
          style={depth > 0 ? { paddingLeft: indentPx + 6 } : undefined}
          title={ws.cwd ? `${ws.name} (${ws.cwd})` : ws.name}
          onClick={() => toggleWorkspaceCollapsed(ws.id)}
        >
          {depth > 0 && (
            <span
              className="ws-tree-guide"
              style={{ left: Math.max(4, indentPx - 2) }}
              aria-hidden="true"
            />
          )}
          <span className="ws-chevron">
            <ChevronRightIcon size={12} />
          </span>
          <span className="ws-folder-icon">
            <FolderIcon size={14} />
          </span>
          <span className="ws-group-name">{ws.name}</span>
          {collapsed && stat?.busy && (
            <span className="room-active-bolt is-inline" title={t("workspace:busyTip")}>
              <BoltIcon size={11} />
            </span>
          )}
          {collapsed && (stat?.totalUnread || 0) > 0 ? (
            <span
              className="ws-unread-badge"
              title={t("workspace:unreadTip", { count: stat?.totalUnread || 0 })}
            >
              {formatUnreadBadge(stat?.totalUnread || 0)}
            </span>
          ) : (
            <span className="ws-group-count">{stat?.totalRooms || 0}</span>
          )}
          <div className="ws-group-actions">
            <div
              className="ws-add-menu-wrap"
              ref={menuOpen ? menuContainerRef : undefined}
              onClick={(e) => e.stopPropagation()}
            >
              <button
                type="button"
                className={`ws-act-btn ${menuOpen ? "active" : ""}`}
                title={t("workspace:addMenuTip")}
                onClick={(e) => {
                  e.stopPropagation();
                  setAddMenuWsId((cur) => (cur === ws.id ? null : ws.id));
                }}
              >
                ＋
              </button>
              {menuOpen && (
                <div className="ws-add-popover" role="menu">
                  <button
                    type="button"
                    className="ws-add-popover-item"
                    role="menuitem"
                    onClick={() => openAddChat(ws.id)}
                  >
                    <ChatRailIcon size={14} />
                    <span>{t("workspace:addChat")}</span>
                  </button>
                  <button
                    type="button"
                    className="ws-add-popover-item"
                    role="menuitem"
                    onClick={() => openAddSubProject(ws)}
                  >
                    <FolderIcon size={14} />
                    <span>
                      {ws.is_default ? t("workspace:newWorkspace") : t("workspace:addSubProject")}
                    </span>
                  </button>
                </div>
              )}
            </div>
            <button
              type="button"
              className="ws-act-btn"
              title={t("workspace:editTip")}
              onClick={(e) => {
                e.stopPropagation();
                setAddMenuWsId(null);
                openModal({ type: "workspace", existing: ws });
              }}
            >
              ⋯
            </button>
          </div>
        </div>
        {!collapsed && (
          <div
            className={`ws-group-items ${depth > 0 ? "nested" : ""}`}
            data-ws-rooms-container={ws.id}
          >
            {childWorkspaces.map((child) => renderWorkspaceNode(child, depth + 1))}
            {activeWsRooms.map((room) => renderRoom(room, ws.id))}
            {dissolvedWsRooms.length > 0 && (
              <div className={`ws-dissolved-group ${dissolvedOpen ? "open" : "collapsed"}`}>
                <button
                  type="button"
                  className="ws-dissolved-header"
                  onClick={() =>
                    setExpandedDissolvedWs((prev) => ({
                      ...prev,
                      [ws.id]: !dissolvedOpen,
                    }))
                  }
                >
                  <span className="ws-chevron">
                    <ChevronRightIcon size={11} />
                  </span>
                  <span className="ws-dissolved-title">{t("workspace:dissolvedGroupTitle")}</span>
                  <span className="ws-group-count">{dissolvedWsRooms.length}</span>
                </button>
                {dissolvedOpen && (
                  <div className="ws-dissolved-items">
                    {dissolvedWsRooms.map((room) => renderRoom(room, ws.id))}
                  </div>
                )}
              </div>
            )}
            {isEmpty && (
              <div className="ws-empty-actions">
                <button
                  type="button"
                  className="ws-empty-cta"
                  onClick={() => openAddChat(ws.id)}
                >
                  ＋ {t("workspace:addChat")}
                </button>
                {!ws.is_default && (
                  <button
                    type="button"
                    className="ws-empty-cta"
                    onClick={() => openAddSubProject(ws)}
                  >
                    ＋ {t("workspace:addSubProject")}
                  </button>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    );
  };

  const rootWorkspaces = (childrenByParent.get("") || []).filter(
    (w) => !q || subtreeStats.get(w.id)?.visible
  );

  return (
    <>
      {selfMemoRooms.length > 0 && (
        <div className="ws-pinned-standalone">
          {selfMemoRooms.map((r) => (
            <SelfMemoRoomRow
              key={r.id}
              room={r}
              isActive={r.id === activeRoomId}
              isActiveExec={activeRoomIds.has(r.id)}
              onClick={() => {
                if (r.id === activeRoomId) clearActiveRoom();
                else void selectRoom(r.id);
              }}
            />
          ))}
        </div>
      )}

      <div className="ws-toolbar-row">
        <span>{t("workspace:sectionTitle")}</span>
        <button
          type="button"
          className="ws-toolbar-plus-btn"
          data-tour="new-project-btn"
          title={t("workspace:newWorkspace")}
          aria-label={t("workspace:newWorkspace")}
          onClick={() => openModal({ type: "workspace", existing: null })}
        >
          <PlusIcon size={12} />
        </button>
      </div>

      {!ready && workspaces.length === 0 ? (
        <div className="empty-inline">
          {bootstrapError ? (
            <div style={{ display: "flex", flexDirection: "column", gap: 8, alignItems: "center" }}>
              <span>{bootstrapError}</span>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void bootstrap().catch(() => {})}
              >
                {t("common:actions.retry")}
              </button>
            </div>
          ) : (
            t("common:status.loading")
          )}
        </div>
      ) : rootWorkspaces.length === 0 ? (
        <div className="empty-inline">{t("workspace:emptySearch")}</div>
      ) : (
        rootWorkspaces.map((ws) => renderWorkspaceNode(ws, 0))
      )}

      {activeDrag &&
        createPortal(
          <div ref={ghostRef} className="ws-room-drag-ghost" aria-hidden="true">
            <RoomAvatar room={activeDrag.room} />
            <span className="ws-room-drag-ghost-name">{activeDrag.room.name}</span>
          </div>,
          document.body
        )}
    </>
  );
};
