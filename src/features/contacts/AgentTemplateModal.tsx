import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  MultiSelectChipPicker,
  type MultiSelectChipItem,
} from "@/features/contacts/MultiSelectChipPicker";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer, useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import type { AgentIdentityTemplate } from "@/shared/types/domain";
import { SearchIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";
import {
  type AgentRoleKey,
  getAgentRoleDefaultPrompt,
  getAgentRoleOptions,
  isBuiltInRolePrompt,
  normalizeAgentRoleKey,
} from "@/shared/utils/agentRoles";
import { isAvatarImageUrl, readFileAsBase64, resolveMediaSrc } from "@/shared/utils/media";
import { AVATAR_EMOJIS } from "@/shared/utils/palette";

const CUSTOM_BLANK_ID = "__custom_blank__";
const MAX_AVATAR_BYTES = 5 * 1024 * 1024;

const TEMPLATE_AVATAR_COLORS: readonly string[] = [
  "#7c3aed",
  "#0284c7",
  "#db2777",
  "#2563eb",
  "#0f766e",
  "#15803d",
  "#f59e0b",
  "#ef4444",
  "#334155",
];

interface LocalPluginSpec {
  id: "workspace_sandbox" | "kb_read" | "platform_mcp";
  labelKey: string;
  descKey: string;
  mcpBacked?: boolean;
}

const LOCAL_PLUGIN_SPECS: readonly LocalPluginSpec[] = [
  {
    id: "workspace_sandbox",
    labelKey: "contacts:team.localPluginWorkspace",
    descKey: "contacts:team.localPluginWorkspaceDesc",
  },
  {
    id: "kb_read",
    labelKey: "contacts:team.localPluginKb",
    descKey: "contacts:team.localPluginKbDesc",
  },
  {
    id: "platform_mcp",
    labelKey: "contacts:team.localPluginMcp",
    descKey: "contacts:team.localPluginMcpDesc",
    mcpBacked: true,
  },
];

interface AgentTemplateModalProps {
  onClose: () => void;
}

const MiniCheckMark: React.FC<{ checked: boolean }> = ({ checked }) => (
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
 * 03-G · Create Agent From Identity Template (split 2-pane Penpot dialog).
 * Supports avatar/color customization, role category + editable prompt,
 * searchable Skill & Local Plugin/MCP chip pickers, and optional sharing policy.
 */
export const AgentTemplateModal: React.FC<AgentTemplateModalProps> = ({ onClose }) => {
  const { t, i18n } = useTranslation(["contacts", "common"]);
  const providers = useAppStore((s) => s.providers);
  const skills = useAppStore((s) => s.skills);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const setAgentShareConfig = useAppStore((s) => s.setAgentShareConfig);
  const setTab = useAppStore((s) => s.setTab);
  const setAppsMode = useAppStore((s) => s.setAppsMode);
  const toast = useAppStore((s) => s.toast);

  const [templates, setTemplates] = useState<AgentIdentityTemplate[]>([]);
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>("");

  const isCustomBlank = selectedId === CUSTOM_BLANK_ID;
  const selectedTemplate: AgentIdentityTemplate | null =
    templates.find((tpl) => tpl.id === selectedId) || templates[0] || null;

  const defaultProviderId = useMemo(
    () => providers.find((p) => p.available)?.id || providers[0]?.id || "",
    [providers]
  );

  const [name, setName] = useState("");
  const [roleKey, setRoleKey] = useState<AgentRoleKey>("planning");
  const [rolePrompt, setRolePrompt] = useState("");
  const [avatarEmoji, setAvatarEmoji] = useState<string>("");
  const [avatarColor, setAvatarColor] = useState<string>("#3366cc");
  const [avatarCustomEmoji, setAvatarCustomEmoji] = useState(false);
  const [uploadingAvatar, setUploadingAvatar] = useState(false);

  useEffect(() => {
    let active = true;
    void ipc
      .listAgentTemplates(i18n.language)
      .then((list) => {
        if (!active) return;
        setTemplates(list);
        if (list.length > 0 && !selectedId) {
          const first = list[0];
          setSelectedId(first.id);
          setName(first.name);
          setRoleKey(normalizeAgentRoleKey(first.role_key));
          setRolePrompt(first.prompt);
          setAvatarEmoji(first.avatar_emoji);
          setAvatarColor(first.avatar_color);
          setAvatarCustomEmoji(false);
        }
      })
      .catch((err) => {
        if (active) toast((err as Error).message);
      });
    return () => {
      active = false;
    };
  }, [i18n.language]);

  const [openPopover, setOpenPopover] = useState<"avatar" | "skill" | "plugin" | null>(null);
  const [avatarPopoverPos, setAvatarPopoverPos] = useState<{ top: number; left: number } | null>(null);
  const avatarTriggerRef = useRef<HTMLDivElement>(null);
  const avatarPopoverRef = useRef<HTMLDivElement>(null);
  const avatarFileInputRef = useRef<HTMLInputElement>(null);

  const [providerId, setProviderId] = useState(defaultProviderId);
  useEffect(() => {
    if (!providerId && defaultProviderId) {
      setProviderId(defaultProviderId);
    }
  }, [providerId, defaultProviderId]);
  const [selectedSkillIds, setSelectedSkillIds] = useState<string[]>([]);
  const [selectedPluginIds, setSelectedPluginIds] = useState<string[]>([
    "workspace_sandbox",
    "kb_read",
  ]);
  const [shareEnabled, setShareEnabled] = useState(false);
  const [allowClone, setAllowClone] = useState(true);
  const [allowFull, setAllowFull] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  useEscapeKey(openPopover === null, onClose);
  useDismissibleLayer([avatarTriggerRef, avatarPopoverRef], openPopover === "avatar", () =>
    setOpenPopover(null)
  );

  const roleOptions = useMemo(
    () => getAgentRoleOptions(t).map(({ value, label }) => ({ value, label })),
    [t]
  );

  const templatePromptValues = useMemo(
    () => new Set(templates.map((tpl) => tpl.prompt.trim())),
    [templates]
  );

  const recommendedPrompt =
    isCustomBlank || !selectedTemplate
      ? getAgentRoleDefaultPrompt(roleKey, t)
      : roleKey === normalizeAgentRoleKey(selectedTemplate.role_key)
        ? selectedTemplate.prompt.trim()
        : getAgentRoleDefaultPrompt(roleKey, t);

  const isUsingRecommendedPrompt =
    Boolean(recommendedPrompt) && rolePrompt.trim() === recommendedPrompt;

  const monogramChar =
    isCustomBlank || !selectedTemplate
      ? name.trim().slice(0, 1) || t("contacts:team.customBlankBadge")
      : name.trim().slice(0, 1) || selectedTemplate.avatar_emoji;

  const displayedAvatar = avatarCustomEmoji ? avatarEmoji : monogramChar;
  const hasUploadedAvatar = avatarCustomEmoji && isAvatarImageUrl(avatarEmoji);
  const uploadedAvatarSrc = hasUploadedAvatar ? resolveMediaSrc(avatarEmoji, uploadsDir) : "";

  const handleUploadAvatarFile = async (file: File) => {
    if (file.size > MAX_AVATAR_BYTES) {
      toast(t("contacts:team.avatarFileTooLarge"));
      return;
    }
    setUploadingAvatar(true);
    try {
      const b64 = await readFileAsBase64(file);
      const att = await ipc.uploadFileBytes(file.name, b64, file.type);
      setAvatarEmoji(att.url);
      setAvatarCustomEmoji(true);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setUploadingAvatar(false);
    }
  };

  const handleSelectTemplate = (tpl: AgentIdentityTemplate) => {
    setSelectedId(tpl.id);
    setName(tpl.name);
    setRoleKey(normalizeAgentRoleKey(tpl.role_key));
    setRolePrompt(tpl.prompt);
    setAvatarEmoji(tpl.avatar_emoji);
    setAvatarColor(tpl.avatar_color);
    setAvatarCustomEmoji(false);
  };

  const handleSelectCustomBlank = () => {
    setSelectedId(CUSTOM_BLANK_ID);
    setName("");
    setRoleKey("general");
    setRolePrompt("");
    setAvatarEmoji(t("contacts:team.customBlankBadge"));
    setAvatarColor("#3366cc");
    setAvatarCustomEmoji(false);
  };

  const handleRoleChange = (rawRole: string) => {
    const nextRole = normalizeAgentRoleKey(rawRole);
    setRoleKey(nextRole);
    const trimmed = rolePrompt.trim();
    const isPreset =
      !trimmed || isBuiltInRolePrompt(trimmed, t) || templatePromptValues.has(trimmed);
    if (isPreset) {
      const nextDefault = getAgentRoleDefaultPrompt(nextRole, t);
      if (nextDefault) {
        setRolePrompt(nextDefault);
      }
    }
  };

  const filteredTemplates = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return templates;
    return templates.filter((tpl) => {
      const n = tpl.name.toLowerCase();
      const tag = tpl.tag.toLowerCase();
      return n.includes(q) || tag.includes(q);
    });
  }, [query, templates]);

  const productTemplates = filteredTemplates.filter((x) => x.category === "productContent");
  const engTemplates = filteredTemplates.filter((x) => x.category === "engineeringDesign");

  const activeProvider = useMemo(
    () => providers.find((p) => p.id === providerId) || null,
    [providers, providerId]
  );

  const providerOptions = useMemo(
    () =>
      providers.map((p) => ({
        value: p.id,
        label: `${p.label} · ${
          p.available ? t("contacts:team.cliConnectedShort") : t("contacts:team.cliDisconnectedShort")
        }`,
      })),
    [providers, t]
  );

  const skillItems = useMemo<MultiSelectChipItem[]>(
    () =>
      [...skills]
        .sort((a, b) => Number(b.enabled) - Number(a.enabled))
        .map((sk) => ({
          id: sk.id,
          name: sk.name,
          description: sk.description || undefined,
          badge: sk.enabled ? undefined : t("contacts:team.skillDisabledTag"),
        })),
    [skills, t]
  );

  const localPluginItems = useMemo<MultiSelectChipItem[]>(
    () =>
      LOCAL_PLUGIN_SPECS.map((spec) => ({
        id: spec.id,
        name: String(t(spec.labelKey as never)),
        description: String(t(spec.descKey as never)),
        badge: spec.mcpBacked ? "MCP" : undefined,
      })),
    [t]
  );

  const updateAvatarPopoverPosition = useCallback(() => {
    const el = avatarTriggerRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const popW = 264;
    const vw = window.innerWidth;
    const left = Math.max(12, Math.min(rect.left, vw - popW - 12));
    setAvatarPopoverPos({ top: rect.bottom + 8, left });
  }, []);

  useLayoutEffect(() => {
    if (openPopover !== "avatar") return;
    updateAvatarPopoverPosition();
    const onResizeOrScroll = () => updateAvatarPopoverPosition();
    window.addEventListener("resize", onResizeOrScroll);
    window.addEventListener("scroll", onResizeOrScroll, true);
    return () => {
      window.removeEventListener("resize", onResizeOrScroll);
      window.removeEventListener("scroll", onResizeOrScroll, true);
    };
  }, [openPopover, updateAvatarPopoverPosition]);

  const handleToggleAvatarPicker = () => {
    if (openPopover === "avatar") {
      setOpenPopover(null);
    } else {
      updateAvatarPopoverPosition();
      setOpenPopover("avatar");
    }
  };

  const handleCreate = async () => {
    const cleanName = name.trim();
    if (!cleanName) {
      toast(t("contacts:modal.nameRequired"));
      return;
    }
    setSubmitting(true);
    try {
      const created = await ipc.createAgent({
        name: cleanName,
        title: roleKey,
        provider: providerId,
        avatar_emoji: avatarCustomEmoji ? avatarEmoji : cleanName.slice(0, 1),
        avatar_color: avatarColor,
        role_prompt: rolePrompt.trim(),
        sandbox_mode: selectedPluginIds.includes("workspace_sandbox") ? "safe" : "readonly",
        enabled_skills: selectedSkillIds,
      });
      if (shareEnabled && (allowClone || allowFull)) {
        setAgentShareConfig({
          agentId: created.id,
          allowClone,
          allowFull,
          allowedWorkspaceIds: [],
        });
      }
      toast(t("contacts:modal.created", { name: created.name }));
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
        if (e.target === e.currentTarget && openPopover === null) onClose();
      }}
    >
      <div className="modal-card tm-split-modal" role="dialog" aria-modal="true">
        {/* Left Pane: Identity Template Browser */}
        <aside className="tm-split-left" data-tour="tpl-field-picker">
          <div className="tm-split-left-head">
            <h3>{t("contacts:team.templatePaneTitle")}</h3>
            <div className="tm-search-box is-full">
              <SearchIcon size={12.5} className="tm-search-ico" />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("contacts:team.searchTemplatePlaceholder")}
              />
            </div>
          </div>

          <div className="tm-split-left-list">
            {productTemplates.length > 0 && (
              <>
                <div className="tm-split-cat">{t("contacts:team.templateCatProduct")}</div>
                {productTemplates.map((tpl) => (
                  <button
                    key={tpl.id}
                    type="button"
                    className={`tm-tpl-row ${!isCustomBlank && tpl.id === selectedTemplate?.id ? "active" : ""}`}
                    onClick={() => handleSelectTemplate(tpl)}
                  >
                    <span
                      className="tm-tpl-badge"
                      style={{
                        color: tpl.avatar_color,
                        backgroundColor: `${tpl.avatar_color}18`,
                      }}
                    >
                      {tpl.avatar_emoji}
                    </span>
                    <span className="tm-tpl-name">{tpl.name}</span>
                    <span className="tm-tpl-tag">{tpl.tag}</span>
                  </button>
                ))}
              </>
            )}

            {engTemplates.length > 0 && (
              <>
                <div className="tm-split-cat">{t("contacts:team.templateCatEng")}</div>
                {engTemplates.map((tpl) => (
                  <button
                    key={tpl.id}
                    type="button"
                    className={`tm-tpl-row ${!isCustomBlank && tpl.id === selectedTemplate?.id ? "active" : ""}`}
                    onClick={() => handleSelectTemplate(tpl)}
                  >
                    <span
                      className="tm-tpl-badge"
                      style={{
                        color: tpl.avatar_color,
                        backgroundColor: `${tpl.avatar_color}18`,
                      }}
                    >
                      {tpl.avatar_emoji}
                    </span>
                    <span className="tm-tpl-name">{tpl.name}</span>
                    <span className="tm-tpl-tag">{tpl.tag}</span>
                  </button>
                ))}
              </>
            )}
          </div>

          <div className="tm-split-left-foot">
            <button
              type="button"
              className={`tm-foot-ghost-btn ${isCustomBlank ? "active" : ""}`}
              onClick={handleSelectCustomBlank}
            >
              {t("contacts:team.customBlankAgentBtn")}
            </button>
          </div>
        </aside>

        {/* Right Pane: Template Instance Configuration */}
        <section className="tm-split-right">
          <header className="tm-split-right-head">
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
            <div ref={avatarTriggerRef} className="tm-avatar-trigger-wrap">
              <button
                type="button"
                className={`tm-avatar-preview-btn ${hasUploadedAvatar ? "has-img" : ""}`}
                style={
                  hasUploadedAvatar
                    ? undefined
                    : {
                        color: avatarColor,
                        backgroundColor: `${avatarColor}18`,
                      }
                }
                title={t("contacts:team.changeAvatarBtn")}
                aria-label={t("contacts:team.changeAvatarBtn")}
                aria-expanded={openPopover === "avatar"}
                onClick={handleToggleAvatarPicker}
              >
                {hasUploadedAvatar ? (
                  <img className="tm-avatar-img" src={uploadedAvatarSrc} alt="" />
                ) : (
                  displayedAvatar
                )}
              </button>
              <button
                type="button"
                className={`tm-avatar-change-btn ${openPopover === "avatar" ? "is-open" : ""}`}
                aria-expanded={openPopover === "avatar"}
                onClick={handleToggleAvatarPicker}
              >
                {t("contacts:team.changeAvatarBtn")}
              </button>
            </div>
            <button type="button" className="tm-modal-close-btn" aria-label="Close" onClick={onClose}>
              ×
            </button>
          </header>

          <div className="tm-split-right-body">
            {/* 1. Agent Name + Role Category & Role Prompt */}
            <div className="tm-tpl-tour-group" data-tour="tpl-field-identity">
              <div className="tm-tpl-identity-row">
                <div className="field">
                  <label className="field-label-text">{t("contacts:modal.nameLabel")}</label>
                  <input
                    type="text"
                    className="tm-input-primary"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder={t("contacts:modal.namePlaceholder")}
                  />
                </div>

                <div className="field">
                  <label className="field-label-text">{t("contacts:modal.titleLabel")}</label>
                  <Select
                    value={roleKey}
                    onChange={handleRoleChange}
                    placeholder={t("contacts:modal.titlePlaceholder")}
                    options={roleOptions}
                  />
                </div>
              </div>

              <div className="field">
                <div className="tm-field-label-row">
                  <label className="field-label-text">{t("contacts:modal.promptLabel")}</label>
                  {recommendedPrompt &&
                    (isUsingRecommendedPrompt ? (
                      <span className="tm-plugin-hint">{t("contacts:modal.promptDefaultHint")}</span>
                    ) : (
                      <button
                        type="button"
                        className="tm-field-inline-link"
                        onClick={() => setRolePrompt(recommendedPrompt)}
                      >
                        {t("contacts:modal.promptUseDefault")}
                      </button>
                    ))}
                </div>
                <textarea
                  rows={3}
                  className="tm-input-sub tm-prompt-textarea"
                  value={rolePrompt}
                  onChange={(e) => setRolePrompt(e.target.value)}
                  placeholder={
                    isCustomBlank
                      ? t("contacts:team.customBlankRolePlaceholder")
                      : t("contacts:modal.promptPlaceholder")
                  }
                />
              </div>
            </div>

            {/* 2. Default CLI Engine (196px) + Preset Skills */}
            <div className="tm-tpl-engine-row" data-tour="tpl-field-engine">
              <div className="field">
                <label className="field-label-text">{t("contacts:team.defaultCliLabel")}</label>
                <div className="tm-cli-select-wrap">
                  <span
                    className={`tm-cli-select-dot ${activeProvider?.available ? "is-ok" : "is-warn"}`}
                    aria-hidden="true"
                  />
                  <Select
                    value={providerId}
                    onChange={setProviderId}
                    options={providerOptions}
                  />
                </div>
              </div>

              <div className="field">
                <label className="field-label-text">{t("contacts:team.presetSkillsLabel")}</label>
                <MultiSelectChipPicker
                  items={skillItems}
                  selectedIds={selectedSkillIds}
                  onChangeSelected={setSelectedSkillIds}
                  open={openPopover === "skill"}
                  onOpenChange={(next) => setOpenPopover(next ? "skill" : null)}
                  placeholder={
                    skillItems.length > 0
                      ? t("contacts:team.pickExistingSkillsPlaceholder")
                      : t("contacts:team.noSelectableSkills")
                  }
                  addBtnTip={t("contacts:team.pickSkillBtnTip")}
                  removeTip={(n) => t("contacts:team.removeSkillTip", { name: n })}
                  popoverTitle={t("contacts:team.pickSkillPopoverTitle")}
                  searchPlaceholder={t("contacts:team.searchSkillPlaceholder")}
                  noMatchText={t("contacts:team.noMatchingSkills")}
                  emptyHintText={t("contacts:team.noInstalledSkillsHint")}
                  emptyActionLabel={t("contacts:team.goAppsGetSkills")}
                  onEmptyAction={() => {
                    setOpenPopover(null);
                    onClose();
                    setAppsMode("marketplace");
                    setTab("apps");
                  }}
                  clearLabel={t("common:actions.clear")}
                  capped
                />
              </div>
            </div>

            {/* 3. Allowed Local Device Plugins / MCP + 4. Share To Team */}
            <div className="tm-tpl-tour-group" data-tour="tpl-field-permissions">
            <div className="tm-plugin-section">
              <div className="tm-plugin-head">
                <span>{t("contacts:team.localPluginsLabel")}</span>
                <span className="tm-plugin-hint">{t("contacts:team.localPluginsDeviceHint")}</span>
              </div>
              <MultiSelectChipPicker
                items={localPluginItems}
                selectedIds={selectedPluginIds}
                onChangeSelected={setSelectedPluginIds}
                open={openPopover === "plugin"}
                onOpenChange={(next) => setOpenPopover(next ? "plugin" : null)}
                placeholder={t("contacts:team.pickLocalPluginsPlaceholder")}
                addBtnTip={t("contacts:team.pickLocalPluginsBtnTip")}
                removeTip={(n) => t("contacts:team.removeSkillTip", { name: n })}
                popoverTitle={t("contacts:team.pickLocalPluginsPopoverTitle")}
                searchPlaceholder={t("contacts:team.searchLocalPluginsPlaceholder")}
                noMatchText={t("contacts:team.noMatchingLocalPlugins")}
                selectAllLabel={t("common:actions.selectAll")}
                clearLabel={t("common:actions.clear")}
                alwaysShowSearch
                popoverWidth={276}
                capped
              />
            </div>

            {/* 4. Share To Team (Multi-Mode Permission) */}
            <div className="tm-share-panel">
              <div className="tm-share-panel-head">
                <span>{t("contacts:team.shareToTeamLabel")}</span>
                <button
                  type="button"
                  role="switch"
                  aria-checked={shareEnabled}
                  className={`one-toggle ${shareEnabled ? "is-on" : ""}`}
                  onClick={() => setShareEnabled((v) => !v)}
                >
                  <span className="one-toggle-knob" />
                </button>
              </div>

              <div className={`tm-share-checks ${shareEnabled ? "" : "is-disabled"}`}>
                <label className={`tm-check-item ${shareEnabled && allowClone ? "is-on" : ""}`}>
                  <input
                    type="checkbox"
                    className="tm-mini-check-input"
                    checked={allowClone}
                    disabled={!shareEnabled}
                    onChange={(e) => setAllowClone(e.target.checked)}
                  />
                  <MiniCheckMark checked={allowClone} />
                  <span>{t("contacts:team.allowCloneOption")}</span>
                </label>
                <label className={`tm-check-item ${shareEnabled && allowFull ? "is-on" : ""}`}>
                  <input
                    type="checkbox"
                    className="tm-mini-check-input"
                    checked={allowFull}
                    disabled={!shareEnabled}
                    onChange={(e) => setAllowFull(e.target.checked)}
                  />
                  <MiniCheckMark checked={allowFull} />
                  <span>{t("contacts:team.allowFullOption")}</span>
                </label>
              </div>

              <p className="tm-share-note">{t("contacts:team.shareFeedbackHint")}</p>
            </div>
            </div>
          </div>

          <footer className="tm-split-right-foot">
            <span className="tm-foot-tip">{t("contacts:team.templateFootHint")}</span>
            <div className="tm-modal-footer-right">
              <button type="button" className="btn" onClick={onClose}>
                {t("common:actions.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                data-tour="tpl-submit-btn"
                disabled={submitting}
                onClick={() => void handleCreate()}
              >
                {t("contacts:team.createAgentSubmit")}
              </button>
            </div>
          </footer>
        </section>
      </div>

      {openPopover === "avatar" &&
        avatarPopoverPos &&
        createPortal(
          <div
            ref={avatarPopoverRef}
            className="tm-avatar-popover"
            style={{
              top: avatarPopoverPos.top,
              left: avatarPopoverPos.left,
            }}
          >
            <div className="tm-avatar-popover-head">
              <span className="tm-avatar-popover-label">
                {t("contacts:team.avatarPickerIconLabel")}
              </span>
              <div className="tm-avatar-popover-actions">
                <button
                  type="button"
                  className="tm-field-inline-link"
                  disabled={uploadingAvatar}
                  onClick={() => avatarFileInputRef.current?.click()}
                >
                  {uploadingAvatar
                    ? t("contacts:team.uploadingAvatarBtn")
                    : t("contacts:team.uploadAvatarBtn")}
                </button>
                {hasUploadedAvatar && (
                  <button
                    type="button"
                    className="tm-field-inline-link is-muted"
                    onClick={() => {
                      setAvatarCustomEmoji(false);
                      setAvatarEmoji(monogramChar);
                    }}
                  >
                    {t("contacts:team.clearAvatarImageBtn")}
                  </button>
                )}
              </div>
            </div>
            <div className="tm-avatar-emoji-grid">
              <button
                type="button"
                className={`tm-avatar-emoji-btn is-monogram ${!avatarCustomEmoji ? "active" : ""}`}
                style={{
                  color: avatarColor,
                  backgroundColor: `${avatarColor}18`,
                }}
                title={t("contacts:team.avatarMonogramTip")}
                onClick={() => {
                  setAvatarCustomEmoji(false);
                  setAvatarEmoji(monogramChar);
                }}
              >
                {monogramChar}
              </button>
              {AVATAR_EMOJIS.map((em) => (
                <button
                  key={em}
                  type="button"
                  className={`tm-avatar-emoji-btn ${avatarCustomEmoji && !hasUploadedAvatar && avatarEmoji === em ? "active" : ""}`}
                  onClick={() => {
                    setAvatarCustomEmoji(true);
                    setAvatarEmoji(em);
                  }}
                >
                  {em}
                </button>
              ))}
            </div>

            <div className="tm-avatar-popover-label">
              {t("contacts:team.avatarPickerColorLabel")}
            </div>
            <div className="tm-avatar-swatch-row">
              {TEMPLATE_AVATAR_COLORS.map((hex) => (
                <button
                  key={hex}
                  type="button"
                  className={`tm-avatar-swatch ${avatarColor.toLowerCase() === hex.toLowerCase() ? "active" : ""}`}
                  style={{ backgroundColor: hex }}
                  aria-label={hex}
                  onClick={() => setAvatarColor(hex)}
                />
              ))}
            </div>
          </div>,
          document.body
        )}
    </div>
  );
};
