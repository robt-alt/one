import { useCallback, useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";

export interface KnowledgeSelectionBarProps {
  containerRef: React.RefObject<HTMLElement | null>;
  onAskChief: (selectedText: string) => void;
  onCreateTask: (selectedText: string) => void;
  onAskHumanConfirm: (selectedText: string) => void;
}

interface FloatingSelectionState {
  text: string;
  left: number;
  top: number;
  flippedBelow: boolean;
}

/**
 * 06-A · Floating Obsidian 3-Action Selection Bar (1:1 Penpot alignment):
 * Appears smoothly above any non-empty text selection inside the document body,
 * routing quoted passages directly to Ask Chief / Create Task / Ask Teammate to Confirm.
 */
export const KnowledgeSelectionBar: React.FC<KnowledgeSelectionBarProps> = ({
  containerRef,
  onAskChief,
  onCreateTask,
  onAskHumanConfirm,
}) => {
  const { t } = useTranslation(["projectSpace"]);
  const [sel, setSel] = useState<FloatingSelectionState | null>(null);

  const measureSelection = useCallback(() => {
    const container = containerRef.current;
    if (!container) {
      setSel(null);
      return;
    }
    const selection = window.getSelection();
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) {
      setSel(null);
      return;
    }
    const text = selection.toString().trim();
    if (text.length < 2) {
      setSel(null);
      return;
    }
    const range = selection.getRangeAt(0);
    const common = range.commonAncestorContainer;
    if (!container.contains(common)) {
      setSel(null);
      return;
    }
    const rect = range.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) {
      setSel(null);
      return;
    }

    const barHalfW = 152;
    const rawLeft = rect.left + rect.width / 2;
    const clampedLeft = Math.max(
      barHalfW + 12,
      Math.min(window.innerWidth - barHalfW - 12, rawLeft)
    );
    const flippedBelow = rect.top < 110;
    const top = flippedBelow ? rect.bottom + 12 : rect.top - 50;

    setSel({
      text,
      left: clampedLeft,
      top,
      flippedBelow,
    });
  }, [containerRef]);

  useEffect(() => {
    const handleMouseUp = () => {
      requestAnimationFrame(measureSelection);
    };
    const handleKeyUp = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setSel(null);
        return;
      }
      if (e.shiftKey || e.metaKey || e.ctrlKey) {
        requestAnimationFrame(measureSelection);
      }
    };
    const handleSelectionChange = () => {
      const s = window.getSelection();
      if (!s || s.isCollapsed || s.toString().trim().length < 2) {
        setSel(null);
      }
    };
    const handleScroll = () => {
      setSel(null);
    };

    document.addEventListener("mouseup", handleMouseUp);
    document.addEventListener("keyup", handleKeyUp);
    document.addEventListener("selectionchange", handleSelectionChange);
    window.addEventListener("scroll", handleScroll, true);
    return () => {
      document.removeEventListener("mouseup", handleMouseUp);
      document.removeEventListener("keyup", handleKeyUp);
      document.removeEventListener("selectionchange", handleSelectionChange);
      window.removeEventListener("scroll", handleScroll, true);
    };
  }, [measureSelection]);

  if (!sel) return null;

  const invoke = (fn: (text: string) => void) => {
    const captured = sel.text;
    window.getSelection()?.removeAllRanges();
    setSel(null);
    fn(captured);
  };

  return (
    <div
      className={`kb-sel-bar ${sel.flippedBelow ? "is-below" : ""}`}
      style={{ left: sel.left, top: sel.top }}
      role="toolbar"
      aria-label={t("projectSpace:hub.selectionToolbarAria")}
      onMouseDown={(e) => e.preventDefault()}
    >
      <button
        type="button"
        className="kb-sel-bar-btn"
        onClick={() => invoke(onAskChief)}
      >
        <span className="kb-sel-chief-badge" aria-hidden="true">
          {t("projectSpace:hub.selectionChiefGlyph")}
        </span>
        <span>{t("projectSpace:hub.selectionAskChief")}</span>
      </button>

      <span className="kb-sel-bar-sep" aria-hidden="true" />

      <button
        type="button"
        className="kb-sel-bar-btn is-primary-hover"
        onClick={() => invoke(onCreateTask)}
      >
        <span>{t("projectSpace:hub.selectionCreateTask")}</span>
      </button>

      <span className="kb-sel-bar-sep" aria-hidden="true" />

      <button
        type="button"
        className="kb-sel-bar-btn is-muted"
        onClick={() => invoke(onAskHumanConfirm)}
      >
        <span>{t("projectSpace:hub.selectionAskConfirm")}</span>
      </button>

      <span className="kb-sel-bar-notch" aria-hidden="true" />
    </div>
  );
};
