import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { WorkflowRunStatus } from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";

type RunFilter = "all" | "awaiting_confirm" | "interrupted" | "completed" | "failed" | "cancelled";

export const AutomationRunsView: React.FC = () => {
  const { t } = useTranslation(["automation", "common"]);
  const runs = useAppStore((s) => s.workflowRuns);
  const searchQuery = useAppStore((s) => s.automationSearchQuery);
  const openWorkflowRun = useAppStore((s) => s.openWorkflowRun);
  const resumeInterruptedRun = useAppStore((s) => s.resumeInterruptedRun);

  const [filter, setFilter] = useState<RunFilter>("all");

  const pendingCount = useMemo(
    () => runs.filter((r) => r.status === "awaiting_confirm").length,
    [runs]
  );

  const filteredRuns = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return runs.filter((r) => {
      if (filter !== "all" && r.status !== filter) return false;
      if (!q) return true;
      return (
        r.workflowName.toLowerCase().includes(q) ||
        r.triggerLabel.toLowerCase().includes(q) ||
        `#${r.runNumber}`.includes(q)
      );
    });
  }, [runs, filter, searchQuery]);

  const dotToneFor = (status: WorkflowRunStatus) => {
    if (status === "completed") return "is-ok";
    if (
      status === "awaiting_confirm" ||
      status === "interrupted" ||
      status === "waiting" ||
      status === "paused" ||
      status === "failed"
    ) {
      return "is-warn";
    }
    return "is-muted";
  };

  return (
    <div className="auto-stage one-view-enter">
      <div className="auto-stage-inner">
        <header className="auto-page-header" data-tauri-drag-region>
          <div className="auto-page-title-row">
            <h1>{t("automation:runs.title")}</h1>
            <span className="auto-meta-inline">
              {t("automation:runs.summary", { count: runs.length, pending: pendingCount })}
            </span>
          </div>
        </header>

        <nav className="apps-underline-tabs" aria-label={t("automation:runs.title")}>
          {(
            [
              "all",
              "awaiting_confirm",
              "interrupted",
              "completed",
              "failed",
              "cancelled",
            ] as RunFilter[]
          ).map((key) => (
            <button
              key={key}
              type="button"
              className={`apps-tab-btn ${filter === key ? "active" : ""}`}
              onClick={() => setFilter(key)}
            >
              {t(`automation:runs.filters.${key}` as never)}
            </button>
          ))}
        </nav>

        {filteredRuns.length > 0 ? (
          <div className="auto-runs-list">
            {filteredRuns.map((run) => (
              <div
                key={run.id}
                role="button"
                tabIndex={0}
                className={`auto-run-row-card ${
                  run.status === "awaiting_confirm" || run.status === "interrupted"
                    ? "is-warn"
                    : ""
                }`}
                onClick={() => openWorkflowRun(run.id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    openWorkflowRun(run.id);
                  }
                }}
              >
                <span className={`apps-status-dot ${dotToneFor(run.status)}`} aria-hidden="true" />
                <div className="auto-run-row-copy">
                  <div className="auto-run-row-title-line">
                    <strong>{run.workflowName}</strong>
                    <span className="auto-run-num-tag">#{run.runNumber}</span>
                    {run.isPartialTest && (
                      <span className="auto-pill-accent">{t("automation:runs.partialBadge")}</span>
                    )}
                  </div>
                  <p>
                    {run.triggerLabel} · {run.harnessLabel} ·{" "}
                    {t(`automation:run.status.${run.status}` as never)}
                  </p>
                </div>

                <div className="auto-run-row-actions">
                  {run.status === "interrupted" ? (
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={(e) => {
                        e.stopPropagation();
                        resumeInterruptedRun(run.id);
                      }}
                    >
                      {t("automation:overview.recoveryResume")}
                    </button>
                  ) : (
                    <span className="auto-wf-action-btn">
                      <span>
                        {run.status === "awaiting_confirm"
                          ? t("automation:overview.actionConfirm")
                          : t("automation:runs.openDetail")}
                      </span>
                      <ChevronRightIcon size={12} />
                    </span>
                  )}
                </div>
              </div>
            ))}
          </div>
        ) : (
          <div className="apps-empty-box">
            <h3>{t("automation:runs.emptyTitle")}</h3>
            <p>{t("automation:runs.emptyDesc")}</p>
          </div>
        )}
      </div>
    </div>
  );
};
