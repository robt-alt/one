import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { SparkIcon } from "@/shared/ui/Icons";
import { Modal } from "@/shared/ui/Modal";

interface WorkflowCreateModalProps {
  initialMode: "chat" | "blank";
  onClose: () => void;
}

export const WorkflowCreateModal: React.FC<WorkflowCreateModalProps> = ({
  initialMode,
  onClose,
}) => {
  const { t } = useTranslation(["automation", "common"]);
  const createWorkflowFromInput = useAppStore((s) => s.createWorkflowFromInput);

  const [mode, setMode] = useState<"chat" | "blank">(initialMode);
  const [prompt, setPrompt] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");

  const canSubmit = mode === "chat" ? prompt.trim().length > 0 : name.trim().length > 0;

  const handleSubmit = () => {
    if (!canSubmit) return;
    createWorkflowFromInput({
      mode,
      name: name.trim() || undefined,
      description: description.trim() || undefined,
      prompt: prompt.trim() || undefined,
    });
    onClose();
  };

  return (
    <Modal
      title={
        mode === "chat"
          ? t("automation:createModal.chatTitle")
          : t("automation:createModal.blankTitle")
      }
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={!canSubmit}
            onClick={handleSubmit}
          >
            {mode === "chat"
              ? t("automation:createModal.submitChat")
              : t("automation:createModal.submitBlank")}
          </button>
        </>
      }
    >
      <div className="auto-segmented auto-create-mode-seg" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={mode === "chat"}
          className={`auto-seg-btn ${mode === "chat" ? "active" : ""}`}
          onClick={() => setMode("chat")}
        >
          <SparkIcon size={13} />
          <span>{t("automation:createModal.modeChat")}</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "blank"}
          className={`auto-seg-btn ${mode === "blank" ? "active" : ""}`}
          onClick={() => setMode("blank")}
        >
          <span>{t("automation:createModal.modeBlank")}</span>
        </button>
      </div>

      <form
        className="auto-create-form"
        onSubmit={(e) => {
          e.preventDefault();
          handleSubmit();
        }}
      >
        {mode === "chat" ? (
          <>
            <label className="auto-field">
              <span className="auto-field-label">{t("automation:createModal.chatPromptLabel")}</span>
              <textarea
                rows={4}
                autoFocus
                value={prompt}
                onChange={(e) => setPrompt(e.target.value)}
                placeholder={t("automation:createModal.chatPromptPlaceholder")}
              />
            </label>
            <label className="auto-field">
              <span className="auto-field-label">{t("automation:createModal.nameLabel")}</span>
              <input
                type="text"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("automation:createModal.namePlaceholder")}
              />
            </label>
          </>
        ) : (
          <>
            <label className="auto-field">
              <span className="auto-field-label">{t("automation:createModal.nameLabel")}</span>
              <input
                type="text"
                autoFocus
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={t("automation:createModal.namePlaceholder")}
              />
            </label>
            <label className="auto-field">
              <span className="auto-field-label">{t("automation:createModal.descLabel")}</span>
              <textarea
                rows={3}
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder={t("automation:createModal.descPlaceholder")}
              />
            </label>
          </>
        )}
      </form>
    </Modal>
  );
};
