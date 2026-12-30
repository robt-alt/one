import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { AutomationSubView } from "@/shared/types/domain";
import {
  ClockIcon,
  ListRowsIcon,
  SearchIcon,
  SparkIcon,
  WorkflowFlowIcon,
} from "@/shared/ui/Icons";

interface AutomationSideNavProps {
  onItemActivated?: () => void;
}

/**
 * Shared 248px secondary navigation for `08 · Automation` (Workflows / Schedules / Run History / AI Drafts).
 * Rendered inside both `DesktopRailFlyout` and pinned sidebar in `AutomationHubView`.
 */
export const AutomationSideNav: React.FC<AutomationSideNavProps> = ({ onItemActivated }) => {
  const { t } = useTranslation(["automation", "common"]);
  const tab = useAppStore((s) => s.tab);
  const subView = useAppStore((s) => s.automationSubView);
  const activeWorkflowId = useAppStore((s) => s.activeWorkflowId);
  const activeWorkflowRunId = useAppStore((s) => s.activeWorkflowRunId);
  const workflows = useAppStore((s) => s.workflows);
  const scheduleRules = useAppStore((s) => s.scheduleRules);
  const workflowRuns = useAppStore((s) => s.workflowRuns);
  const aiDrafts = useAppStore((s) => s.aiWorkflowDrafts);
  const query = useAppStore((s) => s.automationSearchQuery);

  const setAutomationSubView = useAppStore((s) => s.setAutomationSubView);
  const setAutomationSearchQuery = useAppStore((s) => s.setAutomationSearchQuery);
  const adoptAiWorkflowDraft = useAppStore((s) => s.adoptAiWorkflowDraft);

  const isAtList = tab === "automation" && !activeWorkflowId && !activeWorkflowRunId;

  const navRows: Array<{
    id: AutomationSubView;
    label: string;
    count: number;
    icon: React.ReactNode;
  }> = [
    {
      id: "workflows",
      label: t("automation:sidebar.workflows"),
      count: workflows.length,
      icon: <WorkflowFlowIcon size={14} />,
    },
    {
      id: "schedules",
      label: t("automation:sidebar.schedules"),
      count: scheduleRules.length,
      icon: <ClockIcon size={14} />,
    },
    {
      id: "runs",
      label: t("automation:sidebar.runs"),
      count: workflowRuns.length,
      icon: <ListRowsIcon size={14} />,
    },
  ];

  return (
    <div className="apps-sidenav-body">
      <div className="apps-mkt-search">
        <SearchIcon size={14} className="apps-search-ico" />
        <input
          type="text"
          value={query}
          onChange={(e) => {
            const val = e.target.value;
            setAutomationSearchQuery(val);
            if (val.trim() && tab !== "automation") {
              setAutomationSubView("workflows");
            }
          }}
          placeholder={t("automation:sidebar.searchPlaceholder")}
        />
      </div>

      <div className="apps-mkt-scroll">
        {navRows.map((row) => (
          <button
            key={row.id}
            type="button"
            className={`apps-mkt-nav-row auto-nav-row ${isAtList && subView === row.id ? "active" : ""}`}
            onClick={() => {
              setAutomationSubView(row.id);
              onItemActivated?.();
            }}
          >
            <span className="auto-nav-row-left">
              <span className="auto-nav-row-ico" aria-hidden="true">
                {row.icon}
              </span>
              <span>{row.label}</span>
            </span>
            <span className="apps-mkt-nav-count">{row.count}</span>
          </button>
        ))}

        {aiDrafts.length > 0 && (
          <>
            <div className="apps-mkt-divider" />
            <div className="apps-mkt-group-label">{t("automation:sidebar.discoverSection")}</div>
            <button
              type="button"
              className="apps-mkt-nav-row auto-nav-row"
              onClick={() => {
                if (aiDrafts.length === 1) {
                  adoptAiWorkflowDraft(aiDrafts[0].id);
                } else {
                  setAutomationSubView("workflows");
                }
                onItemActivated?.();
              }}
            >
              <span className="auto-nav-row-left">
                <span className="auto-nav-row-ico is-accent" aria-hidden="true">
                  <SparkIcon size={13.5} />
                </span>
                <span>{t("automation:sidebar.aiDrafts")}</span>
              </span>
              <span className="auto-draft-count-pill">{aiDrafts.length}</span>
            </button>
          </>
        )}
      </div>
    </div>
  );
};
