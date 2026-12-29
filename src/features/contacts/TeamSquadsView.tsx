import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { TeamSquadModal } from "@/features/contacts/TeamSquadModal";
import type { Agent, AgentSquad } from "@/shared/types/domain";
import { PlusIcon, PuzzleIcon, SearchIcon } from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";

interface TeamSquadsViewProps {
  onOpenCreateFromTemplate: () => void;
}

/**
 * 03-A · Agent Squads Home (`智能体小队`).
 * Surfaces live Chief banner, live CLI engine readiness strip, reusable Agent Squad cards
 * (with real running-task counts and 1-click task dispatch), and quick-creation tiles.
 */
export const TeamSquadsView: React.FC<TeamSquadsViewProps> = ({
  onOpenCreateFromTemplate,
}) => {
  const { t } = useTranslation(["contacts", "chat", "common"]);
  const agents = useAppStore((s) => s.agents);
  const providers = useAppStore((s) => s.providers);
  const workOrders = useAppStore((s) => s.workOrders);
  const agentSquads = useAppStore((s) => s.agentSquads);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);

  const setTab = useAppStore((s) => s.setTab);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);
  const setTeamSubView = useAppStore((s) => s.setTeamSubView);
  const startNewChiefChat = useAppStore((s) => s.startNewChiefChat);
  const openModal = useAppStore((s) => s.openModal);

  const [query, setQuery] = useState("");
  const [editingSquad, setEditingSquad] = useState<AgentSquad | null | "new">(null);

  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);
  const borrowedByAgentId = useMemo(
    () => new Map(borrowedLeases.map((l) => [l.agentId, l])),
    [borrowedLeases]
  );

  const chiefAgent = useMemo(
    () => agents.find((a) => a.id === defaultAdminId) || agents[0] || null,
    [agents, defaultAdminId]
  );
  const chiefProvider = useMemo(
    () => (chiefAgent ? providers.find((p) => p.id === chiefAgent.provider) || null : null),
    [chiefAgent, providers]
  );

  const readyCliCount = useMemo(
    () => providers.filter((p) => p.installed && p.auth_status !== "needs_auth").length,
    [providers]
  );

  const ownAgentCount = useMemo(
    () => agents.filter((a) => !borrowedByAgentId.has(a.id)).length,
    [agents, borrowedByAgentId]
  );

  const agentCountByProvider = useMemo(() => {
    const map = new Map<string, number>();
    for (const a of agents) {
      map.set(a.provider, (map.get(a.provider) || 0) + 1);
    }
    return map;
  }, [agents]);

  const runningCountBySquad = useMemo(() => {
    const map = new Map<string, number>();
    const activeOrders = workOrders.filter(
      (o) => o.status !== "delivered" && o.status !== "cancelled"
    );
    for (const squad of agentSquads) {
      const memSet = new Set(squad.memberAgentIds);
      const hits = activeOrders.filter((o) =>
        o.stages.some((st) => st.units.some((u) => memSet.has(u.agent_id)))
      ).length;
      map.set(squad.id, hits);
    }
    return map;
  }, [agentSquads, workOrders]);

  const sortedCliProviders = useMemo(() => {
    const installed = providers.filter((p) => p.installed);
    const list = installed.length > 0 ? installed : providers.slice(0, 5);
    return [...list].sort((a, b) => {
      const rank = (p: typeof a) => (p.available ? 0 : p.auth_status === "needs_auth" ? 1 : 2);
      return rank(a) - rank(b);
    });
  }, [providers]);

  const filteredSquads = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return agentSquads;
    return agentSquads.filter((sq) => {
      if (sq.name.toLowerCase().includes(q) || sq.description.toLowerCase().includes(q)) {
        return true;
      }
      return sq.memberAgentIds.some((id) => {
        const ag = agentById.get(id);
        return (
          ag &&
          (ag.name.toLowerCase().includes(q) || ag.provider.toLowerCase().includes(q))
        );
      });
    });
  }, [agentSquads, query, agentById]);

  return (
    <div className="tm-stage one-view-enter">
      <header className="tm-page-header" data-tauri-drag-region>
        <div className="tm-page-header-left">
          <h1>{t("contacts:team.navSquads")}</h1>
          <span className="tm-topbar-sub">
            {t("contacts:team.squadsSubtitle", {
              squads: agentSquads.length,
              own: ownAgentCount,
              borrowed: borrowedLeases.length,
              ready: readyCliCount,
              totalCli: providers.length,
            })}
          </span>
        </div>

        <div className="tm-page-header-right">
          <div className="tm-search-box is-airy">
            <SearchIcon size={13.5} className="tm-search-ico" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("contacts:team.searchSquadsPlaceholder")}
            />
          </div>

          <button
            type="button"
            className="tm-hdr-btn is-primary"
            onClick={() => setEditingSquad("new")}
          >
            + {t("contacts:team.newSquadShortBtn")}
          </button>
        </div>
      </header>

      <div className="tm-scroll">
        <div className="tm-inner">
          {/* Chief Banner Card */}
          <section className="tm-chief-banner">
            <div className="tm-chief-banner-left">
              <div className="tm-chief-avatar-lg">{t("chat:chief.shortMark")}</div>
              <div className="tm-chief-copy">
                <div className="tm-chief-title-row">
                  <h2>{t("contacts:team.myChief")}</h2>
                  <span className="tm-soft-badge">{t("contacts:team.chiefDefaultBadge")}</span>
                  <span className="tm-chief-engine">
                    <span
                      className={`tm-status-dot ${chiefProvider?.available ? "is-ok" : "is-warn"}`}
                      aria-hidden="true"
                    />
                    <span>
                      {chiefProvider?.label || chiefAgent?.provider || t("contacts:team.noCliReady")}{" "}
                      · {t("contacts:team.primaryEngineTag")}
                    </span>
                  </span>
                </div>
                <p>{t("contacts:team.chiefBannerDesc")}</p>
              </div>
            </div>

            <div className="tm-chief-banner-acts">
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => {
                  setTab("settings");
                  setSettingsNav("secretary");
                }}
              >
                {t("contacts:team.chiefRulesBtn")}
              </button>
              <button
                type="button"
                className="btn btn-sm tm-btn-outline-dark"
                onClick={() => startNewChiefChat(null)}
              >
                {t("contacts:team.goChatBtn")} ›
              </button>
            </div>
          </section>

          {/* CLI Engine Readiness Strip */}
          <section className="tm-cli-strip">
            <div className="tm-cli-strip-left">
              <span className="tm-cli-strip-label">
                <PuzzleIcon size={13.5} />
                <span>{t("contacts:team.cliBaseLabel")}</span>
              </span>

              <div className="tm-cli-pills">
                {sortedCliProviders.slice(0, 6).map((p) => {
                  const isNeedsAuth = p.installed && p.auth_status === "needs_auth";
                  const isReady = p.installed && !isNeedsAuth;
                  const count = agentCountByProvider.get(p.id) || 0;
                  return (
                    <button
                      key={p.id}
                      type="button"
                      className={`tm-cli-pill ${isNeedsAuth ? "is-warn" : ""}`}
                      onClick={() => setTeamSubView("cli")}
                    >
                      <span
                        className={`tm-status-dot ${
                          isReady ? "is-ok" : isNeedsAuth ? "is-warn" : "is-muted"
                        }`}
                        aria-hidden="true"
                      />
                      <span>{p.label}</span>
                      {isNeedsAuth ? (
                        <span className="tm-cli-pill-warn">{t("contacts:team.cliReconnectTag")}</span>
                      ) : count > 0 ? (
                        <span className="tm-cli-pill-cnt">{count}</span>
                      ) : null}
                    </button>
                  );
                })}

                <button
                  type="button"
                  className="tm-cli-pill is-add"
                  onClick={() => setTeamSubView("cli")}
                >
                  + {t("contacts:team.addCliBtn")}
                </button>
              </div>
            </div>

            <button
              type="button"
              className="tm-link-btn"
              onClick={() => setTeamSubView("cli")}
            >
              {t("contacts:team.manageEnginesLink")} ›
            </button>
          </section>

          {/* Squads Grid Section */}
          <section className="tm-section">
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.mySquadsHeading")}</h3>
                <span className="tm-section-count">{filteredSquads.length}</span>
              </div>
              <div className="tm-section-head-links">
                <button
                  type="button"
                  className="tm-muted-link"
                  onClick={() => setTeamSubView("myAgents")}
                >
                  {t("contacts:team.myAgentsShortLink", { count: ownAgentCount + borrowedLeases.length })}
                </button>
                <span aria-hidden="true">·</span>
                <button
                  type="button"
                  className="tm-muted-link"
                  onClick={() => setTeamSubView("allAgents")}
                >
                  {t("contacts:team.allAgentsShortLink", { count: agents.length })} ›
                </button>
              </div>
            </div>

            <div className="tm-squad-grid">
              {filteredSquads.map((squad) => {
                const members = squad.memberAgentIds
                  .map((id) => agentById.get(id))
                  .filter((a): a is Agent => Boolean(a));
                const runningCount = runningCountBySquad.get(squad.id) || 0;
                const providerNames = Array.from(
                  new Set(
                    members.map(
                      (m) => providers.find((p) => p.id === m.provider)?.label || m.provider
                    )
                  )
                );

                return (
                  <article
                    key={squad.id}
                    className={`tm-squad-card ${runningCount > 0 ? "is-running" : ""}`}
                  >
                    <div className="tm-squad-card-head">
                      <div className="tm-squad-card-title-wrap">
                        <span
                          className="tm-squad-badge"
                          style={{
                            color: squad.avatarColor,
                            backgroundColor: `${squad.avatarColor}14`,
                          }}
                        >
                          {squad.avatarText || squad.name.slice(0, 1)}
                        </span>
                        <div className="tm-squad-title-copy">
                          <h4>{squad.name}</h4>
                          <span>
                            {t("contacts:team.squadMemberCount", { count: members.length })}
                          </span>
                        </div>
                      </div>

                      {runningCount > 0 ? (
                        <span className="tm-squad-running-pill">
                          <span className="tm-status-dot is-blue" aria-hidden="true" />
                          <span>{t("contacts:team.squadRunningCount", { count: runningCount })}</span>
                        </span>
                      ) : (
                        <span className="tm-squad-idle-tag">{t("contacts:team.squadStandby")}</span>
                      )}
                    </div>

                    {squad.description && (
                      <p className="tm-squad-desc">{squad.description}</p>
                    )}

                    <div className="tm-squad-members">
                      {members.map((m) => {
                        const lease = borrowedByAgentId.get(m.id);
                        const tint = m.avatar_color || "#2563eb";
                        return (
                          <span key={m.id} className="tm-member-pill">
                            <span
                              className="tm-mini-square"
                              style={{ color: tint, backgroundColor: `${tint}18` }}
                            >
                              {m.name.slice(0, 1)}
                            </span>
                            <span>{m.name}</span>
                            {lease && (
                              <span className={`tm-borrow-mini is-${lease.mode}`}>
                                {lease.mode === "full"
                                  ? t("contacts:team.modeFullShort")
                                  : t("contacts:team.modeCloneShort")}
                              </span>
                            )}
                          </span>
                        );
                      })}
                    </div>

                    {providerNames.length > 0 && (
                      <div className="tm-squad-engines">
                        <PuzzleIcon size={12} />
                        <span>{providerNames.join(" · ")}</span>
                      </div>
                    )}

                    <div className="tm-squad-card-foot">
                      <span className="tm-squad-time">
                        {formatTimestamp(squad.updatedAt)}
                      </span>
                      <div className="tm-squad-foot-acts">
                        <button
                          type="button"
                          className="tm-foot-link"
                          onClick={() => setEditingSquad(squad)}
                        >
                          {t("contacts:team.editLink")}
                        </button>
                        <span aria-hidden="true">·</span>
                        <button
                          type="button"
                          className="tm-foot-link is-strong"
                          onClick={() =>
                            openModal({
                              type: "createWorkOrder",
                              prefill: { squadId: squad.id },
                            })
                          }
                        >
                          {t("contacts:team.dispatchTaskLink")} ›
                        </button>
                      </div>
                    </div>
                  </article>
                );
              })}

              {/* Quick Create Squad Dashed Card */}
              <button
                type="button"
                className="tm-dashed-card"
                onClick={() => setEditingSquad("new")}
              >
                <span className="tm-dashed-ico">
                  <PlusIcon size={16} />
                </span>
                <strong>{t("contacts:team.dashedNewSquadTitle")}</strong>
                <span>{t("contacts:team.dashedNewSquadDesc")}</span>
              </button>

              {/* Quick Create Agent From Template Dashed Card */}
              <button
                type="button"
                className="tm-dashed-card"
                onClick={onOpenCreateFromTemplate}
              >
                <span className="tm-dashed-ico">
                  <PuzzleIcon size={16} />
                </span>
                <strong>{t("contacts:team.dashedNewAgentTitle")}</strong>
                <span>{t("contacts:team.dashedNewAgentDesc")}</span>
              </button>
            </div>
          </section>
        </div>
      </div>

      {editingSquad !== null && (
        <TeamSquadModal
          existing={editingSquad === "new" ? null : editingSquad}
          onClose={() => setEditingSquad(null)}
        />
      )}
    </div>
  );
};
