import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AppsSideNav } from "@/features/apps/AppsSideNav";
import { TeamSideNav } from "@/features/contacts/TeamSideNav";
import { KnowledgeSideNav } from "@/features/projectSpace/KnowledgeSideNav";
import { SettingsSideNav } from "@/features/settings/SettingsSideNav";
import { TasksSideNav } from "@/features/work/TasksSideNav";
import { WorkspaceTree } from "@/features/workspaces/WorkspaceTree";
import { FEATURE_FLAGS } from "@/shared/config/features";
import type { NavTab } from "@/shared/types/domain";
import {
  PlusIcon,
  SquarePenIcon,
} from "@/shared/ui/Icons";
import { RailHoverFlyout } from "@/shared/ui/RailHoverFlyout";

export interface DesktopRailFlyoutProps {
  hoveredTab: NavTab | null;
  activeTab: NavTab;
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
  onPointerEnter,
  onPointerLeave,
  onClose,
}) => {
  const { t } = useTranslation(["common", "chat", "settings", "apps", "projectSpace"]);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);
  const searchQuery = useAppStore((s) => s.searchQuery);

  const setTab = useAppStore((s) => s.setTab);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const openModal = useAppStore((s) => s.openModal);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);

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
      hoveredTab !== activeTab &&
      (hoveredTab === "work" ||
        hoveredTab === "projectSpace" ||
        hoveredTab === "messages" ||
        hoveredTab === "contacts" ||
        hoveredTab === "settings" ||
        hoveredTab === "apps")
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
        <div className="rail-flyout-rich-wrap">
          <TasksSideNav onItemActivated={onClose} />
        </div>
      );
    }

    if (hoveredTab === "projectSpace") {
      return (
        <div className="rail-flyout-rich-wrap">
          <KnowledgeSideNav onItemActivated={onClose} />
        </div>
      );
    }

    if (hoveredTab === "contacts") {
      return (
        <div className="rail-flyout-rich-wrap">
          <TeamSideNav onItemActivated={onClose} />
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
        ) : hoveredTab === "projectSpace" ? (
          t("projectSpace:hub.sidebarFooterHint")
        ) : (
          t("common:shell.flyoutFooter")
        )
      }
    >
      {renderBody()}
    </RailHoverFlyout>
  );
};
