import { useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import type { ProjectDocCategory } from "@/shared/types/domain";
import { Select } from "@/shared/ui/Select";

const CATEGORIES: ProjectDocCategory[] = ["design", "contract", "decision", "experience", "note"];

interface DocPropertiesPopoverProps {
  isFolder: boolean;
  category: ProjectDocCategory;
  parentIdStr: string;
  parentOptions: Array<{ value: string; label: string }>;
  summary: string;
  onCategoryChange: (cat: ProjectDocCategory) => void;
  onParentChange: (parentIdStr: string) => void;
  onSummaryChange: (summary: string) => void;
}

/**
 * Compact top-bar "Properties" popover that keeps Category, Parent Folder, and
 * Agent Index Summary accessible in 1 click without cluttering the pure white
 * writing paper between Title and Body.
 */
export const DocPropertiesPopover: React.FC<DocPropertiesPopoverProps> = ({
  isFolder,
  category,
  parentIdStr,
  parentOptions,
  summary,
  onCategoryChange,
  onParentChange,
  onSummaryChange,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);

  useDismissibleLayer(wrapRef, open, () => setOpen(false), {
    ignoreSelector: ".ui-select-menu",
  });

  const catLabel = t(`projectSpace:categories.${category}` as never, { defaultValue: category });

  return (
    <div className="pdoc-prop-wrap" ref={wrapRef}>
      <button
        type="button"
        className={`pdoc-topbar-ghost-btn ${open ? "is-open" : ""}`}
        onClick={() => setOpen((v) => !v)}
        title={t("projectSpace:editor.propsTip")}
      >
        {!isFolder && <span className={`pdoc-prop-dot cat-${category}`} />}
        <span>{isFolder ? t("projectSpace:editor.propsBtn") : catLabel}</span>
        <span className="pdoc-prop-caret">▾</span>
      </button>

      {open && (
        <div className="pdoc-prop-popover">
          <div className="pdoc-prop-pop-title">{t("projectSpace:editor.propsPanelTitle")}</div>

          {!isFolder && (
            <label className="pdoc-prop-field">
              <span>{t("projectSpace:categoryLabel")}</span>
              <Select
                size="sm"
                value={category}
                onChange={(val) => onCategoryChange(val as ProjectDocCategory)}
                options={CATEGORIES.map((c) => ({
                  value: c,
                  label: t(`projectSpace:categories.${c}`),
                }))}
              />
            </label>
          )}

          <label className="pdoc-prop-field">
            <span>{t("projectSpace:parentLabel")}</span>
            <Select
              size="sm"
              value={parentIdStr}
              onChange={onParentChange}
              options={parentOptions}
            />
          </label>

          <label className="pdoc-prop-field">
            <span>
              {isFolder
                ? t("projectSpace:fields.folderDescLabel")
                : t("projectSpace:fields.summaryLabel")}
            </span>
            <textarea
              className="pdoc-prop-summary-ta"
              rows={2}
              value={summary}
              placeholder={
                isFolder
                  ? t("projectSpace:fields.folderDescPlaceholder")
                  : t("projectSpace:fields.summaryPlaceholder")
              }
              onChange={(e) => onSummaryChange(e.target.value)}
            />
          </label>
        </div>
      )}
    </div>
  );
};
