import type React from "react";
import { useTranslation } from "react-i18next";
import type { DocOutlineHeading } from "./types";

interface DocOutlineNavProps {
  headings: DocOutlineHeading[];
  activeIndex: number;
  collapsed: boolean;
  onToggle: () => void;
  onSelect: (heading: DocOutlineHeading) => void;
}

/**
 * Yuque-inspired collapsible right-hand document outline (TOC) shared by both
 * Reading mode and WYSIWYG Editing mode. Folds neatly into a clickable right-edge
 * bookmark tab when collapsed so it is never lost and expands in 1 click.
 */
export const DocOutlineNav: React.FC<DocOutlineNavProps> = ({
  headings,
  activeIndex,
  collapsed,
  onToggle,
  onSelect,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const minLevel = headings.reduce((min, h) => Math.min(min, h.level), 3);

  if (collapsed) {
    return (
      <button
        type="button"
        className={`pdoc-toc-edge-tab ${headings.length > 0 ? "has-items" : ""}`}
        title={t("projectSpace:editor.expandToc")}
        aria-label={t("projectSpace:editor.expandToc")}
        onClick={onToggle}
      >
        <svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
          <polyline points="10 3 5 8 10 13" />
        </svg>
        <span className="pdoc-toc-edge-label">{t("projectSpace:editor.tocTitle")}</span>
        {headings.length > 0 && (
          <span className="pdoc-toc-edge-count">{headings.length}</span>
        )}
      </button>
    );
  }

  return (
    <aside className="pdoc-toc-pane" aria-label={t("projectSpace:editor.tocTitle")}>
      <div className="pdoc-toc-head">
        <span className="pdoc-toc-title">{t("projectSpace:editor.tocTitle")}</span>
        <button
          type="button"
          className="pdoc-toc-fold-btn"
          title={t("projectSpace:editor.collapseToc")}
          aria-label={t("projectSpace:editor.collapseToc")}
          onClick={onToggle}
        >
          <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
            <polyline points="6 3 11 8 6 13" />
            <line x1="13" y1="3" x2="13" y2="13" />
          </svg>
        </button>
      </div>

      {headings.length === 0 ? (
        <div className="pdoc-toc-empty">{t("projectSpace:editor.tocEmpty")}</div>
      ) : (
        <nav className="pdoc-toc-list">
          {headings.map((h) => {
            const depth = Math.max(0, h.level - minLevel);
            const isActive = h.index === activeIndex;
            return (
              <button
                key={`${h.index}:${h.text}`}
                type="button"
                className={`pdoc-toc-item depth-${depth} ${isActive ? "active" : ""}`}
                style={{ paddingLeft: 12 + depth * 13 }}
                title={h.text}
                onClick={() => onSelect(h)}
              >
                <span className="pdoc-toc-text">{h.text}</span>
              </button>
            );
          })}
        </nav>
      )}
    </aside>
  );
};
