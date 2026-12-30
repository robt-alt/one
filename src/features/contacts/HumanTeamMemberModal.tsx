import { useCallback, useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { CloudTeamInvite, HumanTeam } from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import { copyTextToClipboard } from "@/shared/utils/clipboard";

interface HumanTeamModalProps {
  existing: HumanTeam | null;
  initialMode?: "create" | "join";
  onClose: () => void;
}

/**
 * Server-backed Create / Join / Edit / Leave / Dissolve Team modal.
 * Every mutation hits `one-server` directly and refreshes the workspace snapshot.
 */
export const HumanTeamModal: React.FC<HumanTeamModalProps> = ({
  existing,
  initialMode = "create",
  onClose,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const refreshCloudTeams = useAppStore((s) => s.refreshCloudTeams);
  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const toast = useAppStore((s) => s.toast);

  const isOwner = existing ? existing.myRole === "owner" : false;
  const canEdit = existing ? existing.myRole === "owner" || existing.myRole === "admin" : true;
  const [mode, setMode] = useState<"create" | "join">(existing ? "create" : initialMode);
  const [name, setName] = useState(existing?.name || "");
  const [description, setDescription] = useState(existing?.description || "");
  const [inviteCode, setInviteCode] = useState(existing?.inviteCode || "");
  const [busy, setBusy] = useState(false);
  const [confirmDanger, setConfirmDanger] = useState(false);
  const [errorMsg, setErrorMsg] = useState("");

  const handleCopyInvite = async () => {
    const code = inviteCode.trim();
    if (!code) return;
    await copyTextToClipboard(code);
    toast(t("contacts:team.teamInviteCopiedToast"));
  };

  const handleSubmit = async () => {
    setErrorMsg("");
    if (!existing && mode === "join") {
      const cleanCode = inviteCode.trim().toUpperCase();
      if (!cleanCode) {
        setErrorMsg(t("contacts:team.joinCodeRequired"));
        return;
      }
      setBusy(true);
      try {
        const joined = await ipc.cloudJoinTeam({ code: cleanCode });
        await refreshCloudTeams();
        setActiveHumanTeamId(joined.id);
        toast(t("contacts:team.humanTeamJoinedToast", { name: joined.name }));
        onClose();
      } catch (e) {
        setErrorMsg((e as Error).message);
      } finally {
        setBusy(false);
      }
      return;
    }

    const cleanName = name.trim();
    if (!cleanName) {
      setErrorMsg(t("contacts:team.humanTeamNameRequired"));
      return;
    }

    setBusy(true);
    try {
      if (existing) {
        const updated = await ipc.cloudUpdateTeam(existing.id, {
          name: cleanName,
          description: description.trim(),
        });
        await refreshCloudTeams();
        toast(t("contacts:team.humanTeamSavedToast", { name: updated.name }));
      } else {
        const created = await ipc.cloudCreateTeam({
          name: cleanName,
          description: description.trim(),
        });
        await refreshCloudTeams();
        setActiveHumanTeamId(created.id);
        toast(t("contacts:team.humanTeamSavedToast", { name: created.name }));
      }
      onClose();
    } catch (e) {
      setErrorMsg((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const handleDangerAction = async () => {
    if (!existing) return;
    if (!confirmDanger) {
      setConfirmDanger(true);
      return;
    }
    setBusy(true);
    setErrorMsg("");
    try {
      if (isOwner) {
        await ipc.cloudDeleteTeam(existing.id);
        await refreshCloudTeams();
        toast(t("contacts:team.humanTeamDeletedToast", { name: existing.name }));
      } else {
        const selfUid = cloudAuth.user?.id || "";
        if (!selfUid) throw new Error(t("common:cloudAuth.localModeBadge"));
        await ipc.cloudRemoveTeamMember(existing.id, selfUid);
        await refreshCloudTeams();
        toast(t("contacts:team.humanTeamLeftToast", { name: existing.name }));
      }
      onClose();
    } catch (e) {
      setErrorMsg((e as Error).message);
      setConfirmDanger(false);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title={
        existing
          ? canEdit
            ? t("contacts:team.editHumanTeamTitle")
            : t("contacts:team.manageJoinedTeamTitle")
          : mode === "join"
            ? t("contacts:team.joinHumanTeamTitle")
            : t("contacts:team.newHumanTeamTitle")
      }
      size="compact"
      onClose={onClose}
      footer={
        <div className="tm-modal-footer-split">
          <div>
            {existing && (
              <button
                type="button"
                className="btn btn-danger-ghost"
                disabled={busy}
                onClick={() => void handleDangerAction()}
              >
                {confirmDanger
                  ? isOwner
                    ? t("contacts:team.confirmDissolveTeamBtn")
                    : t("contacts:team.confirmLeaveTeamBtn")
                  : isOwner
                    ? t("contacts:team.dissolveTeamBtn")
                    : t("contacts:team.leaveTeamBtn")}
              </button>
            )}
          </div>
          <div className="tm-modal-footer-right">
            <button type="button" className="btn" disabled={busy} onClick={onClose}>
              {t("common:actions.cancel")}
            </button>
            {(!existing || canEdit) && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy}
                onClick={() => void handleSubmit()}
              >
                {!existing && mode === "join"
                  ? t("contacts:team.joinTeamSubmitBtn")
                  : !existing
                    ? t("contacts:team.createTeamSubmitBtn")
                    : t("contacts:modal.submitSave")}
              </button>
            )}
          </div>
        </div>
      }
    >
      <div className="tm-form-stack">
        {!existing && (
          <div className="tm-mode-seg" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={mode === "create"}
              className={`tm-mode-seg-btn ${mode === "create" ? "active" : ""}`}
              disabled={busy}
              onClick={() => {
                setMode("create");
                setErrorMsg("");
              }}
            >
              {t("contacts:team.tabCreateTeam")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "join"}
              className={`tm-mode-seg-btn ${mode === "join" ? "active" : ""}`}
              disabled={busy}
              onClick={() => {
                setMode("join");
                setErrorMsg("");
              }}
            >
              {t("contacts:team.tabJoinTeam")}
            </button>
          </div>
        )}

        {!existing && mode === "join" ? (
          <div className="field">
            <label className="field-label-text">{t("contacts:team.joinCodeLabel")}</label>
            <input
              type="text"
              autoFocus
              value={inviteCode}
              disabled={busy}
              onChange={(e) => {
                setInviteCode(e.target.value);
                setErrorMsg("");
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !busy) {
                  e.preventDefault();
                  void handleSubmit();
                }
              }}
              placeholder={t("contacts:team.joinCodePlaceholder")}
            />
            <span className="tm-muted-note">{t("contacts:team.joinCodeRealHint")}</span>
          </div>
        ) : (
          <>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.humanTeamNameLabel")}</label>
              <input
                type="text"
                autoFocus={!existing}
                readOnly={Boolean(existing && !canEdit)}
                value={name}
                disabled={busy}
                onChange={(e) => {
                  setName(e.target.value);
                  setErrorMsg("");
                }}
                placeholder={t("contacts:team.humanTeamNamePlaceholder")}
              />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.humanTeamDescLabel")}</label>
              <input
                type="text"
                readOnly={Boolean(existing && !canEdit)}
                value={description}
                disabled={busy}
                onChange={(e) => setDescription(e.target.value)}
                placeholder={t("contacts:team.humanTeamDescPlaceholder")}
              />
            </div>
            {existing && canEdit && inviteCode && (
              <div className="field">
                <label className="field-label-text">{t("contacts:team.shareTeamInviteLabel")}</label>
                <div className="tm-invite-code-row">
                  <code className="tm-invite-code-val">{inviteCode}</code>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleCopyInvite()}
                  >
                    {t("contacts:team.copyTeamInviteBtn")}
                  </button>
                </div>
              </div>
            )}
          </>
        )}

        {errorMsg && <div className="cauth-min-err">{errorMsg}</div>}
      </div>
    </Modal>
  );
};

interface TeamInviteModalProps {
  defaultTeamId?: string;
  onClose: () => void;
}

function formatExpiryLabel(expiresAt: number): string {
  const diffHours = Math.max(1, Math.round((expiresAt - Date.now() / 1000) / 3600));
  if (diffHours < 24) return `${diffHours}h`;
  return `${Math.round(diffHours / 24)}d`;
}

/**
 * Server-backed Team Invite Code management modal (list / create / copy / revoke real invite codes).
 * Replaces the legacy local mock member editor so every teammate joins via real account redemption.
 */
export const TeamInviteModal: React.FC<TeamInviteModalProps> = ({
  defaultTeamId,
  onClose,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const refreshCloudTeams = useAppStore((s) => s.refreshCloudTeams);
  const toast = useAppStore((s) => s.toast);

  const manageableTeams = useMemo(
    () => humanTeams.filter((tm) => tm.myRole === "owner" || tm.myRole === "admin"),
    [humanTeams]
  );

  const [teamId, setTeamId] = useState(
    () =>
      (defaultTeamId && manageableTeams.some((tm) => tm.id === defaultTeamId)
        ? defaultTeamId
        : manageableTeams[0]?.id) || ""
  );
  const [invites, setInvites] = useState<CloudTeamInvite[]>([]);
  const [loading, setLoading] = useState(false);
  const [creating, setCreating] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [maxUses, setMaxUses] = useState("0");
  const [expiresHours, setExpiresHours] = useState("168");
  const [errorMsg, setErrorMsg] = useState("");

  const loadInvites = useCallback(async (targetTeamId: string) => {
    if (!targetTeamId) {
      setInvites([]);
      return;
    }
    setLoading(true);
    setErrorMsg("");
    try {
      const list = await ipc.cloudListTeamInvites(targetTeamId);
      setInvites(list);
    } catch (e) {
      setErrorMsg((e as Error).message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadInvites(teamId);
  }, [teamId, loadInvites]);

  const teamOptions = useMemo(
    () => manageableTeams.map((tm) => ({ value: tm.id, label: tm.name })),
    [manageableTeams]
  );

  const maxUsesOptions = useMemo(
    () => [
      { value: "0", label: t("contacts:team.inviteUnlimitedUses") },
      { value: "1", label: t("contacts:team.inviteUsesOption", { count: 1 }) },
      { value: "5", label: t("contacts:team.inviteUsesOption", { count: 5 }) },
      { value: "20", label: t("contacts:team.inviteUsesOption", { count: 20 }) },
    ],
    [t]
  );

  const expiryOptions = useMemo(
    () => [
      { value: "24", label: t("contacts:team.inviteExpiry24h") },
      { value: "168", label: t("contacts:team.inviteExpiry7d") },
      { value: "720", label: t("contacts:team.inviteExpiry30d") },
    ],
    [t]
  );

  const handleCreateInvite = async () => {
    if (!teamId) return;
    setCreating(true);
    setErrorMsg("");
    try {
      const created = await ipc.cloudCreateTeamInvite(teamId, {
        max_uses: Number(maxUses) || 0,
        expires_in_hours: Number(expiresHours) || 168,
      });
      setInvites((prev) => [created, ...prev]);
      await copyTextToClipboard(created.code);
      toast(t("contacts:team.inviteCreatedCopiedToast", { code: created.code }));
      void refreshCloudTeams();
    } catch (e) {
      setErrorMsg((e as Error).message);
    } finally {
      setCreating(false);
    }
  };

  const handleRevoke = async (inviteId: string) => {
    if (!teamId) return;
    setRevokingId(inviteId);
    setErrorMsg("");
    try {
      await ipc.cloudRevokeTeamInvite(teamId, inviteId);
      setInvites((prev) => prev.filter((i) => i.id !== inviteId));
      toast(t("contacts:team.inviteRevokedToast"));
      void refreshCloudTeams();
    } catch (e) {
      setErrorMsg((e as Error).message);
    } finally {
      setRevokingId(null);
    }
  };

  return (
    <Modal
      title={t("contacts:team.inviteModalTitle")}
      onClose={onClose}
      footer={
        <div className="tm-modal-footer-right">
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.close")}
          </button>
        </div>
      }
    >
      <div className="tm-form-stack">
        <p className="tm-muted-note" style={{ margin: 0 }}>
          {t("contacts:team.inviteModalDesc")}
        </p>

        {manageableTeams.length > 1 && (
          <div className="field">
            <label className="field-label-text">{t("contacts:team.memberTeamLabel")}</label>
            <Select value={teamId} onChange={setTeamId} options={teamOptions} />
          </div>
        )}

        <div className="tm-split-grid-2">
          <div className="field">
            <label className="field-label-text">{t("contacts:team.inviteMaxUsesLabel")}</label>
            <Select value={maxUses} onChange={setMaxUses} options={maxUsesOptions} />
          </div>
          <div className="field">
            <label className="field-label-text">{t("contacts:team.inviteExpiryLabel")}</label>
            <Select value={expiresHours} onChange={setExpiresHours} options={expiryOptions} />
          </div>
        </div>

        <button
          type="button"
          className="btn btn-primary"
          disabled={creating || !teamId}
          onClick={() => void handleCreateInvite()}
        >
          {creating
            ? t("contacts:team.inviteGeneratingBtn")
            : t("contacts:team.generateNewInviteBtn")}
        </button>

        {errorMsg && <div className="cauth-min-err">{errorMsg}</div>}

        <div className="tm-offers-editor">
          <div className="tm-offers-head">
            <span className="field-label-text">{t("contacts:team.activeInvitesHeading")}</span>
            <span className="tm-muted-note">{invites.length}</span>
          </div>

          {loading ? (
            <div className="tm-inline-empty">{t("contacts:team.loadingInvites")}</div>
          ) : invites.length === 0 ? (
            <div className="tm-inline-empty">{t("contacts:team.noActiveInvitesHint")}</div>
          ) : (
            <div className="tm-offers-list">
              {invites.map((inv) => (
                <div key={inv.id} className="tm-invite-list-row">
                  <div className="tm-invite-list-main">
                    <code className="tm-invite-code-val">{inv.code}</code>
                    <span className="tm-muted-note">
                      {inv.max_uses > 0
                        ? t("contacts:team.inviteUsageLimited", {
                            used: inv.used_count,
                            max: inv.max_uses,
                            ttl: formatExpiryLabel(inv.expires_at),
                          })
                        : t("contacts:team.inviteUsageUnlimited", {
                            used: inv.used_count,
                            ttl: formatExpiryLabel(inv.expires_at),
                          })}
                    </span>
                  </div>
                  <div className="tm-invite-list-actions">
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => {
                        void copyTextToClipboard(inv.code);
                        toast(t("contacts:team.teamInviteCopiedToast"));
                      }}
                    >
                      {t("contacts:team.copyShortBtn")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger-ghost"
                      disabled={revokingId === inv.id}
                      onClick={() => void handleRevoke(inv.id)}
                    >
                      {t("contacts:team.revokeInviteBtn")}
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </Modal>
  );
};
