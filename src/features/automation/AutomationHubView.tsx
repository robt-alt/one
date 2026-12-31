import { useEffect, useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AutomationRunsView } from "@/features/automation/AutomationRunsView";
import { AutomationSideNav } from "@/features/automation/AutomationSideNav";
import { ScheduleListView } from "@/features/automation/ScheduleListView";
import { WorkflowEditorView } from "@/features/automation/WorkflowEditorView";
import { WorkflowOverviewView } from "@/features/automation/WorkflowOverviewView";
import { WorkflowRunView } from "@/features/automation/WorkflowRunView";
import { ipc } from "@/shared/api/ipcClient";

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
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const syncAutomationForSpace = useAppStore((s) => s.syncAutomationForSpace);
  const subView = useAppStore((s) => s.automationSubView);
  const activeWorkflowId = useAppStore((s) => s.activeWorkflowId);
  const activeWorkflowRunId = useAppStore((s) => s.activeWorkflowRunId);
  const workflows = useAppStore((s) => s.workflows);
  const workflowRuns = useAppStore((s) => s.workflowRuns);

  useEffect(() => {
    syncAutomationForSpace(activeSpaceId);
  }, [activeSpaceId, syncAutomationForSpace]);

  const activeRun = useMemo(
    () =>
      activeWorkflowRunId
        ? workflowRuns.find((r) => r.id === activeWorkflowRunId) || null
        : null,
    [workflowRuns, activeWorkflowRunId]
  );

  // Live poll active running ExecutionEngine workflow runs until they settle into awaiting_confirm/completed/interrupted
  useEffect(() => {
    if (!activeRun || activeRun.status !== "running") return;
    let cancelled = false;
    const poll = async () => {
      try {
        const latest = await ipc.getWorkflowRun(activeRun.id, activeSpaceId);
        if (!cancelled && latest) {
          useAppStore.setState((s) => ({
            workflowRuns: s.workflowRuns.map((r) => (r.id === latest.id ? latest : r)),
          }));
        }
      } catch {
        // Ignore in preview-only mode
      }
    };
    const timer = window.setInterval(() => void poll(), 1200);
    void poll();
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [activeRun?.id, activeRun?.status, activeSpaceId]);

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
