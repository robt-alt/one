import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { formatScheduleTimeLabel } from "@/features/automation/automationHelpers";
import { ScheduleDrawer } from "@/features/automation/ScheduleDrawer";
import type { ScheduleRule } from "@/shared/types/domain";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";

type ScheduleTab = "all" | "enabled" | "history";

/**
 * 08-F · Apple-Alarm-Style Schedule List + Right Zero-Cron Drawer.
 */
export const ScheduleListView: React.FC = () => {
  const { t } = useTranslation(["automation", "common"]);
  const rules = useAppStore((s) => s.scheduleRules);
  const searchQuery = useAppStore((s) => s.automationSearchQuery);
  const drawerOpen = useAppStore((s) => s.scheduleDrawerOpen);
  const editingScheduleId = useAppStore((s) => s.editingScheduleId);

  const openScheduleDrawer = useAppStore((s) => s.openScheduleDrawer);
  const closeScheduleDrawer = useAppStore((s) => s.closeScheduleDrawer);
  const toggleScheduleRule = useAppStore((s) => s.toggleScheduleRule);
  const triggerScheduleOnce = useAppStore((s) => s.triggerScheduleOnce);
  const setAutomationSubView = useAppStore((s) => s.setAutomationSubView);

  const [activeTab, setActiveTab] = useState<ScheduleTab>("all");

  const enabledCount = useMemo(() => rules.filter((r) => r.enabled).length, [rules]);

  const filteredRules = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return rules.filter((r) => {
      if (activeTab === "enabled" && !r.enabled) return false;
      if (!q) return true;
      const summary = describeRuleAction(r).toLowerCase();
      const timeLabel = formatScheduleTimeLabel(r).toLowerCase();
      return summary.includes(q) || timeLabel.includes(q);
    });
  }, [rules, activeTab, searchQuery]);

  const editingRule = useMemo(
    () => (editingScheduleId ? rules.find((r) => r.id === editingScheduleId) || null : null),
    [rules, editingScheduleId]
  );

  return (
    <div className="auto-sched-layout one-view-enter">
      <div className="auto-sched-list-pane">
        <div className="auto-sched-list-inner">
          <header className="auto-page-header" data-tauri-drag-region>
            <div className="auto-page-title-row">
              <h1>{t("automation:schedules.title")}</h1>
              <span className="auto-meta-inline">
                <span className="apps-status-dot is-ok" aria-hidden="true" />
                {t("automation:schedules.summary", { enabled: enabledCount })}
              </span>
            </div>

            {!drawerOpen && (
              <div className="auto-header-actions">
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => openScheduleDrawer(null)}
                >
                  {t("automation:schedules.newBtn")}
                </button>
              </div>
            )}
          </header>

          <nav className="apps-underline-tabs" aria-label={t("automation:schedules.title")}>
            <button
              type="button"
              className={`apps-tab-btn ${activeTab === "all" ? "active" : ""}`}
              onClick={() => setActiveTab("all")}
            >
              {t("automation:schedules.tabs.all", { count: rules.length })}
            </button>
            <button
              type="button"
              className={`apps-tab-btn ${activeTab === "enabled" ? "active" : ""}`}
              onClick={() => setActiveTab("enabled")}
            >
              {t("automation:schedules.tabs.enabled", { count: enabledCount })}
            </button>
            <button
              type="button"
              className="apps-tab-btn"
              onClick={() => setAutomationSubView("runs")}
            >
              {t("automation:schedules.tabs.history")}
            </button>
          </nav>

          {filteredRules.length > 0 ? (
            <div className="auto-sched-cards">
              {filteredRules.map((rule) => {
                const isMissed = rule.lastRunStatus === "missed_sleep";
                const isSelected = drawerOpen && editingScheduleId === rule.id;
                const dotClass = isMissed
                  ? "is-warn"
                  : rule.enabled && rule.lastRunStatus !== "paused"
                    ? "is-ok"
                    : "is-muted";

                return (
                  <article
                    key={rule.id}
                    className={`auto-sched-card ${isMissed ? "is-missed" : ""} ${
                      !rule.enabled ? "is-paused" : ""
                    } ${isSelected ? "is-selected" : ""}`}
                    onClick={() => openScheduleDrawer(rule.id)}
                  >
                    <div className="auto-sched-card-top">
                      <div className="auto-sched-time-group">
                        <strong className="auto-sched-time">{formatScheduleTimeLabel(rule)}</strong>
                        <span
                          className={`auto-sched-kind-pill ${
                            rule.actionKind === "workflow" ? "is-indigo" : ""
                          }`}
                        >
                          {t(`automation:schedules.kind.${rule.actionKind}` as never)}
                        </span>
                      </div>

                      <div
                        className="auto-sched-controls"
                        onClick={(e) => e.stopPropagation()}
                      >
                        {rule.enabled && (
                          <button
                            type="button"
                            className="auto-ghost-link"
                            onClick={() => triggerScheduleOnce(rule.id, false)}
                          >
                            {t("automation:schedules.testRun")}
                          </button>
                        )}
                        <ToggleSwitch
                          checked={rule.enabled}
                          ariaLabel={formatScheduleTimeLabel(rule)}
                          onChange={(next) => toggleScheduleRule(rule.id, next)}
                        />
                      </div>
                    </div>

                    <p className="auto-sched-action-text">{describeRuleAction(rule)}</p>

                    <div className="auto-sched-card-foot">
                      <span className={`auto-wf-status ${isMissed ? "is-warn" : ""}`}>
                        <span className={`apps-status-dot ${dotClass}`} aria-hidden="true" />
                        <span>{rule.lastRunLabel}</span>
                      </span>

                      {isMissed && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={(e) => {
                            e.stopPropagation();
                            triggerScheduleOnce(rule.id, true);
                          }}
                        >
                          {t("automation:schedules.catchUpOnce")}
                        </button>
                      )}
                    </div>
                  </article>
                );
              })}
            </div>
          ) : (
            <div className="apps-empty-box">
              <h3>{t("automation:schedules.emptyTitle")}</h3>
              <p>{t("automation:schedules.emptyDesc")}</p>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => openScheduleDrawer(null)}
              >
                {t("automation:schedules.newBtn")}
              </button>
            </div>
          )}

          <p className="auto-overview-footnote">{t("automation:schedules.bottomTip")}</p>
        </div>
      </div>

      {drawerOpen && (
        <ScheduleDrawer
          existing={editingRule}
          onClose={closeScheduleDrawer}
        />
      )}
    </div>
  );
};

function describeRuleAction(rule: ScheduleRule): string {
  if (rule.actionKind === "workflow") {
    return `运行「${rule.workflowName || "未选工作流"}」`;
  }
  if (rule.actionKind === "agent_instruction" || rule.actionKind === "chief_instruction") {
    const who = rule.agentName ? `「${rule.agentName}」` : "指定成员";
    return rule.instructionText
      ? `${who}：${rule.instructionText}`
      : `向${who}发送定时指令`;
  }
  return `在「${rule.taskProjectName || "默认项目"}」${rule.taskTitle || "创建定时任务"}`;
}
