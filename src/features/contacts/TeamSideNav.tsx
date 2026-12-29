import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  ChevronRightIcon,
  ContactsRailIcon,
  GlobeIcon,
  KanbanBoardIcon,
  PlusIcon,
  PuzzleIcon,
  TasksCircleRailIcon,
} from "@/shared/ui/Icons";

interface TeamSideNavProps {
  onItemActivated?: () => void;
  onOpenCreateAgent?: () => void;
  onOpenCreateTeam?: () => void;
}

/**
 * 03-B · Unified Team Secondary Navigation (`我的主管 / 智能体 / 我的团队 / CLI 接入 / 外部通知`).
 * Single-source component mounted in both the rail hover flyout (`DesktopRailFlyout`)
 * and the optionally pinned left sidebar inside `TeamHubView`.
 */
export const TeamSideNav: React.FC<TeamSideNavProps> = ({
  onItemActivated,
  onOpenCreateAgent,
  onOpenCreateTeam,
}) => {
  const { t } = useTranslation(["contacts", "chat", "common"]);
  const tab = useAppStore((s) => s.tab);
  const agents = useAppStore((s) => s.agents);
  const providers = useAppStore((s) => s.providers);
  const agentSquads = useAppStore((s) => s.agentSquads);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const externalNotifChannels = useAppStore((s) => s.externalNotifChannels);
  const teamSubView = useAppStore((s) => s.teamSubView);
  const activeHumanTeamId = useAppStore((s) => s.activeHumanTeamId);

  const setTeamSubView = useAppStore((s) => s.setTeamSubView);
  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const setTab = useAppStore((s) => s.setTab);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);
  const openModal = useAppStore((s) => s.openModal);

  const [collapsedTeams, setCollapsedTeams] = useState<Record<string, boolean>>({});
  const [agentsFolded, setAgentsFolded] = useState(false);
  const [humansFolded, setHumansFolded] = useState(false);

  const readyCliCount = useMemo(
    () => providers.filter((p) => p.installed && p.auth_status !== "needs_auth").length,
    [providers]
  );

  const connectedNotifCount = useMemo(
    () => externalNotifChannels.filter((c) => c.status === "connected").length,
    [externalNotifChannels]
  );

  const borrowedAgentIds = useMemo(
    () => new Set(borrowedLeases.map((l) => l.agentId)),
    [borrowedLeases]
  );
  const myOwnedCount = useMemo(
    () => agents.filter((a) => !borrowedAgentIds.has(a.id)).length,
    [agents, borrowedAgentIds]
  );

  const isTeamTab = tab === "contacts";

  const membersByTeam = useMemo(() => {
    const map = new Map<string, typeof humanMembers>();
    for (const m of humanMembers) {
      const list = map.get(m.teamId) || [];
      list.push(m);
      map.set(m.teamId, list);
    }
    return map;
  }, [humanMembers]);

  const toggleTeamFold = (teamId: string) => {
    setCollapsedTeams((prev) => ({ ...prev, [teamId]: !prev[teamId] }));
  };

  return (
    <div className="tm-sidenav-body">
      <div className="tm-sidenav-scroll">
        {/* Top Chief Card */}
        <button
          type="button"
          className="tm-chief-entry"
          onClick={() => {
            setTab("settings");
            setSettingsNav("secretary");
            onItemActivated?.();
          }}
        >
          <span className="tm-chief-entry-left">
            <span className="tm-chief-mark">{t("chat:chief.shortMark")}</span>
            <span>{t("contacts:team.myChief")}</span>
          </span>
          <span className="tm-status-dot is-ok" aria-hidden="true" />
        </button>

        {/* Section 1: Agents */}
        <div className="tm-sidenav-group-head">
          <button
            type="button"
            className="tm-sidenav-group-toggle"
            onClick={() => setAgentsFolded((v) => !v)}
          >
            <span>{t("contacts:team.navAgentsGroup")}</span>
            <ChevronRightIcon
              size={10.5}
              className={`tm-fold-chev ${agentsFolded ? "" : "is-open"}`}
            />
          </button>
          <button
            type="button"
            className="tm-sidenav-mini-btn"
            title={t("contacts:team.createAgentFromTemplateBtn")}
            aria-label={t("contacts:team.createAgentFromTemplateBtn")}
            onClick={() => {
              onItemActivated?.();
              if (onOpenCreateAgent) {
                onOpenCreateAgent();
              } else {
                openModal({ type: "agent", existing: null });
              }
            }}
          >
            <PlusIcon size={12} />
          </button>
        </div>

        {!agentsFolded && (
          <>
            <button
              type="button"
              className={`tm-sidenav-row ${isTeamTab && teamSubView === "allAgents" ? "active" : ""}`}
              onClick={() => {
                setTeamSubView("allAgents");
                onItemActivated?.();
              }}
            >
              <span className="tm-sidenav-row-left">
                <span className="tm-sidenav-lead">
                  <GlobeIcon size={13.5} />
                </span>
                <span className="tm-sidenav-label">{t("contacts:team.navAllAgents")}</span>
              </span>
              <span className="tm-sidenav-count">{agents.length}</span>
            </button>

            <button
              type="button"
              className={`tm-sidenav-row ${isTeamTab && teamSubView === "myAgents" ? "active" : ""}`}
              onClick={() => {
                setTeamSubView("myAgents");
                onItemActivated?.();
              }}
            >
              <span className="tm-sidenav-row-left">
                <span className="tm-sidenav-lead">
                  <TasksCircleRailIcon size={13.5} />
                </span>
                <span className="tm-sidenav-label">{t("contacts:team.navMyAgents")}</span>
              </span>
              <span className="tm-sidenav-count">{myOwnedCount + borrowedLeases.length}</span>
            </button>

            <button
              type="button"
              className={`tm-sidenav-row ${isTeamTab && teamSubView === "squads" ? "active" : ""}`}
              onClick={() => {
                setTeamSubView("squads");
                onItemActivated?.();
              }}
            >
              <span className="tm-sidenav-row-left">
                <span className="tm-sidenav-lead">
                  <KanbanBoardIcon size={13.5} />
                </span>
                <span className="tm-sidenav-label">{t("contacts:team.navSquads")}</span>
              </span>
              <span className="tm-sidenav-count">{agentSquads.length}</span>
            </button>
          </>
        )}

        <div className="tm-sidenav-divider" />

        {/* Section 2: Human Teams */}
        <div className="tm-sidenav-group-head">
          <button
            type="button"
            className="tm-sidenav-group-toggle"
            onClick={() => setHumansFolded((v) => !v)}
          >
            <span>{t("contacts:team.navHumanTeamsGroup")}</span>
            <ChevronRightIcon
              size={10.5}
              className={`tm-fold-chev ${humansFolded ? "" : "is-open"}`}
            />
          </button>
          <button
            type="button"
            className="tm-sidenav-mini-btn"
            title={t("contacts:team.newHumanTeamBtn")}
            aria-label={t("contacts:team.newHumanTeamBtn")}
            onClick={() => {
              onItemActivated?.();
              if (onOpenCreateTeam) {
                onOpenCreateTeam();
              } else {
                setActiveHumanTeamId(null);
              }
            }}
          >
            <PlusIcon size={12} />
          </button>
        </div>

        {!humansFolded && (
          <>
            <button
              type="button"
              className={`tm-sidenav-row ${
                isTeamTab && teamSubView === "humanTeams" && !activeHumanTeamId ? "active" : ""
              }`}
              onClick={() => {
                setActiveHumanTeamId(null);
                onItemActivated?.();
              }}
            >
              <span className="tm-sidenav-row-left">
                <span className="tm-sidenav-lead">
                  <ContactsRailIcon size={14} />
                </span>
                <span className="tm-sidenav-label">{t("contacts:team.navAllMembers")}</span>
              </span>
              <span className="tm-sidenav-count">{humanMembers.length + 1}</span>
            </button>

            {humanTeams.map((team) => {
              const members = membersByTeam.get(team.id) || [];
              const folded = Boolean(collapsedTeams[team.id]);
              const isActiveTeam =
                isTeamTab && teamSubView === "humanTeams" && activeHumanTeamId === team.id;
              return (
                <div key={team.id} className="tm-sidenav-team-block">
                  <div className={`tm-sidenav-row is-team-head ${isActiveTeam ? "active" : ""}`}>
                    <button
                      type="button"
                      className="tm-sidenav-fold-btn"
                      aria-label={team.name}
                      onClick={() => toggleTeamFold(team.id)}
                    >
                      <ChevronRightIcon
                        size={11}
                        className={`tm-fold-chev ${folded ? "" : "is-open"}`}
                      />
                    </button>
                    <button
                      type="button"
                      className="tm-sidenav-team-trigger"
                      onClick={() => {
                        setActiveHumanTeamId(team.id);
                        onItemActivated?.();
                      }}
                    >
                      <span className="tm-sidenav-label">{team.name}</span>
                      <span className="tm-sidenav-count">{members.length}</span>
                    </button>
                  </div>

                  {!folded && members.length > 0 && (
                    <div className="tm-sidenav-member-list">
                      {members.map((member) => (
                        <button
                          key={member.id}
                          type="button"
                          className="tm-sidenav-member-row"
                          onClick={() => {
                            setActiveHumanTeamId(team.id);
                            onItemActivated?.();
                          }}
                        >
                          <span className="tm-mini-human-avatar">
                            {member.avatarText || member.name.slice(0, 1)}
                            <span
                              className={`tm-avatar-online-dot ${member.online ? "is-ok" : ""}`}
                              aria-hidden="true"
                            />
                          </span>
                          <span className="tm-sidenav-label">{member.name}</span>
                          {member.roleTitle && (
                            <span className="tm-sidenav-member-role">{member.roleTitle}</span>
                          )}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </>
        )}

        <div className="tm-sidenav-divider" />

        {/* Section 3: CLI Access & External Notifications */}
        <button
          type="button"
          className={`tm-sidenav-row ${isTeamTab && teamSubView === "cli" ? "active" : ""}`}
          onClick={() => {
            setTeamSubView("cli");
            onItemActivated?.();
          }}
        >
          <span className="tm-sidenav-row-left">
            <span className="tm-sidenav-lead">
              <PuzzleIcon size={13.5} />
            </span>
            <span className="tm-sidenav-label">{t("contacts:subNav.cli")}</span>
          </span>
          <span className="tm-sidenav-meta-pill">
            <span
              className={`tm-status-dot ${readyCliCount === providers.length && providers.length > 0 ? "is-ok" : "is-warn"}`}
              aria-hidden="true"
            />
            <span>
              {readyCliCount}/{providers.length}
            </span>
          </span>
        </button>

        <button
          type="button"
          className={`tm-sidenav-row ${isTeamTab && teamSubView === "notifications" ? "active" : ""}`}
          onClick={() => {
            setTeamSubView("notifications");
            onItemActivated?.();
          }}
        >
          <span className="tm-sidenav-row-left">
            <span className="tm-sidenav-lead">
              <svg
                width="13.5"
                height="13.5"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.9"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9" />
                <path d="M13.73 21a2 2 0 0 1-3.46 0" />
              </svg>
            </span>
            <span className="tm-sidenav-label">{t("contacts:team.navNotifications")}</span>
          </span>
          {connectedNotifCount > 0 && (
            <span className="tm-sidenav-meta-pill">
              <span className="tm-status-dot is-ok" aria-hidden="true" />
              <span>{connectedNotifCount}</span>
            </span>
          )}
        </button>
      </div>
    </div>
  );
};
