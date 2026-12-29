import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  HumanMember,
  HumanSharedAgentOffer,
  HumanTeam,
} from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import { getAgentRoleOptions } from "@/shared/utils/agentRoles";
import { copyTextToClipboard } from "@/shared/utils/clipboard";

function generateTeamInviteCode(): string {
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  const part = () =>
    Array.from({ length: 4 }, () => alphabet[Math.floor(Math.random() * alphabet.length)]).join("");
  return `ONE-${part()}-${part()}`;
}

function inferJoinedTeamName(codeOrUrl: string, fallbackPrefix: string): string {
  const clean = codeOrUrl.trim();
  try {
    if (clean.startsWith("http://") || clean.startsWith("https://")) {
      const u = new URL(clean);
      const seg = u.pathname.split("/").filter(Boolean).pop();
      if (seg) return `${fallbackPrefix} · ${seg.slice(0, 14)}`;
      return `${fallbackPrefix} · ${u.hostname}`;
    }
  } catch {
    // ignore URL parse error and fall through to code snippet
  }
  const shortCode = clean.replace(/^ONE-/i, "").slice(0, 12);
  return shortCode ? `${fallbackPrefix} · ${shortCode}` : fallbackPrefix;
}

interface HumanTeamModalProps {
  existing: HumanTeam | null;
  initialMode?: "create" | "join";
  onClose: () => void;
}

export const HumanTeamModal: React.FC<HumanTeamModalProps> = ({
  existing,
  initialMode = "create",
  onClose,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const saveHumanTeam = useAppStore((s) => s.saveHumanTeam);
  const deleteHumanTeam = useAppStore((s) => s.deleteHumanTeam);
  const setActiveHumanTeamId = useAppStore((s) => s.setActiveHumanTeamId);
  const toast = useAppStore((s) => s.toast);

  const isExistingJoined = existing?.relation === "joined";
  const [mode, setMode] = useState<"create" | "join">(
    existing ? (isExistingJoined ? "join" : "create") : initialMode
  );
  const [name, setName] = useState(existing?.name || "");
  const [description, setDescription] = useState(existing?.description || "");
  const [inviteCode, setInviteCode] = useState(
    () => existing?.inviteCode || (existing && !isExistingJoined ? generateTeamInviteCode() : "")
  );
  const [ownerName, setOwnerName] = useState(existing?.ownerName || "");

  const handleCopyInvite = async () => {
    const code = inviteCode.trim();
    if (!code) return;
    await copyTextToClipboard(code);
    toast(t("contacts:team.teamInviteCopiedToast"));
  };

  const handleSave = () => {
    if (!existing && mode === "join") {
      const cleanInvite = inviteCode.trim();
      if (!cleanInvite) {
        toast(t("contacts:team.joinCodeRequired"));
        return;
      }
      const dup = humanTeams.find(
        (tm) => tm.inviteCode && tm.inviteCode.trim().toLowerCase() === cleanInvite.toLowerCase()
      );
      if (dup) {
        toast(t("contacts:team.teamAlreadyJoinedToast", { name: dup.name }));
        setActiveHumanTeamId(dup.id);
        onClose();
        return;
      }
      const resolvedName =
        name.trim() || inferJoinedTeamName(cleanInvite, t("contacts:team.joinedTeamFallbackName"));
      const id = `hteam_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
      saveHumanTeam({
        id,
        name: resolvedName,
        description: description.trim(),
        workspaceIds: [],
        relation: "joined",
        inviteCode: cleanInvite,
        ownerName: ownerName.trim() || undefined,
        createdAt: Math.floor(Date.now() / 1000),
      });
      setActiveHumanTeamId(id);
      toast(t("contacts:team.humanTeamJoinedToast", { name: resolvedName }));
      onClose();
      return;
    }

    const clean = name.trim();
    if (!clean) {
      toast(t("contacts:team.humanTeamNameRequired"));
      return;
    }
    const id = existing?.id || `hteam_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
    const relation = existing?.relation || "created";
    const resolvedInvite =
      relation === "created"
        ? inviteCode.trim() || generateTeamInviteCode()
        : inviteCode.trim() || existing?.inviteCode;

    saveHumanTeam({
      id,
      name: clean,
      description: description.trim(),
      workspaceIds: existing?.workspaceIds || [],
      relation,
      inviteCode: resolvedInvite,
      ownerName: ownerName.trim() || undefined,
      createdAt: existing?.createdAt || Math.floor(Date.now() / 1000),
    });
    if (!existing) {
      setActiveHumanTeamId(id);
    }
    toast(t("contacts:team.humanTeamSavedToast", { name: clean }));
    onClose();
  };

  return (
    <Modal
      title={
        existing
          ? isExistingJoined
            ? t("contacts:team.manageJoinedTeamTitle")
            : t("contacts:team.editHumanTeamTitle")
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
                onClick={() => {
                  deleteHumanTeam(existing.id);
                  toast(
                    isExistingJoined
                      ? t("contacts:team.humanTeamLeftToast", { name: existing.name })
                      : t("contacts:team.humanTeamDeletedToast", { name: existing.name })
                  );
                  onClose();
                }}
              >
                {isExistingJoined ? t("contacts:team.leaveTeamBtn") : t("common:actions.delete")}
              </button>
            )}
          </div>
          <div className="tm-modal-footer-right">
            <button type="button" className="btn" onClick={onClose}>
              {t("common:actions.cancel")}
            </button>
            <button type="button" className="btn btn-primary" onClick={handleSave}>
              {!existing && mode === "join"
                ? t("contacts:team.joinTeamSubmitBtn")
                : !existing
                  ? t("contacts:team.createTeamSubmitBtn")
                  : t("contacts:modal.submitSave")}
            </button>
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
              onClick={() => setMode("create")}
            >
              {t("contacts:team.tabCreateTeam")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "join"}
              className={`tm-mode-seg-btn ${mode === "join" ? "active" : ""}`}
              onClick={() => setMode("join")}
            >
              {t("contacts:team.tabJoinTeam")}
            </button>
          </div>
        )}

        {(!existing && mode === "join") || isExistingJoined ? (
          <>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.joinCodeLabel")}</label>
              <input
                type="text"
                autoFocus={!existing}
                readOnly={Boolean(existing)}
                value={inviteCode}
                onChange={(e) => setInviteCode(e.target.value)}
                placeholder={t("contacts:team.joinCodePlaceholder")}
              />
            </div>
            <div className="field">
              <label className="field-label-text">
                {existing
                  ? t("contacts:team.humanTeamNameLabel")
                  : t("contacts:team.joinTeamAliasLabel")}
              </label>
              <input
                type="text"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("contacts:team.humanTeamNamePlaceholder")}
              />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.joinTeamOwnerLabel")}</label>
              <input
                type="text"
                value={ownerName}
                onChange={(e) => setOwnerName(e.target.value)}
                placeholder={t("contacts:team.joinTeamOwnerPlaceholder")}
              />
            </div>
          </>
        ) : (
          <>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.humanTeamNameLabel")}</label>
              <input
                type="text"
                autoFocus
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("contacts:team.humanTeamNamePlaceholder")}
              />
            </div>
            <div className="field">
              <label className="field-label-text">{t("contacts:team.humanTeamDescLabel")}</label>
              <input
                type="text"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder={t("contacts:team.humanTeamDescPlaceholder")}
              />
            </div>
            {existing && inviteCode && (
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
      </div>
    </Modal>
  );
};

interface HumanMemberModalProps {
  existing: HumanMember | null;
  defaultTeamId?: string;
  onClose: () => void;
}

const OFFER_COLORS = ["#2563eb", "#7c3aed", "#0f766e", "#d97706", "#db2777"];

export const HumanMemberModal: React.FC<HumanMemberModalProps> = ({
  existing,
  defaultTeamId,
  onClose,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const humanTeams = useAppStore((s) => s.humanTeams);
  const saveHumanTeam = useAppStore((s) => s.saveHumanTeam);
  const saveHumanMember = useAppStore((s) => s.saveHumanMember);
  const deleteHumanMember = useAppStore((s) => s.deleteHumanMember);
  const toast = useAppStore((s) => s.toast);

  const [teamId, setTeamId] = useState(
    existing?.teamId || defaultTeamId || humanTeams[0]?.id || "__new__"
  );
  const [newTeamName, setNewTeamName] = useState("");
  const [name, setName] = useState(existing?.name || "");
  const [roleTitle, setRoleTitle] = useState(existing?.roleTitle || "");
  const [online, setOnline] = useState(existing?.online ?? true);
  const [sharedAgents, setSharedAgents] = useState<HumanSharedAgentOffer[]>(
    existing?.sharedAgents || []
  );

  const roleOptions = useMemo(() => getAgentRoleOptions(t), [t]);

  const teamOptions = useMemo(
    () => [
      ...humanTeams.map((tm) => ({ value: tm.id, label: tm.name })),
      { value: "__new__", label: `+ ${t("contacts:team.createTeamInlineOption")}` },
    ],
    [humanTeams, t]
  );

  const addSharedOffer = () => {
    setSharedAgents((prev) => [
      ...prev,
      {
        id: `offer_${Date.now()}_${prev.length + 1}`,
        name: "",
        roleKey: "execution",
        description: "",
        avatarEmoji: "专",
        avatarColor: OFFER_COLORS[prev.length % OFFER_COLORS.length],
        allowClone: true,
        allowFull: false,
      },
    ]);
  };

  const updateOffer = (id: string, patch: Partial<HumanSharedAgentOffer>) => {
    setSharedAgents((prev) =>
      prev.map((o) =>
        o.id === id
          ? {
              ...o,
              ...patch,
              avatarEmoji:
                patch.name !== undefined && patch.name.trim()
                  ? patch.name.trim().slice(0, 1)
                  : o.avatarEmoji,
            }
          : o
      )
    );
  };

  const removeOffer = (id: string) => {
    setSharedAgents((prev) => prev.filter((o) => o.id !== id));
  };

  const handleSave = () => {
    const cleanName = name.trim();
    if (!cleanName) {
      toast(t("contacts:team.memberNameRequired"));
      return;
    }
    let resolvedTeamId = teamId;
    if (teamId === "__new__") {
      const cleanTeam = newTeamName.trim() || t("contacts:team.defaultHumanTeamName");
      resolvedTeamId = `hteam_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
      saveHumanTeam({
        id: resolvedTeamId,
        name: cleanTeam,
        description: "",
        workspaceIds: [],
        createdAt: Math.floor(Date.now() / 1000),
      });
    }

    const cleanOffers = sharedAgents
      .map((o) => ({ ...o, name: o.name.trim() }))
      .filter((o) => Boolean(o.name) && (o.allowClone || o.allowFull));

    saveHumanMember({
      id: existing?.id || `hmem_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
      teamId: resolvedTeamId,
      name: cleanName,
      roleTitle: roleTitle.trim(),
      avatarText: cleanName.slice(0, 1),
      online,
      sharedAgents: cleanOffers,
      createdAt: existing?.createdAt || Math.floor(Date.now() / 1000),
    });

    toast(t("contacts:team.memberSavedToast", { name: cleanName }));
    onClose();
  };

  return (
    <Modal
      title={existing ? t("contacts:team.editMemberTitle") : t("contacts:team.addMemberTitle")}
      onClose={onClose}
      footer={
        <div className="tm-modal-footer-split">
          <div>
            {existing && (
              <button
                type="button"
                className="btn btn-danger-ghost"
                onClick={() => {
                  deleteHumanMember(existing.id);
                  toast(t("contacts:team.memberDeletedToast", { name: existing.name }));
                  onClose();
                }}
              >
                {t("common:actions.delete")}
              </button>
            )}
          </div>
          <div className="tm-modal-footer-right">
            <button type="button" className="btn" onClick={onClose}>
              {t("common:actions.cancel")}
            </button>
            <button type="button" className="btn btn-primary" onClick={handleSave}>
              {t("contacts:modal.submitSave")}
            </button>
          </div>
        </div>
      }
    >
      <div className="tm-form-stack">
        <div className="tm-split-grid-2">
          <div className="field">
            <label className="field-label-text">{t("contacts:team.memberNameLabel")}</label>
            <input
              type="text"
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("contacts:team.memberNamePlaceholder")}
            />
          </div>
          <div className="field">
            <label className="field-label-text">{t("contacts:team.memberRoleLabel")}</label>
            <input
              type="text"
              value={roleTitle}
              onChange={(e) => setRoleTitle(e.target.value)}
              placeholder={t("contacts:team.memberRolePlaceholder")}
            />
          </div>
        </div>

        <div className="tm-split-grid-2">
          <div className="field">
            <label className="field-label-text">{t("contacts:team.memberTeamLabel")}</label>
            <Select value={teamId} onChange={setTeamId} options={teamOptions} />
          </div>
          {teamId === "__new__" && (
            <div className="field">
              <label className="field-label-text">{t("contacts:team.humanTeamNameLabel")}</label>
              <input
                type="text"
                value={newTeamName}
                onChange={(e) => setNewTeamName(e.target.value)}
                placeholder={t("contacts:team.humanTeamNamePlaceholder")}
              />
            </div>
          )}
        </div>

        <label className="tm-check-item">
          <input
            type="checkbox"
            checked={online}
            onChange={(e) => setOnline(e.target.checked)}
          />
          <span>{t("contacts:team.memberOnlineLabel")}</span>
        </label>

        <div className="tm-offers-editor">
          <div className="tm-offers-head">
            <span className="field-label-text">{t("contacts:team.memberSharedAgentsLabel")}</span>
            <button type="button" className="tm-link-btn" onClick={addSharedOffer}>
              {t("contacts:team.addSharedOfferBtn")}
            </button>
          </div>

          {sharedAgents.length === 0 ? (
            <div className="tm-inline-empty">{t("contacts:team.noSharedOffersHint")}</div>
          ) : (
            <div className="tm-offers-list">
              {sharedAgents.map((offer) => (
                <div key={offer.id} className="tm-offer-row">
                  <div className="tm-offer-row-top">
                    <input
                      type="text"
                      value={offer.name}
                      onChange={(e) => updateOffer(offer.id, { name: e.target.value })}
                      placeholder={t("contacts:team.offerNamePlaceholder")}
                    />
                    <Select
                      size="sm"
                      value={offer.roleKey}
                      onChange={(roleKey) => updateOffer(offer.id, { roleKey })}
                      options={roleOptions}
                      style={{ width: 136, height: 30, flexShrink: 0 }}
                    />
                    <button
                      type="button"
                      className="tkc-row-x"
                      aria-label={t("common:actions.delete")}
                      onClick={() => removeOffer(offer.id)}
                    >
                      ×
                    </button>
                  </div>
                  <div className="tm-offer-row-checks">
                    <label className="tm-check-item">
                      <input
                        type="checkbox"
                        checked={offer.allowClone}
                        onChange={(e) => updateOffer(offer.id, { allowClone: e.target.checked })}
                      />
                      <span>{t("contacts:team.modeCloneTitle")}</span>
                    </label>
                    <label className="tm-check-item">
                      <input
                        type="checkbox"
                        checked={offer.allowFull}
                        onChange={(e) => updateOffer(offer.id, { allowFull: e.target.checked })}
                      />
                      <span>{t("contacts:team.modeFullTitle")}</span>
                    </label>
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
