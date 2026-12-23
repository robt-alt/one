import { useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { ChevronLeftIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";

interface RoomBlackboardViewProps {
  title: string;
  placeholder: string;
  value: string;
  saving: boolean;
  onChange: (next: string) => void;
  onSave: () => Promise<void>;
  onBack: () => void;
  onCloseDrawer: () => void;
}

/**
 * Full-height Markdown editor & live preview for the room announcement / blackboard
 * inside RoomSettingsDrawer, giving long announcements a roomy editing canvas.
 */
export const RoomBlackboardView: React.FC<RoomBlackboardViewProps> = ({
  title,
  placeholder,
  value,
  saving,
  onChange,
  onSave,
  onBack,
  onCloseDrawer,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const [mode, setMode] = useState<"edit" | "preview">("edit");
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (mode === "edit") {
      window.setTimeout(() => {
        const el = textareaRef.current;
        if (el) {
          el.focus();
          el.setSelectionRange(el.value.length, el.value.length);
        }
      }, 30);
    }
  }, [mode]);

  useEscapeKey(true, (e) => {
    const { activeModal, lightboxUrl } = useAppStore.getState();
    if (activeModal || lightboxUrl) return;
    e.stopPropagation();
    onBack();
  });

  return (
    <div className="rce-shell">
      <div className="drawer-header">
        <div className="rce-head-left">
          <button
            type="button"
            className="rce-back-btn"
            title={t("chat:explorer.backToDetails")}
            onClick={onBack}
          >
            <ChevronLeftIcon size={16} />
          </button>
          <h3>{title}</h3>
        </div>
        <div className="rbb-head-right">
          <div className="rbb-mode-seg" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={mode === "edit"}
              className={`rbb-mode-btn ${mode === "edit" ? "active" : ""}`}
              onClick={() => setMode("edit")}
            >
              {t("chat:drawer.blackboardEditTab")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "preview"}
              className={`rbb-mode-btn ${mode === "preview" ? "active" : ""}`}
              onClick={() => setMode("preview")}
            >
              {t("chat:drawer.blackboardPreviewTab")}
            </button>
          </div>
          <button type="button" className="icon-only-btn" onClick={onCloseDrawer}>
            ✕
          </button>
        </div>
      </div>

      <div className="rbb-body">
        {mode === "edit" ? (
          <textarea
            ref={textareaRef}
            className="rbb-editor"
            value={value}
            placeholder={placeholder}
            onChange={(e) => onChange(e.target.value)}
          />
        ) : value.trim() ? (
          <div className="rbb-preview">
            <MarkdownView content={value} />
          </div>
        ) : (
          <div className="rce-empty">
            <div className="rce-empty-text">{t("chat:drawer.blackboardEmptyPreview")}</div>
          </div>
        )}
      </div>

      <div className="drawer-footer">
        <span className="rbb-char-count">
          {t("chat:drawer.blackboardCharCount", { count: value.length })}
        </span>
        <button type="button" className="btn" onClick={onBack}>
          {t("chat:explorer.backToDetails")}
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={saving}
          onClick={() => void onSave()}
        >
          {t("common:actions.save")}
        </button>
      </div>
    </div>
  );
};
