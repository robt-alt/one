import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { LocalModeTeamGate } from "@/features/auth/LocalModeTeamGate";
import { HumanMemberModal } from "@/features/contacts/HumanTeamMemberModal";
import type { HumanMember, HumanTeam } from "@/shared/types/domain";
import { SearchIcon } from "@/shared/ui/Icons";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";

interface TeamHumanTeamsViewProps {
  onOpenBorrowOffer: (memberId: string, offerId: string) => void;
}

/**
 * 03-C · My Human Teams (`我的团队` — Real Teammates & Shared Agent Offers).
 * Shows 100% real user-created human teams & teammates (never fake demo people),
 * supports adding teams/members, borrowing their shared agents, and dispatching tasks directly.
 */
export const TeamHumanTeamsView: React.FC<TeamHumanTeamsViewProps> = ({
  onOpenBorrowOffer,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const activeHumanTeamId = useAppStore((s) => s.activeHumanTeamId);
  const agents = useAppStore((s) => s.agents);
  const agentShareConfigs = useAppStore((s) => s.agentShareConfigs);
  const userProfile = useAppStore((s) => s.userProfile);
  const workOrders = useAppStore((s) => s.workOrders);
  const uploadsDir = useAppStore((s) => s.uploadsDir);

  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const setTeamSubView = useAppStore((s) => s.setTeamSubView);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const [memberModal, setMemberModal] = useState<{
    existing: HumanMember | null;
    defaultTeamId?: string;
  } | null>(null);

  const mySharedAgents = useMemo(
    () =>
      agents.filter((a) => {
        const cfg = agentShareConfigs[a.id];
        return Boolean(cfg && (cfg.allowClone || cfg.allowFull));
      }),
    [agents, agentShareConfigs]
  );

  const activeWorkCount = useMemo(
    () => workOrders.filter((o) => o.status !== "delivered" && o.status !== "cancelled").length,
    [workOrders]
  );

  const openCreateTeamModal = (initialMode: "create" | "join" = "create") => {
    openModal({ type: "humanTeam", existing: null, initialMode });
  };

  const openEditTeamModal = (team: HumanTeam) => {
    openModal({ type: "humanTeam", existing: team });
  };

  const handleCopyInviteCode = async (code: string) => {
    await copyTextToClipboard(code);
    toast(t("contacts:team.teamInviteCopiedToast"));
  };

  const renderSelfCard = (isJoinedTeam = false) => (
    <article className="tm-human-card is-self-card">
      <div className="tm-human-card-head">
        <div className="tm-human-identity">
          <span className="tm-human-avatar is-self">
            {userProfile.defaultNickname?.slice(0, 1) || t("common:labels.meShort")}
            <span className="tm-avatar-online-dot is-lg is-ok" aria-hidden="true" />
          </span>
          <div>
            <div className="tm-row-name-line">
              <strong>{userProfile.defaultNickname || t("common:labels.meShort")}</strong>
              <span className="tm-soft-badge">
                {isJoinedTeam
                  ? t("contacts:team.selfMemberBadge")
                  : t("contacts:team.selfAdminBadge")}
              </span>
            </div>
            <span className="tm-human-sub">{t("contacts:team.selfRoleSub")}</span>
          </div>
        </div>
        <span className="tm-squad-time">
          {t("contacts:team.selfActiveTasks", { count: activeWorkCount })}
        </span>
      </div>

      <div className="tm-human-shared-block">
        <div className="tm-human-shared-label">{t("contacts:team.selfOpenAgentsLabel")}</div>
        {mySharedAgents.length === 0 ? (
          <span className="tm-muted-note">{t("contacts:team.noOpenAgentsShort")}</span>
        ) : (
          <div className="tm-squad-members">
            {mySharedAgents.map((ag) => {
              const cfg = agentShareConfigs[ag.id];
              const tint = ag.avatar_color || "#2563eb";
              const imgAvatar = isAvatarImageUrl(ag.avatar_emoji);
              return (
                <span key={ag.id} className="tm-member-pill">
                  <span
                    className={`tm-mini-square ${imgAvatar ? "has-img" : ""}`}
                    style={
                      imgAvatar
                        ? undefined
                        : { color: tint, backgroundColor: `${tint}18` }
                    }
                  >
                    {imgAvatar ? (
                      <img
                        className="tm-avatar-img"
                        src={resolveMediaSrc(ag.avatar_emoji, uploadsDir)}
                        alt=""
                      />
                    ) : (
                      ag.avatar_emoji || ag.name.slice(0, 1)
                    )}
                  </span>
                  <span>{ag.name}</span>
                  <span className={`tm-borrow-mini is-${cfg?.allowFull && !cfg?.allowClone ? "full" : "clone"}`}>
                    {cfg?.allowFull && !cfg?.allowClone
                      ? t("contacts:team.modeFullShort")
                      : t("contacts:team.modeCloneShort")}
                  </span>
                </span>
              );
            })}
          </div>
        )}
      </div>

      <div className="tm-squad-card-foot">
        <span className="tm-squad-time">{t("contacts:team.selfDeviceLabel")}</span>
        <button
          type="button"
          className="tm-foot-link"
          onClick={() => setTeamSubView("allAgents")}
        >
          {t("contacts:team.manageBorrowFeedbackLink")} ›
        </button>
      </div>
    </article>
  );

  const visibleTeams = useMemo(() => {
    const base = activeHumanTeamId
      ? humanTeams.filter((tm) => tm.id === activeHumanTeamId)
      : humanTeams;
    const q = query.trim().toLowerCase();
    if (!q) return base;
    return base.filter((tm) => {
      if (tm.name.toLowerCase().includes(q) || tm.description.toLowerCase().includes(q)) {
        return true;
      }
      return humanMembers.some(
        (m) =>
          m.teamId === tm.id &&
          (m.name.toLowerCase().includes(q) || m.roleTitle.toLowerCase().includes(q))
      );
    });
  }, [humanTeams, humanMembers, activeHumanTeamId, query]);

  if (cloudAuth.mode !== "signed_in") {
    return (
      <div className="tm-stage one-view-enter">
        <header className="tm-page-header" data-tauri-drag-region>
          <div className="tm-page-header-left">
            <h1>{t("contacts:team.navHumanTeamsGroup")}</h1>
          </div>
        </header>
        <LocalModeTeamGate variant="humanTeams" />
      </div>
    );
  }

  return (
    <div className="tm-stage one-view-enter">
      <header className="tm-page-header" data-tauri-drag-region>
        <div className="tm-page-header-left">
          <h1>{t("contacts:team.navHumanTeamsGroup")}</h1>

          <div className="tm-filter-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={!activeHumanTeamId}
              className={`tm-filter-tab ${!activeHumanTeamId ? "active" : ""}`}
              onClick={() => setActiveHumanTeamId(null)}
            >
              {t("contacts:team.humanAllTab", { count: humanMembers.length + 1 })}
            </button>
            {humanTeams.map((tm) => (
              <button
                key={tm.id}
                type="button"
                role="tab"
                aria-selected={activeHumanTeamId === tm.id}
                className={`tm-filter-tab ${activeHumanTeamId === tm.id ? "active" : ""}`}
                onClick={() => setActiveHumanTeamId(tm.id)}
              >
                {tm.name}
              </button>
            ))}
          </div>
        </div>

        <div className="tm-page-header-right">
          <div className="tm-search-box is-airy">
            <SearchIcon size={13.5} className="tm-search-ico" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("contacts:team.searchHumanPlaceholder")}
            />
          </div>

          <button
            type="button"
            className="tm-hdr-btn"
            onClick={() => openCreateTeamModal("create")}
          >
            {t("contacts:team.createOrJoinTeamBtn")}
          </button>

          <button
            type="button"
            className="tm-hdr-btn is-primary"
            onClick={() =>
              setMemberModal({
                existing: null,
                defaultTeamId: activeHumanTeamId || humanTeams[0]?.id,
              })
            }
          >
            {t("contacts:team.inviteMemberBtn")}
          </button>
        </div>
      </header>

      <div className="tm-scroll">
        <div className="tm-inner">
          {visibleTeams.length === 0 ? (
            <section className="tm-section">
              <div className="tm-human-grid">{renderSelfCard(false)}</div>
            </section>
          ) : (
            visibleTeams.map((team, teamIdx) => {
              const q = query.trim().toLowerCase();
              const isJoined = team.relation === "joined";
              const members = humanMembers.filter(
                (m) =>
                  m.teamId === team.id &&
                  (!q ||
                    m.name.toLowerCase().includes(q) ||
                    m.roleTitle.toLowerCase().includes(q) ||
                    team.name.toLowerCase().includes(q))
              );

              return (
                <section key={team.id} className="tm-section">
                  <div className="tm-section-head">
                    <div className="tm-section-head-left">
                      <h3>{team.name}</h3>
                      <span className={`tm-soft-badge ${isJoined ? "is-blue" : ""}`}>
                        {isJoined
                          ? t("contacts:team.teamJoinedShort")
                          : t("contacts:team.teamCreatedShort")}
                      </span>
                      <span className="tm-soft-badge">
                        {t("contacts:team.peopleCount", { count: members.length + 1 })}
                      </span>
                      {team.ownerName && isJoined && (
                        <span className="tm-section-desc">
                          {t("contacts:team.teamOwnerTag", { owner: team.ownerName })}
                        </span>
                      )}
                      {team.description && (
                        <span className="tm-section-desc">{team.description}</span>
                      )}
                    </div>
                    <div className="tm-section-head-links">
                      {!isJoined && team.inviteCode && (
                        <>
                          <button
                            type="button"
                            className="tm-muted-link"
                            onClick={() => void handleCopyInviteCode(team.inviteCode!)}
                          >
                            {t("contacts:team.copyTeamInviteBtn")}
                          </button>
                          <span aria-hidden="true">·</span>
                        </>
                      )}
                      <button
                        type="button"
                        className="tm-muted-link"
                        onClick={() => openEditTeamModal(team)}
                      >
                        {isJoined ? t("contacts:team.manageTeamLink") : t("contacts:team.editLink")}
                      </button>
                      <span aria-hidden="true">·</span>
                      <button
                        type="button"
                        className="tm-link-btn"
                        onClick={() =>
                          setMemberModal({ existing: null, defaultTeamId: team.id })
                        }
                      >
                        {t("contacts:team.addMemberShortBtn")}
                      </button>
                    </div>
                  </div>

                  <div className="tm-human-grid">
                    {(activeHumanTeamId === team.id || teamIdx === 0) && renderSelfCard(isJoined)}
                    {members.map((member) => (
                      <article key={member.id} className="tm-human-card">
                        <div className="tm-human-card-head">
                          <div className="tm-human-identity">
                            <span
                              className={`tm-human-avatar ${member.isSelf ? "is-self" : ""}`}
                            >
                              {member.avatarText || member.name.slice(0, 1)}
                              <span
                                className={`tm-avatar-online-dot is-lg ${member.online ? "is-ok" : ""}`}
                                aria-hidden="true"
                              />
                            </span>
                            <div>
                              <div className="tm-row-name-line">
                                <strong>{member.name}</strong>
                                {member.roleTitle && (
                                  <span className="tm-soft-badge">{member.roleTitle}</span>
                                )}
                              </div>
                              <span className="tm-human-sub">
                                {member.online
                                  ? t("contacts:modal.hostNodeOnline")
                                  : t("contacts:modal.hostNodeOffline")}
                              </span>
                            </div>
                          </div>

                          <button
                            type="button"
                            className="tm-muted-link"
                            onClick={() => setMemberModal({ existing: member })}
                          >
                            {t("contacts:team.editLink")}
                          </button>
                        </div>

                        <div className="tm-human-shared-block">
                          <div className="tm-human-shared-label">
                            {t("contacts:team.memberOpenAgentsLabel")}
                          </div>
                          {member.sharedAgents.length === 0 ? (
                            <span className="tm-muted-note">
                              {t("contacts:team.noOpenAgentsShort")}
                            </span>
                          ) : (
                            <div className="tm-squad-members">
                              {member.sharedAgents.map((offer) => (
                                <button
                                  key={offer.id}
                                  type="button"
                                  className="tm-member-pill is-clickable"
                                  onClick={() => onOpenBorrowOffer(member.id, offer.id)}
                                >
                                  <span
                                    className="tm-mini-square"
                                    style={{
                                      color: offer.avatarColor || "#2563eb",
                                      backgroundColor: `${offer.avatarColor || "#2563eb"}18`,
                                    }}
                                  >
                                    {offer.name.slice(0, 1)}
                                  </span>
                                  <span>{offer.name}</span>
                                  <span
                                    className={`tm-borrow-mini is-${offer.allowFull && !offer.allowClone ? "full" : "clone"}`}
                                  >
                                    {offer.allowFull && !offer.allowClone
                                      ? t("contacts:team.modeFullShort")
                                      : t("contacts:team.modeCloneShort")}
                                  </span>
                                </button>
                              ))}
                            </div>
                          )}
                        </div>

                        <div className="tm-squad-card-foot">
                          <span className="tm-squad-time">{team.name}</span>
                          <button
                            type="button"
                            className="tm-foot-link is-strong"
                            onClick={() =>
                              openModal({
                                type: "createWorkOrder",
                                prefill: { designatedMemberIds: [member.id] },
                              })
                            }
                          >
                            {t("contacts:team.dispatchTaskLink")} ›
                          </button>
                        </div>
                      </article>
                    ))}
                  </div>
                </section>
              );
            })
          )}
        </div>
      </div>

      {memberModal !== null && (
        <HumanMemberModal
          existing={memberModal.existing}
          defaultTeamId={memberModal.defaultTeamId}
          onClose={() => setMemberModal(null)}
        />
      )}
    </div>
  );
};
