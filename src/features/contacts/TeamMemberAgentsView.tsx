import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { LocalModeTeamGate } from "@/features/auth/LocalModeTeamGate";
import type { HumanMember, HumanSharedAgentOffer } from "@/shared/types/domain";
import { SearchIcon } from "@/shared/ui/Icons";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

interface TeamMemberAgentsViewProps {
  mode: "memberAllAgents" | "memberSquads";
  onOpenBorrowOffer: (memberId?: string, offerId?: string) => void;
  onGoHumanTeams: () => void;
}

type MemberAgentFilter = "all" | "clone" | "full" | "borrowed";

interface MemberOfferRow {
  member: HumanMember;
  teamName: string;
  offer: HumanSharedAgentOffer;
  borrowed: boolean;
}

/**
 * Member Agents (`成员智能体` -> `全部智能体` / `智能体小队`).
 * Surfaces real teammate-shared agents from `humanMembers` with 1-click borrow
 * and keeps member squads truthfully empty when no teammate has shared a squad yet.
 */
export const TeamMemberAgentsView: React.FC<TeamMemberAgentsViewProps> = ({
  mode,
  onOpenBorrowOffer,
  onGoHumanTeams,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);

  const [filterTab, setFilterTab] = useState<MemberAgentFilter>("all");
  const [query, setQuery] = useState("");

  const teamNameById = useMemo(
    () => new Map(humanTeams.map((team) => [team.id, team.name])),
    [humanTeams]
  );

  const allOfferRows = useMemo<MemberOfferRow[]>(() => {
    const rows: MemberOfferRow[] = [];
    for (const member of humanMembers) {
      const teamName = teamNameById.get(member.teamId) || "";
      for (const offer of member.sharedAgents) {
        if (!offer.allowClone && !offer.allowFull) continue;
        const borrowed = borrowedLeases.some(
          (l) => l.sourceMemberId === member.id && l.roleKey === offer.roleKey
        );
        rows.push({ member, teamName, offer, borrowed });
      }
    }
    return rows;
  }, [humanMembers, teamNameById, borrowedLeases]);

  const cloneCount = useMemo(
    () => allOfferRows.filter((r) => r.offer.allowClone).length,
    [allOfferRows]
  );
  const fullCount = useMemo(
    () => allOfferRows.filter((r) => r.offer.allowFull).length,
    [allOfferRows]
  );
  const borrowedCount = useMemo(
    () => allOfferRows.filter((r) => r.borrowed).length,
    [allOfferRows]
  );

  const visibleOffers = useMemo(() => {
    const q = query.trim().toLowerCase();
    return allOfferRows.filter((row) => {
      if (filterTab === "clone" && !row.offer.allowClone) return false;
      if (filterTab === "full" && !row.offer.allowFull) return false;
      if (filterTab === "borrowed" && !row.borrowed) return false;
      if (!q) return true;
      return (
        row.offer.name.toLowerCase().includes(q) ||
        row.member.name.toLowerCase().includes(q) ||
        row.teamName.toLowerCase().includes(q) ||
        (row.offer.description || "").toLowerCase().includes(q) ||
        getAgentRoleLabel(row.offer.roleKey, t).toLowerCase().includes(q)
      );
    });
  }, [allOfferRows, filterTab, query, t]);

  if (cloudAuth.mode !== "signed_in") {
    return (
      <div className="tm-stage one-view-enter">
        <header className="tm-page-header" data-tauri-drag-region>
          <div className="tm-page-header-left">
            <h1>
              {mode === "memberSquads"
                ? t("contacts:team.navSquads")
                : t("contacts:team.navMemberAgentsGroup")}
            </h1>
          </div>
        </header>
        <LocalModeTeamGate variant="memberAgents" />
      </div>
    );
  }

  if (mode === "memberSquads") {
    return (
      <div className="tm-stage one-view-enter">
        <header className="tm-page-header" data-tauri-drag-region>
          <div className="tm-page-header-left">
            <h1>{t("contacts:team.navSquads")}</h1>
            <span className="tm-page-subtitle">{t("contacts:team.memberSquadsSubtitle")}</span>
          </div>

          <div className="tm-page-header-right">
            <div className="tm-search-box is-airy">
              <SearchIcon size={13.5} className="tm-search-ico" />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("contacts:team.searchMemberSquadsPlaceholder")}
              />
            </div>
            <button type="button" className="tm-hdr-btn" onClick={onGoHumanTeams}>
              {t("contacts:team.navHumanTeamsGroup")}
            </button>
          </div>
        </header>

        <div className="tm-scroll">
          <div className="tm-inner">
            <div className="tm-empty-card">
              <h4>{t("contacts:team.memberSquadsEmptyTitle")}</h4>
              <p>{t("contacts:team.memberSquadsEmptyDesc")}</p>
              <button type="button" className="btn btn-primary btn-sm" onClick={onGoHumanTeams}>
                {t("contacts:team.goHumanTeamsBtn")}
              </button>
            </div>
          </div>
        </div>
      </div>
    );
  }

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
              {t("contacts:team.memberFilterAll", { count: allOfferRows.length })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "clone"}
              className={`tm-filter-tab ${filterTab === "clone" ? "active" : ""}`}
              onClick={() => setFilterTab("clone")}
            >
              {t("contacts:team.memberFilterClone", { count: cloneCount })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "full"}
              className={`tm-filter-tab ${filterTab === "full" ? "active" : ""}`}
              onClick={() => setFilterTab("full")}
            >
              {t("contacts:team.memberFilterFull", { count: fullCount })}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={filterTab === "borrowed"}
              className={`tm-filter-tab ${filterTab === "borrowed" ? "active" : ""}`}
              onClick={() => setFilterTab("borrowed")}
            >
              {t("contacts:team.memberFilterBorrowed", { count: borrowedCount })}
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
              placeholder={t("contacts:team.searchBorrowPlaceholder")}
            />
          </div>

          <button type="button" className="tm-hdr-btn" onClick={onGoHumanTeams}>
            {t("contacts:team.navHumanTeamsGroup")}
          </button>
        </div>
      </header>

      <div className="tm-scroll is-fixed-stage">
        <div className="tm-inner is-fixed-stage">
          <section
            className={`tm-section ${visibleOffers.length > 0 ? "is-table-grow" : "is-fixed-compact"}`}
          >
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.memberSharedAgentsHeading")}</h3>
                <span className="tm-section-count">{visibleOffers.length}</span>
              </div>
            </div>

            {visibleOffers.length === 0 ? (
              <div className="tm-empty-card">
                {allOfferRows.length === 0 ? (
                  <>
                    <h4>{t("contacts:team.memberAgentsEmptyTitle")}</h4>
                    <p>{t("contacts:team.memberAgentsEmptyDesc")}</p>
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={onGoHumanTeams}
                    >
                      {t("contacts:team.goHumanTeamsBtn")}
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
                  <span>{t("contacts:team.colOwnerTeam")}</span>
                  <span>{t("contacts:team.colBorrowMode")}</span>
                  <span>{t("contacts:team.colMemberAvailability")}</span>
                  <span className="is-right">{t("contacts:team.colActions")}</span>
                </div>

                <div className="tm-table-body">
                  {visibleOffers.map(({ member, teamName, offer, borrowed }) => (
                    <div key={`${member.id}:${offer.id}`} className="tm-table-row is-owned">
                      <div className="tm-row-identity is-static">
                        <span
                          className="tm-pastel-tile"
                          style={{
                            color: offer.avatarColor || "#3366cc",
                            backgroundColor: `${offer.avatarColor || "#3366cc"}16`,
                          }}
                        >
                          {offer.avatarEmoji || offer.name.slice(0, 1)}
                        </span>
                        <div className="tm-row-identity-copy">
                          <div className="tm-row-name-line">
                            <strong>{offer.name}</strong>
                            <span className="tm-soft-badge">
                              {getAgentRoleLabel(offer.roleKey, t)}
                            </span>
                          </div>
                          <p>
                            {offer.description ||
                              t("contacts:team.fromOwnerTag", { owner: member.name })}
                          </p>
                        </div>
                      </div>

                      <div className="tm-row-cell">
                        <strong>{member.name}</strong>
                        <span>{teamName || member.roleTitle || t("contacts:team.navHumanTeamsGroup")}</span>
                      </div>

                      <div className="tm-row-cell">
                        <strong>
                          {offer.allowClone && offer.allowFull
                            ? t("contacts:team.modeBothShort")
                            : offer.allowFull
                              ? t("contacts:team.modeFullTitle")
                              : t("contacts:team.modeCloneTitle")}
                        </strong>
                        <span>
                          {offer.allowFull
                            ? t("contacts:team.modeFullTableSub")
                            : t("contacts:team.modeCloneTableSub")}
                        </span>
                      </div>

                      <div className="tm-row-cell">
                        <span className="tm-share-live">
                          <span
                            className={`tm-status-dot ${member.online ? "is-ok" : "is-muted"}`}
                            aria-hidden="true"
                          />
                          <span>
                            {member.online
                              ? t("contacts:modal.hostNodeOnline")
                              : t("contacts:modal.hostNodeOffline")}
                          </span>
                        </span>
                        <span>
                          {borrowed
                            ? t("contacts:team.memberAlreadyBorrowedSub")
                            : t("contacts:team.memberReadyToBorrowSub")}
                        </span>
                      </div>

                      <div className="tm-row-actions">
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => onOpenBorrowOffer(member.id, offer.id)}
                        >
                          {t("contacts:team.manageShareBtn")}
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
};
