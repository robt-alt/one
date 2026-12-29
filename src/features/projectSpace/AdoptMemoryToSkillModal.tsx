import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { ipc } from "@/shared/api/ipcClient";
import type {
  AdoptMemoryToSkillResult,
  Memory,
  Skill,
} from "@/shared/types/domain";
import { Modal } from "@/shared/ui/Modal";

export interface AdoptMemoryToSkillModalProps {
  memory: Memory;
  skills: Skill[];
  agentName?: string;
  projectName?: string;
  onClose: () => void;
  onAdopted: (res: AdoptMemoryToSkillResult) => void;
}

type TargetMode = "existing" | "new";
type ApproveScopeAction = "approve_agent" | "approve_project" | "approve_global";

function defaultRuleMarkdown(mem: Memory): string {
  const title = (mem.title || "").trim();
  const content = (mem.content || "").trim();
  if (!title) return content;
  if (!content) return `### ${title}`;
  return `### ${title}\n${content}`;
}

export const AdoptMemoryToSkillModal: React.FC<AdoptMemoryToSkillModalProps> = ({
  memory,
  skills,
  agentName,
  projectName,
  onClose,
  onAdopted,
}) => {
  const { t } = useTranslation(["projectSpace", "vault", "common"]);
  const [targetMode, setTargetMode] = useState<TargetMode>(() =>
    skills.length > 0 ? "existing" : "new"
  );
  const [selectedSkillId, setSelectedSkillId] = useState<string>(() => {
    if (memory.linked_skill_id && skills.some((s) => s.id === memory.linked_skill_id)) {
      return memory.linked_skill_id;
    }
    return skills[0]?.id || "";
  });
  const [newSkillName, setNewSkillName] = useState<string>(() => memory.title || "");
  const [newSkillDesc, setNewSkillDesc] = useState<string>(() => memory.title || "");
  const [ruleMarkdown, setRuleMarkdown] = useState<string>(() => defaultRuleMarkdown(memory));
  const [reviewAction, setReviewAction] = useState<ApproveScopeAction>(() =>
    memory.agent_id
      ? "approve_agent"
      : memory.root_workspace_id
        ? "approve_project"
        : "approve_global"
  );
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState("");

  const targetSkill = useMemo(
    () => (targetMode === "existing" ? skills.find((s) => s.id === selectedSkillId) || null : null),
    [targetMode, skills, selectedSkillId]
  );

  const existingTailLines = useMemo(() => {
    if (!targetSkill || !targetSkill.instructions.trim()) return [];
    const lines = targetSkill.instructions
      .trim()
      .split(/\r?\n/)
      .filter((l) => l.trim().length > 0);
    return lines.slice(-3);
  }, [targetSkill]);

  const addedLines = useMemo(
    () =>
      ruleMarkdown
        .trim()
        .split(/\r?\n/)
        .filter((l) => l.trim().length > 0),
    [ruleMarkdown]
  );

  const alreadyContained = useMemo(() => {
    if (!targetSkill || !ruleMarkdown.trim()) return false;
    return targetSkill.instructions.includes(ruleMarkdown.trim());
  }, [targetSkill, ruleMarkdown]);

  const canSubmit =
    !submitting &&
    ruleMarkdown.trim().length > 0 &&
    (targetMode === "existing" ? Boolean(selectedSkillId) : newSkillName.trim().length > 0);

  const handleSubmit = async () => {
    if (!canSubmit) return;
    setSubmitting(true);
    setErrorMsg("");
    try {
      const res = await ipc.adoptMemoryToSkill({
        mem_id: memory.id,
        review_action: memory.status === "pending" ? reviewAction : undefined,
        root_workspace_id:
          reviewAction === "approve_project" ? memory.root_workspace_id || undefined : undefined,
        skill_id: targetMode === "existing" ? selectedSkillId : undefined,
        new_skill_name: targetMode === "new" ? newSkillName.trim() : undefined,
        new_skill_description: targetMode === "new" ? newSkillDesc.trim() : undefined,
        rule_markdown: ruleMarkdown.trim(),
        bind_agent: true,
      });
      onAdopted(res);
    } catch (err) {
      setErrorMsg((err as Error).message || String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Modal
      title={t("projectSpace:hub.skillModalTitle")}
      subtitle={t("projectSpace:hub.skillModalSubtitle")}
      size="wide"
      onClose={onClose}
      footer={
        <div className="kb-skill-modal-footer">
          {errorMsg ? <span className="kb-skill-modal-err">{errorMsg}</span> : <span />}
          <div className="kb-skill-modal-footer-ops">
            <button
              type="button"
              className="kb-rev-btn-secondary"
              disabled={submitting}
              onClick={onClose}
            >
              {t("common:actions.cancel")}
            </button>
            <button
              type="button"
              className="kb-rev-btn-primary"
              disabled={!canSubmit}
              onClick={() => void handleSubmit()}
            >
              {submitting
                ? t("projectSpace:hub.skillModalSaving")
                : t("projectSpace:hub.skillModalConfirm")}
            </button>
          </div>
        </div>
      }
    >
      <div className="kb-skill-modal-body">
        {/* Target Skill Mode */}
        <div className="kb-skill-field">
          <div className="kb-skill-label-row">
            <label className="kb-skill-label">{t("projectSpace:hub.skillModalTargetLabel")}</label>
            <div className="kb-exp-seg-group">
              <button
                type="button"
                className={`kb-exp-seg-pill ${targetMode === "existing" ? "is-active" : ""}`}
                disabled={skills.length === 0}
                onClick={() => setTargetMode("existing")}
              >
                {t("projectSpace:hub.skillModalAppendExisting")}
              </button>
              <button
                type="button"
                className={`kb-exp-seg-pill ${targetMode === "new" ? "is-active" : ""}`}
                onClick={() => setTargetMode("new")}
              >
                {t("projectSpace:hub.skillModalCreateNew")}
              </button>
            </div>
          </div>

          {targetMode === "existing" ? (
            <select
              className="kb-skill-input"
              value={selectedSkillId}
              onChange={(e) => setSelectedSkillId(e.target.value)}
            >
              {skills.map((sk) => (
                <option key={sk.id} value={sk.id}>
                  {sk.name}
                  {sk.description ? ` — ${sk.description}` : ""}
                </option>
              ))}
            </select>
          ) : (
            <div className="kb-skill-new-grid">
              <input
                type="text"
                className="kb-skill-input"
                value={newSkillName}
                placeholder={t("projectSpace:hub.skillModalNewNamePlaceholder")}
                onChange={(e) => setNewSkillName(e.target.value)}
              />
              <input
                type="text"
                className="kb-skill-input"
                value={newSkillDesc}
                placeholder={t("projectSpace:hub.skillModalNewDescPlaceholder")}
                onChange={(e) => setNewSkillDesc(e.target.value)}
              />
            </div>
          )}
        </div>

        {/* Scope selection when approving a pending candidate */}
        {memory.status === "pending" && (
          <div className="kb-skill-field">
            <label className="kb-skill-label">{t("projectSpace:hub.skillModalScopeLabel")}</label>
            <div className="kb-skill-scope-pills">
              {memory.agent_id && (
                <button
                  type="button"
                  className={`kb-rev-cat-pill ${reviewAction === "approve_agent" ? "is-active" : ""}`}
                  onClick={() => setReviewAction("approve_agent")}
                >
                  {t("vault:memories.approveAgentBtn", { name: agentName || memory.agent_id })}
                </button>
              )}
              {memory.root_workspace_id && (
                <button
                  type="button"
                  className={`kb-rev-cat-pill ${reviewAction === "approve_project" ? "is-active" : ""}`}
                  onClick={() => setReviewAction("approve_project")}
                >
                  {projectName
                    ? `${t("projectSpace:knowledgeHub.expScopeProject")} · ${projectName}`
                    : t("vault:memories.approveProjectBtn")}
                </button>
              )}
              <button
                type="button"
                className={`kb-rev-cat-pill ${reviewAction === "approve_global" ? "is-active" : ""}`}
                onClick={() => setReviewAction("approve_global")}
              >
                {t("vault:memories.approveGlobalBtn")}
              </button>
            </div>
          </div>
        )}

        {/* Editable Markdown Rule */}
        <div className="kb-skill-field">
          <label className="kb-skill-label">{t("projectSpace:hub.skillModalRuleLabel")}</label>
          <textarea
            className="kb-skill-textarea"
            rows={4}
            value={ruleMarkdown}
            onChange={(e) => setRuleMarkdown(e.target.value)}
          />
        </div>

        {/* Live Skill Instruction Diff Preview */}
        <div className="kb-exp-diff-box">
          <div className="kb-exp-diff-box-head">
            <span className="kb-exp-diff-box-title">
              {t("projectSpace:hub.skillModalDiffPreview", {
                name:
                  targetMode === "existing"
                    ? targetSkill?.name || "—"
                    : newSkillName.trim() || t("projectSpace:hub.skillModalCreateNew"),
              })}
            </span>
            <span className="kb-rev-diff-stats">
              <span className="is-add">
                +{alreadyContained ? 0 : addedLines.length}
              </span>
            </span>
          </div>
          <div className="kb-exp-diff-box-lines">
            {existingTailLines.length > 0 && (
              <>
                <div className="kb-rev-diff-line is-context">…</div>
                {existingTailLines.map((line, i) => (
                  <div key={`ctx-${i}`} className="kb-rev-diff-line is-context">
                    {"  "}
                    {line}
                  </div>
                ))}
              </>
            )}
            {alreadyContained ? (
              <div className="kb-rev-diff-line is-context">
                {t("projectSpace:hub.skillModalAlreadyIncluded")}
              </div>
            ) : (
              addedLines.map((line, i) => (
                <div key={`add-${i}`} className="kb-rev-diff-line is-add">
                  + {line}
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </Modal>
  );
};
