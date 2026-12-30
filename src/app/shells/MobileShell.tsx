import { useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useShellMetrics } from "@/app/shells/useShellMetrics";
import { useAppStore } from "@/app/store";
import { SpaceSwitcherPopover } from "@/features/spaces/SpaceSwitcherPopover";
import {
  getSpaceBadgeColor,
  getSpaceDisplayName,
  getSpaceMonogram,
} from "@/features/spaces/spaceUtils";
import { AppsHubView } from "@/features/apps/AppsHubView";
import { AutomationHubView } from "@/features/automation/AutomationHubView";
import { ChatView } from "@/features/chat/ChatView";
import { RoomDocDock } from "@/features/chat/RoomDocDock";
import { ContactDetail } from "@/features/contacts/ContactDetail";
import { ContactsSideList } from "@/features/contacts/ContactsSideList";
import { TeamCliAccessView } from "@/features/contacts/TeamCliAccessView";
import { LocalFileDock } from "@/features/files/LocalFileDock";
import { KnowledgeExperienceView } from "@/features/projectSpace/KnowledgeExperienceView";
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
import { UserAvatar } from "@/shared/ui/Avatar";
import {
  BookOpenIcon,
  ChatRailIcon,
  ChevronLeftIcon,
  ContactsRailIcon,
  PlusIcon,
  SettingsRailIcon,
  VaultRailIcon,
  TasksRailIcon,
} from "@/shared/ui/Icons";
import { formatUnreadBadge } from "@/shared/utils/formatters";

/**
 * Mobile / PWA Feishu-style single-pane shell:
 * - Bottom tab bar on root views (`messages`, `work`, `projectSpace`, `contacts`, `settings`)
 * - Full-screen drill-down into active chats, contact details, project docs, and file previews
 * - Visual-viewport aware height (`--app-vvh`) + safe-area insets for iOS/Android
 */
export const MobileShell: React.FC = () => {
  const { t } = useTranslation(["common", "projectSpace", "chat", "work", "contacts"]);
  const mobileView = useAppStore((s) => s.mobileView);
  const transportMode = useAppStore((s) => s.transportMode);
  const connectionStatus = useAppStore((s) => s.connectionStatus);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const roomDocDockTarget = useAppStore((s) => s.roomDocDockTarget);
  const localFileDockTarget = useAppStore((s) => s.localFileDockTarget);
  const localFileDockHistory = useAppStore((s) => s.localFileDockHistory);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const spaces = useAppStore((s) => s.spaces);
  const teamSubView = useAppStore((s) => s.teamSubView);
  const knowledgeSubView = useAppStore((s) => s.knowledgeSubView);
  const spaceBtnRef = useRef<HTMLButtonElement>(null);
  const [spaceMenuOpen, setSpaceMenuOpen] = useState(false);

  const activeSpace = useMemo(
    () => spaces.find((sp) => sp.id === activeSpaceId) || spaces[0] || null,
    [spaces, activeSpaceId]
  );
  const activeSpaceName = getSpaceDisplayName(activeSpace, t("common:spaces.defaultName"));
  const activeSpaceMonogram = getSpaceMonogram(activeSpace, activeSpaceName);
  const activeSpaceColor = getSpaceBadgeColor(activeSpace);

  const setTab = useAppStore((s) => s.setTab);
  const setMobileView = useAppStore((s) => s.setMobileView);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const openModal = useAppStore((s) => s.openModal);
  const openRemoteSetup = useAppStore((s) => s.openRemoteSetup);
  const backToProjectSpaceHome = useAppStore((s) => s.backToProjectSpaceHome);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const closeProjectSpaceDrawer = useAppStore((s) => s.closeProjectSpaceDrawer);
  const closeRoomDocDock = useAppStore((s) => s.closeRoomDocDock);
  const goBackLocalFileDock = useAppStore((s) => s.goBackLocalFileDock);
  const closeLocalFileDock = useAppStore((s) => s.closeLocalFileDock);
  const closeWorkDeliveryDock = useAppStore((s) => s.closeWorkDeliveryDock);

  const metrics = useShellMetrics();
  const {
    tab,
    totalUnread,
    activeRoom,
    activeRoomHasProject,
    pendingWorkbenchInteractions,
    pendingChatInteractions,
    pendingMemoriesCount,
    activeWorkBadgeCount,
    hasAppUpdateBadge,
    showFileDock,
    showRoomDocDock,
    showSpaceDock,
    showLeftDock,
    showWorkDetailModal,
    selectedSpaceRootId,
  } = metrics;

  const isInChatDetail = tab === "messages" && mobileView === "detail" && Boolean(activeRoom);
  const isInWorkDetail = tab === "work" && mobileView === "detail" && Boolean(activeWorkOrderId);
  const isInContactDetail = tab === "contacts" && mobileView === "detail";
  const isInVaultDetail = tab === "vault" && mobileView === "detail";
  const isInProjectSpaceDetail = tab === "projectSpace" && Boolean(selectedSpaceRootId);
  const isInSubView =
    isInChatDetail ||
    isInWorkDetail ||
    isInContactDetail ||
    isInVaultDetail ||
    isInProjectSpaceDetail;

  const showBottomNav = !isInSubView && !showLeftDock;
  const showReconnectBanner =
    transportMode === "remote" && connectionStatus !== "connected";

  const rootTitle =
    tab === "messages"
      ? t("common:nav.messages")
      : tab === "work"
        ? t("common:nav.work")
        : tab === "projectSpace"
          ? t("common:nav.projectSpace")
          : tab === "contacts"
            ? t("common:nav.contacts")
            : tab === "automation"
              ? t("common:nav.automation")
              : tab === "apps"
              ? t("common:nav.apps")
              : tab === "vault"
                ? t("common:nav.vault")
                : t("common:nav.settings");

  return (
    <div className="mobile-shell">
      {showReconnectBanner && (
        <div className={`mobile-conn-banner is-${connectionStatus}`} role="status">
          <span className="mobile-conn-banner-dot" aria-hidden="true" />
          <span className="mobile-conn-banner-text">
            {t(`common:remote.status.${connectionStatus}` as never, {
              defaultValue: connectionStatus,
            })}
          </span>
          <button
            type="button"
            className="mobile-conn-banner-btn"
            onClick={openRemoteSetup}
          >
            {t("common:remote.configureShortBtn")}
          </button>
        </div>
      )}

      {/* Top Navigation Bar (hidden inside full-screen ChatView which renders its own header) */}
      {!isInChatDetail && (
        <header className="mobile-top-bar">
          <div className="mobile-top-left">
            {isInContactDetail || isInWorkDetail ? (
              <button
                type="button"
                className="mobile-header-back-btn"
                aria-label={t("common:actions.back")}
                onClick={() => setMobileView("list")}
              >
                <ChevronLeftIcon size={20} />
              </button>
            ) : isInVaultDetail ? (
              <button
                type="button"
                className="mobile-header-back-btn"
                aria-label={t("common:actions.back")}
                onClick={() => setMobileView("list")}
              >
                <ChevronLeftIcon size={20} />
              </button>
            ) : isInProjectSpaceDetail ? (
              <button
                type="button"
                className="mobile-header-back-btn"
                aria-label={t("common:actions.back")}
                onClick={backToProjectSpaceHome}
              >
                <ChevronLeftIcon size={20} />
              </button>
            ) : tab === "vault" ? (
              <button
                type="button"
                className="mobile-header-back-btn"
                aria-label={t("common:actions.back")}
                onClick={() => setTab("settings")}
              >
                <ChevronLeftIcon size={20} />
              </button>
            ) : (
              <button
                type="button"
                className="mobile-avatar-btn"
                aria-label={t("chat:userProfileModal.title")}
                onClick={() => openModal({ type: "userProfile" })}
              >
                <UserAvatar size="sm" />
              </button>
            )}

            <h1 className="mobile-top-title">{rootTitle}</h1>

            {!isInSubView && spaces.length > 0 && (
              <button
                ref={spaceBtnRef}
                type="button"
                className="mobile-space-pill-btn"
                aria-label={t("common:spaces.switcherAriaLabel")}
                onClick={() => setSpaceMenuOpen((v) => !v)}
              >
                <span
                  className="mobile-space-pill-dot"
                  style={{ backgroundColor: activeSpaceColor }}
                  aria-hidden="true"
                >
                  {activeSpaceMonogram}
                </span>
                <span className="mobile-space-pill-name">{activeSpaceName}</span>
              </button>
            )}

            {!isInSubView && transportMode === "remote" && connectionStatus === "connected" && (
              <button
                type="button"
                className="mobile-conn-pill is-connected"
                onClick={openRemoteSetup}
                title={t("common:remote.connectTitle")}
              >
                <span className="mobile-conn-dot" aria-hidden="true" />
                <span>{t("common:remote.onlineShort")}</span>
              </button>
            )}
          </div>

          <div className="mobile-top-actions">
            <TaskCenterButton />
            {tab === "messages" && (
              <button
                type="button"
                className="mobile-top-icon-btn primary-tint"
                aria-label={t("common:actions.newGroup")}
                title={t("common:actions.newGroup")}
                onClick={() => openModal({ type: "createGroup" })}
              >
                <PlusIcon size={16} />
              </button>
            )}
            {tab === "contacts" && !isInContactDetail && (
              <button
                type="button"
                className="mobile-top-icon-btn primary-tint"
                aria-label={t("contacts:team.createAgentFromTemplateBtn")}
                title={t("contacts:team.createAgentFromTemplateBtn")}
                onClick={() => openModal({ type: "agentTemplate" })}
              >
                <PlusIcon size={16} />
              </button>
            )}
            {tab === "settings" && FEATURE_FLAGS.VAULT_ENABLED && (
              <button
                type="button"
                className="mobile-top-pill-btn"
                onClick={() => setTab("vault")}
              >
                <VaultRailIcon size={15} />
                <span>{t("common:nav.vault")}</span>
                {pendingMemoriesCount > 0 && (
                  <span className="mobile-inline-badge">
                    {formatUnreadBadge(pendingMemoriesCount)}
                  </span>
                )}
              </button>
            )}
          </div>
        </header>
      )}

      {/* Main Content Stage */}
      <main className="mobile-body">
        {tab === "messages" && !isInChatDetail && (
          <div className="mobile-list-pane">
            <div className="mobile-search-bar">
              <input
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={t("common:search.sidePlaceholder")}
              />
            </div>
            <div className="mobile-list-scroll">
              <WorkspaceTree />
            </div>
          </div>
        )}

        {isInChatDetail && (
          <div className="mobile-chat-stage">
            <ChatView
              onMobileBack={() => setMobileView("list")}
              renderFloatingWorkBar={(roomId) => <WorkFloatingProgressBar roomId={roomId} />}
            />
            {activeRoomHasProject && !showLeftDock && (
              <button
                type="button"
                className="mobile-space-fab"
                aria-label={t("projectSpace:dock.edgeLabel")}
                title={t("projectSpace:dock.edgeLabel")}
                onClick={() => openProjectSpaceDrawer(null)}
              >
                <BookOpenIcon size={16} />
              </button>
            )}
          </div>
        )}

        {tab === "contacts" && !isInContactDetail && (
          <div className="mobile-list-pane">
            <div className="mobile-search-bar">
              <input
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={t("common:search.contactsPlaceholder")}
              />
            </div>
            <div className="mobile-list-scroll">
              <ContactsSideList />
            </div>
          </div>
        )}
        {isInContactDetail && (
          <div className="mobile-detail-pane">
            {teamSubView === "cli" ? <TeamCliAccessView /> : <ContactDetail />}
          </div>
        )}

        {FEATURE_FLAGS.VAULT_ENABLED && tab === "vault" && !isInVaultDetail && (
          <div className="mobile-list-pane">
            <div className="mobile-search-bar">
              <input
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={t("common:search.vaultPlaceholder")}
              />
            </div>
            <div className="mobile-list-scroll">
              <VaultSideList />
            </div>
          </div>
        )}
        {FEATURE_FLAGS.VAULT_ENABLED && isInVaultDetail && (
          <div className="mobile-detail-pane">
            <VaultView />
          </div>
        )}

        {tab === "projectSpace" && (
          <div className="mobile-detail-pane">
            {knowledgeSubView === "experiences" ? (
              <KnowledgeExperienceView />
            ) : selectedSpaceRootId ? (
              <ProjectSpaceView rootWorkspaceId={selectedSpaceRootId} />
            ) : (
              <ProjectSpaceHome />
            )}
          </div>
        )}

        {tab === "work" && (
          <div className="mobile-detail-pane">
            <WorkHubView
              mobilePane={isInWorkDetail ? "detail" : "list"}
              onSelectOrderMobile={() => setMobileView("detail")}
            />
          </div>
        )}

        {tab === "automation" && (
          <div className="mobile-detail-pane">
            <AutomationHubView />
          </div>
        )}

        {tab === "apps" && (
          <div className="mobile-detail-pane">
            <AppsHubView />
          </div>
        )}

        {tab === "settings" && (
          <div className="mobile-detail-pane">
            <PlatformSettingsView />
          </div>
        )}
      </main>

      {/* Full-Screen Dock Overlay (Project Space / Room Doc / Local File Preview) */}
      {showLeftDock && (
        <div className="mobile-dock-overlay">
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
        </div>
      )}

      {showWorkDetailModal && activeRoom && (
        <WorkOrderDetailModal
          orderId={activeWorkOrderId}
          roomId={activeRoom.id}
          onClose={closeWorkDeliveryDock}
        />
      )}

      {/* Bottom 5-Tab Bar */}
      {showBottomNav && (
        <nav className="mobile-bottom-nav" aria-label={t("common:nav.mobileMainNav")}>
          <button
            type="button"
            className={`mobile-nav-btn ${tab === "messages" ? "active" : ""}`}
            onClick={() => setTab("messages")}
          >
            <span className="mobile-nav-icon-wrap">
              <ChatRailIcon size={21} />
              {pendingChatInteractions > 0 ? (
                <span className="mobile-nav-badge is-attention">
                  {formatUnreadBadge(totalUnread + pendingChatInteractions)}
                </span>
              ) : (
                totalUnread > 0 && (
                  <span className="mobile-nav-badge">{formatUnreadBadge(totalUnread)}</span>
                )
              )}
            </span>
            <span>{t("common:nav.messages")}</span>
          </button>

          <button
            type="button"
            className={`mobile-nav-btn ${tab === "work" ? "active" : ""}`}
            onClick={() => setTab("work")}
          >
            <span className="mobile-nav-icon-wrap">
              <TasksRailIcon size={20} />
              {(activeWorkBadgeCount > 0 || pendingWorkbenchInteractions > 0) && (
                <span
                  className={`mobile-nav-badge ${pendingWorkbenchInteractions > 0 ? "is-attention" : ""}`}
                >
                  {formatUnreadBadge(Math.max(activeWorkBadgeCount, pendingWorkbenchInteractions))}
                </span>
              )}
            </span>
            <span>{t("common:nav.work")}</span>
          </button>

          <button
            type="button"
            className={`mobile-nav-btn ${tab === "projectSpace" ? "active" : ""}`}
            onClick={() => setTab("projectSpace")}
          >
            <span className="mobile-nav-icon-wrap">
              <BookOpenIcon size={20} />
            </span>
            <span>{t("common:nav.projectSpace")}</span>
          </button>

          <button
            type="button"
            className={`mobile-nav-btn ${tab === "contacts" ? "active" : ""}`}
            onClick={() => setTab("contacts")}
          >
            <span className="mobile-nav-icon-wrap">
              <ContactsRailIcon size={21} />
            </span>
            <span>{t("common:nav.contacts")}</span>
          </button>

          <button
            type="button"
            className={`mobile-nav-btn ${tab === "settings" || tab === "vault" ? "active" : ""}`}
            onClick={() => setTab("settings")}
          >
            <span className="mobile-nav-icon-wrap">
              <SettingsRailIcon size={20} />
              {(hasAppUpdateBadge || pendingMemoriesCount > 0) && (
                <span className="mobile-nav-dot" aria-hidden="true" />
              )}
            </span>
            <span>{t("common:nav.settings")}</span>
          </button>
        </nav>
      )}
      <SpaceSwitcherPopover
        open={spaceMenuOpen}
        triggerRef={spaceBtnRef}
        onClose={() => setSpaceMenuOpen(false)}
        variant="mobile"
      />
    </div>
  );
};
