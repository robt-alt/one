import { useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import type { AgentSquad } from "@/shared/types/domain";
import { SearchIcon } from "@/shared/ui/Icons";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";
import {
  isAvatarImageUrl,
  readAvatarFileAsDataUrl,
  resolveMediaSrc,
} from "@/shared/utils/media";

const MAX_AVATAR_BYTES = 5 * 1024 * 1024;

interface TeamSquadModalProps {
  existing: AgentSquad | null;
  onClose: () => void;
}

const SQUAD_COLORS = [
  "#3366cc",
  "#17191c",
  "#0f766e",
  "#6d28d9",
  "#b45309",
  "#be185d",
];

const SquadMiniCheck: React.FC<{ checked: boolean }> = ({ checked }) => (
  <span className={`tm-mini-check ${checked ? "is-checked" : ""}`} aria-hidden="true">
    {checked && (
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
);

/**
 * Create / Edit Agent Squad modal (`03-A`).
 * Aligned with Penpot's quiet monochrome obsidian modal system (`03-G`),
 * with live soft-tinted badge preview, compact accent swatches, searchable
 * member picker with soft avatars & CLI engine tags, and live engine coverage summary.
 */
export const TeamSquadModal: React.FC<TeamSquadModalProps> = ({ existing, onClose }) => {
  const { t } = useTranslation(["contacts", "common"]);
  const agents = useAppStore((s) => s.agents);
  const providers = useAppStore((s) => s.providers);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const saveAgentSquad = useAppStore((s) => s.saveAgentSquad);
  const deleteAgentSquad = useAppStore((s) => s.deleteAgentSquad);
  const toast = useAppStore((s) => s.toast);

  useEscapeKey(true, onClose);

  const [name, setName] = useState(existing?.name || "");
  const [description, setDescription] = useState(existing?.description || "");
  const [avatarColor, setAvatarColor] = useState(existing?.avatarColor || SQUAD_COLORS[0]);
  const [avatarUrl, setAvatarUrl] = useState(existing?.avatarUrl || "");
  const [uploadingAvatar, setUploadingAvatar] = useState(false);
  const [memberIds, setMemberIds] = useState<string[]>(existing?.memberAgentIds || []);
  const [memberQuery, setMemberQuery] = useState("");
  const avatarFileInputRef = useRef<HTMLInputElement | null>(null);

  const borrowedSet = useMemo(
    () => new Set(borrowedLeases.map((l) => l.agentId)),
    [borrowedLeases]
  );

  const providerLabelById = useMemo(
    () => new Map(providers.map((p) => [p.id, p.label])),
    [providers]
  );

  const filteredAgents = useMemo(() => {
    const q = memberQuery.trim().toLowerCase();
    if (!q) return agents;
    return agents.filter((ag) => {
      const roleLabel = getAgentRoleLabel(ag.title, t).toLowerCase();
      const providerLabel = (providerLabelById.get(ag.provider) || ag.provider).toLowerCase();
      return (
        ag.name.toLowerCase().includes(q) ||
        roleLabel.includes(q) ||
        providerLabel.includes(q) ||
        ag.provider.toLowerCase().includes(q)
      );
    });
  }, [agents, memberQuery, providerLabelById, t]);

  const selectedEngineLabels = useMemo(() => {
    const pickedSet = new Set(memberIds);
    const seen = new Set<string>();
    for (const ag of agents) {
      if (!pickedSet.has(ag.id)) continue;
      seen.add(providerLabelById.get(ag.provider) || ag.provider);
    }
    return Array.from(seen);
  }, [agents, memberIds, providerLabelById]);

  const badgeText =
    name.trim().slice(0, 1) || existing?.avatarText || t("contacts:team.squadBadgeFallback");
  const hasUploadedAvatar = isAvatarImageUrl(avatarUrl);
  const uploadedAvatarSrc = hasUploadedAvatar ? resolveMediaSrc(avatarUrl, uploadsDir) : "";

  const handleUploadAvatarFile = async (file: File) => {
    if (file.size > MAX_AVATAR_BYTES) {
      toast(t("contacts:team.avatarFileTooLarge"));
      return;
    }
    setUploadingAvatar(true);
    try {
      const dataUrl = await readAvatarFileAsDataUrl(file);
      setAvatarUrl(dataUrl);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setUploadingAvatar(false);
    }
  };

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
      avatarUrl: avatarUrl.trim() || undefined,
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
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal-card tm-squad-modal"
        role="dialog"
        aria-modal="true"
        aria-label={
          existing ? t("contacts:team.editSquadTitle") : t("contacts:team.newSquadTitle")
        }
      >
        <header className="tm-squad-modal-head">
          <input
            ref={avatarFileInputRef}
            type="file"
            accept="image/*"
            style={{ display: "none" }}
            onChange={(e) => {
              const file = e.target.files?.[0];
              if (file) void handleUploadAvatarFile(file);
              e.target.value = "";
            }}
          />
          <div className="tm-avatar-trigger-wrap">
            <button
              type="button"
              className={`tm-avatar-preview-btn ${hasUploadedAvatar ? "has-img" : ""}`}
              style={
                hasUploadedAvatar
                  ? undefined
                  : {
                      color: avatarColor,
                      backgroundColor: `${avatarColor}16`,
                    }
              }
              title={
                hasUploadedAvatar
                  ? t("contacts:team.changeAvatarBtn")
                  : t("contacts:team.uploadSquadAvatarBtn")
              }
              aria-label={
                hasUploadedAvatar
                  ? t("contacts:team.changeAvatarBtn")
                  : t("contacts:team.uploadSquadAvatarBtn")
              }
              disabled={uploadingAvatar}
              onClick={() => avatarFileInputRef.current?.click()}
            >
              {hasUploadedAvatar ? (
                <img className="tm-avatar-img" src={uploadedAvatarSrc} alt="" />
              ) : (
                badgeText
              )}
            </button>
            <button
              type="button"
              className="tm-avatar-change-btn"
              disabled={uploadingAvatar}
              onClick={() => avatarFileInputRef.current?.click()}
            >
              {uploadingAvatar
                ? t("contacts:team.uploadingAvatarBtn")
                : hasUploadedAvatar
                  ? t("contacts:team.changeAvatarBtn")
                  : t("contacts:team.uploadSquadAvatarBtn")}
            </button>
            {hasUploadedAvatar && (
              <button
                type="button"
                className="tm-field-inline-link is-muted"
                onClick={() => setAvatarUrl("")}
              >
                {t("contacts:team.clearAvatarImageBtn")}
              </button>
            )}
          </div>
          <button
            type="button"
            className="tm-modal-close-btn"
            onClick={onClose}
            aria-label={t("common:actions.close")}
          >
            ×
          </button>
        </header>

        <div className="tm-squad-modal-body">
          <div className="field">
            <div className="tm-field-label-row">
              <label className="field-label-text" htmlFor="tm-squad-name-input">
                {t("contacts:team.squadNameLabel")}
              </label>
              <div className="tm-squad-color-inline">
                <span className="tm-squad-color-caption">
                  {t("contacts:team.squadColorShortLabel")}
                </span>
                <div className="tm-color-row">
                  {SQUAD_COLORS.map((color) => (
                    <button
                      key={color}
                      type="button"
                      className={`tm-color-swatch ${avatarColor.toLowerCase() === color.toLowerCase() ? "active" : ""}`}
                      style={{ backgroundColor: color }}
                      aria-label={color}
                      aria-pressed={avatarColor.toLowerCase() === color.toLowerCase()}
                      onClick={() => setAvatarColor(color)}
                    />
                  ))}
                </div>
              </div>
            </div>
            <input
              id="tm-squad-name-input"
              type="text"
              className="tm-squad-input-primary"
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("contacts:team.squadNamePlaceholder")}
            />
          </div>

          <div className="field">
            <div className="tm-field-label-row">
              <label className="field-label-text" htmlFor="tm-squad-desc-input">
                {t("contacts:team.squadDescLabel")}
              </label>
              <span className="tm-squad-optional-hint">{t("contacts:team.optionalTag")}</span>
            </div>
            <input
              id="tm-squad-desc-input"
              type="text"
              className="tm-squad-input-sub"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder={t("contacts:team.squadDescPlaceholder")}
            />
          </div>

          <div className="tm-squad-picker-section">
            <div className="tm-squad-picker-head">
              <div className="tm-squad-picker-head-left">
                <span className="tm-squad-picker-title">
                  {t("contacts:team.squadMembersHeading")}
                </span>
                <span
                  className={`tm-squad-picked-pill ${memberIds.length > 0 ? "has-picked" : ""}`}
                >
                  {t("contacts:team.squadPickedCount", { count: memberIds.length })}
                </span>
                {memberIds.length > 0 && (
                  <button
                    type="button"
                    className="tm-squad-clear-btn"
                    onClick={() => setMemberIds([])}
                  >
                    {t("contacts:team.clearSelectionBtn")}
                  </button>
                )}
              </div>

              {agents.length > 0 && (
                <div className="tm-search-box tm-squad-member-search">
                  <SearchIcon size={12.5} className="tm-search-ico" />
                  <input
                    type="text"
                    value={memberQuery}
                    onChange={(e) => setMemberQuery(e.target.value)}
                    placeholder={t("contacts:team.searchAgentsPlaceholder")}
                  />
                </div>
              )}
            </div>

            {agents.length === 0 ? (
              <div className="tm-inline-empty">{t("contacts:team.noAgentsAvailable")}</div>
            ) : filteredAgents.length === 0 ? (
              <div className="tm-squad-picker-frame">
                <div className="tm-squad-picker-empty">
                  {t("contacts:team.squadNoMatchingAgents")}
                </div>
              </div>
            ) : (
              <div className="tm-squad-picker-frame">
                <div className="tm-picker-grid">
                  {filteredAgents.map((ag) => {
                    const picked = memberIds.includes(ag.id);
                    const isBorrowed = borrowedSet.has(ag.id);
                    const tint = ag.avatar_color || "#3366cc";
                    const hasImg = isAvatarImageUrl(ag.avatar_emoji);
                    const providerLabel = providerLabelById.get(ag.provider) || ag.provider;

                    return (
                      <button
                        key={ag.id}
                        type="button"
                        className={`tm-picker-chip ${picked ? "active" : ""}`}
                        aria-pressed={picked}
                        onClick={() => toggleMember(ag.id)}
                      >
                        <span
                          className={`tm-picker-avatar ${hasImg ? "has-img" : ""}`}
                          style={
                            hasImg
                              ? undefined
                              : { color: tint, backgroundColor: `${tint}16` }
                          }
                        >
                          {hasImg ? (
                            <img
                              className="tm-avatar-img"
                              src={resolveMediaSrc(ag.avatar_emoji, uploadsDir)}
                              alt=""
                            />
                          ) : (
                            ag.avatar_emoji || ag.name.slice(0, 1)
                          )}
                        </span>
                        <span className="tm-picker-chip-copy">
                          <span className="tm-picker-chip-title-row">
                            <span className="tm-picker-chip-name">{ag.name}</span>
                            {isBorrowed && (
                              <span className="tm-picker-borrow-tag">
                                {t("contacts:team.borrowedTag")}
                              </span>
                            )}
                          </span>
                          <span className="tm-picker-chip-sub">
                            {getAgentRoleLabel(ag.title, t)} · {providerLabel}
                          </span>
                        </span>
                        <SquadMiniCheck checked={picked} />
                      </button>
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        </div>

        <footer className="tm-squad-modal-foot">
          <div className="tm-squad-modal-foot-left">
            {existing ? (
              <button type="button" className="btn btn-danger-ghost" onClick={handleDelete}>
                {t("common:actions.delete")}
              </button>
            ) : (
              <span className="tm-foot-tip">
                {memberIds.length === 0
                  ? t("contacts:team.squadFootEmptyHint")
                  : t("contacts:team.squadFootSummary", {
                      count: memberIds.length,
                      engines: selectedEngineLabels.slice(0, 3).join(" · "),
                    })}
              </span>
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
        </footer>
      </div>
    </div>
  );
};
