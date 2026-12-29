import { useMemo } from "react";
import { useAppStore } from "@/app/store";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

/**
 * Shared derived shell metrics (unread counts, attention badges, active room/space/dock state)
 * consumed by both `DesktopShell` and `MobileShell` so badge math stays single-sourced.
 */
export function useShellMetrics() {
  const tab = useAppStore((s) => s.tab);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const projectDocProposals = useAppStore((s) => s.projectDocProposals);
  const memories = useAppStore((s) => s.memories);
  const workOrders = useAppStore((s) => s.workOrders);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const activeProjectSpaceRootId = useAppStore((s) => s.activeProjectSpaceRootId);
  const projectSpaceDrawerOpen = useAppStore((s) => s.projectSpaceDrawerOpen);
  const projectSpaceSelectedDocId = useAppStore((s) => s.projectSpaceSelectedDocId);
  const roomDocDockTarget = useAppStore((s) => s.roomDocDockTarget);
  const localFileDockTarget = useAppStore((s) => s.localFileDockTarget);
  const workDeliveryDrawerOpen = useAppStore((s) => s.workDeliveryDrawerOpen);
  const settingsDrawerOpen = useAppStore((s) => s.settingsDrawerOpen);
  const memoryDrawerOpen = useAppStore((s) => s.memoryDrawerOpen);
  const pulseDrawerOpen = useAppStore((s) => s.pulseDrawerOpen);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);
  const leftSidebarOverrideOpen = useAppStore((s) => s.leftSidebarOverrideOpen);

  const totalUnread = useMemo(
    () => rooms.reduce((sum, r) => sum + Math.max(0, Number(r.unread_count || 0)), 0),
    [rooms]
  );

  const activeRoom = useMemo(
    () => (activeRoomId ? rooms.find((r) => r.id === activeRoomId) || null : null),
    [rooms, activeRoomId]
  );
  const activeRoomHasProject = Boolean(activeRoom && activeRoom.kind !== "self");

  const pendingWorkbenchInteractions = useMemo(
    () => pendingInteractions.filter((i) => Boolean(i.order_id)).length,
    [pendingInteractions]
  );

  const pendingChatInteractions = useMemo(
    () => pendingInteractions.filter((i) => !i.order_id).length,
    [pendingInteractions]
  );

  const pendingMemoriesCount = useMemo(
    () => memories.filter((m) => m.status === "pending").length,
    [memories]
  );

  const pendingDocProposalsCount = useMemo(
    () => projectDocProposals.filter((p) => p.status === "pending").length,
    [projectDocProposals]
  );

  const activeWorkBadgeCount = useMemo(() => {
    const dissolvedRoomIds = new Set(rooms.filter((r) => Boolean(r.dissolved_at)).map((r) => r.id));
    const pendingOrderIds = new Set(
      pendingInteractions.filter((i) => Boolean(i.order_id)).map((i) => i.order_id)
    );
    return workOrders.filter(
      (w) =>
        !(w.source_room_id && dissolvedRoomIds.has(w.source_room_id)) &&
        (pendingOrderIds.has(w.id) ||
          w.status === "running" ||
          w.status === "paused" ||
          w.status === "pending_approval" ||
          w.status === "awaiting_stage_gate" ||
          w.status === "awaiting_review" ||
          w.status === "awaiting_rework" ||
          w.status === "ready_to_deliver" ||
          w.status === "failed")
    ).length;
  }, [workOrders, rooms, pendingInteractions]);

  const hasAppUpdateBadge =
    appUpdateState?.status === "available" ||
    appUpdateState?.status === "downloading" ||
    appUpdateState?.status === "installing";

  const showFileDock = Boolean(localFileDockTarget);
  const showRoomDocDock =
    !showFileDock &&
    tab === "messages" &&
    Boolean(roomDocDockTarget && activeRoom && roomDocDockTarget.roomId === activeRoom.id);
  const showSpaceDock =
    !showFileDock &&
    !showRoomDocDock &&
    tab === "messages" &&
    projectSpaceDrawerOpen &&
    activeRoomHasProject;
  const showLeftDock = showFileDock || showRoomDocDock || showSpaceDock;
  const showWorkDetailModal = tab === "messages" && workDeliveryDrawerOpen && Boolean(activeRoom);

  // Global Max-2-Column Law: opening any right drawer automatically folds the left side panel.
  const hasRightDrawerOpen =
    tab === "messages" && (settingsDrawerOpen || memoryDrawerOpen || pulseDrawerOpen);
  const tabSupportsSidePanel = tab === "messages" || tab === "vault";
  const isSidePanelPinned =
    tab === "vault" || (tabSupportsSidePanel && pinnedFlyoutTabs.includes(tab));
  const shouldAutoCollapseSidePanel =
    !showLeftDock && hasRightDrawerOpen && !leftSidebarOverrideOpen;
  const showDesktopSidePanel =
    showLeftDock || (isSidePanelPinned && !shouldAutoCollapseSidePanel) || (tabSupportsSidePanel && leftSidebarOverrideOpen);
  // Only show the inline reopen button when a pinned sidebar was temporarily auto-collapsed by a right drawer.
  const showReopenSideBtn =
    !showDesktopSidePanel && isSidePanelPinned && shouldAutoCollapseSidePanel && tab === "messages";

  const activeRoomRootWs = useMemo(
    () => (activeRoom ? resolveRootWorkspace(workspaces, activeRoom.workspace_id) : null),
    [workspaces, activeRoom]
  );

  const rememberedDoc = useMemo(() => {
    if (!activeRoomRootWs || projectSpaceSelectedDocId === null) return null;
    return (
      projectDocs.find(
        (d) => d.id === projectSpaceSelectedDocId && d.root_workspace_id === activeRoomRootWs.id
      ) || null
    );
  }, [projectDocs, activeRoomRootWs, projectSpaceSelectedDocId]);

  const selectedSpaceRootId = useMemo(() => {
    if (activeProjectSpaceRootId && workspaces.some((w) => w.id === activeProjectSpaceRootId)) {
      return activeProjectSpaceRootId;
    }
    return null;
  }, [activeProjectSpaceRootId, workspaces]);

  return {
    tab,
    totalUnread,
    activeRoom,
    activeRoomHasProject,
    pendingWorkbenchInteractions,
    pendingChatInteractions,
    pendingMemoriesCount,
    pendingDocProposalsCount,
    activeWorkBadgeCount,
    hasAppUpdateBadge,
    showFileDock,
    showRoomDocDock,
    showSpaceDock,
    showLeftDock,
    showWorkDetailModal,
    hasRightDrawerOpen,
    isSidePanelPinned,
    shouldAutoCollapseSidePanel,
    showDesktopSidePanel,
    showReopenSideBtn,
    pinnedFlyoutTabs,
    activeRoomRootWs,
    rememberedDoc,
    selectedSpaceRootId,
  };
}
