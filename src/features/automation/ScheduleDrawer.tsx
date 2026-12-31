import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  computeNextRunHumanEcho,
  parseNaturalSchedule,
} from "@/features/automation/automationHelpers";
import type {
  ScheduleActionKind,
  ScheduleCycle,
  ScheduleMissPolicy,
  ScheduleRule,
} from "@/shared/types/domain";
import {
  ChevronRightIcon,
  ClockIcon,
  CloseXIcon,
  FileTextIcon,
} from "@/shared/ui/Icons";

interface ScheduleDrawerProps {
  existing: ScheduleRule | null;
  onClose: () => void;
}

/**
 * 08-F Right Elevated Slide-Over Drawer ("新建 / 编辑定时规则"):
 * Zero-Cron natural picker + top NL auto-fill bar + live human next-run echo.
 */
export const ScheduleDrawer: React.FC<ScheduleDrawerProps> = ({ existing, onClose }) => {
  const { t } = useTranslation(["automation", "common"]);
  const workflows = useAppStore((s) => s.workflows);
  const agents = useAppStore((s) => s.agents);
  const workspaces = useAppStore((s) => s.workspaces);
  const saveScheduleRule = useAppStore((s) => s.saveScheduleRule);
  const deleteScheduleRule = useAppStore((s) => s.deleteScheduleRule);
  const toast = useAppStore((s) => s.toast);

  const normalizeKind = (kind?: ScheduleActionKind): ScheduleActionKind =>
    kind === "chief_instruction" ? "agent_instruction" : kind || "workflow";

  const localTimezone = useMemo(() => {
    try {
      return Intl.DateTimeFormat().resolvedOptions().timeZone || "local";
    } catch {
      return "local";
    }
  }, []);

  const [nlText, setNlText] = useState("");
  const [cycle, setCycle] = useState<ScheduleCycle>(existing?.cycle || "weekly");
  const [weekdays, setWeekdays] = useState<number[]>(existing?.weekdays || [5]);
  const [dayOfMonth, setDayOfMonth] = useState<number>(existing?.dayOfMonth || 1);
  const [time, setTime] = useState<string>(existing?.time || "17:00");
  const [actionKind, setActionKind] = useState<ScheduleActionKind>(
    normalizeKind(existing?.actionKind)
  );
  const [workflowId, setWorkflowId] = useState<string>(
    existing?.workflowId || workflows[0]?.id || ""
  );
  const [agentId, setAgentId] = useState<string>(existing?.agentId || agents[0]?.id || "");
  const [instructionText, setInstructionText] = useState<string>(
    existing?.instructionText || ""
  );
  const [taskTitle, setTaskTitle] = useState<string>(existing?.taskTitle || "");
  const [taskProjectId, setTaskProjectId] = useState<string>(
    existing?.taskProjectId || workspaces[0]?.id || ""
  );
  const [missPolicy, setMissPolicy] = useState<ScheduleMissPolicy>(
    existing?.missPolicy || "skip_and_notify"
  );

  useEffect(() => {
    setNlText("");
    setCycle(existing?.cycle || "weekly");
    setWeekdays(existing?.weekdays?.length ? existing.weekdays : [5]);
    setDayOfMonth(existing?.dayOfMonth || 1);
    setTime(existing?.time || "17:00");
    setActionKind(normalizeKind(existing?.actionKind));
    setWorkflowId(existing?.workflowId || workflows[0]?.id || "");
    setAgentId(existing?.agentId || agents[0]?.id || "");
    setInstructionText(existing?.instructionText || "");
    setTaskTitle(existing?.taskTitle || "");
    const matchedWs =
      existing?.taskProjectId ||
      workspaces.find((w) => w.name === existing?.taskProjectName)?.id ||
      workspaces[0]?.id ||
      "";
    setTaskProjectId(matchedWs);
    setMissPolicy(existing?.missPolicy || "skip_and_notify");
  }, [existing, workflows, agents, workspaces]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  const weekdaysShort = t("automation:schedules.drawer.weekdaysShort", {
    returnObjects: true,
  }) as string[];

  const nextRunText = useMemo(
    () => computeNextRunHumanEcho(cycle, weekdays, dayOfMonth, time),
    [cycle, weekdays, dayOfMonth, time]
  );

  const toggleWeekday = (dayNum: number) => {
    setWeekdays((prev) => {
      if (prev.includes(dayNum)) {
        return prev.length > 1 ? prev.filter((d) => d !== dayNum) : prev;
      }
      return [...prev, dayNum].sort((a, b) => a - b);
    });
  };

  const handleApplyNl = (e: React.FormEvent) => {
    e.preventDefault();
    const parsed = parseNaturalSchedule(nlText, workflows);
    if (!parsed) return;
    if (parsed.cycle) setCycle(parsed.cycle);
    if (parsed.weekdays) setWeekdays(parsed.weekdays);
    if (parsed.dayOfMonth) setDayOfMonth(parsed.dayOfMonth);
    if (parsed.time) setTime(parsed.time);
    if (parsed.actionKind) setActionKind(normalizeKind(parsed.actionKind));
    if (parsed.workflowId) setWorkflowId(parsed.workflowId);
    if (parsed.instructionText) setInstructionText(parsed.instructionText);
    if (parsed.taskTitle) setTaskTitle(parsed.taskTitle);
    setNlText("");
    toast(t("automation:toasts.nlParsedSchedule"));
  };

  const isAgentKind =
    actionKind === "agent_instruction" || actionKind === "chief_instruction";
  const canSave =
    actionKind === "workflow"
      ? Boolean(workflowId)
      : isAgentKind
        ? instructionText.trim().length > 0 && (agents.length === 0 || Boolean(agentId))
        : taskTitle.trim().length > 0;

  const handleSave = () => {
    if (!canSave) return;
    const wf = workflows.find((w) => w.id === workflowId);
    const chosenAgent = agents.find((a) => a.id === agentId);
    const chosenWorkspace = workspaces.find((w) => w.id === taskProjectId);
    saveScheduleRule({
      id: existing?.id,
      cycle,
      weekdays,
      dayOfMonth,
      time,
      timezone: existing?.timezone || localTimezone,
      actionKind: isAgentKind ? "agent_instruction" : actionKind,
      workflowId: actionKind === "workflow" ? workflowId : undefined,
      workflowName: actionKind === "workflow" ? wf?.name : undefined,
      agentId: isAgentKind ? agentId || undefined : undefined,
      agentName: isAgentKind ? chosenAgent?.name || existing?.agentName : undefined,
      instructionText: isAgentKind ? instructionText : undefined,
      taskTitle: actionKind === "create_task" ? taskTitle : undefined,
      taskProjectId: actionKind === "create_task" ? chosenWorkspace?.id || undefined : undefined,
      taskProjectName:
        actionKind === "create_task"
          ? chosenWorkspace?.name || existing?.taskProjectName || undefined
          : undefined,
      missPolicy,
    });
  };

  return (
    <aside className="auto-sched-drawer" aria-label={t("automation:schedules.drawer.createTitle")}>
      <header className="auto-sched-drawer-head">
        <h2>
          {existing
            ? t("automation:schedules.drawer.editTitle")
            : t("automation:schedules.drawer.createTitle")}
        </h2>
        <button
          type="button"
          className="auto-icon-btn"
          aria-label={t("common:actions.close")}
          onClick={onClose}
        >
          <CloseXIcon size={15} />
        </button>
      </header>

      <div className="auto-sched-drawer-body">
        <form className="auto-drawer-nl-box" onSubmit={handleApplyNl}>
          <input
            type="text"
            value={nlText}
            onChange={(e) => setNlText(e.target.value)}
            placeholder={t("automation:schedules.drawer.nlPlaceholder")}
          />
        </form>

        {/* Section 1: When (Zero Cron) */}
        <section className="auto-drawer-section">
          <span className="auto-field-label">{t("automation:schedules.drawer.whenLabel")}</span>
          <div className="auto-cycle-grid">
            {(["daily", "weekdays", "weekly", "monthly"] as ScheduleCycle[]).map((c) => (
              <button
                key={c}
                type="button"
                className={`auto-cycle-btn ${cycle === c ? "active" : ""}`}
                onClick={() => setCycle(c)}
              >
                {t(`automation:schedules.drawer.cycles.${c}` as never)}
              </button>
            ))}
          </div>

          <div className="auto-time-row">
            {cycle === "weekly" ? (
              <div className="auto-weekday-circles">
                {weekdaysShort.map((label, idx) => {
                  const num = idx + 1;
                  const active = weekdays.includes(num);
                  return (
                    <button
                      key={num}
                      type="button"
                      className={`auto-day-circle ${active ? "active" : ""}`}
                      onClick={() => toggleWeekday(num)}
                    >
                      {label}
                    </button>
                  );
                })}
              </div>
            ) : cycle === "monthly" ? (
              <label className="auto-month-day-select">
                <span>{t("automation:schedules.drawer.dayOfMonthLabel", { day: dayOfMonth })}</span>
                <select
                  value={dayOfMonth}
                  onChange={(e) => setDayOfMonth(Number(e.target.value))}
                >
                  {Array.from({ length: 28 }, (_, i) => i + 1).map((d) => (
                    <option key={d} value={d}>
                      {d} 日
                    </option>
                  ))}
                </select>
              </label>
            ) : (
              <span className="auto-time-cycle-hint">
                {t(`automation:schedules.drawer.cycles.${cycle}` as never)}
              </span>
            )}

            <label className="auto-time-input-pill">
              <ClockIcon size={13} />
              <input
                type="time"
                value={time}
                onChange={(e) => setTime(e.target.value)}
              />
            </label>
          </div>

          <div className="auto-next-run-echo">
            {t("automation:schedules.drawer.nextRunEcho", { text: nextRunText })}
          </div>
        </section>

        <div className="auto-inspector-divider" />

        {/* Section 2: Action (3-way plain choice) */}
        <section className="auto-drawer-section">
          <span className="auto-field-label">{t("automation:schedules.drawer.whatLabel")}</span>
          <div className="auto-segmented">
            {(["workflow", "agent_instruction", "create_task"] as ScheduleActionKind[]).map(
              (kind) => (
                <button
                  key={kind}
                  type="button"
                  className={`auto-seg-btn ${
                    normalizeKind(actionKind) === kind ? "active" : ""
                  }`}
                  onClick={() => setActionKind(kind)}
                >
                  {t(`automation:schedules.drawer.actionTabs.${kind}` as never)}
                </button>
              )
            )}
          </div>

          {actionKind === "workflow" ? (
            <div className="auto-select-wrap">
              <FileTextIcon size={14} className="auto-select-ico" />
              <select
                className="auto-drawer-select"
                value={workflowId}
                onChange={(e) => setWorkflowId(e.target.value)}
              >
                {workflows.map((wf) => (
                  <option key={wf.id} value={wf.id}>
                    {wf.name}
                  </option>
                ))}
              </select>
            </div>
          ) : isAgentKind ? (
            <div className="auto-drawer-task-fields">
              <select
                className="auto-inspector-select"
                value={agentId}
                onChange={(e) => setAgentId(e.target.value)}
              >
                <option value="">{t("automation:schedules.drawer.agentSelectPlaceholder")}</option>
                {agents.map((ag) => (
                  <option key={ag.id} value={ag.id}>
                    {ag.name}
                  </option>
                ))}
              </select>
              {existing?.needsTargetRebind && (
                <p className="auto-inspector-hint">
                  {t("automation:schedules.drawer.agentRebindHint")}
                </p>
              )}
              <textarea
                className="auto-soft-textarea"
                rows={3}
                value={instructionText}
                onChange={(e) => setInstructionText(e.target.value)}
                placeholder={t("automation:schedules.drawer.instructionPlaceholder")}
              />
            </div>
          ) : (
            <div className="auto-drawer-task-fields">
              <input
                type="text"
                className="auto-soft-input"
                value={taskTitle}
                onChange={(e) => setTaskTitle(e.target.value)}
                placeholder={t("automation:schedules.drawer.taskTitlePlaceholder")}
              />
              <select
                className="auto-inspector-select"
                value={taskProjectId}
                onChange={(e) => setTaskProjectId(e.target.value)}
              >
                <option value="">
                  {t("automation:schedules.drawer.projectSelectPlaceholder")}
                </option>
                {workspaces.map((ws) => (
                  <option key={ws.id} value={ws.id}>
                    {ws.name}
                  </option>
                ))}
              </select>
            </div>
          )}
        </section>

        <div className="auto-inspector-divider" />

        {/* Section 3: Delivery & Sleep Miss Policy */}
        <section className="auto-kv-list">
          <div className="auto-kv-row">
            <span className="auto-kv-label">{t("automation:schedules.drawer.deliveryLabel")}</span>
            <div className="auto-kv-val">
              <strong>{t("automation:schedules.drawer.deliveryValue")}</strong>
              <span>{t("automation:schedules.drawer.deliverySub")}</span>
            </div>
          </div>

          <button
            type="button"
            className="auto-kv-row is-clickable"
            onClick={() =>
              setMissPolicy((prev) =>
                prev === "skip_and_notify" ? "catch_up_once" : "skip_and_notify"
              )
            }
          >
            <span className="auto-kv-label">{t("automation:schedules.drawer.missPolicyLabel")}</span>
            <div className="auto-kv-val">
              <strong>
                {missPolicy === "skip_and_notify"
                  ? t("automation:schedules.drawer.missSkipTitle")
                  : t("automation:schedules.drawer.missCatchUpTitle")}
              </strong>
              <span>
                {missPolicy === "skip_and_notify"
                  ? t("automation:schedules.drawer.missSkipSub")
                  : t("automation:schedules.drawer.missCatchUpSub")}
              </span>
            </div>
            <ChevronRightIcon size={12} className="auto-kv-chevron" />
          </button>
        </section>

        {existing && (
          <div className="auto-inspector-danger-foot">
            <button
              type="button"
              className="apps-link-btn is-danger"
              onClick={() => deleteScheduleRule(existing.id)}
            >
              {t("automation:schedules.drawer.deleteRule")}
            </button>
          </div>
        )}
      </div>

      <footer className="auto-sched-drawer-foot">
        <button type="button" className="btn" onClick={onClose}>
          {t("common:actions.cancel")}
        </button>
        <button
          type="button"
          className="btn btn-primary"
          disabled={!canSave}
          onClick={handleSave}
        >
          {existing
            ? t("automation:schedules.drawer.saveChanges")
            : t("automation:schedules.drawer.saveAndEnable")}
        </button>
      </footer>
    </aside>
  );
};
