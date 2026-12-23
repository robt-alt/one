import type React from "react";
import { useTranslation } from "react-i18next";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";

export interface WorkCollapsibleSummaryProps {
  title: string;
  /** Optional muted hint displayed in the header while expanded. */
  hint?: string;
  content: string;
  baseCwd: string;
  expanded: boolean;
  onToggle: () => void;
  variant?: "unit" | "parent";
}

export function buildOneLinePreview(markdown: string): string {
  return markdown
    .replace(/[`*_#>\[\]]+/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/**
 * Reusable collapsible Markdown summary bar for WorkDeliveryDock (used by both the
 * parent Agent synthesis report and per-unit execution summaries).
 */
export const WorkCollapsibleSummary: React.FC<WorkCollapsibleSummaryProps> = ({
  title,
  hint,
  content,
  baseCwd,
  expanded,
  onToggle,
  variant = "unit",
}) => {
  const { t } = useTranslation(["work"]);
  const oneLinePreview = buildOneLinePreview(content);
  const rootClass =
    variant === "parent"
      ? `wk-parent-summary-card ${expanded ? "is-open" : ""}`
      : `wk-unit-summary-card ${expanded ? "is-open" : ""}`;

  return (
    <div className={rootClass}>
      <button
        type="button"
        className="wk-summary-toggle"
        aria-expanded={expanded}
        onClick={onToggle}
      >
        <span className={`wk-summary-chev ${expanded ? "is-open" : ""}`} aria-hidden="true">
          <ChevronRightIcon size={12} />
        </span>
        <span className="wk-summary-label">{title}</span>
        {!expanded ? (
          <span className="wk-summary-preview">{oneLinePreview}</span>
        ) : (
          hint && <span className="wk-parent-summary-sub">{hint}</span>
        )}
        <span className="wk-summary-act">
          {expanded ? t("work:detail.collapseSummary") : t("work:detail.expandSummary")}
        </span>
      </button>
      {expanded && (
        <div className="wk-summary-body">
          <MarkdownView content={content} baseCwd={baseCwd} />
        </div>
      )}
    </div>
  );
};
