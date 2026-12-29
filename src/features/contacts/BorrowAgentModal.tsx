import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import type {
  BorrowDuration,
  BorrowMode,
  HumanMember,
  HumanSharedAgentOffer,
} from "@/shared/types/domain";
import { SearchIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

interface BorrowAgentModalProps {
  initialMemberId?: string;
  initialOfferId?: string;
  onClose: () => void;
  onGoHumanTeams: () => void;
}

interface OfferEntry {
  member: HumanMember;
  teamName: string;
  offer: HumanSharedAgentOffer;
}

/**
 * 03-H · Borrow Teammate's Agent Modal (split 2-pane Penpot dialog).
 * Selects a teammate's shared agent, chooses Clone vs Full mode + target project +
 * priority lock, creates a runnable `Agent` via `ipc.createAgent`, and stores `BorrowedAgentLease`.
 */
export const BorrowAgentModal: React.FC<BorrowAgentModalProps> = ({
  initialMemberId,
  initialOfferId,
  onClose,
  onGoHumanTeams,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const workspaces = useAppStore((s) => s.workspaces);
  const providers = useAppStore((s) => s.providers);
  const addBorrowedLease = useAppStore((s) => s.addBorrowedLease);
  const toast = useAppStore((s) => s.toast);

  useEscapeKey(true, onClose);

  const teamNameById = useMemo(
    () => new Map(humanTeams.map((tm) => [tm.id, tm.name])),
    [humanTeams]
  );

  const allOffers = useMemo<OfferEntry[]>(() => {
    const out: OfferEntry[] = [];
    for (const member of humanMembers) {
      if (member.isSelf) continue;
      for (const offer of member.sharedAgents) {
        out.push({
          member,
          teamName: teamNameById.get(member.teamId) || "",
          offer,
        });
      }
    }
    return out;
  }, [humanMembers, teamNameById]);

  const [query, setQuery] = useState("");
  const [selectedOfferKey, setSelectedOfferKey] = useState<string>(() => {
    if (initialMemberId && initialOfferId) {
      return `${initialMemberId}:${initialOfferId}`;
    }
    const first = allOffers[0];
    return first ? `${first.member.id}:${first.offer.id}` : "";
  });

  const filteredOffers = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allOffers;
    return allOffers.filter(
      (e) =>
        e.offer.name.toLowerCase().includes(q) ||
        e.member.name.toLowerCase().includes(q) ||
        e.teamName.toLowerCase().includes(q)
    );
  }, [allOffers, query]);

  const groupedByMember = useMemo(() => {
    const map = new Map<string, OfferEntry[]>();
    for (const entry of filteredOffers) {
      const list = map.get(entry.member.id) || [];
      list.push(entry);
      map.set(entry.member.id, list);
    }
    return Array.from(map.values());
  }, [filteredOffers]);

  const activeEntry =
    allOffers.find((e) => `${e.member.id}:${e.offer.id}` === selectedOfferKey) ||
    filteredOffers[0] ||
    null;

  const rootWorkspaces = useMemo(
    () =>
      workspaces
        .filter((w) => !w.parent_id)
        .sort((a, b) => a.sort_order - b.sort_order || a.created_at - b.created_at),
    [workspaces]
  );

  const [mode, setMode] = useState<BorrowMode>(() =>
    activeEntry?.offer.allowFull && !activeEntry?.offer.allowClone ? "full" : "clone"
  );
  const [workspaceId, setWorkspaceId] = useState<string>(rootWorkspaces[0]?.id || "");
  const [duration, setDuration] = useState<BorrowDuration>("task_only");
  const [priorityLock, setPriorityLock] = useState(true);
  const [submitting, setSubmitting] = useState(false);

  const wsOptions = useMemo(
    () => rootWorkspaces.map((w) => ({ value: w.id, label: w.name })),
    [rootWorkspaces]
  );

  const durationOptions = useMemo(
    () => [
      { value: "task_only", label: t("contacts:team.durationTaskOnly") },
      { value: "7d", label: t("contacts:team.duration7d") },
      { value: "30d", label: t("contacts:team.duration30d") },
      { value: "permanent", label: t("contacts:team.durationPermanent") },
    ],
    [t]
  );

  const handleConfirmBorrow = async () => {
    if (!activeEntry) return;
    const providerId = providers.find((p) => p.available)?.id || providers[0]?.id || "claude";
    const localName = `${activeEntry.offer.name} · ${activeEntry.member.name}`;
    setSubmitting(true);
    try {
      const created = await ipc.createAgent({
        name: localName,
        title: activeEntry.offer.roleKey || "execution",
        provider: providerId,
        avatar_emoji: activeEntry.offer.avatarEmoji || activeEntry.offer.name.slice(0, 1),
        avatar_color: activeEntry.offer.avatarColor || "#2563eb",
        role_prompt:
          activeEntry.offer.description ||
          t("contacts:team.borrowedDefaultPrompt", {
            owner: activeEntry.member.name,
            name: activeEntry.offer.name,
          }),
        sandbox_mode: "safe",
        node_id: mode === "full" ? activeEntry.offer.remoteNodeId || "" : "",
      });

      addBorrowedLease({
        id: `lease_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
        agentId: created.id,
        sourceMemberId: activeEntry.member.id,
        sourceMemberName: activeEntry.member.name,
        sourceTeamName: activeEntry.teamName,
        mode,
        workspaceId,
        duration,
        priorityLock,
        roleKey: activeEntry.offer.roleKey || "execution",
        createdAt: Math.floor(Date.now() / 1000),
      });

      toast(t("contacts:team.borrowSuccessToast", { name: localName }));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop tm-modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-card tm-split-modal is-borrow-modal" role="dialog" aria-modal="true">
        {/* Left Pane: Available Shared Agents from Real Human Teammates */}
        <aside className="tm-split-left">
          <div className="tm-split-left-head">
            <h3>{t("contacts:team.borrowablePaneTitle")}</h3>
            <div className="tm-search-box is-full">
              <SearchIcon size={13} className="tm-search-ico" />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("contacts:team.searchBorrowPlaceholder")}
              />
            </div>
          </div>

          <div className="tm-split-left-list">
            {groupedByMember.length === 0 ? (
              <div className="tm-borrow-empty-left">
                <p>{t("contacts:team.noBorrowableAgents")}</p>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    onClose();
                    onGoHumanTeams();
                  }}
                >
                  {t("contacts:team.goAddTeammateBtn")} ›
                </button>
              </div>
            ) : (
              groupedByMember.map((entries) => {
                const head = entries[0];
                return (
                  <div key={head.member.id} className="tm-borrow-group">
                    <div className="tm-split-cat">
                      {head.member.name}
                      {head.teamName ? ` · ${head.teamName}` : ""}
                    </div>
                    {entries.map((entry) => {
                      const key = `${entry.member.id}:${entry.offer.id}`;
                      const isActive = activeEntry
                        ? `${activeEntry.member.id}:${activeEntry.offer.id}` === key
                        : false;
                      return (
                        <button
                          key={key}
                          type="button"
                          className={`tm-tpl-row ${isActive ? "active" : ""}`}
                          onClick={() => {
                            setSelectedOfferKey(key);
                            if (entry.offer.allowClone && !entry.offer.allowFull) setMode("clone");
                            else if (entry.offer.allowFull && !entry.offer.allowClone) setMode("full");
                          }}
                        >
                          <span
                            className={`tm-tpl-badge ${isActive ? "is-obsidian" : "is-neutral"}`}
                          >
                            {entry.offer.name.slice(0, 1)}
                          </span>
                          <span className="tm-tpl-name">{entry.offer.name}</span>
                          <span className="tm-tpl-tag">
                            {entry.offer.allowClone && entry.offer.allowFull
                              ? t("contacts:team.modeBothShort")
                              : entry.offer.allowFull
                                ? t("contacts:team.modeFullShort")
                                : t("contacts:team.modeCloneShort")}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                );
              })
            )}
          </div>

          <div className="tm-split-left-foot">
            <span className="tm-foot-tip">{t("contacts:team.borrowListFootHint")}</span>
          </div>
        </aside>

        {/* Right Pane: Borrow Mode, Scope & Priority Lock */}
        <section className="tm-split-right">
          <header className="tm-split-right-head">
            {activeEntry ? (
              <div className="tm-split-right-title">
                <span className="tm-tpl-badge is-lg is-neutral">
                  {activeEntry.offer.name.slice(0, 1)}
                </span>
                <div>
                  <div className="tm-borrow-head-line">
                    <h3>{activeEntry.offer.name}</h3>
                    <span className="tm-soft-badge">{activeEntry.member.name}</span>
                  </div>
                  <p>
                    {activeEntry.offer.description ||
                      getAgentRoleLabel(activeEntry.offer.roleKey, t)}
                  </p>
                </div>
              </div>
            ) : (
              <div className="tm-split-right-title">
                <h3>{t("contacts:team.borrowModalTitle")}</h3>
              </div>
            )}

            <button type="button" className="tm-modal-close-btn" aria-label="Close" onClick={onClose}>
              ×
            </button>
          </header>

          {activeEntry ? (
            <>
              <div className="tm-split-right-body">
                <div className="field">
                  <label className="field-label-text">{t("contacts:team.selectBorrowModeLabel")}</label>
                  <div className="tm-borrow-mode-grid">
                    <button
                      type="button"
                      disabled={!activeEntry.offer.allowClone}
                      className={`tm-mode-card ${mode === "clone" ? "active" : ""}`}
                      onClick={() => setMode("clone")}
                    >
                      <div className="tm-mode-card-head">
                        <span className="tm-mode-card-title">
                          <span
                            className={`tm-radio-dot ${mode === "clone" ? "is-checked" : ""}`}
                            aria-hidden="true"
                          />
                          <strong>{t("contacts:team.modeCloneTitle")}</strong>
                        </span>
                        <span>{t("contacts:team.modeCloneEnv")}</span>
                      </div>
                      <p>{t("contacts:team.modeCloneDesc")}</p>
                    </button>

                    <button
                      type="button"
                      disabled={!activeEntry.offer.allowFull}
                      className={`tm-mode-card ${mode === "full" ? "active" : ""}`}
                      onClick={() => setMode("full")}
                    >
                      <div className="tm-mode-card-head">
                        <span className="tm-mode-card-title">
                          <span
                            className={`tm-radio-dot ${mode === "full" ? "is-checked" : ""}`}
                            aria-hidden="true"
                          />
                          <strong>{t("contacts:team.modeFullTitle")}</strong>
                        </span>
                        <span className="is-online">{t("contacts:team.modeFullEnv")}</span>
                      </div>
                      <p>{t("contacts:team.modeFullDesc")}</p>
                    </button>
                  </div>
                </div>

                <div className="tm-split-grid-2">
                  <div className="field">
                    <label className="field-label-text">{t("contacts:team.borrowProjectLabel")}</label>
                    <Select
                      value={workspaceId}
                      onChange={setWorkspaceId}
                      options={wsOptions}
                    />
                  </div>
                  <div className="field">
                    <label className="field-label-text">{t("contacts:team.borrowDurationLabel")}</label>
                    <Select
                      value={duration}
                      onChange={(v) => setDuration(v as BorrowDuration)}
                      options={durationOptions}
                    />
                  </div>
                </div>

                <label className="tm-priority-lock-row">
                  <input
                    type="checkbox"
                    className="tm-mini-check-input"
                    checked={priorityLock}
                    onChange={(e) => setPriorityLock(e.target.checked)}
                  />
                  <span
                    className={`tm-mini-check ${priorityLock ? "is-checked" : ""}`}
                    aria-hidden="true"
                  >
                    {priorityLock && (
                      <svg width="9" height="9" viewBox="0 0 12 12" fill="none">
                        <path
                          d="M2.2 6.3L4.8 8.9L9.8 3.4"
                          stroke="#FFFFFF"
                          strokeWidth="1.9"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </svg>
                    )}
                  </span>
                  <span>
                    {t("contacts:team.borrowPriorityLockLabel", {
                      role: getAgentRoleLabel(activeEntry.offer.roleKey, t),
                    })}
                  </span>
                  <span className="tm-priority-lock-sub">{t("contacts:team.borrowRestoreHint")}</span>
                </label>

                <div className="tm-privacy-box">
                  {t("contacts:team.borrowPrivacyNotice", { owner: activeEntry.member.name })}
                </div>
              </div>

              <footer className="tm-split-right-foot">
                <span className="tm-foot-tip">
                  {mode === "full"
                    ? t("contacts:team.borrowFullFootHint", { owner: activeEntry.member.name })
                    : t("contacts:team.borrowCloneFootHint")}
                </span>
                <div className="tm-modal-footer-right">
                  <button type="button" className="btn" onClick={onClose}>
                    {t("common:actions.cancel")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={submitting}
                    onClick={() => void handleConfirmBorrow()}
                  >
                    {t("contacts:team.borrowSubmitBtn")}
                  </button>
                </div>
              </footer>
            </>
          ) : (
            <div className="tm-split-right-empty">
              <h4>{t("contacts:team.borrowEmptyRightTitle")}</h4>
              <p>{t("contacts:team.borrowEmptyRightDesc")}</p>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => {
                  onClose();
                  onGoHumanTeams();
                }}
              >
                {t("contacts:team.goAddTeammateBtn")} ›
              </button>
            </div>
          )}
        </section>
      </div>
    </div>
  );
};
