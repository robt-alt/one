import type React from "react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { AppLaunchScreen } from "@/app/AppLaunchScreen";
import { ModalRoot } from "@/app/ModalRoot";
import { useAppStore } from "@/app/store";
import { useAppBootstrap } from "@/app/useAppBootstrap";
import { ChatView } from "@/features/chat/ChatView";
import { RoomDocDock } from "@/features/chat/RoomDocDock";
import { ContactDetail } from "@/features/contacts/ContactDetail";
import { ContactsSideList } from "@/features/contacts/ContactsSideList";
import { LocalFileDock } from "@/features/files/LocalFileDock";
import { SpotlightTour } from "@/features/onboarding/SpotlightTour";
import { ProjectSpaceDock } from "@/features/projectSpace/ProjectSpaceDock";
import { ProjectSpaceHome } from "@/features/projectSpace/ProjectSpaceHome";
import { ProjectSpaceView } from "@/features/projectSpace/ProjectSpaceView";
import { PlatformSettingsView } from "@/features/settings/PlatformSettingsView";
import { TaskCenterButton } from "@/features/tasks/TaskCenter";
import { VaultSideList } from "@/features/vault/VaultSideList";
import { VaultView } from "@/features/vault/VaultView";
import { WorkFloatingProgressBar } from "@/features/work/WorkFloatingProgressBar";
import { WorkHubView } from "@/features/work/WorkHubView";
import { WorkOrderDetailModal } from "@/features/work/WorkOrderDetailModal";
import { WorkspaceTree } from "@/features/workspaces/WorkspaceTree";
import { FEATURE_FLAGS } from "@/shared/config/features";
import { useResizablePane } from "@/shared/hooks/useResizablePane";
import { UserAvatar } from "@/shared/ui/Avatar";
import {
  BookOpenIcon,
  ChatRailIcon,
  ChevronRightIcon,
  ContactsRailIcon,
  SettingsRailIcon,
  VaultRailIcon,
  WorkRailIcon,
} from "@/shared/ui/Icons";
import { ImageLightbox, ToastHost } from "@/shared/ui/Overlays";
import { formatUnreadBadge } from "@/shared/utils/formatters";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

export const AppShell: React.FC = () => {
  useAppBootstrap();
  const { t } = useTranslation(["common", "projectSpace", "chat", "work"]);
  const ready = useAppStore((s) => s.ready);
  const bootstrapStage = useAppStore((s) => s.bootstrapStage);
  const bootstrapError = useAppStore((s) => s.bootstrapError);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const tab = useAppStore((s) => s.tab);
  const rooms = useAppStore((s) => s.rooms);
  const settings = useAppStore((s) => s.settings);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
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
  const localFileDockHistory = useAppStore((s) => s.localFileDockHistory);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const workDeliveryDrawerOpen = useAppStore((s) => s.workDeliveryDrawerOpen);
  const searchQuery = useAppStore((s) => s.searchQuery);

  const setTab = useAppStore((s) => s.setTab);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const openModal = useAppStore((s) => s.openModal);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const closeProjectSpaceDrawer = useAppStore((s) => s.closeProjectSpaceDrawer);
  const closeRoomDocDock = useAppStore((s) => s.closeRoomDocDock);
  const goBackLocalFileDock = useAppStore((s) => s.goBackLocalFileDock);
  const closeLocalFileDock = useAppStore((s) => s.closeLocalFileDock);
  const closeWorkDeliveryDock = useAppStore((s) => s.closeWorkDeliveryDock);

  const sidebar = useResizablePane({
    storageKey: "one_sidebar_width",
    direction: "x",
    defaultSize: 288,
    minSize: 236,
    getMaxSize: () => Math.min(440, window.innerWidth - 68 - 460),
  });

  const dockPane = useResizablePane({
    storageKey: "one_pspace_dock_width",
    direction: "x",
    defaultSize: 396,
    minSize: 280,
    getMaxSize: () => Math.min(580, window.innerWidth - 68 - 400),
  });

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

  const sideTitle =
    tab === "messages"
      ? t("common:nav.messages")
      : tab === "contacts"
        ? t("common:nav.contacts")
        : t("common:nav.vault");

  const activeSidePane = showLeftDock ? dockPane : sidebar;

  return (
    <>
      {ready && (
        <div className="app-shell">
      <aside className="nav-rail">
        <button
          type="button"
          className="rail-user-avatar-btn"
          title={t("chat:userProfileModal.title")}
          aria-label={t("chat:userProfileModal.title")}
          onClick={() => openModal({ type: "userProfile" })}
        >
          <UserAvatar />
        </button>

        <button
          type="button"
          className={`rail-btn ${tab === "messages" ? "active" : ""}`}
          onClick={() => setTab("messages")}
        >
          <ChatRailIcon />
          <span>{t("nav.messages")}</span>
          {pendingChatInteractions > 0 ? (
            <span className="rail-unread-badge is-attention">
              {formatUnreadBadge(totalUnread + pendingChatInteractions)}
            </span>
          ) : (
            totalUnread > 0 && (
              <span className="rail-unread-badge">{formatUnreadBadge(totalUnread)}</span>
            )
          )}
        </button>

        <button
          type="button"
          className={`rail-btn ${tab === "contacts" ? "active" : ""}`}
          onClick={() => setTab("contacts")}
        >
          <ContactsRailIcon />
          <span>{t("nav.contacts")}</span>
        </button>

        {FEATURE_FLAGS.VAULT_ENABLED && (
          <button
            type="button"
            className={`rail-btn ${tab === "vault" ? "active" : ""}`}
            onClick={() => setTab("vault")}
          >
            <VaultRailIcon />
            <span>{t("common:nav.vault")}</span>
            {pendingMemoriesCount > 0 && (
              <span className="rail-unread-badge is-attention">
                {formatUnreadBadge(pendingMemoriesCount)}
              </span>
            )}
          </button>
        )}

        <button
          type="button"
          className={`rail-btn ${tab === "projectSpace" ? "active" : ""}`}
          onClick={() => setTab("projectSpace")}
        >
          <BookOpenIcon size={21} />
          <span>{t("common:nav.projectSpace")}</span>
        </button>

        <button
          type="button"
          className={`rail-btn ${tab === "work" ? "active" : ""}`}
          onClick={() => setTab("work")}
        >
          <WorkRailIcon size={21} />
          <span>{t("common:nav.work")}</span>
          {(activeWorkBadgeCount > 0 || pendingWorkbenchInteractions > 0) && (
            <span
              className={`rail-unread-badge ${pendingWorkbenchInteractions > 0 ? "is-attention" : ""}`}
            >
              {formatUnreadBadge(Math.max(activeWorkBadgeCount, pendingWorkbenchInteractions))}
            </span>
          )}
        </button>

        <div className="rail-spacer" />

        <TaskCenterButton />

        <button
          type="button"
          className={`rail-btn rail-btn-icon ${tab === "settings" ? "active" : ""}`}
          title={
            hasAppUpdateBadge && appUpdateState?.latest_version
              ? t("nav.settingsUpdateAvailable", { version: `v${appUpdateState.latest_version}` })
              : t("nav.settings")
          }
          aria-label={t("nav.settings")}
          onClick={() => setTab("settings")}
        >
          <SettingsRailIcon size={20} />
          {hasAppUpdateBadge && <span className="rail-update-dot" aria-hidden="true" />}
        </button>
      </aside>

      <aside
        className={`side-panel ${showLeftDock ? "is-space-dock" : ""}`}
        style={{
          width: activeSidePane.size,
          display:
            showFileDock || (tab !== "settings" && tab !== "projectSpace" && tab !== "work")
              ? undefined
              : "none",
        }}
      >
        {showFileDock && localFileDockTarget && (
          <LocalFileDock
            target={localFileDockTarget}
            canGoBack={localFileDockHistory.length > 0}
            onGoBack={goBackLocalFileDock}
            onCollapse={closeLocalFileDock}
          />
        )}
        {!showFileDock && showRoomDocDock && activeRoom && roomDocDockTarget && (
          <RoomDocDock
            room={activeRoom}
            docId={roomDocDockTarget.docId}
            onCollapse={closeRoomDocDock}
          />
        )}
        {!showFileDock && !showRoomDocDock && showSpaceDock && activeRoom && (
          <ProjectSpaceDock room={activeRoom} onCollapse={closeProjectSpaceDrawer} />
        )}
        <div
          style={{
            display: showLeftDock ? "none" : "flex",
            flexDirection: "column",
            flex: 1,
            minHeight: 0,
          }}
        >
          <div className="side-header">
            <h2>{sideTitle}</h2>
            <div className="side-actions">
              {tab === "messages" && (
                <button
                  type="button"
                  className="icon-btn"
                  onClick={() => openModal({ type: "importHarness" })}
                >
                  {t("actions.import")}
                </button>
              )}
              {(tab === "messages" || tab === "contacts") && (
                <button
                  type="button"
                  className="icon-btn"
                  data-tour="add-friend-btn"
                  onClick={() => openModal({ type: "agent", existing: null })}
                >
                  + {t("actions.addFriend")}
                </button>
              )}
              {tab === "messages" && (
                <button
                  type="button"
                  className="icon-btn primary-tint"
                  data-tour="new-group-btn"
                  onClick={() => openModal({ type: "createGroup" })}
                >
                  + {t("common:actions.newGroup")}
                </button>
              )}
            </div>
          </div>

          <div className="side-search">
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={
                tab === "vault"
                  ? t("common:search.vaultPlaceholder")
                  : tab === "contacts"
                    ? t("common:search.contactsPlaceholder")
                    : t("common:search.sidePlaceholder")
              }
            />
          </div>

          <div className="side-list">
            <div style={{ display: tab === "messages" ? "contents" : "none" }}>
              <WorkspaceTree />
            </div>
            {tab === "contacts" && <ContactsSideList />}
            {FEATURE_FLAGS.VAULT_ENABLED && tab === "vault" && <VaultSideList />}
          </div>
        </div>

        <div
          className={`resize-handle-x ${activeSidePane.dragging ? "active" : ""}`}
          role="separator"
          aria-orientation="vertical"
          {...activeSidePane.handleProps}
        />
      </aside>

      <main className="main-stage">
        {tab === "messages" && activeRoomHasProject && (
          <button
            type="button"
            className={`pspace-edge-tab ${showLeftDock ? "is-open" : ""} ${
              !showLeftDock && rememberedDoc ? "has-doc" : ""
            }`}
            title={
              showLeftDock
                ? t("projectSpace:dock.collapseTip")
                : rememberedDoc
                  ? t("projectSpace:dock.expandDocTip", { title: rememberedDoc.title })
                  : t("projectSpace:dock.expandSpaceTip", {
                      name: activeRoomRootWs?.name || t("common:labels.defaultWorkspace"),
                    })
            }
            onClick={() => {
              if (showFileDock) closeLocalFileDock();
              else if (showRoomDocDock) closeRoomDocDock();
              else if (showSpaceDock) closeProjectSpaceDrawer();
              else openProjectSpaceDrawer(null);
            }}
          >
            {showLeftDock ? (
              <ChevronRightIcon size={12} className="pspace-flip-left" />
            ) : (
              <>
                {rememberedDoc && <span className="pspace-edge-dot" aria-hidden="true" />}
                <BookOpenIcon size={13} />
                <span className="pspace-edge-label">{t("projectSpace:dock.edgeLabel")}</span>
              </>
            )}
          </button>
        )}

        <div
          style={{
            display: tab === "messages" ? "flex" : "none",
            flex: 1,
            minWidth: 0,
            minHeight: 0,
            flexDirection: "column",
          }}
        >
          <ChatView
            renderFloatingWorkBar={(roomId) => <WorkFloatingProgressBar roomId={roomId} />}
          />
        </div>
        {tab === "contacts" && <ContactDetail />}
        {FEATURE_FLAGS.VAULT_ENABLED && tab === "vault" && <VaultView />}
        {tab === "projectSpace" &&
          (selectedSpaceRootId ? (
            <ProjectSpaceView rootWorkspaceId={selectedSpaceRootId} />
          ) : (
            <ProjectSpaceHome />
          ))}
        {tab === "work" && <WorkHubView />}
        {tab === "settings" && <PlatformSettingsView />}
      </main>

      {showWorkDetailModal && activeRoom && (
        <WorkOrderDetailModal
          orderId={activeWorkOrderId}
          roomId={activeRoom.id}
          onClose={closeWorkDeliveryDock}
        />
      )}

      {ready && !settings.admin_onboarding_completed && <SpotlightTour />}
      <ModalRoot />
      <ToastHost />
      <ImageLightbox />
        </div>
      )}
      <AppLaunchScreen
        ready={ready}
        stage={bootstrapStage}
        error={bootstrapError}
        onRetry={() => void bootstrap()}
      />
    </>
  );
};
