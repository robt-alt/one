import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  AGENT_ROLE_TEMPLATES,
  type AgentRoleTemplate,
} from "@/features/contacts/agentTemplates";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { SearchIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";

interface AgentTemplateModalProps {
  onClose: () => void;
  onOpenCustomBlank: () => void;
}

/**
 * 03-G · Create Agent From Identity Template (split 2-pane Penpot dialog).
 * Calls real `ipc.createAgent` and saves optional sharing policy (`AgentShareConfig`).
 */
export const AgentTemplateModal: React.FC<AgentTemplateModalProps> = ({
  onClose,
  onOpenCustomBlank,
}) => {
  const { t } = useTranslation(["contacts", "common"]);
  const providers = useAppStore((s) => s.providers);
  const skills = useAppStore((s) => s.skills);
  const setAgentShareConfig = useAppStore((s) => s.setAgentShareConfig);
  const toast = useAppStore((s) => s.toast);

  useEscapeKey(true, onClose);

  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>(AGENT_ROLE_TEMPLATES[0].id);

  const selectedTemplate: AgentRoleTemplate =
    AGENT_ROLE_TEMPLATES.find((tpl) => tpl.id === selectedId) || AGENT_ROLE_TEMPLATES[0];

  const defaultProviderId = useMemo(
    () => providers.find((p) => p.available)?.id || providers[0]?.id || "claude",
    [providers]
  );

  const [name, setName] = useState(() => String(t(selectedTemplate.nameKey as never)));
  const [specialty, setSpecialty] = useState(() => String(t(selectedTemplate.specialtyKey as never)));
  const [providerId, setProviderId] = useState(defaultProviderId);
  const [selectedSkillIds, setSelectedSkillIds] = useState<string[]>([]);
  const [shareEnabled, setShareEnabled] = useState(false);
  const [allowClone, setAllowClone] = useState(true);
  const [allowFull, setAllowFull] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const handleSelectTemplate = (tpl: AgentRoleTemplate) => {
    setSelectedId(tpl.id);
    setName(String(t(tpl.nameKey as never)));
    setSpecialty(String(t(tpl.specialtyKey as never)));
  };

  const filteredTemplates = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return AGENT_ROLE_TEMPLATES;
    return AGENT_ROLE_TEMPLATES.filter((tpl) => {
      const n = String(t(tpl.nameKey as never)).toLowerCase();
      const tag = String(t(tpl.tagKey as never)).toLowerCase();
      return n.includes(q) || tag.includes(q);
    });
  }, [query, t]);

  const productTemplates = filteredTemplates.filter((x) => x.category === "productContent");
  const engTemplates = filteredTemplates.filter((x) => x.category === "engineeringDesign");

  const providerOptions = useMemo(
    () =>
      providers.map((p) => ({
        value: p.id,
        label: `${p.label} · ${
          p.available ? t("common:status.available") : t("common:status.unavailable")
        }`,
      })),
    [providers, t]
  );

  const enabledSkills = useMemo(() => skills.filter((s) => s.enabled), [skills]);

  const toggleSkill = (skillId: string) => {
    setSelectedSkillIds((prev) =>
      prev.includes(skillId) ? prev.filter((id) => id !== skillId) : [...prev, skillId]
    );
  };

  const handleCreate = async () => {
    const cleanName = name.trim();
    if (!cleanName) {
      toast(t("contacts:modal.nameRequired"));
      return;
    }
    setSubmitting(true);
    try {
      const basePrompt = String(t(selectedTemplate.promptKey as never));
      const fullPrompt = specialty.trim() ? `${specialty.trim()}\n\n${basePrompt}` : basePrompt;
      const created = await ipc.createAgent({
        name: cleanName,
        title: selectedTemplate.roleKey,
        provider: providerId,
        avatar_emoji: selectedTemplate.avatarEmoji,
        avatar_color: selectedTemplate.avatarColor,
        role_prompt: fullPrompt,
        sandbox_mode: "safe",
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
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal-card tm-split-modal" role="dialog" aria-modal="true">
        {/* Left Pane: Identity Template Browser */}
        <aside className="tm-split-left">
          <div className="tm-split-left-head">
            <h3>{t("contacts:team.templatePaneTitle")}</h3>
            <div className="tm-search-box is-full">
              <SearchIcon size={13} className="tm-search-ico" />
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
                    className={`tm-tpl-row ${tpl.id === selectedTemplate.id ? "active" : ""}`}
                    onClick={() => handleSelectTemplate(tpl)}
                  >
                    <span
                      className="tm-tpl-badge"
                      style={{
                        color: tpl.avatarColor,
                        backgroundColor: `${tpl.avatarColor}18`,
                      }}
                    >
                      {tpl.avatarEmoji}
                    </span>
                    <span className="tm-tpl-name">{String(t(tpl.nameKey as never))}</span>
                    <span className="tm-tpl-tag">{String(t(tpl.tagKey as never))}</span>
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
                    className={`tm-tpl-row ${tpl.id === selectedTemplate.id ? "active" : ""}`}
                    onClick={() => handleSelectTemplate(tpl)}
                  >
                    <span
                      className="tm-tpl-badge"
                      style={{
                        color: tpl.avatarColor,
                        backgroundColor: `${tpl.avatarColor}18`,
                      }}
                    >
                      {tpl.avatarEmoji}
                    </span>
                    <span className="tm-tpl-name">{String(t(tpl.nameKey as never))}</span>
                    <span className="tm-tpl-tag">{String(t(tpl.tagKey as never))}</span>
                  </button>
                ))}
              </>
            )}
          </div>

          <div className="tm-split-left-foot">
            <button
              type="button"
              className="tm-foot-ghost-btn"
              onClick={() => {
                onClose();
                onOpenCustomBlank();
              }}
            >
              + {t("contacts:team.customBlankAgentBtn")}
            </button>
          </div>
        </aside>

        {/* Right Pane: Template Instance Configuration */}
        <section className="tm-split-right">
          <header className="tm-split-right-head">
            <div className="tm-split-right-title">
              <span
                className="tm-tpl-badge is-lg"
                style={{
                  color: selectedTemplate.avatarColor,
                  backgroundColor: `${selectedTemplate.avatarColor}18`,
                }}
              >
                {selectedTemplate.avatarEmoji}
              </span>
              <div>
                <h3>
                  {t("contacts:team.createFromTemplateHeading", {
                    name: String(t(selectedTemplate.nameKey as never)),
                  })}
                </h3>
                <p>{t("contacts:team.createFromTemplateSub")}</p>
              </div>
            </div>
            <button type="button" className="tm-modal-close-btn" aria-label="Close" onClick={onClose}>
              ×
            </button>
          </header>

          <div className="tm-split-right-body">
            <div className="field">
              <label className="field-label-text">{t("contacts:team.memberNameSpecialtyLabel")}</label>
              <input
                type="text"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("contacts:modal.namePlaceholder")}
              />
              <input
                type="text"
                style={{ marginTop: 8 }}
                value={specialty}
                onChange={(e) => setSpecialty(e.target.value)}
                placeholder={t("contacts:modal.promptPlaceholder")}
              />
            </div>

            <div className="tm-split-grid-2">
              <div className="field">
                <label className="field-label-text">{t("contacts:team.defaultCliLabel")}</label>
                <Select
                  value={providerId}
                  onChange={setProviderId}
                  options={providerOptions}
                />
              </div>

              <div className="field">
                <label className="field-label-text">{t("contacts:team.presetSkillsLabel")}</label>
                <div className="tm-skill-chips">
                  {enabledSkills.length === 0 ? (
                    <span className="tm-muted-note">{t("contacts:sections.noSkills")}</span>
                  ) : (
                    enabledSkills.slice(0, 6).map((sk) => {
                      const picked = selectedSkillIds.includes(sk.id);
                      return (
                        <button
                          key={sk.id}
                          type="button"
                          className={`tm-skill-chip ${picked ? "active" : ""}`}
                          onClick={() => toggleSkill(sk.id)}
                        >
                          {sk.name}
                        </button>
                      );
                    })
                  )}
                </div>
              </div>
            </div>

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

              {shareEnabled && (
                <div className="tm-share-checks">
                  <label className="tm-check-item">
                    <input
                      type="checkbox"
                      checked={allowClone}
                      onChange={(e) => setAllowClone(e.target.checked)}
                    />
                    <span>{t("contacts:team.allowCloneOption")}</span>
                  </label>
                  <label className="tm-check-item">
                    <input
                      type="checkbox"
                      checked={allowFull}
                      onChange={(e) => setAllowFull(e.target.checked)}
                    />
                    <span>{t("contacts:team.allowFullOption")}</span>
                  </label>
                </div>
              )}
              <p className="tm-share-note">{t("contacts:team.shareFeedbackHint")}</p>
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
                disabled={submitting}
                onClick={() => void handleCreate()}
              >
                {t("contacts:team.createAgentSubmit")}
              </button>
            </div>
          </footer>
        </section>
      </div>
    </div>
  );
};
