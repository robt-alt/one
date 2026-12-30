import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { BorrowAgentModal } from "@/features/contacts/BorrowAgentModal";
import { ContactDetail } from "@/features/contacts/ContactDetail";
import { TeamCliAccessView } from "@/features/contacts/TeamCliAccessView";
import { TeamExternalNotifView } from "@/features/contacts/TeamExternalNotifView";
import { TeamHumanTeamsView } from "@/features/contacts/TeamHumanTeamsView";
import { TeamMemberAgentsView } from "@/features/contacts/TeamMemberAgentsView";
import { TeamMyAgentsView } from "@/features/contacts/TeamMyAgentsView";
import { TeamSideNav } from "@/features/contacts/TeamSideNav";
import { TeamSquadsView } from "@/features/contacts/TeamSquadsView";
import { ArrowLeftIcon, SidebarToggleIcon } from "@/shared/ui/Icons";

/**
 * 03 · Team Workbench Shell (`features/contacts/`).
 * Mirrors Apps/Settings/Tasks unified architecture: default wide canvas, optional 248px pinned
 * `TeamSideNav` (`03-B`), routing cleanly across Squads (`03-A`), My/All Agents (`03-F/G/H`),
 * Human Teams (`03-C`), CLI Access (`03-D/E`), and External Notifications (`03-I`).
 */
export const TeamHubView: React.FC = () => {
  const { t } = useTranslation(["contacts", "common"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const teamSubView = useAppStore((s) => s.teamSubView);
  const activeAgentId = useAppStore((s) => s.activeAgentId);
  const agents = useAppStore((s) => s.agents);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);

  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const selectAgent = useAppStore((s) => s.selectAgent);
  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const openModal = useAppStore((s) => s.openModal);
  const openCloudLogin = useAppStore((s) => s.openCloudLogin);

  const [borrowModal, setBorrowModal] = useState<{
    memberId?: string;
    offerId?: string;
  } | null>(null);

  const isSidebarPinned =
    pinnedFlyoutTabs.includes("contacts") && teamSubView !== "notifications";
  const activeAgent = activeAgentId ? agents.find((a) => a.id === activeAgentId) || null : null;

  const renderStage = () => {
    if (activeAgent && teamSubView === "allAgents") {
      return (
        <div className="tm-stage one-view-enter">
          <header className="tm-topbar" data-tauri-drag-region>
            <div className="tm-topbar-left">
              <button
                type="button"
                className="tk-back-btn"
                onClick={() => selectAgent(null)}
              >
                <ArrowLeftIcon size={14.5} />
                <span>{t("contacts:team.navAllAgents")}</span>
              </button>
              <span className="tk-crumb-sep" aria-hidden="true">
                /
              </span>
              <h1>{activeAgent.name}</h1>
            </div>
          </header>
          <div className="tm-detail-host">
            <ContactDetail />
          </div>
        </div>
      );
    }

    switch (teamSubView) {
      case "cli":
        return <TeamCliAccessView />;
      case "notifications":
        return <TeamExternalNotifView />;
      case "humanTeams":
        return (
          <TeamHumanTeamsView
            onOpenBorrowOffer={(memberId, offerId) => setBorrowModal({ memberId, offerId })}
          />
        );
      case "memberAllAgents":
      case "memberSquads":
        return (
          <TeamMemberAgentsView
            mode={teamSubView}
            onOpenBorrowOffer={(memberId, offerId) => setBorrowModal({ memberId, offerId })}
            onGoHumanTeams={() => setActiveHumanTeamId(null)}
          />
        );
      case "allAgents":
        return (
          <TeamMyAgentsView
            onOpenCreateFromTemplate={() => openModal({ type: "agentTemplate" })}
            onOpenBorrowModal={() => {
              if (cloudAuth.mode !== "signed_in") {
                openCloudLogin({
                  reason: t("common:cloudAuth.gateMemberAgentsReason"),
                });
                return;
              }
              setBorrowModal({});
            }}
          />
        );
      case "squads":
      default:
        return (
          <TeamSquadsView
            onOpenCreateFromTemplate={() => openModal({ type: "agentTemplate" })}
          />
        );
    }
  };

  return (
    <div className="tm-shell">
      {isSidebarPinned && (
        <aside className="tm-sidebar">
          <div className="tm-sidebar-head" data-tauri-drag-region>
            <h2>{t("common:nav.contacts")}</h2>
            <button
              type="button"
              className="side-header-pin-btn"
              title={t("common:shell.collapseSidebar")}
              aria-label={t("common:shell.collapseSidebar")}
              onClick={() => toggleFlyoutPinned("contacts")}
            >
              <SidebarToggleIcon size={14} />
            </button>
          </div>
          <TeamSideNav
            onOpenCreateTeam={() => {
              if (cloudAuth.mode !== "signed_in") {
                openCloudLogin({
                  reason: t("common:cloudAuth.gateTeamsReason"),
                });
                return;
              }
              openModal({ type: "humanTeam", existing: null, initialMode: "create" });
            }}
          />
        </aside>
      )}

      {renderStage()}

      {borrowModal !== null && (
        <BorrowAgentModal
          initialMemberId={borrowModal.memberId}
          initialOfferId={borrowModal.offerId}
          onClose={() => setBorrowModal(null)}
          onGoHumanTeams={() => setActiveHumanTeamId(null)}
        />
      )}
    </div>
  );
};
