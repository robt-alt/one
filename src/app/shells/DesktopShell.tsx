import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { DesktopRailFlyout } from "@/app/shells/DesktopRailFlyout";
import { GlobalSearchModal } from "@/app/shells/GlobalSearchModal";
import { useNavigationHistory } from "@/app/shells/useNavigationHistory";
import { useRailHoverFlyout } from "@/app/shells/useRailHoverFlyout";
import { useShellMetrics } from "@/app/shells/useShellMetrics";
import { useAppStore } from "@/app/store";
import { AppsHubView } from "@/features/apps/AppsHubView";
import { AccountMenuPopover } from "@/features/auth/AccountMenuPopover";
import { ChatView } from "@/features/chat/ChatView";
import { RoomDocDock } from "@/features/chat/RoomDocDock";
import { TeamHubView } from "@/features/contacts/TeamHubView";
import { LocalFileDock } from "@/features/files/LocalFileDock";
import { KnowledgeHubView } from "@/features/projectSpace/KnowledgeHubView";
import { ProjectSpaceDock } from "@/features/projectSpace/ProjectSpaceDock";
import { PlatformSettingsView } from "@/features/settings/PlatformSettingsView";
import { TaskCenterButton } from "@/features/tasks/TaskCenter";
import { VaultSideList } from "@/features/vault/VaultSideList";
import { VaultView } from "@/features/vault/VaultView";
import { WorkHubView } from "@/features/work/WorkHubView";
import { WorkOrderDetailModal } from "@/features/work/WorkOrderDetailModal";
import { WorkspaceTree } from "@/features/workspaces/WorkspaceTree";
import { FEATURE_FLAGS } from "@/shared/config/features";
import { DESKTOP_FLYOUT_WIDTH, getDesktopRailWidth } from "@/shared/config/layout";
import { useGlobalShortcut } from "@/shared/hooks/useGlobalShortcut";
import { useResizablePane } from "@/shared/hooks/useResizablePane";
import type { NavTab } from "@/shared/types/domain";
import { UserAvatar } from "@/shared/ui/Avatar";
import {
  AppsRailIcon,
  ArrowLeftIcon,
  ArrowRightIcon,
  BookOpenIcon,
  ChatRailIcon,
  ContactsRailIcon,
  LinkIcon,
  SearchIcon,
  SettingsRailIcon,
  SidebarToggleIcon,
  SquarePenIcon,
  TasksCircleRailIcon,
} from "@/shared/ui/Icons";

/**
 * Minimalist desktop shell (52px slim rail + 248px hover flyout / dockable sidebar + main stage).
 * Enforces the Global Max-2-Column Law: opening any right drawer auto-folds the left sidebar.
 */
export const DesktopShell: React.FC = () => {
  const { t } = useTranslation(["common", "projectSpace", "chat", "work"]);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const transportMode = useAppStore((s) => s.transportMode);
  const connectionStatus = useAppStore((s) => s.connectionStatus);
  const roomDocDockTarget = useAppStore((s) => s.roomDocDockTarget);
  const localFileDockTarget = useAppStore((s) => s.localFileDockTarget);
  const localFileDockHistory = useAppStore((s) => s.localFileDockHistory);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const searchQuery = useAppStore((s) => s.searchQuery);

  const setTab = useAppStore((s) => s.setTab);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const openModal = useAppStore((s) => s.openModal);
  const openRemoteSetup = useAppStore((s) => s.openRemoteSetup);
  const closeProjectSpaceDrawer = useAppStore((s) => s.closeProjectSpaceDrawer);
  const closeRoomDocDock = useAppStore((s) => s.closeRoomDocDock);
  const goBackLocalFileDock = useAppStore((s) => s.goBackLocalFileDock);
  const closeLocalFileDock = useAppStore((s) => s.closeLocalFileDock);
  const closeWorkDeliveryDock = useAppStore((s) => s.closeWorkDeliveryDock);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const setLeftSidebarOverrideOpen = useAppStore((s) => s.setLeftSidebarOverrideOpen);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);

  const searchInputRef = useRef<HTMLInputElement>(null);
  const avatarBtnRef = useRef<HTMLButtonElement>(null);
  const [accountMenuOpen, setAccountMenuOpen] = useState(false);

  // Sync in-memory pinned flyout state across HMR upgrades so newly unpinned defaults apply immediately.
  useEffect(() => {
    try {
      if (!localStorage.getItem("one_pinned_flyout_tabs_v2")) {
        const cur = useAppStore.getState().pinnedFlyoutTabs;
        if (cur.length > 0) {
          useAppStore.setState({ pinnedFlyoutTabs: [], leftSidebarOverrideOpen: false });
        }
      }
    } catch {
      // ignore storage errors
    }
  }, []);

  const metrics = useShellMetrics();
  const {
    tab,
    totalUnread,
    activeRoom,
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
    shouldAutoCollapseSidePanel,
    showDesktopSidePanel,
    showReopenSideBtn,
  } = metrics;

  // Suppress redundant hover flyout only when that exact tab's sidebar is currently docked on screen.
  const suppressedFlyoutTabs = useMemo<NavTab[]>(() => {
    if (tab === "projectSpace" && metrics.pinnedFlyoutTabs.includes("projectSpace")) {
      return ["projectSpace"];
    }
    if (tab === "work" && metrics.pinnedFlyoutTabs.includes("work")) {
      return ["work"];
    }
    if (tab === "settings" && metrics.pinnedFlyoutTabs.includes("settings")) {
      return ["settings"];
    }
    if (tab === "apps" && metrics.pinnedFlyoutTabs.includes("apps")) {
      return ["apps"];
    }
    if (tab === "contacts" && metrics.pinnedFlyoutTabs.includes("contacts")) {
      return ["contacts"];
    }
    if (!showDesktopSidePanel || showLeftDock) return [];
    if (tab === "messages") return [tab];
    return [];
  }, [showDesktopSidePanel, showLeftDock, tab, metrics.pinnedFlyoutTabs]);

  const flyout = useRailHoverFlyout(suppressedFlyoutTabs);
  const navHistory = useNavigationHistory();
  const [globalSearchOpen, setGlobalSearchOpen] = useState(false);

  const sidebar = useResizablePane({
    storageKey: "one_sidebar_width",
    direction: "x",
    defaultSize: Math.max(DESKTOP_FLYOUT_WIDTH, 268),
    minSize: 248,
    getMaxSize: () => Math.min(420, window.innerWidth - getDesktopRailWidth() - 460),
  });

  const dockPane = useResizablePane({
    storageKey: "one_pspace_dock_width",
    direction: "x",
    defaultSize: 396,
    minSize: 280,
    getMaxSize: () => Math.min(580, window.innerWidth - getDesktopRailWidth() - 400),
  });

  const sideTitle =
    tab === "messages"
      ? t("common:nav.messages")
      : tab === "contacts"
        ? t("common:nav.contacts")
        : t("common:nav.vault");

  const activeSidePane = showLeftDock ? dockPane : sidebar;

  const handleRailClick = (target: NavTab) => {
    flyout.closeNow();
    setTab(target);
  };

  const { closeNow } = flyout;
  const handleGlobalSearchClick = useCallback(() => {
    closeNow();
    setLeftSidebarOverrideOpen(false);
    setGlobalSearchOpen((open) => !open);
  }, [closeNow, setLeftSidebarOverrideOpen]);

  useGlobalShortcut("k", handleGlobalSearchClick, {
    mod: true,
    shouldTrigger: () => {
      const { activeModal, lightboxUrl, cloudLoginOpen, teamOnboardingOpen } =
        useAppStore.getState();
      return !activeModal && !lightboxUrl && !cloudLoginOpen && !teamOnboardingOpen;
    },
  });

  const handleReopenSidePanel = () => {
    if (shouldAutoCollapseSidePanel) {
      setLeftSidebarOverrideOpen(true);
    } else if (tab === "messages" || tab === "contacts") {
      toggleFlyoutPinned(tab);
    }
  };

  const handleCollapseSidePanel = () => {
    if (shouldAutoCollapseSidePanel) {
      setLeftSidebarOverrideOpen(false);
    } else if (tab === "messages" || tab === "contacts") {
      toggleFlyoutPinned(tab);
    }
  };

  return (
    <div className="app-shell">
      <header className="app-topbar" data-tauri-drag-region>
        <div className="topbar-nav-history" role="group" aria-label={t("common:nav.mobileMainNav")}>
          <button
            type="button"
            className="topbar-nav-btn"
            title={t("common:shell.navBack")}
            aria-label={t("common:shell.navBack")}
            disabled={!navHistory.canGoBack}
            onClick={() => {
              flyout.closeNow();
              navHistory.goBack();
            }}
          >
            <ArrowLeftIcon size={15} />
          </button>
          <button
            type="button"
            className="topbar-nav-btn"
            title={t("common:shell.navForward")}
            aria-label={t("common:shell.navForward")}
            disabled={!navHistory.canGoForward}
            onClick={() => {
              flyout.closeNow();
              navHistory.goForward();
            }}
          >
            <ArrowRightIcon size={15} />
          </button>
        </div>

        <button
          type="button"
          className="topbar-search-btn"
          title={t("common:shell.globalSearch")}
          aria-label={t("common:shell.globalSearch")}
          onClick={handleGlobalSearchClick}
        >
          <SearchIcon size={14} />
          <span className="topbar-search-label">{t("common:shell.globalSearchPlaceholder")}</span>
        </button>
      </header>

      <div className="app-shell-body">
        <aside className="nav-rail" aria-label={t("common:nav.mobileMainNav")}>
          <button
            type="button"
            className="rail-brand-mark"
            title={t("common:appName")}
            aria-label={t("common:appName")}
            onClick={() => handleRailClick("work")}
          >
            O
          </button>

        {/* 1. Tasks (work) */}
        <button
          type="button"
          className={`rail-btn ${tab === "work" ? "active" : ""} ${
            flyout.hoveredTab === "work" ? "is-flyout-open" : ""
          }`}
          title={
            activeWorkBadgeCount > 0 || pendingWorkbenchInteractions > 0
              ? `${t("common:nav.work")} (${Math.max(activeWorkBadgeCount, pendingWorkbenchInteractions)})`
              : t("common:nav.work")
          }
          aria-label={t("common:nav.work")}
          onMouseEnter={() => flyout.openForTab("work")}
          onMouseLeave={flyout.scheduleClose}
          onClick={() => handleRailClick("work")}
        >
          <TasksCircleRailIcon size={18} />
          {(activeWorkBadgeCount > 0 || pendingWorkbenchInteractions > 0) && (
            <span className="rail-status-dot" aria-hidden="true" />
          )}
        </button>

        {/* 2. Knowledge (projectSpace + legacy vault experiences) */}
        <button
          type="button"
          className={`rail-btn ${tab === "projectSpace" || tab === "vault" ? "active" : ""} ${
            flyout.hoveredTab === "projectSpace" ? "is-flyout-open" : ""
          }`}
          title={
            pendingDocProposalsCount +
              (FEATURE_FLAGS.VAULT_ENABLED ? pendingMemoriesCount : 0) >
            0
              ? `${t("common:nav.projectSpace")} (${
                  pendingDocProposalsCount +
                  (FEATURE_FLAGS.VAULT_ENABLED ? pendingMemoriesCount : 0)
                })`
              : t("common:nav.projectSpace")
          }
          aria-label={t("common:nav.projectSpace")}
          onMouseEnter={() => flyout.openForTab("projectSpace")}
          onMouseLeave={flyout.scheduleClose}
          onClick={() => handleRailClick("projectSpace")}
        >
          <BookOpenIcon size={18} />
          {(pendingDocProposalsCount > 0 ||
            (FEATURE_FLAGS.VAULT_ENABLED && pendingMemoriesCount > 0)) && (
            <span className="rail-status-dot" aria-hidden="true" />
          )}
        </button>

        {/* 3. Team (contacts) */}
        <button
          type="button"
          className={`rail-btn ${tab === "contacts" ? "active" : ""} ${
            flyout.hoveredTab === "contacts" ? "is-flyout-open" : ""
          }`}
          title={t("common:nav.contacts")}
          aria-label={t("common:nav.contacts")}
          onMouseEnter={() => flyout.openForTab("contacts")}
          onMouseLeave={flyout.scheduleClose}
          onClick={() => handleRailClick("contacts")}
        >
          <ContactsRailIcon size={18} />
        </button>

        {/* 4. Chat (messages) */}
        <button
          type="button"
          className={`rail-btn ${tab === "messages" ? "active" : ""} ${
            flyout.hoveredTab === "messages" ? "is-flyout-open" : ""
          }`}
          title={
            totalUnread + pendingChatInteractions > 0
              ? `${t("common:nav.messages")} (${totalUnread + pendingChatInteractions})`
              : t("common:nav.messages")
          }
          aria-label={t("common:nav.messages")}
          onMouseEnter={() => flyout.openForTab("messages")}
          onMouseLeave={flyout.scheduleClose}
          onClick={() => handleRailClick("messages")}
        >
          <ChatRailIcon size={18} />
          {(pendingChatInteractions > 0 || totalUnread > 0) && (
            <span className="rail-status-dot" aria-hidden="true" />
          )}
        </button>

        {/* 5. Apps (apps) */}
        <button
          type="button"
          className={`rail-btn ${tab === "apps" ? "active" : ""} ${
            flyout.hoveredTab === "apps" ? "is-flyout-open" : ""
          }`}
          title={t("common:nav.apps")}
          aria-label={t("common:nav.apps")}
          onMouseEnter={() => flyout.openForTab("apps")}
          onMouseLeave={flyout.scheduleClose}
          onClick={() => handleRailClick("apps")}
        >
          <AppsRailIcon size={18} />
        </button>

        <div className="rail-spacer" data-tauri-drag-region />

        {transportMode === "remote" && (
          <button
            type="button"
            className="rail-btn rail-btn-icon"
            title={t(`common:remote.status.${connectionStatus}` as never, {
              defaultValue: connectionStatus,
            })}
            aria-label={t("common:remote.connectTitle")}
            onClick={openRemoteSetup}
          >
            <LinkIcon size={16} />
            <span
              className={`rail-conn-dot is-${connectionStatus}`}
              aria-hidden="true"
            />
          </button>
        )}

        <TaskCenterButton />

        <button
          type="button"
          className={`rail-btn rail-btn-icon ${tab === "settings" ? "active" : ""} ${
            flyout.hoveredTab === "settings" ? "is-flyout-open" : ""
          }`}
          title={
            hasAppUpdateBadge && appUpdateState?.latest_version
              ? t("nav.settingsUpdateAvailable", { version: `v${appUpdateState.latest_version}` })
              : t("nav.settings")
          }
          aria-label={t("nav.settings")}
          onMouseEnter={() => flyout.openForTab("settings")}
          onMouseLeave={flyout.scheduleClose}
          onClick={() => handleRailClick("settings")}
        >
          <SettingsRailIcon size={18} />
          {hasAppUpdateBadge && <span className="rail-update-dot" aria-hidden="true" />}
        </button>

        <div className="rail-divider" aria-hidden="true" />

        <button
          ref={avatarBtnRef}
          type="button"
          className={`rail-user-avatar-btn ${accountMenuOpen ? "is-open" : ""}`}
          title={
            cloudAuth.mode === "signed_in" && cloudAuth.user
              ? t("common:cloudAuth.railSignedInTip", { email: cloudAuth.user.email })
              : t("common:cloudAuth.railLocalModeTip")
          }
          aria-label={t("common:accountMenu.ariaLabel")}
          aria-haspopup="menu"
          aria-expanded={accountMenuOpen}
          onClick={() => setAccountMenuOpen((v) => !v)}
        >
          <UserAvatar size="sm" />
          {cloudAuth.mode === "signed_in" && (
            <span className="rail-cloud-online-dot" aria-hidden="true" />
          )}
        </button>
      </aside>

      <AccountMenuPopover
        open={accountMenuOpen}
        triggerRef={avatarBtnRef}
        onClose={() => setAccountMenuOpen(false)}
      />

      <DesktopRailFlyout
        hoveredTab={flyout.hoveredTab}
        activeTab={tab}
        pendingMemoriesCount={pendingMemoriesCount}
        onPointerEnter={flyout.keepOpen}
        onPointerLeave={flyout.scheduleClose}
        onClose={flyout.closeNow}
      />

      <div className="app-workspace-frame">
      <aside
        className={`side-panel ${showLeftDock ? "is-space-dock" : ""}`}
        style={{
          width: activeSidePane.size,
          display: showDesktopSidePanel ? undefined : "none",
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
          <div className="side-header" data-tauri-drag-region>
            <h2>{sideTitle}</h2>
            <div className="side-actions">
              {tab === "messages" && (
                <button
                  type="button"
                  className="side-header-pin-btn"
                  data-tour="new-group-btn"
                  title={t("chat:chiefHome.newChatBtnTip")}
                  aria-label={t("chat:chiefHome.newChatBtnTip")}
                  onClick={() => startNewChiefChat(null)}
                >
                  <SquarePenIcon size={14.5} />
                </button>
              )}
              {tab === "messages" && (
                <button
                  type="button"
                  className="side-header-pin-btn"
                  title={t("common:shell.collapseSidebar")}
                  aria-label={t("common:shell.collapseSidebar")}
                  onClick={handleCollapseSidePanel}
                >
                  <SidebarToggleIcon size={14.5} />
                </button>
              )}
            </div>
          </div>

          <div className="side-search">
            <input
              ref={searchInputRef}
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={
                tab === "vault"
                  ? t("common:search.vaultPlaceholder")
                  : t("common:search.sidePlaceholder")
              }
            />
          </div>

          <div className="side-list">
            <div style={{ display: tab === "messages" ? "contents" : "none" }}>
              <WorkspaceTree />
            </div>
            {FEATURE_FLAGS.VAULT_ENABLED && tab === "vault" && <VaultSideList />}
          </div>
          {tab === "messages" && (
            <div className="side-footer-bar">
              <button
                type="button"
                className="side-footer-link"
                onClick={() => openModal({ type: "importHarness" })}
              >
                {t("chat:chiefHome.sidebarFooterHint")}
              </button>
            </div>
          )}
        </div>

        <div
          className={`resize-handle-x ${activeSidePane.dragging ? "active" : ""}`}
          role="separator"
          aria-orientation="vertical"
          {...activeSidePane.handleProps}
        />
      </aside>

      <main className={`main-stage ${showReopenSideBtn ? "has-reopen-btn" : ""}`}>
        {showReopenSideBtn && (
          <button
            type="button"
            className="side-reopen-btn"
            title={
              shouldAutoCollapseSidePanel
                ? t("common:shell.autoCollapsedHint")
                : t("common:shell.expandSidebar")
            }
            aria-label={t("common:shell.expandSidebar")}
            onClick={handleReopenSidePanel}
          >
            <SidebarToggleIcon size={14} />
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
          <ChatView />
        </div>
        {tab === "contacts" && <TeamHubView />}
        {FEATURE_FLAGS.VAULT_ENABLED && tab === "vault" && <VaultView />}
        {tab === "projectSpace" && <KnowledgeHubView />}
        {tab === "work" && <WorkHubView />}
        {tab === "apps" && <AppsHubView />}
        {tab === "settings" && <PlatformSettingsView />}
      </main>
      </div>
      </div>

      {showWorkDetailModal && activeRoom && (
        <WorkOrderDetailModal
          orderId={activeWorkOrderId}
          roomId={activeRoom.id}
          onClose={closeWorkDeliveryDock}
        />
      )}

      {globalSearchOpen && (
        <GlobalSearchModal onClose={() => setGlobalSearchOpen(false)} />
      )}
    </div>
  );
};
