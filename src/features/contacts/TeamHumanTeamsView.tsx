import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { LocalModeTeamGate } from "@/features/auth/LocalModeTeamGate";
import { TeamInviteModal } from "@/features/contacts/HumanTeamMemberModal";
import { ipc } from "@/shared/api/ipcClient";
import type { CloudTeamRole, HumanMember, HumanTeam } from "@/shared/types/domain";
import { SearchIcon } from "@/shared/ui/Icons";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";

interface TeamHumanTeamsViewProps {
  onOpenBorrowOffer: (memberId: string, offerId: string) => void;
}

/**
 * 03-C · My Human Teams (`我的团队` — Real Server-Backed Teammates & Invites).
 * Strictly backed by `one-server` (zero local fake teams/members).
 * Supports multi-team creation/joining, real invite code management, role RBAC, and task dispatch.
 */
export const TeamHumanTeamsView: React.FC<TeamHumanTeamsViewProps> = ({
  onOpenBorrowOffer,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const cloudTeamsLoading = useAppStore((s) => s.cloudTeamsLoading);
  const cloudTeamsSynced = useAppStore((s) => s.cloudTeamsSynced);
  const cloudTeamsError = useAppStore((s) => s.cloudTeamsError);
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
  const refreshCloudTeams = useAppStore((s) => s.refreshCloudTeams);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const [inviteModalTeamId, setInviteModalTeamId] = useState<string | null>(null);
  const [mutatingMemberKey, setMutatingMemberKey] = useState<string | null>(null);

  const isSignedIn = cloudAuth.mode === "signed_in";

  useEffect(() => {
    if (isSignedIn && !cloudTeamsSynced && !cloudTeamsLoading) {
      void refreshCloudTeams();
    }
  }, [isSignedIn, cloudTeamsSynced, cloudTeamsLoading, refreshCloudTeams]);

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

  const manageableTeams = useMemo(
    () => humanTeams.filter((tm) => tm.myRole === "owner" || tm.myRole === "admin"),
    [humanTeams]
  );

  const openCreateTeamModal = (initialMode: "create" | "join" = "create") => {
    openModal({ type: "humanTeam", existing: null, initialMode });
  };

  const openEditTeamModal = (team: HumanTeam) => {
    openModal({ type: "humanTeam", existing: team });
  };

  const openInviteFlow = (preferredTeamId?: string) => {
    if (preferredTeamId) {
      setInviteModalTeamId(preferredTeamId);
      return;
    }
    const activeTeam = humanTeams.find((tm) => tm.id === activeHumanTeamId);
    if (activeTeam && (activeTeam.myRole === "owner" || activeTeam.myRole === "admin")) {
      setInviteModalTeamId(activeTeam.id);
      return;
    }
    if (manageableTeams.length > 0) {
      setInviteModalTeamId(manageableTeams[0].id);
      return;
    }
    openCreateTeamModal("create");
  };

  const handleCopyInviteCode = async (code: string) => {
    await copyTextToClipboard(code);
    toast(t("contacts:team.teamInviteCopiedToast"));
  };

  const handleToggleAdmin = async (team: HumanTeam, member: HumanMember) => {
    const uid = member.userId;
    if (!uid) return;
    const nextRole: "admin" | "member" = member.teamRole === "admin" ? "member" : "admin";
    setMutatingMemberKey(member.id);
    try {
      await ipc.cloudUpdateTeamMemberRole(team.id, uid, { role: nextRole });
      await refreshCloudTeams();
      toast(
        nextRole === "admin"
          ? t("contacts:team.memberPromotedToast", { name: member.name })
          : t("contacts:team.memberDemotedToast", { name: member.name })
      );
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setMutatingMemberKey(null);
    }
  };

  const handleRemoveMember = async (team: HumanTeam, member: HumanMember) => {
    const uid = member.userId;
    if (!uid) return;
    setMutatingMemberKey(member.id);
    try {
      await ipc.cloudRemoveTeamMember(team.id, uid);
      await refreshCloudTeams();
      toast(t("contacts:team.memberDeletedToast", { name: member.name }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setMutatingMemberKey(null);
    }
  };

  const formatRoleLabel = (role?: CloudTeamRole) => {
    if (role === "owner") return t("contacts:team.roleOwnerBadge");
    if (role === "admin") return t("contacts:team.roleAdminBadge");
    return t("contacts:team.selfMemberBadge");
  };

  const selfDisplayName =
    cloudAuth.user?.display_name?.trim() ||
    userProfile.defaultNickname?.trim() ||
    t("common:labels.meShort");

  const renderSelfCard = (role?: CloudTeamRole) => (
    <article className="tm-human-card is-self-card">
      <div className="tm-human-card-head">
        <div className="tm-human-identity">
          <span className="tm-human-avatar is-self">
            {selfDisplayName.slice(0, 1)}
            <span className="tm-avatar-online-dot is-lg is-ok" aria-hidden="true" />
          </span>
          <div>
            <div className="tm-row-name-line">
              <strong>{selfDisplayName}</strong>
              {role && <span className="tm-soft-badge">{formatRoleLabel(role)}</span>}
            </div>
            <span className="tm-human-sub">
              {cloudAuth.user?.email || t("contacts:team.selfRoleSub")}
            </span>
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
                  <span
                    className={`tm-borrow-mini is-${cfg?.allowFull && !cfg?.allowClone ? "full" : "clone"}`}
                  >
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
          (m.name.toLowerCase().includes(q) ||
            (m.email || "").toLowerCase().includes(q) ||
            m.roleTitle.toLowerCase().includes(q))
      );
    });
  }, [humanTeams, humanMembers, activeHumanTeamId, query]);

  if (!isSignedIn) {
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
              {t("contacts:team.humanAllTab", { count: humanTeams.length })}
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
            disabled={cloudTeamsLoading}
            onClick={() => void refreshCloudTeams()}
          >
            {cloudTeamsLoading ? t("contacts:team.syncingTeamsBtn") : t("contacts:team.refreshTeamsBtn")}
          </button>

          <button
            type="button"
            className="tm-hdr-btn"
            onClick={() => openCreateTeamModal("create")}
          >
            {t("contacts:team.createOrJoinTeamBtn")}
          </button>

          {manageableTeams.length > 0 && (
            <button
              type="button"
              className="tm-hdr-btn is-primary"
              onClick={() => openInviteFlow()}
            >
              {t("contacts:team.inviteMemberBtn")}
            </button>
          )}
        </div>
      </header>

      <div className="tm-scroll">
        <div className="tm-inner">
          {cloudTeamsError && (
            <div className="tm-inline-err-banner">
              <span>{cloudTeamsError}</span>
              <button
                type="button"
                className="tm-link-btn"
                onClick={() => void refreshCloudTeams()}
              >
                {t("common:actions.retry")}
              </button>
            </div>
          )}

          {visibleTeams.length === 0 ? (
            <section className="tm-section">
              <div className="tm-human-grid">
                {renderSelfCard()}
                <article className="tm-human-card tm-empty-team-card">
                  <div className="tm-empty-team-body">
                    <strong>{t("contacts:team.humanEmptyTitle")}</strong>
                    <p className="tm-muted-note">{t("contacts:team.humanEmptyDesc")}</p>
                    <div className="tm-empty-team-actions">
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        onClick={() => openCreateTeamModal("create")}
                      >
                        {t("contacts:team.tabCreateTeam")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => openCreateTeamModal("join")}
                      >
                        {t("contacts:team.tabJoinTeam")}
                      </button>
                    </div>
                  </div>
                </article>
              </div>
            </section>
          ) : (
            visibleTeams.map((team) => {
              const q = query.trim().toLowerCase();
              const isJoined = team.myRole !== "owner";
              const canManage = team.myRole === "owner" || team.myRole === "admin";
              const members = humanMembers.filter(
                (m) =>
                  m.teamId === team.id &&
                  (!q ||
                    m.name.toLowerCase().includes(q) ||
                    (m.email || "").toLowerCase().includes(q) ||
                    m.roleTitle.toLowerCase().includes(q) ||
                    team.name.toLowerCase().includes(q))
              );

              return (
                <section key={team.id} className="tm-section">
                  <div className="tm-section-head">
                    <div className="tm-section-head-left">
                      <h3>{team.name}</h3>
                      <span className={`tm-soft-badge ${isJoined ? "is-blue" : ""}`}>
                        {formatRoleLabel(team.myRole)}
                      </span>
                      <span className="tm-soft-badge">
                        {t("contacts:team.peopleCount", {
                          count: team.memberCount ?? members.length + 1,
                        })}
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
                      {canManage && team.inviteCode && (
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
                      {canManage && (
                        <>
                          <button
                            type="button"
                            className="tm-link-btn"
                            onClick={() => openInviteFlow(team.id)}
                          >
                            {t("contacts:team.manageInvitesLink")}
                          </button>
                          <span aria-hidden="true">·</span>
                        </>
                      )}
                      <button
                        type="button"
                        className="tm-muted-link"
                        onClick={() => openEditTeamModal(team)}
                      >
                        {canManage ? t("contacts:team.editLink") : t("contacts:team.manageTeamLink")}
                      </button>
                    </div>
                  </div>

                  <div className="tm-human-grid">
                    {renderSelfCard(team.myRole)}
                    {members.map((member) => {
                      const canPromote =
                        team.myRole === "owner" && member.teamRole !== "owner";
                      const canRemove =
                        (team.myRole === "owner" && member.teamRole !== "owner") ||
                        (team.myRole === "admin" && member.teamRole === "member");
                      const isMutating = mutatingMemberKey === member.id;

                      return (
                        <article key={member.id} className="tm-human-card">
                          <div className="tm-human-card-head">
                            <div className="tm-human-identity">
                              <span className="tm-human-avatar">
                                {member.avatarText || member.name.slice(0, 1)}
                                <span
                                  className={`tm-avatar-online-dot is-lg ${member.online ? "is-ok" : ""}`}
                                  aria-hidden="true"
                                />
                              </span>
                              <div>
                                <div className="tm-row-name-line">
                                  <strong>{member.name}</strong>
                                  <span className="tm-soft-badge">
                                    {formatRoleLabel(member.teamRole)}
                                  </span>
                                  {member.roleTitle && (
                                    <span className="tm-soft-badge">{member.roleTitle}</span>
                                  )}
                                </div>
                                <span className="tm-human-sub">
                                  {member.email ||
                                    (member.online
                                      ? t("contacts:modal.hostNodeOnline")
                                      : t("contacts:modal.hostNodeOffline"))}
                                </span>
                              </div>
                            </div>

                            {(canPromote || canRemove) && (
                              <div className="tm-member-head-acts">
                                {canPromote && (
                                  <button
                                    type="button"
                                    className="tm-muted-link"
                                    disabled={isMutating}
                                    onClick={() => void handleToggleAdmin(team, member)}
                                  >
                                    {member.teamRole === "admin"
                                      ? t("contacts:team.demoteAdminBtn")
                                      : t("contacts:team.promoteAdminBtn")}
                                  </button>
                                )}
                                {canRemove && (
                                  <button
                                    type="button"
                                    className="tm-muted-link is-danger"
                                    disabled={isMutating}
                                    onClick={() => void handleRemoveMember(team, member)}
                                  >
                                    {t("contacts:team.removeMemberBtn")}
                                  </button>
                                )}
                              </div>
                            )}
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
                            <span className="tm-squad-time">
                              {member.online
                                ? t("contacts:modal.hostNodeOnline")
                                : t("contacts:modal.hostNodeOffline")}
                            </span>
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
                      );
                    })}
                  </div>
                </section>
              );
            })
          )}
        </div>
      </div>

      {inviteModalTeamId !== null && (
        <TeamInviteModal
          defaultTeamId={inviteModalTeamId}
          onClose={() => setInviteModalTeamId(null)}
        />
      )}
    </div>
  );
};
