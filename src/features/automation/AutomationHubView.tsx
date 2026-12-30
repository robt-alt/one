import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AutomationRunsView } from "@/features/automation/AutomationRunsView";
import { AutomationSideNav } from "@/features/automation/AutomationSideNav";
import { ScheduleListView } from "@/features/automation/ScheduleListView";
import { WorkflowEditorView } from "@/features/automation/WorkflowEditorView";
import { WorkflowOverviewView } from "@/features/automation/WorkflowOverviewView";
import { WorkflowRunView } from "@/features/automation/WorkflowRunView";

/**
 * 08 · Automation Hub (`features/automation/`):
 * Top-level primary module (dual-ear alarm clock on 52px slim rail).
 * - Focus sub-views (`08-B/D/E` Editor, `08-C` Run & Confirm) auto-hide the 248px secondary sidebar
 *   to preserve One's max-2-column calm whitespace law.
 * - List views (`08-A` Workflows, `08-F` Schedules, Runs) render the unified 248px pinned sidebar
 *   when `sidebarPinned` is enabled (matching `AppsHubView`).
 */
export const AutomationHubView: React.FC = () => {
  const { t } = useTranslation(["automation"]);
  const sidebarPinned = useAppStore((s) => s.sidebarPinned);
  const subView = useAppStore((s) => s.automationSubView);
  const activeWorkflowId = useAppStore((s) => s.activeWorkflowId);
  const activeWorkflowRunId = useAppStore((s) => s.activeWorkflowRunId);
  const workflows = useAppStore((s) => s.workflows);
  const workflowRuns = useAppStore((s) => s.workflowRuns);

  const activeRun = useMemo(
    () =>
      activeWorkflowRunId
        ? workflowRuns.find((r) => r.id === activeWorkflowRunId) || null
        : null,
    [workflowRuns, activeWorkflowRunId]
  );

  const activeWorkflow = useMemo(
    () =>
      activeWorkflowId
        ? workflows.find((w) => w.id === activeWorkflowId) || null
        : null,
    [workflows, activeWorkflowId]
  );

  // Focus mode: Run Detail / Confirm (08-C)
  if (activeRun) {
    return (
      <div className="apps-shell">
        <WorkflowRunView run={activeRun} />
      </div>
    );
  }

  // Focus mode: Workflow Editor / Partial Test Range (08-B / 08-D / 08-E)
  if (activeWorkflow) {
    return (
      <div className="apps-shell">
        <WorkflowEditorView workflow={activeWorkflow} />
      </div>
    );
  }

  return (
    <div className="apps-shell">
      {sidebarPinned && (
        <aside className="apps-mkt-sidebar">
          <div className="apps-mkt-sidebar-head" data-tauri-drag-region>
            <h2>{t("automation:title")}</h2>
          </div>
          <AutomationSideNav />
          <footer className="apps-mkt-sidebar-foot">
            {subView === "schedules"
              ? t("automation:sidebar.scheduleFooterHint")
              : t("automation:sidebar.footerHint")}
          </footer>
        </aside>
      )}

      {subView === "schedules" ? (
        <ScheduleListView />
      ) : subView === "runs" ? (
        <AutomationRunsView />
      ) : (
        <WorkflowOverviewView />
      )}
    </div>
  );
};
