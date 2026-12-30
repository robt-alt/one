import { useMemo, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { ExecutionTargetSelection } from "@/features/work/TaskCreateStepInput";
import type { TaskExecutionMode } from "@/features/work/taskProjection";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import type {
  Agent,
  AgentSquad,
  BorrowedAgentLease,
  HumanMember,
  HumanSharedAgentOffer,
  HumanTeam,
} from "@/shared/types/domain";
import { AgentAvatar, UserAvatar } from "@/shared/ui/Avatar";
import { SearchIcon } from "@/shared/ui/Icons";
import { getAgentRoleLabel, normalizeAgentRoleKey } from "@/shared/utils/agentRoles";
import { isAvatarImageUrl, resolveMediaSrc } from "@/shared/utils/media";

interface TaskAssigneePickerModalProps {
  pickerMode: "owner" | "agent";
  executionMode: TaskExecutionMode;
  humanOwnerMemberId: string;
  squadId: string;
  singleAgentId: string;
  borrowOfferId: string;
  borrowMemberId: string;
  agents: Agent[];
  agentSquads: AgentSquad[];
  borrowedLeases: BorrowedAgentLease[];
  humanTeams: HumanTeam[];
  humanMembers: HumanMember[];
  onConfirm: (sel: ExecutionTargetSelection) => void;
  onOpenHumanTeamsSetup: () => void;
  onOpenSquadsSetup: () => void;
  onClose: () => void;
}

type AgentTabFilter = "all" | "squads" | "agents" | "shared";

/**
 * Strictly separated monochrome picker modal:
 * - `pickerMode === "owner"`: picks ONLY human owner (Self or teammate from My Team; zero agents).
 * - `pickerMode === "agent"`: picks ONLY squads / agents / shared offers (zero humans, no Chief card).
 */
export const TaskAssigneePickerModal: React.FC<TaskAssigneePickerModalProps> = ({
  pickerMode,
  executionMode,
  humanOwnerMemberId,
  squadId,
  singleAgentId,
  borrowOfferId,
  borrowMemberId,
  agents,
  agentSquads,
  borrowedLeases,
  humanTeams,
  humanMembers,
  onConfirm,
  onOpenHumanTeamsSetup,
  onOpenSquadsSetup,
  onClose,
}) => {
  const { t } = useTranslation(["work", "chat", "common"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const openCloudLogin = useAppStore((s) => s.openCloudLogin);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const userProfile = useAppStore((s) => s.userProfile);
  const isSignedIn = cloudAuth.mode === "signed_in";

  useEscapeKey(true, onClose);

  const [draftOwnerId, setDraftOwnerId] = useState<string>(humanOwnerMemberId || "");
  const [draftAgentSel, setDraftAgentSel] = useState<ExecutionTargetSelection>(() => ({
    mode: executionMode,
    humanOwnerMemberId: humanOwnerMemberId || undefined,
    squadId: squadId || undefined,
    singleAgentId: singleAgentId || undefined,
    borrowOfferId: borrowOfferId || undefined,
    borrowMemberId: borrowMemberId || undefined,
  }));
  const [query, setQuery] = useState("");
  const [tabFilter, setTabFilter] = useState<AgentTabFilter>("all");

  const selfDisplayName =
    userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel");

  const teammates = useMemo(
    () => humanMembers.filter((m) => !m.isSelf),
    [humanMembers]
  );

  const teamNameById = useMemo(
    () => new Map(humanTeams.map((tm) => [tm.id, tm.name])),
    [humanTeams]
  );

  const borrowedLeaseByAgentId = useMemo(
    () => new Map(borrowedLeases.map((l) => [l.agentId, l])),
    [borrowedLeases]
  );

  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);

  const sharedOffers = useMemo(() => {
    const out: Array<{ member: HumanMember; offer: HumanSharedAgentOffer }> = [];
    for (const member of teammates) {
      for (const offer of member.sharedAgents || []) {
        if (offer.allowClone || offer.allowFull) {
          out.push({ member, offer });
        }
      }
    }
    return out;
  }, [teammates]);

  const nonAdminAgents = useMemo(
    () => agents.filter((a) => normalizeAgentRoleKey(a.title) !== "coordination"),
    [agents]
  );

  const q = query.trim().toLowerCase();

  const filteredTeammates = useMemo(() => {
    if (!q) return teammates;
    return teammates.filter((m) => {
      const teamName = teamNameById.get(m.teamId) || "";
      return (
        m.name.toLowerCase().includes(q) ||
        (m.roleTitle || "").toLowerCase().includes(q) ||
        teamName.toLowerCase().includes(q)
      );
    });
  }, [teammates, teamNameById, q]);

  const showSelfInOwner =
    !q ||
    selfDisplayName.toLowerCase().includes(q) ||
    t("work:createV2.pickerSelfBadge").toLowerCase().includes(q);

  const filteredSquads = useMemo(() => {
    if (!q) return agentSquads;
    return agentSquads.filter((sq) => {
      if (sq.name.toLowerCase().includes(q)) return true;
      return sq.memberAgentIds.some((id) =>
        (agentById.get(id)?.name || "").toLowerCase().includes(q)
      );
    });
  }, [agentSquads, q, agentById]);

  const filteredAgents = useMemo(() => {
    if (!q) return nonAdminAgents;
    return nonAdminAgents.filter((ag) => {
      const roleLabel = getAgentRoleLabel(ag.title, t).toLowerCase();
      return ag.name.toLowerCase().includes(q) || roleLabel.includes(q);
    });
  }, [nonAdminAgents, q, t]);

  const filteredOffers = useMemo(() => {
    if (!q) return sharedOffers;
    return sharedOffers.filter(
      ({ member, offer }) =>
        offer.name.toLowerCase().includes(q) || member.name.toLowerCase().includes(q)
    );
  }, [sharedOffers, q]);

  const commitOwner = (memberId: string) => {
    if (memberId) {
      onConfirm({ mode: "human_member", humanOwnerMemberId: memberId });
    } else {
      onConfirm({ mode: "chief_auto" });
    }
    onClose();
  };

  const resetAgentSelection = (): ExecutionTargetSelection =>
    humanOwnerMemberId
      ? { mode: "human_member", humanOwnerMemberId }
      : { mode: "chief_auto" };

  const toggleAgentSelection = (next: ExecutionTargetSelection) => {
    const isSame =
      draftAgentSel.mode === next.mode &&
      draftAgentSel.squadId === next.squadId &&
      draftAgentSel.singleAgentId === next.singleAgentId &&
      draftAgentSel.borrowOfferId === next.borrowOfferId;
    setDraftAgentSel(isSame ? resetAgentSelection() : next);
  };

  const commitAgent = (sel: ExecutionTargetSelection) => {
    onConfirm(sel);
    onClose();
  };

  const hasExplicitAgent =
    draftAgentSel.mode === "squad" ||
    draftAgentSel.mode === "single_agent" ||
    draftAgentSel.mode === "borrow_offer";

  const showSquads = (tabFilter === "all" || tabFilter === "squads") && filteredSquads.length > 0;
  const showAgents = (tabFilter === "all" || tabFilter === "agents") && filteredAgents.length > 0;
  const showOffers = (tabFilter === "all" || tabFilter === "shared") && filteredOffers.length > 0;
  const noAgentMatches = !showSquads && !showAgents && !showOffers;

  const ownerFooterText = useMemo(() => {
    if (!draftOwnerId) {
      return t("work:createV2.pickerOwnerSelectedSelf", { me: selfDisplayName });
    }
    const target = teammates.find((m) => m.id === draftOwnerId);
    return target
      ? t("work:createV2.pickerSummaryHuman", { name: target.name })
      : selfDisplayName;
  }, [draftOwnerId, teammates, selfDisplayName, t]);

  const agentFooterText = useMemo(() => {
    if (draftAgentSel.mode === "squad" && draftAgentSel.squadId) {
      const sq = agentSquads.find((s) => s.id === draftAgentSel.squadId);
      if (sq) return t("work:createV2.pickerAgentSelected", { name: sq.name });
    }
    if (draftAgentSel.mode === "single_agent" && draftAgentSel.singleAgentId) {
      const ag = agentById.get(draftAgentSel.singleAgentId);
      if (ag) return t("work:createV2.pickerAgentSelected", { name: ag.name });
    }
    if (draftAgentSel.mode === "borrow_offer" && draftAgentSel.borrowOfferId) {
      const hit = sharedOffers.find((item) => item.offer.id === draftAgentSel.borrowOfferId);
      if (hit) {
        return t("work:createV2.pickerAgentSelected", {
          name: `${hit.offer.name} · ${hit.member.name}`,
        });
      }
    }
    return humanOwnerMemberId
      ? t("work:createV2.aiSlotEmptyPlaceholder")
      : t("work:createV2.pickerAgentDefaultChief");
  }, [draftAgentSel, agentSquads, agentById, sharedOffers, humanOwnerMemberId, t]);

  return createPortal(
    <div
      className="modal-backdrop tkc-picker-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className={`modal-card tkc-picker-modal ${pickerMode === "owner" ? "is-owner" : ""}`}
        role="dialog"
        aria-modal="true"
      >
        <header className="tkc-picker-head">
          <h3>
            {pickerMode === "owner"
              ? t("work:createV2.pickerOwnerModalTitle")
              : t("work:createV2.pickerAgentModalTitle")}
          </h3>
          <button
            type="button"
            className="tkc-icon-btn"
            aria-label="Close"
            onClick={onClose}
          >
            ×
          </button>
        </header>

        {pickerMode === "owner" ? (
          <>
            <div className="tkc-picker-body">
              <div className="tkc-picker-toolbar">
                <div className="tkc-picker-search-box">
                  <SearchIcon size={13.5} className="tkc-picker-search-ico" />
                  <input
                    type="text"
                    autoFocus
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder={t("work:createV2.pickerOwnerSearchPlaceholder")}
                  />
                </div>
                <button
                  type="button"
                  className="tkc-picker-link-btn"
                  onClick={() => {
                    onClose();
                    if (!isSignedIn) {
                      openCloudLogin({
                        reason: t("common:cloudAuth.gateTeamsReason"),
                      });
                    } else {
                      onOpenHumanTeamsSetup();
                    }
                  }}
                >
                  {isSignedIn
                    ? t("work:createV2.goAddHumanMemberOption")
                    : t("common:cloudAuth.pickerSignInForTeammates")}
                </button>
              </div>

              <div className="tkc-picker-scroll">
                <div className="tkc-picker-grid">
                  {showSelfInOwner && (
                    <button
                      type="button"
                      className={`tkc-picker-card is-compact ${!draftOwnerId ? "is-active" : ""}`}
                      onClick={() => setDraftOwnerId("")}
                      onDoubleClick={() => commitOwner("")}
                    >
                      <span className="tkc-inline-user-av is-md">
                        <UserAvatar size="md" />
                      </span>
                      <div className="tkc-picker-card-copy">
                        <div className="tkc-picker-card-top">
                          <span className="tkc-picker-card-name">{selfDisplayName}</span>
                          <span className="tkc-picker-badge">
                            {t("work:createV2.pickerSelfBadge")}
                          </span>
                        </div>
                      </div>
                    </button>
                  )}

                  {filteredTeammates.map((member) => {
                    const selected = draftOwnerId === member.id;
                    const teamName = teamNameById.get(member.teamId) || "";
                    const badge = member.roleTitle || teamName;
                    return (
                      <button
                        key={member.id}
                        type="button"
                        className={`tkc-picker-card is-compact ${selected ? "is-active" : ""}`}
                        onClick={() => setDraftOwnerId(member.id)}
                        onDoubleClick={() => commitOwner(member.id)}
                      >
                        <span className="tkc-inline-human-av is-md">
                          {member.avatarText || member.name.slice(0, 1)}
                        </span>
                        <div className="tkc-picker-card-copy">
                          <div className="tkc-picker-card-top">
                            <span className="tkc-picker-card-name">{member.name}</span>
                            {badge && <span className="tkc-picker-badge">{badge}</span>}
                          </div>
                        </div>
                      </button>
                    );
                  })}
                </div>

                {!showSelfInOwner && filteredTeammates.length === 0 && (
                  <div className="tkc-menu-empty">{t("common:search.emptyMatch")}</div>
                )}
              </div>
            </div>

            <footer className="tkc-picker-foot">
              <span className="tkc-picker-summary">{ownerFooterText}</span>
              <div className="tkc-picker-foot-acts">
                <button type="button" className="tkc-sec-btn" onClick={onClose}>
                  {t("common:actions.cancel")}
                </button>
                <button
                  type="button"
                  className="tkc-cta-btn"
                  onClick={() => commitOwner(draftOwnerId)}
                >
                  {t("common:actions.confirm")}
                </button>
              </div>
            </footer>
          </>
        ) : (
          <>
            <div className="tkc-picker-body">
              <div className="tkc-picker-toolbar">
                <div className="tkc-picker-search-box">
                  <SearchIcon size={13.5} className="tkc-picker-search-ico" />
                  <input
                    type="text"
                    autoFocus
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder={t("work:createV2.pickerAgentSearchPlaceholder")}
                  />
                </div>

                <div className="tkc-picker-tabs" role="tablist">
                  {(
                    [
                      { id: "all", label: t("common:labels.all") },
                      { id: "squads", label: t("work:createV2.squadsMenuHead") },
                      { id: "agents", label: t("work:createV2.pickerTabMyAgents") },
                      ...(sharedOffers.length > 0
                        ? [
                            {
                              id: "shared" as const,
                              label: t("work:createV2.sharedOffersMenuHead"),
                            },
                          ]
                        : []),
                    ] as Array<{ id: AgentTabFilter; label: string }>
                  ).map((item) => (
                    <button
                      key={item.id}
                      type="button"
                      role="tab"
                      aria-selected={tabFilter === item.id}
                      className={`tkc-picker-tab ${tabFilter === item.id ? "is-active" : ""}`}
                      onClick={() => setTabFilter(item.id)}
                    >
                      {item.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="tkc-picker-scroll">
                {showSquads && (
                  <div className="tkc-picker-group">
                    <div className="tkc-picker-group-row">
                      <span className="tkc-picker-group-head">
                        {t("work:createV2.squadsMenuHead")} · {filteredSquads.length}
                      </span>
                      <button
                        type="button"
                        className="tkc-picker-link-btn"
                        onClick={() => {
                          onClose();
                          onOpenSquadsSetup();
                        }}
                      >
                        {t("work:createV2.manageSquadsOption")}
                      </button>
                    </div>
                    <div className="tkc-picker-grid">
                      {filteredSquads.map((sq) => {
                        const active =
                          draftAgentSel.mode === "squad" && draftAgentSel.squadId === sq.id;
                        const sel: ExecutionTargetSelection = { mode: "squad", squadId: sq.id };
                        return (
                          <button
                            key={sq.id}
                            type="button"
                            className={`tkc-picker-card is-compact ${active ? "is-active" : ""}`}
                            onClick={() => toggleAgentSelection(sel)}
                            onDoubleClick={() => commitAgent(sel)}
                          >
                            <span
                              className="tkc-inline-chief-av is-md"
                              style={
                                isAvatarImageUrl(sq.avatarUrl)
                                  ? undefined
                                  : { backgroundColor: sq.avatarColor }
                              }
                            >
                              {isAvatarImageUrl(sq.avatarUrl) ? (
                                <img
                                  className="tkc-chief-dot-img"
                                  src={resolveMediaSrc(sq.avatarUrl || "", uploadsDir)}
                                  alt=""
                                />
                              ) : (
                                sq.avatarText || sq.name.slice(0, 1)
                              )}
                            </span>
                            <div className="tkc-picker-card-copy">
                              <div className="tkc-picker-card-top">
                                <span className="tkc-picker-card-name">{sq.name}</span>
                                <span className="tkc-picker-badge">
                                  {t("work:createV2.pickerSquadCount", {
                                    count: sq.memberAgentIds.length,
                                  })}
                                </span>
                              </div>
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {showAgents && (
                  <div className="tkc-picker-group">
                    <div className="tkc-picker-group-head">
                      {t("work:createV2.pickerTabMyAgents")} · {filteredAgents.length}
                    </div>
                    <div className="tkc-picker-grid">
                      {filteredAgents.map((ag) => {
                        const active =
                          draftAgentSel.mode === "single_agent" &&
                          draftAgentSel.singleAgentId === ag.id;
                        const lease = borrowedLeaseByAgentId.get(ag.id);
                        const roleLabel = getAgentRoleLabel(ag.title, t);
                        const sel: ExecutionTargetSelection = {
                          mode: "single_agent",
                          singleAgentId: ag.id,
                        };
                        return (
                          <button
                            key={ag.id}
                            type="button"
                            className={`tkc-picker-card is-compact ${active ? "is-active" : ""}`}
                            onClick={() => toggleAgentSelection(sel)}
                            onDoubleClick={() => commitAgent(sel)}
                          >
                            <AgentAvatar
                              emoji={ag.avatar_emoji}
                              color={ag.avatar_color}
                              size="md"
                            />
                            <div className="tkc-picker-card-copy">
                              <div className="tkc-picker-card-top">
                                <span className="tkc-picker-card-name">{ag.name}</span>
                                {lease ? (
                                  <span className="tkc-menu-pill is-borrow">
                                    {lease.mode === "full"
                                      ? t("work:createV2.borrowFullTag")
                                      : t("work:createV2.borrowCloneTag")}
                                  </span>
                                ) : roleLabel ? (
                                  <span className="tkc-picker-badge">{roleLabel}</span>
                                ) : null}
                              </div>
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {showOffers && (
                  <div className="tkc-picker-group">
                    <div className="tkc-picker-group-head">
                      {t("work:createV2.sharedOffersMenuHead")} · {filteredOffers.length}
                    </div>
                    <div className="tkc-picker-grid">
                      {filteredOffers.map(({ member, offer }) => {
                        const active =
                          draftAgentSel.mode === "borrow_offer" &&
                          draftAgentSel.borrowOfferId === offer.id;
                        const sel: ExecutionTargetSelection = {
                          mode: "borrow_offer",
                          borrowOfferId: offer.id,
                          borrowMemberId: member.id,
                          borrowMode: offer.allowClone ? "clone" : "full",
                        };
                        return (
                          <button
                            key={`${member.id}:${offer.id}`}
                            type="button"
                            className={`tkc-picker-card is-compact ${active ? "is-active" : ""}`}
                            onClick={() => toggleAgentSelection(sel)}
                            onDoubleClick={() => commitAgent(sel)}
                          >
                            <AgentAvatar
                              emoji={offer.avatarEmoji}
                              color={offer.avatarColor}
                              size="md"
                            />
                            <div className="tkc-picker-card-copy">
                              <div className="tkc-picker-card-top">
                                <span className="tkc-picker-card-name">
                                  {offer.name} · {member.name}
                                </span>
                                <span className="tkc-menu-pill is-borrow">
                                  {offer.allowClone
                                    ? t("work:createV2.borrowCloneTag")
                                    : t("work:createV2.borrowFullTag")}
                                </span>
                              </div>
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {noAgentMatches && (
                  <div className="tkc-menu-empty">{t("common:search.emptyMatch")}</div>
                )}
              </div>
            </div>

            <footer className="tkc-picker-foot">
              <div className="tkc-picker-foot-left">
                <span className="tkc-picker-summary">{agentFooterText}</span>
                {hasExplicitAgent && (
                  <button
                    type="button"
                    className="tkc-picker-link-btn"
                    onClick={() => setDraftAgentSel(resetAgentSelection())}
                  >
                    {t("work:createV2.pickerClearSelection")}
                  </button>
                )}
              </div>
              <div className="tkc-picker-foot-acts">
                <button type="button" className="tkc-sec-btn" onClick={onClose}>
                  {t("common:actions.cancel")}
                </button>
                <button
                  type="button"
                  className="tkc-cta-btn"
                  onClick={() => commitAgent(draftAgentSel)}
                >
                  {t("common:actions.confirm")}
                </button>
              </div>
            </footer>
          </>
        )}
      </div>
    </div>,
    document.body
  );
};
