import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ProjectedTaskCard,
  TaskDynamicSpawnSpec,
} from "@/features/work/taskProjection";
import { useWorkArtifactInspector } from "@/features/work/useWorkArtifactInspector";
import { resolveArtifactViewer } from "@/features/work/viewers/registry";
import { WorkArtifactTree } from "@/features/work/WorkArtifactTree";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import type {
  Agent,
  ExecutionStep,
  WorkStage,
  WorkUnit,
} from "@/shared/types/domain";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { formatElapsedClock, formatTimestamp } from "@/shared/utils/formatters";

interface TaskObservabilityViewProps {
  card: ProjectedTaskCard;
  pendingDecisionCount: number;
  onBackToL1: (openDecisionSidebar?: boolean) => void;
  onPromoteDynamicSpawn: (spec: TaskDynamicSpawnSpec) => Promise<void>;
  promotingSpawnId: string | null;
}

type ObsCanvasMode = "graph" | "timeline";
type ObsInspectorTab = "trace" | "files" | "artifacts" | "handoff";

function formatShortProvider(provider?: string): string {
  const p = (provider || "").toLowerCase();
  if (!p) return "CLI";
  if (p.includes("claude")) return "CC";
  if (p.includes("codex")) return "Codex";
  if (p.includes("agy") || p.includes("antigravity") || p.includes("gemini")) return "AGY";
  if (p.includes("qoder")) return "Qoder";
  if (p.includes("acp")) return "ACP";
  if (p.includes("local") || p.includes("ollama")) return "Local";
  return provider!.slice(0, 8);
}

function formatClockMs(ms: number): string {
  if (!ms || !Number.isFinite(ms)) return "";
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}:${String(d.getSeconds()).padStart(2, "0")}`;
}

/**
 * 01-D · Full-Page L2 Team Observability (1:1 Penpot `page-01-observability.mjs` alignment):
 * - 56px top bar with `‹ Task / Team`, round pill, pulsing running summary, outer decision alert pill, `协作图 | 时序` switch
 * - Left edge-to-edge architectural dot-grid canvas (`#F8F9FB` + `24px` `#D4DBE6` dots) with in-place expandable multi-unit
 *   sub-huddle containers (`#F3F7FD / #A8C2ED`), left-accented review gates, floating Legend & Zoom pills
 * - Right 488px synchronized trace inspector (`执行轨迹 / 改动文件 / 产物 / 交接`) + sticky intervention & pause/resume footer
 */
export const TaskObservabilityView: React.FC<TaskObservabilityViewProps> = ({
  card,
  pendingDecisionCount,
  onBackToL1,
  onPromoteDynamicSpawn,
  promotingSpawnId,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const agents = useAppStore((s) => s.agents);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const liveWorkProgress = useAppStore((s) => s.liveWorkProgress);
  const workUnitLogs = useAppStore((s) => s.workUnitLogs);
  const toast = useAppStore((s) => s.toast);

  const { order, meta } = card;
  const agentById = useMemo(() => new Map(agents.map((a) => [a.id, a])), [agents]);
  const leaseByAgentId = useMemo(
    () => new Map(borrowedLeases.map((l) => [l.agentId, l])),
    [borrowedLeases]
  );

  const allStageUnits = useMemo(
    () => order.stages.flatMap((st) => st.units.map((u) => ({ stage: st, unit: u }))),
    [order.stages]
  );

  const defaultSelectedUnitId = useMemo(() => {
    const running = allStageUnits.find(
      ({ unit }) =>
        unit.status === "running" ||
        unit.status === "preparing" ||
        unit.status === "verifying" ||
        liveWorkProgress[unit.id]?.status === "running"
    );
    return running?.unit.id || allStageUnits[0]?.unit.id || null;
  }, [allStageUnits, liveWorkProgress]);

  const [canvasMode, setCanvasMode] = useState<ObsCanvasMode>("graph");
  const [inspectorTab, setInspectorTab] = useState<ObsInspectorTab>("trace");
  const [selectedUnitId, setSelectedUnitId] = useState<string | null>(defaultSelectedUnitId);
  const [collapsedStageIds, setCollapsedStageIds] = useState<Record<string, boolean>>({});
  const [zoomPct, setZoomPct] = useState(100);
  const [nudgeOpen, setNudgeOpen] = useState(false);
  const [nudgeText, setNudgeText] = useState("");
  const [busyAction, setBusyAction] = useState(false);

  useEscapeKey(!nudgeOpen, () => onBackToL1(false));

  useEffect(() => {
    if (selectedUnitId && allStageUnits.some((x) => x.unit.id === selectedUnitId)) return;
    setSelectedUnitId(defaultSelectedUnitId);
  }, [allStageUnits, selectedUnitId, defaultSelectedUnitId]);

  const selectedEntry = useMemo(
    () =>
      allStageUnits.find((x) => x.unit.id === selectedUnitId) ||
      allStageUnits[0] ||
      null,
    [allStageUnits, selectedUnitId]
  );

  const activeStage: WorkStage | null = selectedEntry?.stage || null;
  const activeUnit: WorkUnit | null = selectedEntry?.unit || null;
  const activeAgent: Agent | null = activeUnit
    ? agentById.get(activeUnit.agent_id) || null
    : null;
  const activeLease = activeUnit ? leaseByAgentId.get(activeUnit.agent_id) || null : null;

  const matchedSpawnSpec = useMemo(() => {
    if (!activeUnit || !meta?.dynamicSpawns?.length) return null;
    return (
      meta.dynamicSpawns.find(
        (sp) =>
          sp.name === activeUnit.title ||
          (activeUnit.brief_override && activeUnit.brief_override.includes(sp.name))
      ) || null
    );
  }, [activeUnit, meta?.dynamicSpawns]);

  const {
    selectedCheckpointId,
    displayedArtifacts,
    selectedArtifactPath,
    setSelectedArtifactPath,
    preview,
    loadingPreview,
  } = useWorkArtifactInspector(order.id, activeUnit);

  const ViewerPlugin = preview ? resolveArtifactViewer(preview.artifact_kind) : null;

  const effectiveUnitStatus = (unit: WorkUnit): string => {
    const live = liveWorkProgress[unit.id]?.status;
    if (
      order.status === "running" &&
      live &&
      (live === "preparing" || live === "running" || live === "verifying")
    ) {
      return live;
    }
    return unit.status;
  };

  const runningUnitsCount = useMemo(
    () =>
      allStageUnits.filter(({ unit }) => {
        const st = effectiveUnitStatus(unit);
        return st === "running" || st === "preparing" || st === "verifying";
      }).length,
    [allStageUnits, liveWorkProgress, order.status]
  );

  const expandedGroupsCount = useMemo(
    () =>
      order.stages.filter((st) => st.units.length > 1 && !collapsedStageIds[st.id]).length,
    [order.stages, collapsedStageIds]
  );

  const activeUnitSteps = useMemo((): ExecutionStep[] => {
    if (!activeUnit) return [];
    const live = liveWorkProgress[activeUnit.id];
    const saved = workUnitLogs[activeUnit.id];
    const persisted = Array.isArray(activeUnit.activity_steps) ? activeUnit.activity_steps : [];
    const liveSteps = live?.steps || saved?.steps || [];
    if (persisted.length === 0) return liveSteps;
    const map = new Map<string, ExecutionStep>();
    for (const s of persisted) map.set(s.id, s);
    for (const s of liveSteps) map.set(s.id, s);
    return Array.from(map.values());
  }, [activeUnit, liveWorkProgress, workUnitLogs]);

  const activeUnitLive = activeUnit
    ? liveWorkProgress[activeUnit.id] || workUnitLogs[activeUnit.id]
    : undefined;

  const activeUnitDoneSteps = activeUnitSteps.filter((s) => s.status === "done").length;
  const activeUnitPct =
    activeUnit?.status === "completed" || activeUnit?.status === "delivered"
      ? 100
      : activeUnitSteps.length > 0
        ? Math.min(95, Math.round((activeUnitDoneSteps / activeUnitSteps.length) * 100))
        : effectiveUnitStatus(activeUnit || ({} as WorkUnit)) === "running"
          ? 25
          : 0;

  const activeUnitBaseCwd = activeUnit
    ? order.status === "delivered" || order.status === "cancelled"
      ? activeUnit.target_cwd
      : activeUnit.sandbox_path || activeUnit.target_cwd
    : "";

  const handleTogglePauseResume = async () => {
    setBusyAction(true);
    try {
      if (order.status === "running") {
        await ipc.stopWorkOrder(order.id);
        toast(t("work:detail.stoppedToast"));
      } else {
        await ipc.approveWorkOrder(order.id);
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleSendNudge = async () => {
    if (!nudgeText.trim()) return;
    setBusyAction(true);
    try {
      await ipc.reworkWorkOrder(order.id, {
        feedback: nudgeText.trim(),
        target_unit_ids: activeUnit ? [activeUnit.id] : [],
      });
      toast(t("work:detail.reworkSentToast"));
      setNudgeText("");
      setNudgeOpen(false);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handoffEntries = useMemo(() => {
    const out: Array<{ id: string; title: string; badge: string; body: string }> = [];
    if (activeUnit?.summary?.trim()) {
      out.push({
        id: "unit-summary",
        title: activeAgent?.name || activeUnit.title,
        badge: t("work:obs.handoffUnitTag"),
        body: activeUnit.summary.trim(),
      });
    }
    if (activeStage?.join_summary?.trim()) {
      out.push({
        id: "stage-join",
        title: activeStage.title,
        badge: t("work:obs.handoffStageTag"),
        body: activeStage.join_summary.trim(),
      });
    }
    for (const rev of activeStage?.reviews || []) {
      out.push({
        id: `rev-${rev.id}`,
        title: rev.reviewer_name,
        badge: rev.verdict,
        body: rev.summary,
      });
    }
    if (order.parent_summary?.trim()) {
      out.push({
        id: "parent-summary",
        title: t("work:obs.handoffParentTitle"),
        badge: t("work:obs.handoffParentTag"),
        body: order.parent_summary.trim(),
      });
    }
    return out;
  }, [activeUnit, activeAgent, activeStage, order.parent_summary, t]);

  const roundNum = Math.max(1, (order.rework_count || 0) + 1);

  return (
    <div className="obs-stage one-view-enter">
      {/* 1. Clean 56px Top Header Bar (Penpot 01-D) */}
      <header className="obs-topbar" data-tauri-drag-region>
        <div className="obs-topbar-left">
          <button
            type="button"
            className="obs-back-link"
            onClick={() => onBackToL1(false)}
          >
            {order.title}
          </button>
          <span className="obs-crumb-sep" aria-hidden="true">/</span>
          <h1 className="obs-team-title">{t("work:taskRoom.laneTeamName")}</h1>
          <span className="obs-round-pill">
            {t("work:obs.roundBadge", { round: roundNum })}
          </span>
          <span className="obs-head-vsep" aria-hidden="true" />
          <span className={`obs-live-dot ${runningUnitsCount > 0 ? "is-pulsing" : "is-idle"}`} />
          <span className="obs-live-summary">
            {t("work:obs.runningSummary", {
              running: runningUnitsCount,
              groups: expandedGroupsCount,
              total: allStageUnits.length,
            })}
          </span>
        </div>

        <div className="obs-topbar-right">
          {pendingDecisionCount > 0 && (
            <button
              type="button"
              className="obs-outer-alert-pill"
              onClick={() => onBackToL1(true)}
            >
              <span className="tr-node-dot is-amber" aria-hidden="true" />
              <span>{t("work:obs.outerDecisionPill", { count: pendingDecisionCount })}</span>
            </button>
          )}

          <div className="obs-seg-switch" role="tablist" aria-label={t("work:obs.viewModeLabel")}>
            <button
              type="button"
              role="tab"
              aria-selected={canvasMode === "graph"}
              className={`obs-seg-btn ${canvasMode === "graph" ? "active" : ""}`}
              onClick={() => setCanvasMode("graph")}
            >
              {t("work:obs.modeGraph")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={canvasMode === "timeline"}
              className={`obs-seg-btn ${canvasMode === "timeline" ? "active" : ""}`}
              onClick={() => setCanvasMode("timeline")}
            >
              {t("work:obs.modeTimeline")}
            </button>
          </div>
        </div>
      </header>

      {/* 2. Main Split: Edge-to-Edge Dot-Grid Canvas + 488px Trace Inspector */}
      <div className="obs-body">
        <section className="obs-canvas-pane">
          {canvasMode === "graph" ? (
            <div className="obs-canvas-scroll">
              <div
                className="obs-graph-inner"
                style={{ transform: `scale(${zoomPct / 100})` }}
              >
                {/* Upstream summary pill */}
                <div className="obs-upstream-pill">
                  <span className="tr-check-dot is-sm" aria-hidden="true">✓</span>
                  <span>
                    {t("work:obs.upstreamSummaryPill", {
                      done: card.completedStages,
                      total: Math.max(1, card.totalStages),
                    })}
                  </span>
                </div>

                {order.stages.map((stage, stIdx) => {
                  const isMulti = stage.units.length > 1;
                  const isCollapsed = Boolean(collapsedStageIds[stage.id]);
                  const isReview = stage.stage_kind === "review";
                  const stageActive = stage.units.some((u) => {
                    const st = effectiveUnitStatus(u);
                    return st === "running" || st === "preparing" || st === "verifying";
                  });

                  return (
                    <div key={stage.id} className="obs-stage-layer">
                      {/* Vertical connector from previous stage */}
                      <div className={`obs-vert-connector ${stageActive ? "is-active" : ""}`}>
                        <span className="obs-vert-line" />
                        <span className="obs-vert-arrow" />
                      </div>

                      {isMulti ? (
                        /* HERO: In-Place Expandable Sub-Huddle Container (#F3F7FD / #A8C2ED / r=14px) */
                        <div className={`obs-subhuddle-box ${stageActive ? "is-active" : ""}`}>
                          <div className="obs-subhuddle-head">
                            <div className="obs-subhuddle-head-left">
                              <span className="obs-stack-ico" aria-hidden="true">▤</span>
                              <span className="obs-subhuddle-name">{stage.title}</span>
                              <span className="obs-subhuddle-cnt">
                                {t("work:obs.subAgentsCount", { count: stage.units.length })}
                              </span>
                              <span className="obs-subhuddle-status">
                                {String(
                                  t(`work:status.${stage.status}` as never, {
                                    defaultValue: stage.status,
                                  } as never)
                                )}
                              </span>
                            </div>
                            <button
                              type="button"
                              className="obs-collapse-btn"
                              onClick={() =>
                                setCollapsedStageIds((prev) => ({
                                  ...prev,
                                  [stage.id]: !prev[stage.id],
                                }))
                              }
                            >
                              {isCollapsed ? t("work:obs.expandGroupBtn") : t("work:obs.collapseGroupBtn")}
                            </button>
                          </div>

                          {!isCollapsed && (
                            <>
                              <div className="obs-subhuddle-divider" />
                              {/* Lead Coordinator Card inside group */}
                              <div className="obs-sub-lead-card">
                                <div className="obs-node-top">
                                  <span
                                    className={`obs-status-ring is-${
                                      stageActive
                                        ? "active"
                                        : stage.status === "completed"
                                          ? "done"
                                          : "wait"
                                    }`}
                                  />
                                  <span className="obs-node-name">{stage.title}</span>
                                  <span className="obs-node-right-stat">
                                    {stage.units.filter(
                                      (u) => u.status === "completed" || u.status === "delivered"
                                    ).length}
                                    /{stage.units.length}
                                  </span>
                                </div>
                                <div className="obs-node-desc">
                                  {stage.join_summary?.trim() ||
                                    t("work:obs.parallelCoordinatorHint", {
                                      count: stage.units.length,
                                    })}
                                </div>
                              </div>

                              {/* Fan-out bus lines */}
                              <div className="obs-fanout-bus" aria-hidden="true" />

                              {/* Parallel Sub-Agent Mini-Cards */}
                              <div className="obs-sub-grid">
                                {stage.units.map((unit) => {
                                  const ag = agentById.get(unit.agent_id);
                                  const eff = effectiveUnitStatus(unit);
                                  const isSel = activeUnit?.id === unit.id;
                                  const isDone = eff === "completed" || eff === "delivered";
                                  const isAct =
                                    eff === "running" || eff === "preparing" || eff === "verifying";
                                  const isWait = !isDone && !isAct && eff !== "failed";
                                  const stepCnt = unit.activity_steps?.length || 0;
                                  const doneCnt = (unit.activity_steps || []).filter(
                                    (s) => s.status === "done"
                                  ).length;
                                  const pct = isDone
                                    ? 100
                                    : stepCnt > 0
                                      ? Math.min(95, Math.round((doneCnt / stepCnt) * 100))
                                      : isAct
                                        ? 40
                                        : 0;
                                  const lease = leaseByAgentId.get(unit.agent_id);
                                  const isSpawn = Boolean(
                                    meta?.dynamicSpawns?.some((sp) => sp.name === unit.title)
                                  );

                                  return (
                                    <button
                                      key={unit.id}
                                      type="button"
                                      className={`obs-sub-card ${isSel ? "is-selected" : ""} ${
                                        isWait ? "is-wait" : ""
                                      }`}
                                      onClick={() => setSelectedUnitId(unit.id)}
                                    >
                                      <div className="obs-sub-card-top">
                                        {isDone ? (
                                          <span className="tr-check-dot is-sm">✓</span>
                                        ) : isAct ? (
                                          <span className="obs-live-dot is-pulsing is-sm" />
                                        ) : (
                                          <span className="obs-hollow-dot" />
                                        )}
                                        <span className="obs-sub-card-name">
                                          {ag?.name || unit.title}
                                        </span>
                                      </div>

                                      <div className="obs-sub-card-desc">
                                        {liveWorkProgress[unit.id]?.activity ||
                                          unit.summary?.trim() ||
                                          unit.title}
                                      </div>

                                      <div className="obs-sub-card-tags">
                                        <span className="obs-cli-pill">
                                          {formatShortProvider(ag?.provider)}
                                        </span>
                                        {lease && (
                                          <span
                                            className={`obs-mode-pill ${
                                              lease.mode === "full" ? "is-full" : "is-clone"
                                            }`}
                                          >
                                            {lease.mode === "full"
                                              ? t("work:createV2.borrowFullTag")
                                              : t("work:createV2.borrowCloneTag")}
                                          </span>
                                        )}
                                        {isSpawn && (
                                          <span className="obs-mode-pill is-spawn">
                                            {t("work:createV2.dynamicSpawnShortTag")}
                                          </span>
                                        )}
                                      </div>

                                      {isAct ? (
                                        <div className="obs-sub-card-prog">
                                          <div className="tr-progress-track is-blue">
                                            <div
                                              className="tr-progress-fill is-blue"
                                              style={{ width: `${Math.max(18, pct)}%` }}
                                            />
                                          </div>
                                          <span>{pct}%</span>
                                        </div>
                                      ) : isDone ? (
                                        <span className="obs-sub-done-pill">
                                          {t("work:status.completed")}
                                        </span>
                                      ) : (
                                        <span className="obs-sub-wait-lbl">
                                          {String(
                                            t(`work:status.${eff}` as never, {
                                              defaultValue: eff,
                                            } as never)
                                          )}
                                        </span>
                                      )}
                                    </button>
                                  );
                                })}
                              </div>
                            </>
                          )}
                        </div>
                      ) : (
                        /* Single-Unit Stage Card OR Amber Left-Accented Review Gate */
                        stage.units.map((unit) => {
                          const ag = agentById.get(unit.agent_id);
                          const eff = effectiveUnitStatus(unit);
                          const isSel = activeUnit?.id === unit.id;
                          const isDone = eff === "completed" || eff === "delivered";
                          const isAct =
                            eff === "running" || eff === "preparing" || eff === "verifying";
                          const isWait = eff === "pending";
                          const lease = leaseByAgentId.get(unit.agent_id);
                          const isSpawn = Boolean(
                            meta?.dynamicSpawns?.some((sp) => sp.name === unit.title)
                          );

                          return (
                            <button
                              key={unit.id}
                              type="button"
                              className={`obs-single-card ${isReview ? "is-review-gate" : ""} ${
                                isSel ? "is-selected" : ""
                              } ${isWait && !isReview ? "is-wait" : ""}`}
                              onClick={() => setSelectedUnitId(unit.id)}
                            >
                              <div className="obs-node-top">
                                {isReview ? (
                                  <span className="obs-diamond-badge" aria-hidden="true">◆</span>
                                ) : isDone ? (
                                  <span className="tr-check-dot is-sm">✓</span>
                                ) : isAct ? (
                                  <span className="obs-live-dot is-pulsing is-sm" />
                                ) : (
                                  <span className="obs-hollow-dot" />
                                )}
                                <span className="obs-node-name">
                                  {stage.title}
                                  {ag ? ` · ${ag.name}` : ""}
                                </span>
                                <span className="obs-cli-pill">
                                  {formatShortProvider(ag?.provider)}
                                </span>
                                {lease && (
                                  <span
                                    className={`obs-mode-pill ${
                                      lease.mode === "full" ? "is-full" : "is-clone"
                                    }`}
                                  >
                                    {lease.mode === "full"
                                      ? t("work:createV2.borrowFullTag")
                                      : t("work:createV2.borrowCloneTag")}
                                  </span>
                                )}
                                {isSpawn && (
                                  <span className="obs-mode-pill is-spawn">
                                    {t("work:createV2.dynamicSpawnShortTag")}
                                  </span>
                                )}
                                <span className="obs-node-right-stat">
                                  {isReview ? (
                                    <span className="tr-mini-pill is-amber">
                                      {String(
                                        t(`work:status.${eff}` as never, {
                                          defaultValue: eff,
                                        } as never)
                                      )}
                                    </span>
                                  ) : (
                                    `${unit.latest_artifacts.length} ${t("work:obs.filesShort")}`
                                  )}
                                </span>
                              </div>
                              <div className="obs-node-desc">
                                {liveWorkProgress[unit.id]?.activity ||
                                  unit.summary?.trim() ||
                                  stage.reviews[0]?.summary ||
                                  unit.title}
                              </div>
                              {isReview && order.rework_count > 0 && stIdx > 0 && (
                                <div className="obs-rework-pill-inline">
                                  {t("work:obs.reworkRoundPill", { round: order.rework_count })}
                                </div>
                              )}
                            </button>
                          );
                        })
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          ) : (
            /* Chronological Timeline Mode (`时序`) */
            <div className="obs-timeline-scroll">
              <div className="obs-timeline-list">
                {order.stages.map((st, sIdx) => (
                  <div key={st.id} className="obs-tl-stage-block">
                    <div className="obs-tl-stage-head">
                      <span className="obs-tl-stage-num">{sIdx + 1}</span>
                      <span className="obs-tl-stage-title">{st.title}</span>
                      <span className="obs-tl-stage-status">
                        {String(t(`work:status.${st.status}` as never, { defaultValue: st.status } as never))}
                      </span>
                    </div>
                    {st.units.map((u) => {
                      const ag = agentById.get(u.agent_id);
                      const eff = effectiveUnitStatus(u);
                      const isSel = activeUnit?.id === u.id;
                      const steps = u.activity_steps || [];
                      const spanMs =
                        steps.length > 0
                          ? Math.max(
                              0,
                              (steps[steps.length - 1].finished_at_ms || Date.now()) -
                                (steps[0].started_at_ms || Date.now())
                            )
                          : 0;
                      return (
                        <button
                          key={u.id}
                          type="button"
                          className={`obs-tl-unit-row ${isSel ? "is-selected" : ""}`}
                          onClick={() => setSelectedUnitId(u.id)}
                        >
                          <div className="obs-tl-unit-left">
                            <span className="obs-tl-unit-name">{ag?.name || u.title}</span>
                            <span className="obs-cli-pill">{formatShortProvider(ag?.provider)}</span>
                          </div>
                          <div className="obs-tl-bar-wrap">
                            <div
                              className={`obs-tl-bar is-${eff}`}
                              style={{
                                width:
                                  eff === "completed" || eff === "delivered"
                                    ? "100%"
                                    : eff === "running"
                                      ? "62%"
                                      : "18%",
                              }}
                            />
                          </div>
                          <span className="obs-tl-unit-dur">
                            {spanMs >= 1000 ? formatElapsedClock(spanMs) : `${steps.length} ${t("work:obs.stepsShort")}`}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* Floating Bottom-Left Legend & Bottom-Right Zoom Pills (Penpot 01-D) */}
          {canvasMode === "graph" && (
            <>
              <div className="obs-floating-legend">
                <span className="obs-leg-item">
                  <span className="obs-hollow-dot" />
                  <span>{t("work:obs.legendQueued")}</span>
                </span>
                <span className="obs-leg-item">
                  <span className="obs-leg-run-dot" />
                  <span>{t("work:obs.legendRunning")}</span>
                </span>
                <span className="obs-leg-item">
                  <span className="tr-check-dot is-xs">✓</span>
                  <span>{t("work:obs.legendDone")}</span>
                </span>
                <span className="obs-leg-item">
                  <span className="obs-leg-diamond" />
                  <span>{t("work:obs.legendReview")}</span>
                </span>
                <span className="obs-head-vsep" />
                <span className="obs-leg-item">
                  <span className="obs-leg-group-box" />
                  <span>{t("work:obs.legendSubHuddle")}</span>
                </span>
              </div>

              <div className="obs-floating-zoom">
                <button
                  type="button"
                  className="obs-zoom-btn"
                  aria-label="Zoom out"
                  onClick={() => setZoomPct((z) => Math.max(60, z - 10))}
                >
                  -
                </button>
                <span className="obs-zoom-val">{zoomPct}%</span>
                <button
                  type="button"
                  className="obs-zoom-btn"
                  aria-label="Zoom in"
                  onClick={() => setZoomPct((z) => Math.min(140, z + 10))}
                >
                  +
                </button>
                <span className="obs-head-vsep" />
                <button
                  type="button"
                  className="obs-zoom-fit-btn"
                  onClick={() => setZoomPct(100)}
                >
                  {t("work:obs.zoomFitBtn")}
                </button>
              </div>
            </>
          )}
        </section>

        {/* 3. Right 488px Synchronized Trace Inspector (Penpot 01-D exact width & layout) */}
        <aside className="obs-inspector">
          {activeUnit ? (
            <>
              <div className="obs-insp-head">
                <div className="obs-insp-crumb-row">
                  <span className="obs-insp-crumb">
                    {activeStage?.title} › {activeAgent?.name || activeUnit.title}
                  </span>
                  <span className="obs-insp-telemetry">
                    {t("work:obs.stepsTelemetry", { count: activeUnitSteps.length })}
                  </span>
                </div>

                <div className="obs-insp-title-row">
                  <div className="obs-insp-title-left">
                    <h2>{activeAgent?.name || activeUnit.title}</h2>
                    <span
                      className={`obs-insp-status-pill is-${effectiveUnitStatus(activeUnit)}`}
                    >
                      {String(
                        t(`work:status.${effectiveUnitStatus(activeUnit)}` as never, {
                          defaultValue: effectiveUnitStatus(activeUnit),
                        } as never)
                      )}
                    </span>
                  </div>
                  <span className="obs-insp-pct">{activeUnitPct}%</span>
                </div>

                {/* Quiet Runtime & Mode Line */}
                <div className="obs-insp-runtime-row">
                  <span className="obs-cli-pill is-strong">
                    {formatShortProvider(activeAgent?.provider)}
                  </span>
                  {activeLease ? (
                    <span
                      className={`obs-mode-pill ${
                        activeLease.mode === "full" ? "is-full" : "is-clone"
                      }`}
                    >
                      {activeLease.mode === "full"
                        ? t("work:obs.borrowFullFullLabel")
                        : t("work:obs.borrowCloneFullLabel")}
                    </span>
                  ) : matchedSpawnSpec ? (
                    <span className="obs-mode-pill is-spawn">
                      {t("work:createV2.dynamicSpawnBadge")}
                    </span>
                  ) : (
                    <span className="obs-mode-pill is-local">
                      {t("work:obs.localExecBadge")}
                    </span>
                  )}
                  <span className="obs-insp-device-hint">
                    {activeLease
                      ? t("work:obs.remoteOwnerHint", { owner: activeLease.sourceMemberName })
                      : t("work:obs.localDeviceHint")}
                  </span>
                  {matchedSpawnSpec && !matchedSpawnSpec.promotedAgentId && (
                    <button
                      type="button"
                      className="tr-spawn-promote-btn is-sm"
                      disabled={promotingSpawnId === matchedSpawnSpec.id}
                      onClick={() => void onPromoteDynamicSpawn(matchedSpawnSpec)}
                    >
                      {t("work:taskRoom.promoteDynamicSpawnBtn")}
                    </button>
                  )}
                </div>

                {/* Quick Member Switcher Card (when active stage has multiple parallel units) */}
                {activeStage && activeStage.units.length > 1 && (
                  <div className="obs-switcher-card">
                    <div className="obs-switcher-head">
                      <span>{t("work:obs.switcherLabel", { stage: activeStage.title })}</span>
                    </div>
                    <div className="obs-switcher-pills">
                      {activeStage.units.map((u) => {
                        const ag = agentById.get(u.agent_id);
                        const eff = effectiveUnitStatus(u);
                        const isSel = u.id === activeUnit.id;
                        return (
                          <button
                            key={u.id}
                            type="button"
                            className={`obs-switcher-pill ${isSel ? "active" : ""}`}
                            onClick={() => setSelectedUnitId(u.id)}
                          >
                            {eff === "completed" || eff === "delivered" ? (
                              <span className="tr-check-dot is-xs">✓</span>
                            ) : eff === "running" || eff === "preparing" || eff === "verifying" ? (
                              <span className="obs-live-dot is-pulsing is-xs" />
                            ) : (
                              <span className="obs-hollow-dot is-xs" />
                            )}
                            <span>{ag?.name || u.title}</span>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {/* 4 Penpot Underline Tabs */}
                <div className="obs-insp-tabs" role="tablist">
                  {(
                    [
                      { id: "trace", label: t("work:obs.tabTrace") },
                      {
                        id: "files",
                        label: t("work:obs.tabFiles", { count: displayedArtifacts.length }),
                      },
                      {
                        id: "artifacts",
                        label: t("work:obs.tabArtifacts", { count: activeUnit.latest_artifacts.length }),
                      },
                      {
                        id: "handoff",
                        label: t("work:obs.tabHandoff", { count: handoffEntries.length }),
                      },
                    ] as const
                  ).map((tb) => (
                    <button
                      key={tb.id}
                      type="button"
                      role="tab"
                      aria-selected={inspectorTab === tb.id}
                      className={`obs-insp-tab ${inspectorTab === tb.id ? "active" : ""}`}
                      onClick={() => setInspectorTab(tb.id)}
                    >
                      {tb.label}
                    </button>
                  ))}
                </div>
              </div>

              {/* Scrollable Inspector Body */}
              <div className="obs-insp-body">
                {inspectorTab === "trace" ? (
                  <div className="obs-trace-timeline">
                    {activeUnitSteps.length === 0 && !activeUnitLive?.stream_text ? (
                      <div className="obs-insp-empty">{t("work:detail.liveNoActivityYet")}</div>
                    ) : (
                      activeUnitSteps.map((step) => {
                        const isErr = step.status === "error";
                        const isRun = step.status === "running";
                        const durMs =
                          step.finished_at_ms && step.started_at_ms
                            ? Math.max(0, step.finished_at_ms - step.started_at_ms)
                            : 0;
                        return (
                          <div
                            key={step.id}
                            className={`obs-trace-item ${isErr ? "is-error" : ""} ${
                              isRun ? "is-running" : ""
                            }`}
                          >
                            <div className="obs-trace-rail">
                              {isErr ? (
                                <span className="obs-trace-dot is-amber" />
                              ) : isRun ? (
                                <span className="obs-live-dot is-pulsing is-sm" />
                              ) : (
                                <span className="tr-check-dot is-sm">✓</span>
                              )}
                              <span className="obs-trace-line" />
                            </div>
                            <div className="obs-trace-content">
                              <div className="obs-trace-row-top">
                                <span className="obs-trace-title">{step.title}</span>
                                <span className="obs-trace-ts">
                                  {formatClockMs(step.started_at_ms)}
                                  {durMs >= 1000 ? ` · ${formatElapsedClock(durMs)}` : ""}
                                </span>
                              </div>
                              {(step.detail || step.file_path || step.command) && (
                                <div className="obs-trace-detail">
                                  {step.detail || step.command || step.file_path}
                                </div>
                              )}
                            </div>
                          </div>
                        );
                      })
                    )}

                    {activeUnitLive?.stream_text?.trim() && (
                      <div className="obs-trace-live-card">
                        <div className="obs-trace-row-top">
                          <span className="obs-trace-title">{t("work:detail.liveOutputTitle")}</span>
                          <span className="obs-live-pill-mini">{t("work:board.badgeRunning")}</span>
                        </div>
                        <div className="obs-trace-stream-box">
                          <MarkdownView
                            content={activeUnitLive.stream_text.slice(-3000)}
                            baseCwd={activeUnitBaseCwd}
                          />
                        </div>
                      </div>
                    )}
                  </div>
                ) : inspectorTab === "files" || inspectorTab === "artifacts" ? (
                  <div className="obs-artifacts-wrap">
                    {displayedArtifacts.length === 0 ? (
                      <div className="obs-insp-empty">{t("work:detail.noArtifacts")}</div>
                    ) : (
                      <>
                        <div className="obs-artifacts-tree-box">
                          <WorkArtifactTree
                            key={activeUnit.id}
                            artifacts={displayedArtifacts}
                            selectedPath={selectedArtifactPath}
                            onSelect={setSelectedArtifactPath}
                          />
                        </div>
                        <div className="obs-artifacts-preview-box">
                          {loadingPreview ? (
                            <div className="obs-insp-empty">{t("common:status.loading")}</div>
                          ) : preview && ViewerPlugin ? (
                            <ViewerPlugin.Component
                              key={`${preview.relative_path}:${selectedCheckpointId}`}
                              preview={preview}
                              baseCwd={activeUnitBaseCwd}
                              onOpenExternal={() =>
                                void ipc
                                  .openWorkExternally(
                                    order.id,
                                    activeUnit.id,
                                    preview.relative_path,
                                    "default"
                                  )
                                  .catch((e) => toast((e as Error).message))
                              }
                            />
                          ) : (
                            <div className="obs-insp-empty">{t("work:detail.selectArtifactHint")}</div>
                          )}
                        </div>
                      </>
                    )}
                  </div>
                ) : (
                  <div className="obs-handoff-list">
                    {handoffEntries.length === 0 ? (
                      <div className="obs-insp-empty">{t("work:obs.emptyHandoff")}</div>
                    ) : (
                      handoffEntries.map((item) => (
                        <div key={item.id} className="obs-handoff-card">
                          <div className="obs-handoff-head">
                            <span className="obs-handoff-title">{item.title}</span>
                            <span className="obs-cli-pill">{item.badge}</span>
                          </div>
                          <div className="obs-handoff-body">
                            <MarkdownView content={item.body} baseCwd={activeUnitBaseCwd} />
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                )}
              </div>

              {/* Sticky Footer Bar (h=68px, Penpot 01-D) */}
              <footer className="obs-insp-footer">
                {nudgeOpen ? (
                  <div className="obs-nudge-bar">
                    <input
                      type="text"
                      className="tr-qside-input is-sm"
                      autoFocus
                      value={nudgeText}
                      onChange={(e) => setNudgeText(e.target.value)}
                      placeholder={t("work:obs.nudgePlaceholder")}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") void handleSendNudge();
                        if (e.key === "Escape") setNudgeOpen(false);
                      }}
                    />
                    <button
                      type="button"
                      className="tr-btn-outline"
                      onClick={() => setNudgeOpen(false)}
                    >
                      {t("common:actions.cancel")}
                    </button>
                    <button
                      type="button"
                      className="tr-btn-obsidian"
                      disabled={busyAction || !nudgeText.trim()}
                      onClick={() => void handleSendNudge()}
                    >
                      {t("common:actions.send")}
                    </button>
                  </div>
                ) : (
                  <>
                    <div className="obs-foot-status">
                      <span
                        className={`obs-foot-dot ${
                          order.status === "running" ? "is-live" : "is-settled"
                        }`}
                      />
                      <span>
                        {order.status === "running"
                          ? t("work:obs.liveFollowingLabel")
                          : `${t("work:board.metaUpdated")} ${formatTimestamp(order.updated_at)}`}
                      </span>
                    </div>

                    <div className="obs-foot-actions">
                      <button
                        type="button"
                        className="obs-foot-btn is-outline"
                        disabled={
                          busyAction ||
                          order.status === "delivered" ||
                          order.status === "cancelled"
                        }
                        onClick={() => setNudgeOpen(true)}
                      >
                        {t("work:obs.nudgeBtn")}
                      </button>
                      <button
                        type="button"
                        className={`obs-foot-btn ${
                          order.status === "running" ? "is-danger-outline" : "is-outline"
                        }`}
                        disabled={
                          busyAction ||
                          order.status === "delivered" ||
                          order.status === "cancelled"
                        }
                        onClick={() => void handleTogglePauseResume()}
                      >
                        {order.status === "running"
                          ? t("work:obs.pauseBtn")
                          : t("work:card.resumeBtn")}
                      </button>
                    </div>
                  </>
                )}
              </footer>
            </>
          ) : (
            <div className="obs-insp-empty">{t("work:hub.selectHint")}</div>
          )}
        </aside>
      </div>
    </div>
  );
};
