import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Agent } from "@/shared/types/domain";
import { SearchIcon, ShieldCheckIcon } from "@/shared/ui/Icons";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";

interface TeamMyAgentsViewProps {
  onOpenCreateFromTemplate: () => void;
  onOpenBorrowModal: () => void;
}

type AgentFilterTab = "all" | "owned" | "borrowed" | "shared";

/**
 * 03-F · All Agents & Borrowed Agents (`全部智能体`).
 * Displays real persisted `agents` (with live provider, skills, memories, and sharing toggle)
 * alongside real `borrowedLeases` with project priority lock & 1-click return/dispatch.
 */
export const TeamMyAgentsView: React.FC<TeamMyAgentsViewProps> = ({
  onOpenCreateFromTemplate,
  onOpenBorrowModal,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const agents = useAppStore((s) => s.agents);
  const providers = useAppStore((s) => s.providers);
  const skills = useAppStore((s) => s.skills);
  const memories = useAppStore((s) => s.memories);
  const workspaces = useAppStore((s) => s.workspaces);
  const agentSquads = useAppStore((s) => s.agentSquads);
  const agentShareConfigs = useAppStore((s) => s.agentShareConfigs);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const uploadsDir = useAppStore((s) => s.uploadsDir);

  const selectAgent = useAppStore((s) => s.selectAgent);
  const setAgentShareConfig = useAppStore((s) => s.setAgentShareConfig);
  const removeBorrowedLease = useAppStore((s) => s.removeBorrowedLease);
  const setTab = useAppStore((s) => s.setTab);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [filterTab, setFilterTab] = useState<AgentFilterTab>("all");
  const [query, setQuery] = useState("");

  const borrowedByAgentId = useMemo(
    () => new Map(borrowedLeases.map((l) => [l.agentId, l])),
    [borrowedLeases]
  );
  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);
  const wsNameById = useMemo(
    () => new Map(workspaces.map((w) => [w.id, w.name])),
    [workspaces]
  );

  const ownedAgents = useMemo(
    () => agents.filter((a) => !borrowedByAgentId.has(a.id)),
    [agents, borrowedByAgentId]
  );

  const sharedOwnedCount = useMemo(
    () =>
      ownedAgents.filter((a) => {
        const cfg = agentShareConfigs[a.id];
        return Boolean(cfg && (cfg.allowClone || cfg.allowFull));
      }).length,
    [ownedAgents, agentShareConfigs]
  );

  const matchesSearch = (ag: Agent): boolean => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      ag.name.toLowerCase().includes(q) ||
      ag.provider.toLowerCase().includes(q) ||
      ag.role_prompt.toLowerCase().includes(q) ||
      getAgentRoleLabel(ag.title, t).toLowerCase().includes(q)
    );
  };

  const visibleOwned = useMemo(() => {
    if (filterTab === "borrowed") return [];
    return ownedAgents.filter((a) => {
      if (!matchesSearch(a)) return false;
      if (filterTab === "shared") {
        const cfg = agentShareConfigs[a.id];
        return Boolean(cfg && (cfg.allowClone || cfg.allowFull));
      }
      return true;
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ownedAgents, filterTab, query, agentShareConfigs]);

  const visibleLeases = useMemo(() => {
    if (filterTab === "owned" || filterTab === "shared") return [];
    const q = query.trim().toLowerCase();
    return borrowedLeases.filter((lease) => {
      const ag = agentById.get(lease.agentId);
      if (!q) return true;
      return (
        lease.sourceMemberName.toLowerCase().includes(q) ||
        (ag ? matchesSearch(ag) : false)
      );
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [borrowedLeases, filterTab, query, agentById]);

  const toggleQuickShare = (agentId: string) => {
    const cur = agentShareConfigs[agentId];
    const isOpen = Boolean(cur && (cur.allowClone || cur.allowFull));
    setAgentShareConfig({
      agentId,
      allowClone: !isOpen,
      allowFull: false,
      allowedWorkspaceIds: cur?.allowedWorkspaceIds || [],
    });
    toast(
      !isOpen
        ? t("contacts:team.shareEnabledToast")
        : t("contacts:team.shareDisabledToast")
    );
  };

  const handleReturnBorrowed = (leaseId: string, agentId: string, label: string) => {
    openModal({
      type: "confirm",
      title: t("contacts:team.returnAgentTitle"),
      message: t("contacts:team.returnAgentConfirm", { name: label }),
      danger: true,
      confirmLabel: t("contacts:team.returnBtn"),
      onConfirm: async () => {
        removeBorrowedLease(leaseId);
        if (agentById.has(agentId)) {
          await ipc.deleteAgent(agentId).catch(() => {});
        }
        toast(t("contacts:team.returnedToast", { name: label }));
      },
    });
  };

  return (
    <div className="tm-stage one-view-enter">
      <header className="tm-page-header" data-tauri-drag-region>
        <div className="tm-page-header-left">
          <h1>{t("contacts:team.navAllAgents")}</h1>

          <div className="tm-filter-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "all"}
              className={`tm-filter-tab ${filterTab === "all" ? "active" : ""}`}
              onClick={() => setFilterTab("all")}
            >
              {t("contacts:team.filterAllAvailable", { count: ownedAgents.length + borrowedLeases.length })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "owned"}
              className={`tm-filter-tab ${filterTab === "owned" ? "active" : ""}`}
              onClick={() => setFilterTab("owned")}
            >
              {t("contacts:team.filterOwned", { count: ownedAgents.length })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "borrowed"}
              className={`tm-filter-tab ${filterTab === "borrowed" ? "active" : ""}`}
              onClick={() => setFilterTab("borrowed")}
            >
              {t("contacts:team.filterBorrowed", { count: borrowedLeases.length })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "shared"}
              className={`tm-filter-tab ${filterTab === "shared" ? "active" : ""}`}
              onClick={() => setFilterTab("shared")}
            >
              {t("contacts:team.filterShared", { count: sharedOwnedCount })}
            </button>
          </div>
        </div>

        <div className="tm-page-header-right">
          <div className="tm-search-box is-airy">
            <SearchIcon size={13.5} className="tm-search-ico" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("contacts:team.searchAgentsPlaceholder")}
            />
          </div>

          <button type="button" className="tm-hdr-btn" onClick={onOpenBorrowModal}>
            {t("contacts:team.borrowOthersBtn")}
          </button>

          <button
            type="button"
            className="tm-hdr-btn is-primary"
            data-tour="add-friend-btn"
            onClick={onOpenCreateFromTemplate}
          >
            {t("contacts:team.createAgentFromTemplateBtn")}
          </button>
        </div>
      </header>

      <div className="tm-scroll is-fixed-stage">
        <div className="tm-inner is-fixed-stage">
          {/* Table 1: My Created Agents */}
          {filterTab !== "borrowed" && (
            <section
              className={`tm-section ${visibleOwned.length > 0 ? "is-table-grow" : "is-fixed-compact"}`}
            >
              <div className="tm-section-head">
                <div className="tm-section-head-left">
                  <h3>{t("contacts:team.ownedAgentsHeading")}</h3>
                  <span className="tm-section-count">{visibleOwned.length}</span>
                </div>
              </div>

              {visibleOwned.length === 0 ? (
                <div className="tm-empty-card">
                  {ownedAgents.length === 0 ? (
                    <>
                      <h4>{t("contacts:team.ownedEmptyTitle")}</h4>
                      <p>{t("contacts:team.ownedEmptyDesc")}</p>
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        onClick={onOpenCreateFromTemplate}
                      >
                        {t("contacts:team.createAgentFromTemplateBtn")}
                      </button>
                    </>
                  ) : filterTab === "shared" && !query.trim() ? (
                    <>
                      <h4>{t("contacts:team.sharedEmptyTitle")}</h4>
                      <p>{t("contacts:team.sharedEmptyDesc")}</p>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => setFilterTab("owned")}
                      >
                        {t("contacts:team.viewOwnedBtn")}
                      </button>
                    </>
                  ) : (
                    <>
                      <h4>{t("contacts:team.filterNoMatchTitle")}</h4>
                      <p>{t("contacts:team.filterNoMatchDesc")}</p>
                    </>
                  )}
                </div>
              ) : (
                <div className="tm-table-card is-scroll-card">
                  <div className="tm-table-head is-owned">
                    <span>{t("contacts:team.colAgentTemplate")}</span>
                    <span>{t("contacts:team.colEngineCapability")}</span>
                    <span>{t("contacts:team.colLocalEnv")}</span>
                    <span>{t("contacts:team.colSharing")}</span>
                    <span className="is-right">{t("contacts:team.colActions")}</span>
                  </div>

                  <div className="tm-table-body">
                  {visibleOwned.map((ag) => {
                    const prov = providers.find((p) => p.id === ag.provider);
                    const skillCnt =
                      ag.enabled_skills.length > 0
                        ? ag.enabled_skills.length
                        : skills.filter((s) => s.enabled).length;
                    const memCnt = memories.filter(
                      (m) => m.scope === "agent" && m.agent_id === ag.id && m.status === "approved"
                    ).length;
                    const shareCfg = agentShareConfigs[ag.id];
                    const isShared = Boolean(shareCfg && (shareCfg.allowClone || shareCfg.allowFull));
                    const inSquads = agentSquads
                      .filter((sq) => sq.memberAgentIds.includes(ag.id))
                      .map((sq) => sq.name);

                    return (
                      <div key={ag.id} className="tm-table-row is-owned">
                        <button
                          type="button"
                          className="tm-row-identity"
                          onClick={() => selectAgent(ag.id)}
                        >
                          <span
                            className={`tm-pastel-tile ${isAvatarImageUrl(ag.avatar_emoji) ? "has-img" : ""}`}
                            style={
                              isAvatarImageUrl(ag.avatar_emoji)
                                ? undefined
                                : {
                                    color: ag.avatar_color || "#3366cc",
                                    backgroundColor: `${ag.avatar_color || "#3366cc"}16`,
                                  }
                            }
                          >
                            {isAvatarImageUrl(ag.avatar_emoji) ? (
                              <img
                                className="tm-avatar-img"
                                src={resolveMediaSrc(ag.avatar_emoji, uploadsDir)}
                                alt=""
                              />
                            ) : (
                              ag.avatar_emoji || ag.name.slice(0, 1)
                            )}
                          </span>
                          <div className="tm-row-identity-copy">
                            <div className="tm-row-name-line">
                              <strong>{ag.name}</strong>
                              <span className="tm-soft-badge">
                                {getAgentRoleLabel(ag.title, t)}
                              </span>
                            </div>
                            <p>
                              {ag.role_prompt
                                ? ag.role_prompt.replace(/\s+/g, " ").trim()
                                : t("contacts:sections.noPrompt")}
                            </p>
                          </div>
                        </button>

                        <div className="tm-row-cell">
                          <strong>{prov?.label || ag.provider}</strong>
                          <span>
                            {t("contacts:team.skillMemSummary", {
                              skills: skillCnt,
                              memories: memCnt,
                            })}
                          </span>
                        </div>

                        <div className="tm-row-cell">
                          <strong>
                            {t(`common:sandbox.${ag.sandbox_mode}` as never, {
                              defaultValue: ag.sandbox_mode,
                            })}
                          </strong>
                          <span>
                            {prov?.available
                              ? t("contacts:team.localReadySub")
                              : t("common:status.unavailable")}
                          </span>
                        </div>

                        <div className="tm-row-cell">
                          {isShared ? (
                            <>
                              <span className="tm-share-live">
                                <span className="tm-status-dot is-ok" aria-hidden="true" />
                                <span>
                                  {t("contacts:team.sharingOpenPrefix")}
                                  {shareCfg?.allowClone && shareCfg?.allowFull
                                    ? t("contacts:team.modeBothShort")
                                    : shareCfg?.allowFull
                                      ? t("contacts:team.modeFullShort")
                                      : t("contacts:team.modeCloneShort")}
                                </span>
                              </span>
                              <span>
                                {inSquads.length > 0
                                  ? t("contacts:team.inSquadsNote", { names: inSquads.join("、") })
                                  : t("contacts:team.openToTeamSub")}
                              </span>
                            </>
                          ) : (
                            <>
                              <span className="tm-muted-strong">{t("contacts:team.privateOnlyTag")}</span>
                              <span>
                                {inSquads.length > 0
                                  ? t("contacts:team.inSquadsNote", { names: inSquads.join("、") })
                                  : t("contacts:team.notInSquadSub")}
                              </span>
                            </>
                          )}
                        </div>

                        <div className="tm-row-actions">
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => toggleQuickShare(ag.id)}
                          >
                            {isShared
                              ? t("contacts:team.manageShareBtn")
                              : t("contacts:team.openShareBtn")}
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => openModal({ type: "agent", existing: ag })}
                          >
                            {t("contacts:team.configBtn")}
                          </button>
                        </div>
                      </div>
                    );
                  })}
                  </div>
                </div>
              )}
            </section>
          )}

          {/* Table 2: Borrowed Agents */}
          {filterTab !== "owned" && filterTab !== "shared" && (
            <section
              className={`tm-section ${
                visibleLeases.length === 0
                  ? "is-fixed-compact"
                  : filterTab === "borrowed"
                    ? "is-table-grow"
                    : "is-table-secondary"
              }`}
            >
              <div className="tm-section-head">
                <div className="tm-section-head-left">
                  <h3>{t("contacts:team.borrowedAgentsHeading")}</h3>
                  <span className="tm-section-count">{visibleLeases.length}</span>
                  <span className="tm-section-desc">{t("contacts:team.borrowedDescNote")}</span>
                </div>
              </div>

              {visibleLeases.length === 0 ? (
                <div className="tm-empty-card is-compact">
                  <p>{t("contacts:team.borrowedEmptyDesc")}</p>
                  <button type="button" className="btn btn-sm" onClick={onOpenBorrowModal}>
                    {t("contacts:team.borrowOthersBtn")}
                  </button>
                </div>
              ) : (
                <div className="tm-table-card is-scroll-card">
                  <div className="tm-table-head is-borrowed">
                    <span>{t("contacts:team.colBorrowedAgent")}</span>
                    <span>{t("contacts:team.colBorrowMode")}</span>
                    <span>{t("contacts:team.colExecHost")}</span>
                    <span>{t("contacts:team.colScopeLock")}</span>
                    <span className="is-right">{t("contacts:team.colActions")}</span>
                  </div>

                  <div className="tm-table-body">
                  {visibleLeases.map((lease) => {
                    const ag = agentById.get(lease.agentId);
                    const wsName =
                      wsNameById.get(lease.workspaceId) || t("common:labels.defaultWorkspace");
                    return (
                      <div key={lease.id} className="tm-table-row is-borrowed">
                        <div className="tm-row-identity">
                          <span
                            className="tm-pastel-tile"
                            style={{
                              color: ag?.avatar_color || "#3366cc",
                              backgroundColor: `${ag?.avatar_color || "#3366cc"}16`,
                            }}
                          >
                            {(ag?.name || lease.sourceMemberName).slice(0, 1)}
                          </span>
                          <div className="tm-row-identity-copy">
                            <div className="tm-row-name-line">
                              <strong>{ag?.name || lease.agentId}</strong>
                              <span className="tm-muted-inline">
                                {t("contacts:team.fromOwnerTag", { owner: lease.sourceMemberName })}
                              </span>
                            </div>
                            <p>{ag?.role_prompt || getAgentRoleLabel(lease.roleKey, t)}</p>
                          </div>
                        </div>

                        <div className="tm-row-cell">
                          <span className={`tm-mode-pill is-${lease.mode}`}>
                            {lease.mode === "full"
                              ? t("contacts:team.modeFullTitle")
                              : t("contacts:team.modeCloneTitle")}
                          </span>
                          <span>
                            {lease.mode === "full"
                              ? t("contacts:team.modeFullTableSub")
                              : t("contacts:team.modeCloneTableSub")}
                          </span>
                        </div>

                        <div className="tm-row-cell">
                          <span className="tm-share-live">
                            <span className="tm-status-dot is-ok" aria-hidden="true" />
                            <span>
                              {lease.mode === "full"
                                ? t("contacts:team.hostOwnerStation", {
                                    owner: lease.sourceMemberName,
                                  })
                                : t("contacts:team.hostLocalReuse")}
                            </span>
                          </span>
                          <span>
                            {lease.mode === "full"
                              ? t("contacts:team.hostNoCredsLeave")
                              : t("contacts:team.hostOfflineReady")}
                          </span>
                        </div>

                        <div className="tm-row-cell">
                          <strong>{wsName}</strong>
                          <span>
                            {lease.priorityLock
                              ? t("contacts:team.priorityLockActiveSub")
                              : t("contacts:team.feedbackToOwnerSub", {
                                  owner: lease.sourceMemberName,
                                })}
                          </span>
                        </div>

                        <div className="tm-row-actions">
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() =>
                              handleReturnBorrowed(
                                lease.id,
                                lease.agentId,
                                ag?.name || lease.sourceMemberName
                              )
                            }
                          >
                            {t("contacts:team.returnBtn")}
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() =>
                              openModal({
                                type: "createWorkOrder",
                                prefill: { rootWorkspaceId: lease.workspaceId || undefined },
                              })
                            }
                          >
                            {t("contacts:team.dispatchBtn")}
                          </button>
                        </div>
                      </div>
                    );
                  })}
                  </div>
                </div>
              )}
            </section>
          )}

          <footer className="tm-trust-foot">
            <span className="tm-trust-foot-left">
              <ShieldCheckIcon size={13.5} />
              <span>{t("contacts:team.identityTrustFootnote")}</span>
            </span>
            <button
              type="button"
              className="tm-muted-link"
              onClick={() => setTab("apps")}
            >
              {t("contacts:team.managePluginsLink")} ›
            </button>
          </footer>
        </div>
      </div>
    </div>
  );
};
