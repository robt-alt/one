import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { resolveWorkflowLifecycle } from "@/features/automation/automationHelpers";
import { WorkflowIconTile } from "@/features/automation/WorkflowIconTile";
import type { WorkflowRun } from "@/shared/types/domain";
import { ChevronRightIcon, TrashIcon } from "@/shared/ui/Icons";

type WorkflowStatusTab = "all" | "active" | "ready" | "draft";

/**
 * 08-A · Automation Workflow Overview:
 * Airy 3-column flush grid with card-level status/recovery actions
 * and bottom "从历史任务发现" AI-distilled workflow draft row.
 */
export const WorkflowOverviewView: React.FC = () => {
  const { t } = useTranslation(["automation", "common"]);
  const workflows = useAppStore((s) => s.workflows);
  const workflowRuns = useAppStore((s) => s.workflowRuns);
  const scheduleRules = useAppStore((s) => s.scheduleRules);
  const aiDrafts = useAppStore((s) => s.aiWorkflowDrafts);
  const searchQuery = useAppStore((s) => s.automationSearchQuery);

  const openWorkflowEditor = useAppStore((s) => s.openWorkflowEditor);
  const openWorkflowRun = useAppStore((s) => s.openWorkflowRun);
  const createWorkflowFromInput = useAppStore((s) => s.createWorkflowFromInput);
  const importExampleWorkflows = useAppStore((s) => s.importExampleWorkflows);
  const startWorkflowRun = useAppStore((s) => s.startWorkflowRun);
  const resumeInterruptedRun = useAppStore((s) => s.resumeInterruptedRun);
  const deleteWorkflow = useAppStore((s) => s.deleteWorkflow);
  const adoptAiWorkflowDraft = useAppStore((s) => s.adoptAiWorkflowDraft);
  const dismissAiWorkflowDraft = useAppStore((s) => s.dismissAiWorkflowDraft);

  const [statusTab, setStatusTab] = useState<WorkflowStatusTab>("all");

  const scheduledWorkflowCount = useMemo(
    () => workflows.filter((w) => w.scheduleEnabled).length,
    [workflows]
  );

  const activeRunByWorkflow = useMemo(() => {
    const map = new Map<string, WorkflowRun>();
    for (const run of workflowRuns) {
      if (
        (run.status === "queued" ||
          run.status === "running" ||
          run.status === "waiting" ||
          run.status === "paused" ||
          run.status === "awaiting_confirm" ||
          run.status === "interrupted") &&
        !map.has(run.workflowId)
      ) {
        map.set(run.workflowId, run);
      }
    }
    return map;
  }, [workflowRuns]);

  const classifyWorkflow = (wf: (typeof workflows)[number]): Exclude<WorkflowStatusTab, "all"> => {
    if (activeRunByWorkflow.has(wf.id)) return "active";
    return resolveWorkflowLifecycle(wf) === "draft" ? "draft" : "ready";
  };

  const tabCounts = useMemo(() => {
    let active = 0;
    let ready = 0;
    let draft = 0;
    for (const wf of workflows) {
      const bucket = classifyWorkflow(wf);
      if (bucket === "active") active += 1;
      else if (bucket === "draft") draft += 1;
      else ready += 1;
    }
    return { all: workflows.length, active, ready, draft };
  }, [workflows, activeRunByWorkflow]);

  const filteredWorkflows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return workflows.filter((wf) => {
      if (statusTab !== "all" && classifyWorkflow(wf) !== statusTab) {
        return false;
      }
      if (!q) return true;
      return (
        wf.name.toLowerCase().includes(q) ||
        wf.description.toLowerCase().includes(q) ||
        wf.tag.toLowerCase().includes(q)
      );
    });
  }, [workflows, statusTab, activeRunByWorkflow, searchQuery]);

  const enabledScheduleCount = useMemo(
    () => scheduleRules.filter((r) => r.enabled).length,
    [scheduleRules]
  );

  return (
    <div className="auto-stage one-view-enter">
      <div className="auto-stage-inner">
        <header className="auto-page-header" data-tauri-drag-region>
          <div className="auto-page-title-row">
            <h1>{t("automation:overview.title")}</h1>
            <span className="auto-meta-inline">
              <span className="apps-status-dot is-ok" aria-hidden="true" />
              {t("automation:overview.summary", {
                count: workflows.length,
                scheduled: Math.max(scheduledWorkflowCount, enabledScheduleCount),
              })}
            </span>
          </div>

          <div className="auto-header-actions">
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => createWorkflowFromInput({ mode: "blank" })}
            >
              {t("automation:overview.createNew")}
            </button>
          </div>
        </header>

        <nav className="apps-underline-tabs" aria-label={t("automation:overview.title")}>
          <button
            type="button"
            className={`apps-tab-btn ${statusTab === "all" ? "active" : ""}`}
            onClick={() => setStatusTab("all")}
          >
            {t("automation:overview.tabs.all", { count: tabCounts.all })}
          </button>
          <button
            type="button"
            className={`apps-tab-btn ${statusTab === "active" ? "active" : ""}`}
            onClick={() => setStatusTab("active")}
          >
            <span>{t("automation:overview.tabs.active", { count: tabCounts.active })}</span>
            {tabCounts.active > 0 && (
              <span className="auto-tab-attention-dot" aria-hidden="true" />
            )}
          </button>
          <button
            type="button"
            className={`apps-tab-btn ${statusTab === "ready" ? "active" : ""}`}
            onClick={() => setStatusTab("ready")}
          >
            {t("automation:overview.tabs.ready", { count: tabCounts.ready })}
          </button>
          <button
            type="button"
            className={`apps-tab-btn ${statusTab === "draft" ? "active" : ""}`}
            onClick={() => setStatusTab("draft")}
          >
            {t("automation:overview.tabs.draft", { count: tabCounts.draft })}
          </button>
        </nav>

        {filteredWorkflows.length > 0 ? (
          <section className="auto-workflow-grid">
            {filteredWorkflows.map((wf) => {
              const activeRun = activeRunByWorkflow.get(wf.id) || null;
              const isDraft = !activeRun && resolveWorkflowLifecycle(wf) === "draft";
              const isConfirm = activeRun?.status === "awaiting_confirm";
              const isInterrupted = activeRun?.status === "interrupted";
              const isRunning =
                activeRun?.status === "queued" ||
                activeRun?.status === "running" ||
                activeRun?.status === "waiting" ||
                activeRun?.status === "paused";
              const isHighlight = isConfirm || isInterrupted;

              const dotTone = isHighlight
                ? "is-warn"
                : isRunning || (!isDraft && wf.lastRunTone === "ok")
                  ? "is-ok"
                  : "is-muted";

              const statusLabel = isConfirm
                ? wf.lastRunSummary || t("automation:overview.actionConfirm")
                : isInterrupted
                  ? t("automation:overview.cardInterrupted", {
                      step: activeRun.interruptedAtStepTitle || "步骤 2",
                    })
                  : isRunning
                    ? t("automation:overview.cardRunning")
                    : isDraft
                      ? t("automation:overview.cardDraftStatus")
                      : wf.lastRunSummary || t("automation:overview.actionRun");

              const actionLabel = isConfirm
                ? t("automation:overview.actionConfirm")
                : isInterrupted
                  ? t("automation:overview.recoveryResume")
                  : isRunning
                    ? t("automation:overview.actionViewRun")
                    : isDraft
                      ? t("automation:overview.actionEdit")
                      : t("automation:overview.actionRun");

              return (
                <article
                  key={wf.id}
                  className={`auto-wf-card ${isHighlight ? "is-highlight" : ""} ${
                    isDraft ? "is-draft" : ""
                  }`}
                  onClick={() => openWorkflowEditor(wf.id)}
                >
                  <div className="auto-wf-card-head">
                    <WorkflowIconTile kind={wf.icon} />
                    <div className="auto-wf-card-titles">
                      <h3>{wf.name}</h3>
                      <span className="auto-wf-tag">
                        {isDraft ? t("automation:overview.draftBadge") : wf.tag}
                      </span>
                    </div>
                    <button
                      type="button"
                      className="auto-wf-delete-btn"
                      title={t("automation:overview.deleteWorkflow")}
                      aria-label={t("automation:overview.deleteWorkflow")}
                      onClick={(e) => {
                        e.stopPropagation();
                        deleteWorkflow(wf.id);
                      }}
                    >
                      <TrashIcon size={13} />
                    </button>
                  </div>

                  <p className="auto-wf-card-desc">{wf.description}</p>

                  <div className="auto-wf-card-foot">
                    <span className={`auto-wf-status ${isHighlight ? "is-warn" : ""}`}>
                      <span className={`apps-status-dot ${dotTone}`} aria-hidden="true" />
                      <span>{statusLabel}</span>
                    </span>

                    <button
                      type="button"
                      className={`auto-wf-action-btn ${isHighlight ? "is-emphasis" : ""}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        if (isConfirm || isRunning) {
                          openWorkflowRun(activeRun.id);
                        } else if (isInterrupted) {
                          resumeInterruptedRun(activeRun.id);
                        } else if (isDraft) {
                          openWorkflowEditor(wf.id);
                        } else {
                          startWorkflowRun(wf.id);
                        }
                      }}
                    >
                      <span>{actionLabel}</span>
                      <ChevronRightIcon size={12} />
                    </button>
                  </div>
                </article>
              );
            })}
          </section>
        ) : (
          <div className="apps-empty-box">
            <h3>{t("automation:overview.emptyTitle")}</h3>
            <p>{t("automation:overview.emptyDesc")}</p>
            <div className="auto-empty-actions">
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => createWorkflowFromInput({ mode: "blank" })}
              >
                {t("automation:overview.createNew")}
              </button>
              {workflows.length === 0 && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => importExampleWorkflows()}
                >
                  {t("automation:overview.importExamples")}
                </button>
              )}
            </div>
          </div>
        )}

        {aiDrafts.length > 0 && (
          <section className="auto-discover-section">
            <div className="auto-section-head">
              <h3>{t("automation:overview.discoverTitle")}</h3>
              <span>{t("automation:overview.discoverSubtitle")}</span>
            </div>

            <div className="auto-discover-list">
              {aiDrafts.map((draft) => (
                <div key={draft.id} className="auto-discover-row">
                  <WorkflowIconTile kind="spark" />
                  <div className="auto-discover-copy">
                    <div className="auto-discover-title-line">
                      <strong>{draft.name}</strong>
                      <span className="auto-pill-accent">{t("automation:overview.aiBadge")}</span>
                    </div>
                    <p>{draft.sourceSummary}</p>
                  </div>
                  <div className="auto-discover-actions">
                    <button
                      type="button"
                      className="auto-ghost-link"
                      onClick={() => dismissAiWorkflowDraft(draft.id)}
                    >
                      {t("automation:overview.dismissDraft")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => adoptAiWorkflowDraft(draft.id)}
                    >
                      {t("automation:overview.previewAdopt")}
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}

        <footer className="auto-overview-footnote">{t("automation:overview.footnote")}</footer>
      </div>
    </div>
  );
};
