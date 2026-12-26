import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { buildOneLinePreview } from "@/features/work/WorkCollapsibleSummary";
import type { WorkStage, WorkVerification } from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";

interface WorkStageReviewSectionProps {
  verification: WorkVerification | null | undefined;
  showVerifyLog: boolean;
  onToggleVerifyLog: () => void;
  stage: WorkStage | null;
  baseCwd: string;
}

function verdictBadgeClass(verdict: string): string {
  return verdict === "approved" ? "ok" : verdict === "changes_requested" ? "err" : "warn";
}

/**
 * Renders the host verification summary/log and collapsible stage review verdict rollup
 * for an active WorkUnit.
 */
export const WorkStageReviewSection: React.FC<WorkStageReviewSectionProps> = ({
  verification,
  showVerifyLog,
  onToggleVerifyLog,
  stage,
  baseCwd,
}) => {
  const { t } = useTranslation(["work"]);
  const [reviewExpanded, setReviewExpanded] = useState(false);

  useEffect(() => {
    setReviewExpanded(false);
  }, [stage?.id]);

  const verdictLabel = (verdict: string): string => {
    if (verdict === "approved") return t("work:detail.reviewApproved");
    if (verdict === "changes_requested") return t("work:detail.reviewRejected");
    if (verdict === "blocked_upstream") return t("work:detail.reviewBlockedUpstream");
    return t("work:detail.reviewUncertain");
  };

  const hasReviews = Boolean(stage && stage.reviews.length > 0);
  if (!verification && !hasReviews) return null;

  return (
    <>
      {verification && (
        <div className={`wk-verify-box ${verification.passed ? "is-pass" : "is-fail"}`}>
          <div className="wk-verify-row">
            <span>
              {verification.passed
                ? `✓ ${t("work:detail.verifyPassed")}`
                : `✕ ${t("work:detail.verifyFailed", { code: verification.exit_code })}`}
              {verification.command_label ? ` · ${verification.command_label}` : ""}
            </span>
            {verification.log_tail && (
              <button type="button" className="drawer-text-action" onClick={onToggleVerifyLog}>
                {showVerifyLog ? t("work:detail.hideVerifyLog") : t("work:detail.toggleVerifyLog")}
              </button>
            )}
          </div>
          {showVerifyLog && verification.log_tail && (
            <pre className="wk-verify-log">{verification.log_tail}</pre>
          )}
        </div>
      )}

      {stage && stage.reviews.length > 0 && (() => {
        // Each completed review round persists exactly `stage.units.length` rows
        // (`ORDER BY id DESC`), so slicing preserves co-reviewers even if two units share an agent.
        const latestReviews = stage.reviews.slice(0, Math.max(1, stage.units.length));
        const aggVerdict = latestReviews.some((r) => r.verdict === "blocked_upstream")
          ? "blocked_upstream"
          : latestReviews.some((r) => r.verdict === "changes_requested")
            ? "changes_requested"
            : latestReviews.every((r) => r.verdict === "approved")
              ? "approved"
              : "uncertain";
        const previewText = latestReviews
          .map((rev) => {
            const snippet = buildOneLinePreview(rev.summary);
            return snippet ? `${rev.reviewer_name}: ${snippet}` : rev.reviewer_name;
          })
          .join(" · ");

        return (
          <div className={`wk-review-box ${reviewExpanded ? "is-open" : ""}`}>
            <button
              type="button"
              className="wk-summary-toggle wk-review-toggle"
              aria-expanded={reviewExpanded}
              onClick={() => setReviewExpanded((v) => !v)}
            >
              <span
                className={`wk-summary-chev ${reviewExpanded ? "is-open" : ""}`}
                aria-hidden="true"
              >
                <ChevronRightIcon size={12} />
              </span>
              <span className="wk-summary-label">{t("work:detail.reviewSection")}</span>
              <span className={`badge ${verdictBadgeClass(aggVerdict)}`}>
                {verdictLabel(aggVerdict)}
              </span>
              {!reviewExpanded && <span className="wk-summary-preview">{previewText}</span>}
              <span className="wk-summary-act" style={{ marginLeft: reviewExpanded ? "auto" : 0 }}>
                {reviewExpanded
                  ? t("work:detail.collapseSummary")
                  : t("work:detail.expandSummary")}
              </span>
            </button>

            {reviewExpanded && (
              <div className="wk-review-list">
                {latestReviews.map((rev) => (
                  <div key={rev.id} className="wk-review-item">
                    <div className="wk-review-item-head">
                      <span className="wk-review-author">{rev.reviewer_name}</span>
                      {latestReviews.length > 1 && (
                        <span className={`badge ${verdictBadgeClass(rev.verdict)}`}>
                          {verdictLabel(rev.verdict)}
                        </span>
                      )}
                    </div>
                    <div className="wk-review-summary">
                      <MarkdownView content={rev.summary} baseCwd={baseCwd} />
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        );
      })()}
    </>
  );
};
