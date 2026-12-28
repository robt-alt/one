import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AppsSideNav } from "@/features/apps/AppsSideNav";
import { ContactsSideList } from "@/features/contacts/ContactsSideList";
import { SettingsSideNav } from "@/features/settings/SettingsSideNav";
import { WorkspaceTree } from "@/features/workspaces/WorkspaceTree";
import { FEATURE_FLAGS } from "@/shared/config/features";
import type { NavTab } from "@/shared/types/domain";
import {
  BookOpenIcon,
  FolderIcon,
  PlusIcon,
  SquarePenIcon,
  TasksCircleRailIcon,
  VaultRailIcon,
} from "@/shared/ui/Icons";
import { RailHoverFlyout } from "@/shared/ui/RailHoverFlyout";

export interface DesktopRailFlyoutProps {
  hoveredTab: NavTab | null;
  activeTab: NavTab;
  activeWorkBadgeCount: number;
  pendingMemoriesCount: number;
  onPointerEnter: () => void;
  onPointerLeave: () => void;
  onClose: () => void;
}

/**
 * Contextual 248px secondary flyout content for the 5 primary rail modules.
 * Isolated from `DesktopShell` by SRP so navigation items, quick actions, and live counts
 * stay modular as Steps 1-4 enrich each module's secondary view.
 */
export const DesktopRailFlyout: React.FC<DesktopRailFlyoutProps> = ({
  hoveredTab,
  activeTab,
  activeWorkBadgeCount,
  pendingMemoriesCount,
  onPointerEnter,
  onPointerLeave,
  onClose,
}) => {
  const { t } = useTranslation(["common", "chat", "settings", "apps"]);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const workspaces = useAppStore((s) => s.workspaces);
  const workOrders = useAppStore((s) => s.workOrders);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);
  const knowledgeSubView = useAppStore((s) => s.knowledgeSubView);
  const searchQuery = useAppStore((s) => s.searchQuery);

  const setTab = useAppStore((s) => s.setTab);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const openModal = useAppStore((s) => s.openModal);
  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const openProjectVault = useAppStore((s) => s.openProjectVault);
  const setKnowledgeSubView = useAppStore((s) => s.setKnowledgeSubView);
  const openWorkOrderInHub = useAppStore((s) => s.openWorkOrderInHub);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const recentWorkOrders = useMemo(
    () =>
      [...workOrders]
        .sort((a, b) => (b.updated_at || b.created_at) - (a.updated_at || a.created_at))
        .slice(0, 6),
    [workOrders]
  );

  if (!hoveredTab || hoveredTab === "vault") {
    return null;
  }

  const isPinned = pinnedFlyoutTabs.includes(hoveredTab);

  const titleByTab: Record<Exclude<NavTab, "vault">, string> = {
    work: t("common:nav.work"),
    projectSpace: t("common:nav.projectSpace"),
    contacts: t("common:nav.contacts"),
    messages: t("common:nav.messages"),
    apps: t("common:nav.apps"),
    settings: t("common:nav.settings"),
  };

  const handleTogglePin = () => {
    toggleFlyoutPinned(hoveredTab);
    if (
      hoveredTab === "messages" ||
      hoveredTab === "contacts" ||
      hoveredTab === "settings" ||
      hoveredTab === "apps"
    ) {
      setTab(hoveredTab);
    }
    onClose();
  };

  const renderHeaderAction = () => {
    if (hoveredTab === "work") {
      return (
        <button
          type="button"
          className="rail-flyout-icon-btn"
          title={t("common:shell.workNewTask")}
          aria-label={t("common:shell.workNewTask")}
          onClick={() => {
            onClose();
            openModal({ type: "createWorkOrder" });
          }}
        >
          <PlusIcon size={13} />
        </button>
      );
    }
    if (hoveredTab === "projectSpace") {
      return (
        <button
          type="button"
          className="rail-flyout-icon-btn"
          title={t("common:shell.knowledgeNewProject")}
          aria-label={t("common:shell.knowledgeNewProject")}
          onClick={() => {
            onClose();
            openModal({ type: "workspace", existing: null });
          }}
        >
          <PlusIcon size={13} />
        </button>
      );
    }
    if (hoveredTab === "contacts") {
      return (
        <button
          type="button"
          className="rail-flyout-icon-btn"
          title={t("common:shell.teamNewAgent")}
          aria-label={t("common:shell.teamNewAgent")}
          onClick={() => {
            onClose();
            openModal({ type: "agent", existing: null });
          }}
        >
          <PlusIcon size={13} />
        </button>
      );
    }
    if (hoveredTab === "messages") {
      return (
        <button
          type="button"
          className="rail-flyout-icon-btn"
          title={t("chat:chiefHome.newChatBtnTip")}
          aria-label={t("chat:chiefHome.newChatBtnTip")}
          onClick={() => {
            onClose();
            startNewChiefChat(null);
          }}
        >
          <SquarePenIcon size={13.5} />
        </button>
      );
    }
    if (hoveredTab === "apps" && FEATURE_FLAGS.VAULT_ENABLED) {
      return (
        <button
          type="button"
          className="rail-flyout-icon-btn"
          title={t("common:shell.appsNewSkill")}
          aria-label={t("common:shell.appsNewSkill")}
          onClick={() => {
            onClose();
            openModal({ type: "skill", existing: null });
          }}
        >
          <PlusIcon size={13} />
        </button>
      );
    }
    return null;
  };

  const renderBody = () => {
    if (hoveredTab === "work") {
      return (
        <>
          <button
            type="button"
            className={`rail-flyout-nav-item ${activeTab === "work" ? "active" : ""}`}
            onClick={() => {
              setTab("work");
              onClose();
            }}
          >
            <span className="rail-flyout-nav-left">
              <TasksCircleRailIcon size={15} />
              <span className="rail-flyout-nav-label">{t("common:shell.workAllTasks")}</span>
            </span>
            <span className="rail-flyout-nav-meta">{workOrders.length}</span>
          </button>

          <div className="rail-flyout-divider" />
          <div className="rail-flyout-section-label">
            {t("common:shell.workActiveCount", { count: activeWorkBadgeCount })}
          </div>
          {recentWorkOrders.length === 0 ? (
            <div className="rail-flyout-empty">{t("common:shell.workEmpty")}</div>
          ) : (
            recentWorkOrders.map((order) => (
              <button
                key={order.id}
                type="button"
                className="rail-flyout-nav-item"
                onClick={() => {
                  openWorkOrderInHub(order.id);
                  onClose();
                }}
              >
                <span className="rail-flyout-nav-left">
                  <span className="rail-flyout-nav-label">{order.title}</span>
                </span>
              </button>
            ))
          )}
        </>
      );
    }

    if (hoveredTab === "projectSpace") {
      return (
        <>
          <button
            type="button"
            className={`rail-flyout-nav-item ${
              activeTab === "projectSpace" && knowledgeSubView === "docs" ? "active" : ""
            }`}
            onClick={() => {
              setKnowledgeSubView("docs", null);
              onClose();
            }}
          >
            <span className="rail-flyout-nav-left">
              <BookOpenIcon size={15} />
              <span className="rail-flyout-nav-label">{t("common:shell.knowledgeSpaces")}</span>
            </span>
            <span className="rail-flyout-nav-meta">{rootWorkspaces.length}</span>
          </button>

          {FEATURE_FLAGS.VAULT_ENABLED && (
            <button
              type="button"
              className={`rail-flyout-nav-item ${
                activeTab === "projectSpace" && knowledgeSubView === "experiences" ? "active" : ""
              }`}
              onClick={() => {
                openProjectVault(null);
                onClose();
              }}
            >
              <span className="rail-flyout-nav-left">
                <VaultRailIcon size={15} />
                <span className="rail-flyout-nav-label">
                  {t("common:shell.knowledgeExperiences")}
                </span>
              </span>
              {pendingMemoriesCount > 0 && (
                <span className="rail-flyout-nav-meta">
                  <span className="rail-flyout-warn-dot" aria-hidden="true" />
                  {pendingMemoriesCount}
                </span>
              )}
            </button>
          )}

          <div className="rail-flyout-divider" />
          <div className="rail-flyout-section-label">{t("common:shell.knowledgeSpaces")}</div>
          {rootWorkspaces.length === 0 ? (
            <div className="rail-flyout-empty">{t("common:shell.knowledgeEmpty")}</div>
          ) : (
            rootWorkspaces.slice(0, 8).map((ws) => (
              <button
                key={ws.id}
                type="button"
                className="rail-flyout-nav-item"
                onClick={() => {
                  openProjectSpace(ws.id);
                  onClose();
                }}
              >
                <span className="rail-flyout-nav-left">
                  <FolderIcon size={14} />
                  <span className="rail-flyout-nav-label">{ws.name}</span>
                </span>
              </button>
            ))
          )}
        </>
      );
    }

    if (hoveredTab === "contacts") {
      return (
        <div className="rail-flyout-rich-wrap">
          <div className="rail-flyout-search">
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t("common:search.contactsPlaceholder")}
            />
          </div>
          <div className="rail-flyout-rich-list">
            <ContactsSideList onItemActivated={onClose} />
          </div>
        </div>
      );
    }

    if (hoveredTab === "messages") {
      return (
        <div className="rail-flyout-rich-wrap">
          <div className="rail-flyout-search">
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t("common:search.sidePlaceholder")}
            />
          </div>
          <div className="rail-flyout-rich-list">
            <WorkspaceTree onItemActivated={onClose} />
          </div>
        </div>
      );
    }

    if (hoveredTab === "settings") {
      return (
        <div className="rail-flyout-rich-wrap">
          <SettingsSideNav onItemActivated={onClose} />
        </div>
      );
    }

    // apps
    return (
      <div className="rail-flyout-rich-wrap">
        <AppsSideNav onItemActivated={onClose} />
      </div>
    );
  };

  return (
    <RailHoverFlyout
      open
      title={titleByTab[hoveredTab]}
      pinned={isPinned}
      pinLabel={t("common:shell.pinFlyout")}
      unpinLabel={t("common:shell.unpinFlyout")}
      onTogglePin={handleTogglePin}
      onClose={onClose}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave}
      headerAction={renderHeaderAction()}
      footer={
        hoveredTab === "messages" ? (
          <button
            type="button"
            className="side-footer-link"
            onClick={() => {
              onClose();
              openModal({ type: "importHarness" });
            }}
          >
            {t("chat:chiefHome.sidebarFooterHint")}
          </button>
        ) : hoveredTab === "settings" ? (
          <span className="rail-flyout-version-foot">
            <span className="apps-status-dot is-ok" aria-hidden="true" />
            <span>
              {t("settings:v2.versionFooter", {
                version: appUpdateState?.current_version || "0.1.4",
              })}
            </span>
          </span>
        ) : hoveredTab === "apps" ? (
          t("apps:marketplace.footerHint")
        ) : (
          t("common:shell.flyoutFooter")
        )
      }
    >
      {renderBody()}
    </RailHoverFlyout>
  );
};
