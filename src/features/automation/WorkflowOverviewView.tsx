import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { WorkflowCreateModal } from "@/features/automation/WorkflowCreateModal";
import { WorkflowIconTile } from "@/features/automation/WorkflowIconTile";
import { ChevronRightIcon } from "@/shared/ui/Icons";

type OverviewFilterTab = "all" | "scheduled" | "recent";

/**
 * 08-A · Automation Workflow Overview:
 * Airy 3-column flush grid, quiet top crash-recovery "一键恢复" strip,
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
  const startWorkflowRun = useAppStore((s) => s.startWorkflowRun);
  const resumeInterruptedRun = useAppStore((s) => s.resumeInterruptedRun);
  const discardInterruptedRun = useAppStore((s) => s.discardInterruptedRun);
  const adoptAiWorkflowDraft = useAppStore((s) => s.adoptAiWorkflowDraft);
  const dismissAiWorkflowDraft = useAppStore((s) => s.dismissAiWorkflowDraft);
  const setAutomationSubView = useAppStore((s) => s.setAutomationSubView);

  const [activeTab, setActiveTab] = useState<OverviewFilterTab>("all");
  const [createModalMode, setCreateModalMode] = useState<"chat" | "blank" | null>(null);

  const scheduledWorkflowCount = useMemo(
    () => workflows.filter((w) => w.scheduleEnabled).length,
    [workflows]
  );

  const latestInterruptedRun = useMemo(
    () => workflowRuns.find((r) => r.status === "interrupted") || null,
    [workflowRuns]
  );

  const pendingConfirmByWorkflow = useMemo(() => {
    const map = new Map<string, string>();
    for (const run of workflowRuns) {
      if (run.status === "awaiting_confirm" && !map.has(run.workflowId)) {
        map.set(run.workflowId, run.id);
      }
    }
    return map;
  }, [workflowRuns]);

  const filteredWorkflows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return workflows.filter((wf) => {
      if (activeTab === "scheduled" && !wf.scheduleEnabled) return false;
      if (!q) return true;
      return (
        wf.name.toLowerCase().includes(q) ||
        wf.description.toLowerCase().includes(q) ||
        wf.tag.toLowerCase().includes(q)
      );
    });
  }, [workflows, activeTab, searchQuery]);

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
              className="btn"
              onClick={() => setCreateModalMode("chat")}
            >
              {t("automation:overview.createByChat")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setCreateModalMode("blank")}
            >
              {t("automation:overview.createNew")}
            </button>
          </div>
        </header>

        <nav className="apps-underline-tabs" aria-label={t("automation:overview.title")}>
          <button
            type="button"
            className={`apps-tab-btn ${activeTab === "all" ? "active" : ""}`}
            onClick={() => setActiveTab("all")}
          >
            {t("automation:overview.tabs.all", { count: workflows.length })}
          </button>
          <button
            type="button"
            className={`apps-tab-btn ${activeTab === "scheduled" ? "active" : ""}`}
            onClick={() => setActiveTab("scheduled")}
          >
            {t("automation:overview.tabs.scheduled", { count: enabledScheduleCount })}
          </button>
          <button
            type="button"
            className="apps-tab-btn"
            onClick={() => setAutomationSubView("runs")}
          >
            {t("automation:overview.tabs.recent")}
          </button>
        </nav>

        {latestInterruptedRun && (
          <div className="auto-recovery-bar" role="status">
            <span className="apps-status-dot is-warn" aria-hidden="true" />
            <span className="auto-recovery-text">
              {t("automation:overview.recoveryMessage", {
                name: latestInterruptedRun.workflowName,
                step: latestInterruptedRun.interruptedAtStepTitle || "步骤 2",
              })}
            </span>
            <div className="auto-recovery-actions">
              <button
                type="button"
                className="auto-ghost-link"
                onClick={() => discardInterruptedRun(latestInterruptedRun.id)}
              >
                {t("automation:overview.recoveryDiscard")}
              </button>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => resumeInterruptedRun(latestInterruptedRun.id)}
              >
                {t("automation:overview.recoveryResume")}
              </button>
            </div>
          </div>
        )}

        {filteredWorkflows.length > 0 ? (
          <section className="auto-workflow-grid">
            {filteredWorkflows.map((wf) => {
              const pendingRunId = pendingConfirmByWorkflow.get(wf.id);
              const isHighlight = Boolean(pendingRunId) || wf.lastRunTone === "warn";
              const dotTone = isHighlight
                ? "is-warn"
                : wf.lastRunTone === "ok"
                  ? "is-ok"
                  : "is-muted";

              return (
                <article
                  key={wf.id}
                  className={`auto-wf-card ${isHighlight ? "is-highlight" : ""}`}
                  onClick={() => openWorkflowEditor(wf.id)}
                >
                  <div className="auto-wf-card-head">
                    <WorkflowIconTile kind={wf.icon} />
                    <div className="auto-wf-card-titles">
                      <h3>{wf.name}</h3>
                      <span className="auto-wf-tag">{wf.tag}</span>
                    </div>
                  </div>

                  <p className="auto-wf-card-desc">{wf.description}</p>

                  <div className="auto-wf-card-foot">
                    <span className={`auto-wf-status ${isHighlight ? "is-warn" : ""}`}>
                      <span className={`apps-status-dot ${dotTone}`} aria-hidden="true" />
                      <span>{wf.lastRunSummary || t("automation:overview.tabs.recent")}</span>
                    </span>

                    <button
                      type="button"
                      className={`auto-wf-action-btn ${isHighlight ? "is-emphasis" : ""}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        if (pendingRunId) {
                          openWorkflowRun(pendingRunId);
                        } else {
                          startWorkflowRun(wf.id);
                        }
                      }}
                    >
                      <span>
                        {pendingRunId
                          ? t("automation:overview.actionConfirm")
                          : t("automation:overview.actionRun")}
                      </span>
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
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => setCreateModalMode("chat")}
            >
              {t("automation:overview.createByChat")}
            </button>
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

      {createModalMode && (
        <WorkflowCreateModal
          initialMode={createModalMode}
          onClose={() => setCreateModalMode(null)}
        />
      )}
    </div>
  );
};
