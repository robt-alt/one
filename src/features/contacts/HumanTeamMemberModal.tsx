import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  HumanMember,
  HumanSharedAgentOffer,
  HumanTeam,
} from "@/shared/types/domain";
import { PlusIcon } from "@/shared/ui/Icons";
import { Modal } from "@/shared/ui/Modal";
import { Select } from "@/shared/ui/Select";
import { getAgentRoleOptions } from "@/shared/utils/agentRoles";

interface HumanTeamModalProps {
  existing: HumanTeam | null;
  onClose: () => void;
}

export const HumanTeamModal: React.FC<HumanTeamModalProps> = ({ existing, onClose }) => {
  const { t } = useTranslation(["contacts", "common"]);
  const saveHumanTeam = useAppStore((s) => s.saveHumanTeam);
  const deleteHumanTeam = useAppStore((s) => s.deleteHumanTeam);
  const toast = useAppStore((s) => s.toast);

  const [name, setName] = useState(existing?.name || "");
  const [description, setDescription] = useState(existing?.description || "");

  const handleSave = () => {
    const clean = name.trim();
    if (!clean) {
      toast(t("contacts:team.humanTeamNameRequired"));
      return;
    }
    saveHumanTeam({
      id: existing?.id || `hteam_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
      name: clean,
      description: description.trim(),
      workspaceIds: existing?.workspaceIds || [],
      createdAt: existing?.createdAt || Math.floor(Date.now() / 1000),
    });
    toast(t("contacts:team.humanTeamSavedToast", { name: clean }));
    onClose();
  };

  return (
    <Modal
      title={existing ? t("contacts:team.editHumanTeamTitle") : t("contacts:team.newHumanTeamTitle")}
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
                  toast(t("contacts:team.humanTeamDeletedToast", { name: existing.name }));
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
              <PlusIcon size={11.5} />
              <span>{t("contacts:team.addSharedOfferBtn")}</span>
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
