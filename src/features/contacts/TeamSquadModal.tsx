import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { AgentSquad } from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { Modal } from "@/shared/ui/Modal";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

interface TeamSquadModalProps {
  existing: AgentSquad | null;
  onClose: () => void;
}

const SQUAD_COLORS = ["#2563eb", "#0f766e", "#7c3aed", "#d97706", "#db2777", "#17191c"];

/**
 * Create / Edit Agent Squad modal (`03-A`).
 * Groups real `Agent` instances into reusable multi-agent squads that can be selected
 * directly inside `01-F` task creation.
 */
export const TeamSquadModal: React.FC<TeamSquadModalProps> = ({ existing, onClose }) => {
  const { t } = useTranslation(["contacts", "common"]);
  const agents = useAppStore((s) => s.agents);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const saveAgentSquad = useAppStore((s) => s.saveAgentSquad);
  const deleteAgentSquad = useAppStore((s) => s.deleteAgentSquad);
  const toast = useAppStore((s) => s.toast);

  const [name, setName] = useState(existing?.name || "");
  const [description, setDescription] = useState(existing?.description || "");
  const [avatarColor, setAvatarColor] = useState(existing?.avatarColor || SQUAD_COLORS[0]);
  const [memberIds, setMemberIds] = useState<string[]>(existing?.memberAgentIds || []);

  const borrowedSet = new Set(borrowedLeases.map((l) => l.agentId));

  const toggleMember = (id: string) => {
    setMemberIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleSave = () => {
    const cleanName = name.trim();
    if (!cleanName) {
      toast(t("contacts:team.squadNameRequired"));
      return;
    }
    if (memberIds.length === 0) {
      toast(t("contacts:team.squadMembersRequired"));
      return;
    }
    const now = Math.floor(Date.now() / 1000);
    saveAgentSquad({
      id: existing?.id || `squad_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
      name: cleanName,
      description: description.trim(),
      avatarText: cleanName.slice(0, 1),
      avatarColor,
      memberAgentIds: memberIds,
      workspaceIds: existing?.workspaceIds || [],
      createdAt: existing?.createdAt || now,
      updatedAt: now,
    });
    toast(
      existing
        ? t("contacts:team.squadUpdatedToast", { name: cleanName })
        : t("contacts:team.squadCreatedToast", { name: cleanName })
    );
    onClose();
  };

  const handleDelete = () => {
    if (!existing) return;
    deleteAgentSquad(existing.id);
    toast(t("contacts:team.squadDeletedToast", { name: existing.name }));
    onClose();
  };

  return (
    <Modal
      title={existing ? t("contacts:team.editSquadTitle") : t("contacts:team.newSquadTitle")}
      onClose={onClose}
      footer={
        <div className="tm-modal-footer-split">
          <div>
            {existing && (
              <button type="button" className="btn btn-danger-ghost" onClick={handleDelete}>
                {t("common:actions.delete")}
              </button>
            )}
          </div>
          <div className="tm-modal-footer-right">
            <button type="button" className="btn" onClick={onClose}>
              {t("common:actions.cancel")}
            </button>
            <button type="button" className="btn btn-primary" onClick={handleSave}>
              {existing ? t("contacts:modal.submitSave") : t("contacts:team.createSquadSubmit")}
            </button>
          </div>
        </div>
      }
    >
      <div className="tm-form-stack">
        <div className="field">
          <label className="field-label-text">{t("contacts:team.squadNameLabel")}</label>
          <input
            type="text"
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={t("contacts:team.squadNamePlaceholder")}
          />
        </div>

        <div className="field">
          <label className="field-label-text">{t("contacts:team.squadDescLabel")}</label>
          <input
            type="text"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            placeholder={t("contacts:team.squadDescPlaceholder")}
          />
        </div>

        <div className="field">
          <label className="field-label-text">{t("contacts:team.squadColorLabel")}</label>
          <div className="tm-color-row">
            {SQUAD_COLORS.map((color) => (
              <button
                key={color}
                type="button"
                className={`tm-color-swatch ${avatarColor === color ? "active" : ""}`}
                style={{ backgroundColor: color }}
                aria-label={color}
                onClick={() => setAvatarColor(color)}
              />
            ))}
          </div>
        </div>

        <div className="field">
          <label className="field-label-text">
            {t("contacts:team.squadMembersLabel", { count: memberIds.length })}
          </label>
          {agents.length === 0 ? (
            <div className="tm-inline-empty">{t("contacts:team.noAgentsAvailable")}</div>
          ) : (
            <div className="tm-picker-grid">
              {agents.map((ag) => {
                const picked = memberIds.includes(ag.id);
                const isBorrowed = borrowedSet.has(ag.id);
                return (
                  <button
                    key={ag.id}
                    type="button"
                    className={`tm-picker-chip ${picked ? "active" : ""}`}
                    onClick={() => toggleMember(ag.id)}
                  >
                    <AgentAvatar emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
                    <span className="tm-picker-chip-copy">
                      <span className="tm-picker-chip-name">{ag.name}</span>
                      <span className="tm-picker-chip-sub">
                        {getAgentRoleLabel(ag.title, t)}
                        {isBorrowed ? ` · ${t("contacts:team.borrowedTag")}` : ""}
                      </span>
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </Modal>
  );
};
