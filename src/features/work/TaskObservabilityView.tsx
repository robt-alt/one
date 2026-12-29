import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  ObsDiamondGateBadge,
  ObsFanoutBusSvg,
  ObsProgressRing,
  ObsStackGlyph,
} from "@/features/work/ObsGraphPrimitives";
import {
  aggregateOrderTelemetry,
  computeUnitTelemetry,
  formatCompactChars,
  formatCompactDuration,
  formatCompactTokens,
  formatExactTokens,
  formatPct,
  formatTps,
  resolveUnitResponsibility,
  stepMatchesToolFilter,
  summarizeUnitTools,
  type ObsToolSummary,
  type ObsUnitTelemetry,
} from "@/features/work/obsTelemetry";
import { ObsTelemetryPanel } from "@/features/work/ObsTelemetryPanel";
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
  StepKind,
  WorkArtifact,
  WorkStage,
  WorkUnit,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { RightPanelToggleIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { formatFileSize, formatTimestamp } from "@/shared/utils/formatters";

interface TaskObservabilityViewProps {
  card: ProjectedTaskCard;
  pendingDecisionCount: number;
  onBackToL1: (openDecisionSidebar?: boolean) => void;
  onOpenL1Artifacts?: () => void;
  onPromoteDynamicSpawn: (spec: TaskDynamicSpawnSpec) => Promise<void>;
  promotingSpawnId: string | null;
  ephemeralAgents?: Agent[];
}

type ObsCanvasMode = "graph" | "timeline";
type ObsInspectorTab = "trace" | "io" | "files" | "artifacts" | "handoff";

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

function splitPathParts(relativePath: string): { fileName: string; dirName: string } {
  const norm = relativePath.replace(/\\/g, "/").replace(/^\.\//, "");
  const idx = norm.lastIndexOf("/");
  if (idx < 0) return { fileName: norm, dirName: "" };
  return { fileName: norm.slice(idx + 1), dirName: norm.slice(0, idx) };
}

function isDeliverableArtifact(art: WorkArtifact): boolean {
  return (
    art.artifact_kind === "markdown" ||
    art.artifact_kind === "image" ||
    art.artifact_kind === "binary" ||
    art.artifact_kind === "other"
  );
}

function stepKindI18nKey(kind: StepKind): string {
  switch (kind) {
    case "phase":
      return "work:obs.stepKindPhase";
    case "thinking":
      return "work:obs.stepKindThinking";
    case "read":
      return "work:obs.stepKindRead";
    case "search":
      return "work:obs.stepKindSearch";
    case "edit":
      return "work:obs.stepKindEdit";
    case "command":
      return "work:obs.stepKindCommand";
    case "mcp":
      return "work:obs.stepKindMcp";
    case "web":
      return "work:obs.stepKindWeb";
    default:
      return "work:obs.stepKindTool";
  }
}

/**
 * 01-D · Full-Page L2 Team Observability:
 * - Single 54px top header bar with order-level rolled-up duration, token/credit burn, and cache hit rate
 * - Left architectural dot-grid canvas (`#F8F9FB` + `24px` `#D4DBE6` dots) with scannable per-unit
 *   token / cache / duration / I/O metrics strips, orthogonal SVG fan-out buses, and proportional Gantt timeline
 * - Draggable split divider + collapsible Trace Inspector with 4-KPI telemetry card + expandable breakdown
 *   and dedicated `执行轨迹 / 输入输出 / 改动文件 / 产物 / 交接` tabs
 */
export const TaskObservabilityView: React.FC<TaskObservabilityViewProps> = ({
  card,
  pendingDecisionCount,
  onBackToL1,
  onOpenL1Artifacts,
  onPromoteDynamicSpawn,
  promotingSpawnId,
  ephemeralAgents = [],
}) => {
  const { t } = useTranslation(["work", "common"]);
  const agents = useAppStore((s) => s.agents);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const borrowedLeases = useAppStore((s) => s.borrowedLeases);
  const liveWorkProgress = useAppStore((s) => s.liveWorkProgress);
  const workUnitLogs = useAppStore((s) => s.workUnitLogs);
  const toast = useAppStore((s) => s.toast);

  const { order, meta } = card;
  const isFinished = order.status === "delivered" || order.status === "cancelled";

  const agentById = useMemo(() => {
    const map = new Map<string, Agent>();
    for (const a of agents) map.set(a.id, a);
    for (const ea of ephemeralAgents) map.set(ea.id, ea);
    return map;
  }, [agents, ephemeralAgents]);
  const leaseByAgentId = useMemo(
    () => new Map(borrowedLeases.map((l) => [l.agentId, l])),
    [borrowedLeases]
  );

  const linkedDocs = useMemo(() => {
    if (!order.source_doc_ids?.length) return [];
    return projectDocs.filter((d) => order.source_doc_ids.includes(d.id));
  }, [projectDocs, order.source_doc_ids]);

  const allStageUnits = useMemo(
    () => order.stages.flatMap((st) => st.units.map((u) => ({ stage: st, unit: u }))),
    [order.stages]
  );

  const hasMultiUnitStage = useMemo(
    () => order.stages.some((st) => st.units.length > 1),
    [order.stages]
  );

  // Lazily hydrate historical unit telemetry from local CLI session logs if not cached in sandbox_meta yet
  const hydratedRef = useRef<string | null>(null);
  useEffect(() => {
    if (hydratedRef.current === order.id) return;
    const needsBackfill = allStageUnits.some(({ unit }) => {
      const m = (unit.sandbox_meta || {}) as Record<string, unknown>;
      return Boolean(unit.provider_session_id?.trim()) && !m.usage && !m.usage_checked;
    });
    if (!needsBackfill) return;
    hydratedRef.current = order.id;
    void ipc
      .getWorkOrder(order.id)
      .then((fresh) => {
        if (!fresh) return;
        useAppStore.setState((s) => ({
          workOrders: s.workOrders.map((w) => (w.id === fresh.id ? fresh : w)),
        }));
      })
      .catch(() => {});
  }, [order.id, allStageUnits]);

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

  const getMergedUnitSteps = (unit: WorkUnit): ExecutionStep[] => {
    const live = liveWorkProgress[unit.id];
    const saved = workUnitLogs[unit.id];
    const persisted = Array.isArray(unit.activity_steps) ? unit.activity_steps : [];
    const liveSteps = live?.steps || saved?.steps || [];
    if (persisted.length === 0) return liveSteps;
    const map = new Map<string, ExecutionStep>();
    for (const s of persisted) map.set(s.id, s);
    for (const s of liveSteps) map.set(s.id, s);
    return Array.from(map.values());
  };

  // Precompute unified telemetry per unit + order-level rollup
  const unitTelemetryById = useMemo(() => {
    const map = new Map<string, ObsUnitTelemetry>();
    for (const { unit } of allStageUnits) {
      const eff = effectiveUnitStatus(unit);
      const isAct = eff === "running" || eff === "preparing" || eff === "verifying";
      const steps = getMergedUnitSteps(unit);
      const live = liveWorkProgress[unit.id] || workUnitLogs[unit.id];
      map.set(unit.id, computeUnitTelemetry(order, unit, steps, live, isAct));
    }
    return map;
  }, [allStageUnits, liveWorkProgress, workUnitLogs, order]);

  const orderTelemetry = useMemo(
    () => aggregateOrderTelemetry(Array.from(unitTelemetryById.values())),
    [unitTelemetryById]
  );

  const defaultSelectedUnitId = useMemo(() => {
    const running = allStageUnits.find(({ unit }) => {
      const st = effectiveUnitStatus(unit);
      return st === "running" || st === "preparing" || st === "verifying";
    });
    return running?.unit.id || allStageUnits[0]?.unit.id || null;
  }, [allStageUnits, liveWorkProgress, order.status]);

  const [canvasMode, setCanvasMode] = useState<ObsCanvasMode>("graph");
  const [inspectorTab, setInspectorTab] = useState<ObsInspectorTab>("trace");
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [inspectorWidth, setInspectorWidth] = useState(456);
  const [selectedUnitId, setSelectedUnitId] = useState<string | null>(defaultSelectedUnitId);
  const [activeToolFilter, setActiveToolFilter] = useState<string | null>(null);
  const [collapsedStageIds, setCollapsedStageIds] = useState<Record<string, boolean>>({});
  const [zoomPct, setZoomPct] = useState(100);
  const [thinkingOpen, setThinkingOpen] = useState(false);
  const [copiedField, setCopiedField] = useState<"input" | "output" | null>(null);
  const [nudgeOpen, setNudgeOpen] = useState(false);
  const [nudgeText, setNudgeText] = useState("");
  const [busyAction, setBusyAction] = useState(false);

  const bodyRef = useRef<HTMLDivElement>(null);
  const draggingRef = useRef(false);

  useEscapeKey(!nudgeOpen, () => onBackToL1(false));

  useEffect(() => {
    if (selectedUnitId && allStageUnits.some((x) => x.unit.id === selectedUnitId)) return;
    setSelectedUnitId(defaultSelectedUnitId);
  }, [allStageUnits, selectedUnitId, defaultSelectedUnitId]);

  const handleStartDragSplit = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    draggingRef.current = true;
    const container = bodyRef.current;
    if (!container) return;

    const onMove = (ev: PointerEvent) => {
      if (!draggingRef.current) return;
      const rect = container.getBoundingClientRect();
      const rawRight = rect.right - ev.clientX;
      const minW = 360;
      const maxW = Math.max(480, Math.round(rect.width * 0.56));
      setInspectorWidth(Math.min(maxW, Math.max(minW, Math.round(rawRight))));
    };

    const onUp = () => {
      draggingRef.current = false;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  const handleSelectUnit = (unitId: string) => {
    if (unitId !== selectedUnitId) {
      setActiveToolFilter(null);
    }
    setSelectedUnitId(unitId);
    if (!inspectorOpen) setInspectorOpen(true);
  };

  const handleFilterByTool = (unitId: string, toolKey: string) => {
    const switchingUnit = unitId !== selectedUnitId;
    setSelectedUnitId(unitId);
    if (!inspectorOpen) setInspectorOpen(true);
    setInspectorTab("trace");
    setActiveToolFilter((cur) => (!switchingUnit && cur === toolKey ? null : toolKey));
  };

  const formatToolLabel = (tool: ObsToolSummary): string => {
    if (tool.kind === "mcp") {
      return tool.customName ? `MCP · ${tool.customName}` : t("work:obs.toolLabelMcp");
    }
    if (tool.customName) return tool.customName;
    switch (tool.kind) {
      case "command":
        return t("work:obs.toolLabelCommand");
      case "read":
        return t("work:obs.toolLabelRead");
      case "edit":
        return t("work:obs.toolLabelEdit");
      case "search":
        return t("work:obs.toolLabelSearch");
      case "web":
        return t("work:obs.toolLabelWeb");
      default:
        return t("work:obs.toolLabelTool");
    }
  };

  const handleCopyText = async (field: "input" | "output", content: string) => {
    if (!content) return;
    try {
      await navigator.clipboard.writeText(content);
      setCopiedField(field);
      window.setTimeout(() => {
        setCopiedField((cur) => (cur === field ? null : cur));
      }, 1500);
    } catch {
      toast(t("common:status.copyFailed", { defaultValue: "Copy failed" }));
    }
  };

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
    setSelectedCheckpointId,
    displayedArtifacts,
    selectedArtifactPath,
    setSelectedArtifactPath,
    preview,
    loadingPreview,
  } = useWorkArtifactInspector(order.id, activeUnit);

  const deliverableArtifacts = useMemo(
    () => displayedArtifacts.filter(isDeliverableArtifact),
    [displayedArtifacts]
  );

  useEffect(() => {
    if (inspectorTab === "artifacts") {
      if (
        deliverableArtifacts.length > 0 &&
        (!selectedArtifactPath ||
          !deliverableArtifacts.some((a) => a.relative_path === selectedArtifactPath))
      ) {
        setSelectedArtifactPath(deliverableArtifacts[0].relative_path);
      }
    } else if (inspectorTab === "files") {
      if (
        displayedArtifacts.length > 0 &&
        (!selectedArtifactPath ||
          !displayedArtifacts.some((a) => a.relative_path === selectedArtifactPath))
      ) {
        setSelectedArtifactPath(displayedArtifacts[0].relative_path);
      }
    }
  }, [
    inspectorTab,
    deliverableArtifacts,
    displayedArtifacts,
    selectedArtifactPath,
    setSelectedArtifactPath,
  ]);

  const ViewerPlugin = preview ? resolveArtifactViewer(preview.artifact_kind) : null;

  const runningUnitsCount = useMemo(
    () =>
      allStageUnits.filter(({ unit }) => {
        const st = effectiveUnitStatus(unit);
        return st === "running" || st === "preparing" || st === "verifying";
      }).length,
    [allStageUnits, liveWorkProgress, order.status]
  );

  const completedUnitsCount = useMemo(
    () =>
      allStageUnits.filter(({ unit }) => {
        const st = effectiveUnitStatus(unit);
        return st === "completed" || st === "delivered";
      }).length,
    [allStageUnits, liveWorkProgress, order.status]
  );

  const expandedGroupsCount = useMemo(
    () =>
      order.stages.filter((st) => st.units.length > 1 && !collapsedStageIds[st.id]).length,
    [order.stages, collapsedStageIds]
  );

  const totalOrderElapsedMs = useMemo(() => {
    let minStart = Infinity;
    let maxEnd = 0;
    for (const { unit } of allStageUnits) {
      const steps = getMergedUnitSteps(unit);
      for (const s of steps) {
        if (s.started_at_ms && s.started_at_ms < minStart) minStart = s.started_at_ms;
        const end = s.finished_at_ms || s.started_at_ms;
        if (end && end > maxEnd) maxEnd = end;
      }
    }
    if (Number.isFinite(minStart) && maxEnd > minStart) {
      return runningUnitsCount > 0 ? Math.max(maxEnd, Date.now()) - minStart : maxEnd - minStart;
    }
    let sumUnitDur = 0;
    for (const tel of unitTelemetryById.values()) sumUnitDur += tel.durationMs;
    if (sumUnitDur > 0) return sumUnitDur;
    if (order.created_at > 0 && order.updated_at > order.created_at) {
      return (order.updated_at - order.created_at) * 1000;
    }
    return 0;
  }, [
    allStageUnits,
    liveWorkProgress,
    workUnitLogs,
    unitTelemetryById,
    order.created_at,
    order.updated_at,
    runningUnitsCount,
  ]);

  const activeUnitSteps = useMemo(
    () => (activeUnit ? getMergedUnitSteps(activeUnit) : []),
    [activeUnit, liveWorkProgress, workUnitLogs]
  );

  const activeUnitTools = useMemo(
    () => summarizeUnitTools(activeUnitSteps),
    [activeUnitSteps]
  );

  const filteredTraceSteps = useMemo(
    () =>
      activeToolFilter
        ? activeUnitSteps.filter((s) => stepMatchesToolFilter(s, activeToolFilter))
        : activeUnitSteps,
    [activeUnitSteps, activeToolFilter]
  );

  const activeUnitLive = activeUnit
    ? liveWorkProgress[activeUnit.id] || workUnitLogs[activeUnit.id]
    : undefined;

  const activeTelemetry: ObsUnitTelemetry | null = activeUnit
    ? unitTelemetryById.get(activeUnit.id) || null
    : null;

  const activeUnitEff = activeUnit ? effectiveUnitStatus(activeUnit) : "pending";
  const activeUnitIsRunning =
    activeUnitEff === "running" || activeUnitEff === "preparing" || activeUnitEff === "verifying";
  const activeUnitIsDone = activeUnitEff === "completed" || activeUnitEff === "delivered";

  const activeUnitDoneSteps = activeUnitSteps.filter((s) => s.status === "done").length;
  const activeUnitPct = activeUnitIsDone
    ? 100
    : activeUnitSteps.length > 0
      ? Math.min(95, Math.round((activeUnitDoneSteps / activeUnitSteps.length) * 100))
      : activeUnitIsRunning
        ? 30
        : 0;

  const activeUnitBaseCwd = activeUnit
    ? isFinished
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
    const out: Array<{ id: string; title: string; badge: string; tone?: string; body: string }> =
      [];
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
        tone: rev.verdict === "approved" ? "ok" : "warn",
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

  const switcherScope = useMemo(() => {
    if (activeStage && activeStage.units.length > 1) {
      return {
        label: t("work:obs.switcherLabel", { stage: activeStage.title }),
        units: activeStage.units,
      };
    }
    if (allStageUnits.length > 1) {
      return {
        label: t("work:obs.allUnitsSwitcherLabel"),
        units: allStageUnits.map((x) => x.unit),
      };
    }
    return null;
  }, [activeStage, allStageUnits, t]);

  const timelineWindow = useMemo(() => {
    let minMs = Infinity;
    let maxMs = 0;
    for (const { unit } of allStageUnits) {
      const steps = getMergedUnitSteps(unit);
      if (steps.length > 0) {
        const s0 = steps[0].started_at_ms;
        const sl = steps[steps.length - 1];
        const e0 = sl.finished_at_ms || sl.started_at_ms;
        if (s0 && s0 < minMs) minMs = s0;
        if (e0 && e0 > maxMs) maxMs = e0;
      }
    }
    if (!Number.isFinite(minMs) || maxMs <= minMs) return null;
    return { start: minMs, span: Math.max(1000, maxMs - minMs) };
  }, [allStageUnits, liveWorkProgress, workUnitLogs]);

  const roundNum = Math.max(1, (order.rework_count || 0) + 1);
  const elapsedStr = formatCompactDuration(totalOrderElapsedMs);

  const topbarSummaryParts: string[] = [];
  if (runningUnitsCount > 0) {
    topbarSummaryParts.push(t("work:obs.runningSummaryShort", { running: runningUnitsCount }));
    if (expandedGroupsCount > 0) {
      topbarSummaryParts.push(t("work:obs.expandedGroupsSuffix", { groups: expandedGroupsCount }));
    }
    if (elapsedStr) {
      topbarSummaryParts.push(elapsedStr);
    } else {
      topbarSummaryParts.push(t("work:obs.unitsTotalShort", { total: allStageUnits.length }));
    }
  } else {
    topbarSummaryParts.push(
      t("work:obs.settledSummary", {
        done: completedUnitsCount,
        total: allStageUnits.length,
      })
    );
    if (expandedGroupsCount > 0) {
      topbarSummaryParts.push(t("work:obs.expandedGroupsSuffix", { groups: expandedGroupsCount }));
    }
    if (elapsedStr) {
      topbarSummaryParts.push(t("work:obs.elapsedSuffix", { duration: elapsedStr }));
    }
  }

  const allStagesDone = card.totalStages > 0 && card.completedStages >= card.totalStages;

  const renderCacheBadge = (pctVal: number | null, compact = false) => {
    if (pctVal === null) return null;
    const tone = pctVal >= 70 ? "is-good" : pctVal >= 35 ? "is-warn" : "is-muted";
    return (
      <span className={`obs-cache-pill ${tone} ${compact ? "is-compact" : ""}`}>
        {t("work:obs.cacheBadgeLabel", { pct: formatPct(pctVal) })}
      </span>
    );
  };

  const renderChangeKindBadge = (kind: string) => {
    if (kind === "added") {
      return <span className="obs-change-badge is-added">{t("work:obs.changeKindAdded")}</span>;
    }
    if (kind === "deleted") {
      return <span className="obs-change-badge is-deleted">{t("work:obs.changeKindDeleted")}</span>;
    }
    return <span className="obs-change-badge is-modified">{t("work:obs.changeKindModified")}</span>;
  };

  const renderArtifactPreviewPane = (artifactsList: WorkArtifact[]) => {
    const activeArt =
      artifactsList.find((a) => a.relative_path === selectedArtifactPath) ||
      artifactsList[0] ||
      null;

    return (
      <div className="obs-artifacts-preview-box">
        {activeArt && (
          <div className="obs-preview-head">
            <span className="obs-preview-path" title={activeArt.relative_path}>
              {activeArt.relative_path}
            </span>
            <div className="obs-preview-head-right">
              {activeArt.size_bytes > 0 && (
                <span className="obs-preview-size">{formatFileSize(activeArt.size_bytes)}</span>
              )}
              <button
                type="button"
                className="obs-preview-open-btn"
                onClick={() =>
                  void ipc
                    .openWorkExternally(
                      order.id,
                      activeUnit!.id,
                      activeArt.relative_path,
                      "default"
                    )
                    .catch((e) => toast((e as Error).message))
                }
              >
                {t("work:obs.openExternalBtn")}
              </button>
            </div>
          </div>
        )}
        <div className="obs-preview-body">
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
                    activeUnit!.id,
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
      </div>
    );
  };

  return (
    <div className="obs-stage one-view-enter">
      {/* 1. Single 54px Top Header Bar with Rolled-Up Order Telemetry */}
      <header className="obs-topbar" data-tauri-drag-region>
        <div className="obs-topbar-left">
          <button
            type="button"
            className="obs-back-link"
            title={order.title}
            onClick={() => onBackToL1(false)}
          >
            {order.title}
          </button>
          <span className="obs-crumb-sep" aria-hidden="true">/</span>
          <h1 className="obs-team-title">{t("work:taskRoom.laneTeamName")}</h1>

          {roundNum > 1 && (
            <span className="obs-round-pill">
              {t("work:obs.roundBadge", { round: roundNum })}
            </span>
          )}

          {isFinished && (
            <span className={`tr-status-pill is-${card.column}`}>
              {String(
                t(`work:status.${order.status}` as never, {
                  defaultValue: order.status,
                } as never)
              )}
            </span>
          )}

          <span className="obs-head-vsep" aria-hidden="true" />
          <span
            className={`obs-live-dot ${
              runningUnitsCount > 0
                ? "is-pulsing"
                : order.status === "delivered"
                  ? "is-done"
                  : "is-idle"
            }`}
          />
          <span className="obs-live-summary">{topbarSummaryParts.join(" · ")}</span>

          {/* Order-Level Rolled-Up Telemetry: In 1.30M · Out 6.1k · Cache 98.9% · 190 tok/s */}
          {orderTelemetry.hasAnyUsage && (
            <div className="obs-topbar-metrics">
              <span className="obs-head-vsep" aria-hidden="true" />
              {orderTelemetry.hasTokenCounts ? (
                <span
                  className="obs-topbar-metric-txt is-mono"
                  title={`In ${formatExactTokens(orderTelemetry.totalInputTokens)} · Out ${formatExactTokens(orderTelemetry.totalOutputTokens)}`}
                >
                  In <strong>{formatCompactTokens(orderTelemetry.totalInputTokens)}</strong>
                  {" · "}
                  Out <strong>{formatCompactTokens(orderTelemetry.totalOutputTokens)}</strong>
                  {orderTelemetry.cacheHitPct !== null && (
                    <>
                      {" · "}
                      <span
                        className={`obs-mono-cache ${
                          orderTelemetry.cacheHitPct >= 70
                            ? "is-good"
                            : orderTelemetry.cacheHitPct >= 35
                              ? "is-warn"
                              : ""
                        }`}
                      >
                        Cache <strong>{formatPct(orderTelemetry.cacheHitPct)}</strong>
                      </span>
                    </>
                  )}
                  {formatTps(orderTelemetry.tps) && (
                    <>
                      {" · "}
                      <span>{formatTps(orderTelemetry.tps)}</span>
                    </>
                  )}
                </span>
              ) : orderTelemetry.totalCredits > 0 ? (
                <span className="obs-topbar-metric-txt">
                  {orderTelemetry.maxContextPct !== null
                    ? `${t("work:obs.telemetryContextShort")} ${orderTelemetry.maxContextPct}% · `
                    : ""}
                  <strong>{orderTelemetry.totalCredits.toFixed(2)} cr</strong>
                  {orderTelemetry.totalCalls > 0
                    ? ` · ${t("work:obs.telemetryCallsSub", { count: orderTelemetry.totalCalls })}`
                    : ""}
                </span>
              ) : orderTelemetry.maxContextPct !== null ? (
                <span className="obs-topbar-metric-txt">
                  {t("work:obs.telemetryContextShort")}{" "}
                  <strong>{orderTelemetry.maxContextPct}%</strong>
                </span>
              ) : null}
            </div>
          )}
        </div>

        <div className="obs-topbar-right">
          {!isFinished && pendingDecisionCount > 0 && (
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

          <button
            type="button"
            className={`tr-panel-toggle-btn ${inspectorOpen ? "is-open" : ""}`}
            title={
              inspectorOpen
                ? t("work:obs.toggleInspectorCollapseTip")
                : t("work:obs.toggleInspectorExpandTip")
            }
            aria-label={
              inspectorOpen
                ? t("work:obs.toggleInspectorCollapseTip")
                : t("work:obs.toggleInspectorExpandTip")
            }
            aria-pressed={inspectorOpen}
            onClick={() => setInspectorOpen((v) => !v)}
          >
            <RightPanelToggleIcon size={15} />
          </button>
        </div>
      </header>

      {/* 2. Main Split: Edge-to-Edge Dot-Grid Canvas + Resizable Synchronized Trace Inspector */}
      <div className="obs-body" ref={bodyRef}>
        <section className="obs-canvas-pane">
          {canvasMode === "graph" ? (
            <div className="obs-canvas-scroll">
              <div
                className="obs-graph-inner"
                style={{ transform: `scale(${zoomPct / 100})` }}
              >
                {/* Clean Stage Summary Pill */}
                <div className="obs-upstream-pill">
                  {allStagesDone ? (
                    <span className="tr-check-dot is-sm" aria-hidden="true">✓</span>
                  ) : runningUnitsCount > 0 ? (
                    <span className="obs-live-dot is-pulsing is-xs" aria-hidden="true" />
                  ) : (
                    <span className="obs-hollow-dot" aria-hidden="true" />
                  )}
                  <span>
                    {allStagesDone
                      ? t("work:obs.upstreamAllDone", {
                          total: Math.max(1, card.totalStages),
                          units: allStageUnits.length,
                        })
                      : t("work:obs.upstreamProgress", {
                          done: card.completedStages,
                          total: Math.max(1, card.totalStages),
                          units: allStageUnits.length,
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
                  const stageWaiting = stage.units.every(
                    (u) => effectiveUnitStatus(u) === "pending"
                  );
                  const stageDoneUnits = stage.units.filter((u) => {
                    const st = effectiveUnitStatus(u);
                    return st === "completed" || st === "delivered";
                  }).length;
                  const stagePct =
                    stage.units.length > 0
                      ? Math.round((stageDoneUnits / stage.units.length) * 100)
                      : 0;

                  const stageElapsedStr = formatCompactDuration(
                    stage.units.reduce(
                      (maxMs, u) => Math.max(maxMs, unitTelemetryById.get(u.id)?.durationMs || 0),
                      0
                    )
                  );

                  return (
                    <div key={stage.id} className="obs-stage-layer">
                      <div
                        className={`obs-vert-connector ${
                          stageActive ? "is-active" : stageWaiting ? "is-wait" : ""
                        }`}
                      >
                        <span className="obs-vert-line" />
                        <span className="obs-vert-arrow" />
                      </div>

                      {isMulti ? (
                        <div
                          className={`obs-subhuddle-box ${stageActive ? "is-active" : ""} ${
                            isCollapsed ? "is-collapsed" : ""
                          }`}
                        >
                          <div className="obs-subhuddle-head">
                            <div className="obs-subhuddle-head-left">
                              <ObsStackGlyph size={14} />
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
                                {stageElapsedStr ? ` · ${stageElapsedStr}` : ""}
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
                              {isCollapsed
                                ? t("work:obs.expandGroupBtn")
                                : t("work:obs.collapseGroupBtn")}
                            </button>
                          </div>

                          {isCollapsed ? (
                            <div className="obs-subhuddle-collapsed-strip">
                              {stage.units.map((u) => {
                                const ag = agentById.get(u.agent_id);
                                const eff = effectiveUnitStatus(u);
                                const isDone = eff === "completed" || eff === "delivered";
                                const isAct =
                                  eff === "running" || eff === "preparing" || eff === "verifying";
                                const isSel = activeUnit?.id === u.id;
                                return (
                                  <button
                                    key={u.id}
                                    type="button"
                                    className={`obs-switcher-pill ${isSel ? "active" : ""}`}
                                    onClick={() => handleSelectUnit(u.id)}
                                  >
                                    {isDone ? (
                                      <span className="tr-check-dot is-xs">✓</span>
                                    ) : isAct ? (
                                      <span className="obs-live-dot is-pulsing is-xs" />
                                    ) : (
                                      <span className="obs-hollow-dot is-xs" />
                                    )}
                                    <span>{ag?.name || u.title}</span>
                                  </button>
                                );
                              })}
                            </div>
                          ) : (
                            <>
                              <div className="obs-subhuddle-divider" />

                              <div className="obs-sub-lead-card">
                                <div className="obs-node-top">
                                  {stageActive ? (
                                    <ObsProgressRing percent={Math.max(25, stagePct)} size={20} />
                                  ) : stage.status === "completed" ||
                                    stageDoneUnits === stage.units.length ? (
                                    <span className="tr-check-dot is-sm">✓</span>
                                  ) : (
                                    <span className="obs-hollow-dot" />
                                  )}
                                  <span className="obs-node-name">{stage.title}</span>
                                  <span
                                    className={`obs-node-right-stat ${
                                      stageActive ? "is-primary" : ""
                                    }`}
                                  >
                                    {stageDoneUnits}/{stage.units.length} {t("work:obs.stepsShort")}
                                  </span>
                                </div>
                                <div className="obs-node-desc">
                                  {t("work:obs.parallelCoordinatorHint", {
                                    count: stage.units.length,
                                  })}
                                </div>
                              </div>

                              <ObsFanoutBusSvg
                                branches={stage.units.map((u) => {
                                  const eff = effectiveUnitStatus(u);
                                  const isAct =
                                    eff === "running" || eff === "preparing" || eff === "verifying";
                                  const isDone = eff === "completed" || eff === "delivered";
                                  return {
                                    id: u.id,
                                    active: isAct,
                                    selected: activeUnit?.id === u.id,
                                    waiting: !isAct && !isDone && eff !== "failed",
                                  };
                                })}
                              />

                              <div
                                className="obs-sub-grid"
                                style={{
                                  gridTemplateColumns: `repeat(${Math.min(4, stage.units.length)}, minmax(0, 1fr))`,
                                }}
                              >
                                {stage.units.map((unit) => {
                                  const ag = agentById.get(unit.agent_id);
                                  const eff = effectiveUnitStatus(unit);
                                  const isSel = activeUnit?.id === unit.id;
                                  const isDone = eff === "completed" || eff === "delivered";
                                  const isAct =
                                    eff === "running" || eff === "preparing" || eff === "verifying";
                                  const isWait = !isDone && !isAct && eff !== "failed";
                                  const steps = getMergedUnitSteps(unit);
                                  const doneCnt = steps.filter((s) => s.status === "done").length;
                                  const pct = isDone
                                    ? 100
                                    : steps.length > 0
                                      ? Math.min(95, Math.round((doneCnt / steps.length) * 100))
                                      : isAct
                                        ? 40
                                        : 0;
                                  const tel = unitTelemetryById.get(unit.id);
                                  const durStr = formatCompactDuration(tel?.durationMs || 0);
                                  const lease = leaseByAgentId.get(unit.agent_id);
                                  const isSpawn = Boolean(
                                    meta?.dynamicSpawns?.some((sp) => sp.name === unit.title)
                                  );
                                  const cleanDesc = resolveUnitResponsibility(
                                    unit,
                                    stage.title,
                                    ag,
                                    card.workspaceName,
                                    liveWorkProgress[unit.id]?.activity,
                                    isAct
                                  );
                                  const unitTools = summarizeUnitTools(steps);

                                  return (
                                    <div
                                      key={unit.id}
                                      role="button"
                                      tabIndex={0}
                                      className={`obs-sub-card ${isSel ? "is-selected" : ""} ${
                                        isWait ? "is-wait" : ""
                                      } ${eff === "failed" ? "is-failed" : ""}`}
                                      onClick={() => handleSelectUnit(unit.id)}
                                      onKeyDown={(e) => {
                                        if (e.key === "Enter" || e.key === " ") {
                                          e.preventDefault();
                                          handleSelectUnit(unit.id);
                                        }
                                      }}
                                    >
                                      <div className="obs-sub-card-top">
                                        {isDone ? (
                                          <span className="tr-check-dot is-sm">✓</span>
                                        ) : isAct ? (
                                          <span className="obs-live-dot is-pulsing is-sm" />
                                        ) : eff === "failed" ? (
                                          <span className="obs-fail-dot" />
                                        ) : (
                                          <span className="obs-hollow-dot" />
                                        )}
                                        <span className="obs-sub-card-name">
                                          {ag?.name || unit.title}
                                        </span>
                                        {durStr && (
                                          <span
                                            className={`obs-sub-card-dur ${
                                              isAct ? "is-primary" : ""
                                            }`}
                                          >
                                            {durStr}
                                          </span>
                                        )}
                                      </div>

                                      <div className="obs-sub-card-desc" title={cleanDesc}>
                                        {cleanDesc}
                                      </div>

                                      {unitTools.length > 0 && (
                                        <div className="obs-node-tools is-compact">
                                          {unitTools.slice(0, 2).map((tool) => {
                                            const lbl = formatToolLabel(tool);
                                            const activeChip =
                                              isSel && activeToolFilter === tool.key;
                                            return (
                                              <button
                                                key={tool.key}
                                                type="button"
                                                className={`obs-tool-chip ${
                                                  tool.kind === "mcp"
                                                    ? "is-mcp"
                                                    : tool.kind === "command"
                                                      ? "is-cmd"
                                                      : ""
                                                } ${tool.errorCount > 0 ? "is-err" : ""} ${
                                                  activeChip ? "is-active" : ""
                                                }`}
                                                title={
                                                  tool.errorCount > 0
                                                    ? `${lbl} ×${tool.count} · ${t("work:obs.toolErrorsTip", { count: tool.errorCount })}`
                                                    : `${lbl} ×${tool.count}`
                                                }
                                                onClick={(e) => {
                                                  e.stopPropagation();
                                                  handleFilterByTool(unit.id, tool.key);
                                                }}
                                              >
                                                <span>{lbl}</span>
                                                <span className="obs-tool-cnt">×{tool.count}</span>
                                              </button>
                                            );
                                          })}
                                          {unitTools.length > 2 && (
                                            <span className="obs-tool-chip is-more">
                                              {t("work:obs.toolMoreCount", {
                                                count: unitTools.length - 2,
                                              })}
                                            </span>
                                          )}
                                        </div>
                                      )}

                                      {/* Micro Token / Cache / Credits row */}
                                      {tel && (tel.hasTokenCounts || tel.credits > 0 || tel.contextPct !== null) && (
                                        <div className="obs-sub-card-metrics">
                                          {tel.hasTokenCounts ? (
                                            <span>
                                              {t("work:obs.ioInShort")} {formatCompactTokens(tel.totalInputTokens)} ·{" "}
                                              {t("work:obs.ioOutShort")} {formatCompactTokens(tel.outputTokens)}
                                            </span>
                                          ) : tel.credits > 0 ? (
                                            <span>{tel.credits.toFixed(2)} cr</span>
                                          ) : (
                                            <span>
                                              {t("work:obs.telemetryContextShort")} {tel.contextPct}%
                                            </span>
                                          )}
                                          {renderCacheBadge(tel.cacheHitPct, true)}
                                        </div>
                                      )}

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
                                    </div>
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
                          const steps = getMergedUnitSteps(unit);
                          const doneSteps = steps.filter((s) => s.status === "done").length;
                          const pct = isDone
                            ? 100
                            : steps.length > 0
                              ? Math.min(95, Math.round((doneSteps / steps.length) * 100))
                              : isAct
                                ? 35
                                : 0;
                          const tel = unitTelemetryById.get(unit.id);
                          const durStr = formatCompactDuration(tel?.durationMs || 0);
                          const lease = leaseByAgentId.get(unit.agent_id);
                          const isSpawn = Boolean(
                            meta?.dynamicSpawns?.some((sp) => sp.name === unit.title)
                          );
                          const displayTitle = isReview
                            ? stage.title || ag?.name || unit.title
                            : ag?.name || stage.title;

                          const cleanDesc = resolveUnitResponsibility(
                            unit,
                            stage.title,
                            ag,
                            card.workspaceName,
                            liveWorkProgress[unit.id]?.activity,
                            isAct
                          );

                          const topRightStat =
                            durStr ||
                            (steps.length > 0
                              ? `${doneSteps}/${steps.length}`
                              : unit.latest_artifacts.length > 0
                                ? `${unit.latest_artifacts.length} ${t("work:obs.filesShort")}`
                                : "");
                          const unitTools = summarizeUnitTools(steps);

                          return (
                            <div
                              key={unit.id}
                              role="button"
                              tabIndex={0}
                              className={`obs-single-card ${isReview ? "is-review-gate" : ""} ${
                                isSel ? "is-selected" : ""
                              } ${isAct && !isSel ? "is-active-border" : ""} ${
                                isWait && !isReview ? "is-wait" : ""
                              }`}
                              onClick={() => handleSelectUnit(unit.id)}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === " ") {
                                  e.preventDefault();
                                  handleSelectUnit(unit.id);
                                }
                              }}
                            >
                              <div className="obs-node-top">
                                {isReview ? (
                                  <ObsDiamondGateBadge size={22} />
                                ) : isAct ? (
                                  <ObsProgressRing percent={pct} size={20} />
                                ) : isDone ? (
                                  <span className="tr-check-dot is-sm">✓</span>
                                ) : eff === "failed" ? (
                                  <span className="obs-fail-dot" />
                                ) : (
                                  <span className="obs-hollow-dot" />
                                )}

                                {ag && (
                                  <span className="obs-node-av">
                                    <AgentAvatar
                                      emoji={ag.avatar_emoji}
                                      color={ag.avatar_color}
                                      size="sm"
                                    />
                                  </span>
                                )}

                                <span className="obs-node-name" title={displayTitle}>
                                  {displayTitle}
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

                                <span
                                  className={`obs-node-right-stat ${isAct ? "is-primary" : ""}`}
                                >
                                  {isReview ? (
                                    <span
                                      className={`tr-mini-pill ${
                                        isDone ? "is-green" : "is-amber"
                                      }`}
                                    >
                                      {String(
                                        t(`work:status.${eff}` as never, {
                                          defaultValue: eff,
                                        } as never)
                                      )}
                                    </span>
                                  ) : (
                                    topRightStat
                                  )}
                                </span>
                              </div>

                              <div className="obs-node-desc" title={cleanDesc}>
                                {cleanDesc}
                              </div>

                              {/* Called Tools Strip (click any tool pill to filter the right trace timeline!) */}
                              {unitTools.length > 0 && (
                                <div className="obs-node-tools">
                                  {unitTools.slice(0, 4).map((tool) => {
                                    const lbl = formatToolLabel(tool);
                                    const activeChip = isSel && activeToolFilter === tool.key;
                                    return (
                                      <button
                                        key={tool.key}
                                        type="button"
                                        className={`obs-tool-chip ${
                                          tool.kind === "mcp"
                                            ? "is-mcp"
                                            : tool.kind === "command"
                                              ? "is-cmd"
                                              : ""
                                        } ${tool.errorCount > 0 ? "is-err" : ""} ${
                                          activeChip ? "is-active" : ""
                                        }`}
                                        title={
                                          tool.errorCount > 0
                                            ? `${lbl} ×${tool.count} · ${t("work:obs.toolErrorsTip", { count: tool.errorCount })}`
                                            : `${lbl} ×${tool.count}`
                                        }
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          handleFilterByTool(unit.id, tool.key);
                                        }}
                                      >
                                        {tool.errorCount > 0 && (
                                          <span className="obs-tool-err-dot" aria-hidden="true" />
                                        )}
                                        <span>{lbl}</span>
                                        <span className="obs-tool-cnt">×{tool.count}</span>
                                      </button>
                                    );
                                  })}
                                  {unitTools.length > 4 && (
                                    <span
                                      className="obs-tool-chip is-more"
                                      title={unitTools
                                        .slice(4)
                                        .map((x) => `${formatToolLabel(x)} ×${x.count}`)
                                        .join(" · ")}
                                    >
                                      {t("work:obs.toolMoreCount", {
                                        count: unitTools.length - 4,
                                      })}
                                    </span>
                                  )}
                                </div>
                              )}

                              {isAct && (
                                <div className="obs-single-prog">
                                  <div className="tr-progress-track is-blue">
                                    <div
                                      className="tr-progress-fill is-blue"
                                      style={{ width: `${Math.max(16, pct)}%` }}
                                    />
                                  </div>
                                  <span>
                                    {steps.length > 0
                                      ? `${doneSteps}/${steps.length} ${t("work:obs.stepsShort")}`
                                      : `${pct}%`}
                                  </span>
                                </div>
                              )}

                              {/* Compact Observability Telemetry Footer */}
                              {tel && !isWait && (
                                <div className="obs-node-metrics">
                                  <div className="obs-node-metrics-left">
                                    {tel.hasTokenCounts ? (
                                      <span
                                        className="obs-nm-item is-mono"
                                        title={`In ${formatExactTokens(tel.totalInputTokens)} · Out ${formatExactTokens(tel.outputTokens)}${tel.cacheHitPct !== null ? ` · Cache ${formatPct(tel.cacheHitPct)}` : ""}${formatTps(tel.tps) ? ` · ${formatTps(tel.tps)}` : ""}`}
                                      >
                                        In <strong>{formatCompactTokens(tel.totalInputTokens)}</strong>
                                        {" · "}
                                        Out <strong>{formatCompactTokens(tel.outputTokens)}</strong>
                                      </span>
                                    ) : tel.credits > 0 || tel.contextPct !== null ? (
                                      <span className="obs-nm-item">
                                        {tel.contextPct !== null && (
                                          <>
                                            {t("work:obs.telemetryContextShort")}{" "}
                                            <strong>{tel.contextPct}%</strong>
                                            {tel.credits > 0 ? " · " : ""}
                                          </>
                                        )}
                                        {tel.credits > 0 && (
                                          <strong>{tel.credits.toFixed(2)} cr</strong>
                                        )}
                                      </span>
                                    ) : (
                                      <span className="obs-nm-item">
                                        {t("work:obs.ioInShort")}{" "}
                                        <strong>{formatCompactChars(tel.inputChars)}</strong>
                                        {" / "}
                                        {t("work:obs.ioOutShort")}{" "}
                                        <strong>{formatCompactChars(tel.outputChars)}</strong>{" "}
                                        {t("work:obs.charsUnit")}
                                      </span>
                                    )}
                                  </div>

                                  <div className="obs-node-metrics-right">
                                    {tel.hasTokenCounts ? (
                                      <>
                                        {renderCacheBadge(tel.cacheHitPct, true)}
                                        {formatTps(tel.tps) && (
                                          <span className="obs-nm-muted is-mono">
                                            {formatTps(tel.tps)}
                                          </span>
                                        )}
                                      </>
                                    ) : tel.calls > 0 ? (
                                      <span className="obs-nm-muted">
                                        {t("work:obs.telemetryCallsSub", { count: tel.calls })}
                                      </span>
                                    ) : steps.length > 0 ? (
                                      <span className="obs-nm-muted">
                                        {doneSteps}/{steps.length} {t("work:obs.stepsShort")}
                                      </span>
                                    ) : null}
                                  </div>
                                </div>
                              )}

                              {isReview && order.rework_count > 0 && stIdx > 0 && (
                                <div className="obs-rework-pill-inline">
                                  {t("work:obs.reworkRoundPill", { round: order.rework_count })}
                                </div>
                              )}
                            </div>
                          );
                        })
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          ) : (
            /* Chronological Proportional Timeline Mode (`时序`) */
            <div className="obs-timeline-scroll">
              <div className="obs-timeline-list">
                {order.stages.map((st, sIdx) => (
                  <div key={st.id} className="obs-tl-stage-block">
                    <div className="obs-tl-stage-head">
                      <span className="obs-tl-stage-num">{sIdx + 1}</span>
                      <span className="obs-tl-stage-title">{st.title}</span>
                      <span className="obs-tl-stage-status">
                        {String(
                          t(`work:status.${st.status}` as never, {
                            defaultValue: st.status,
                          } as never)
                        )}
                      </span>
                    </div>
                    {st.units.map((u) => {
                      const ag = agentById.get(u.agent_id);
                      const eff = effectiveUnitStatus(u);
                      const isSel = activeUnit?.id === u.id;
                      const isAct =
                        eff === "running" || eff === "preparing" || eff === "verifying";
                      const steps = getMergedUnitSteps(u);
                      const tel = unitTelemetryById.get(u.id);
                      const durStr = formatCompactDuration(tel?.durationMs || 0);

                      let leftPct = 0;
                      let widthPct =
                        eff === "completed" || eff === "delivered"
                          ? 100
                          : isAct
                            ? 62
                            : 14;
                      if (timelineWindow && steps.length > 0) {
                        const s0 = steps[0].started_at_ms;
                        const sl = steps[steps.length - 1];
                        const e0 = sl.finished_at_ms || (isAct ? Date.now() : sl.started_at_ms);
                        leftPct = Math.max(
                          0,
                          Math.min(88, ((s0 - timelineWindow.start) / timelineWindow.span) * 100)
                        );
                        widthPct = Math.max(
                          8,
                          Math.min(
                            100 - leftPct,
                            (Math.max(1000, e0 - s0) / timelineWindow.span) * 100
                          )
                        );
                      }

                      return (
                        <button
                          key={u.id}
                          type="button"
                          className={`obs-tl-unit-row ${isSel ? "is-selected" : ""}`}
                          onClick={() => handleSelectUnit(u.id)}
                        >
                          <div className="obs-tl-unit-left">
                            {ag && (
                              <span className="obs-node-av">
                                <AgentAvatar
                                  emoji={ag.avatar_emoji}
                                  color={ag.avatar_color}
                                  size="sm"
                                />
                              </span>
                            )}
                            <span className="obs-tl-unit-name">{ag?.name || u.title}</span>
                            <span className="obs-cli-pill">{formatShortProvider(ag?.provider)}</span>
                          </div>
                          <div className="obs-tl-bar-wrap">
                            <div
                              className={`obs-tl-bar is-${eff}`}
                              style={{
                                marginLeft: `${leftPct}%`,
                                width: `${widthPct}%`,
                              }}
                            />
                          </div>
                          <div className="obs-tl-unit-meta">
                            {tel?.hasTokenCounts ? (
                              <span className="obs-tl-tok is-mono">
                                In {formatCompactTokens(tel.totalInputTokens)} · Out{" "}
                                {formatCompactTokens(tel.outputTokens)}
                                {formatTps(tel.tps) ? ` · ${formatTps(tel.tps)}` : ""}
                              </span>
                            ) : tel && tel.credits > 0 ? (
                              <span className="obs-tl-tok">{tel.credits.toFixed(2)} cr</span>
                            ) : null}
                            {renderCacheBadge(tel?.cacheHitPct ?? null, true)}
                            <span className="obs-tl-unit-dur">
                              {durStr || `${steps.length} ${t("work:obs.stepsShort")}`}
                            </span>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* Non-Overlapping Floating Bottom Legend & Zoom Bar */}
          {canvasMode === "graph" && (
            <div className="obs-canvas-float-bar">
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
                {hasMultiUnitStage && (
                  <span className="obs-leg-group-wrap">
                    <span className="obs-head-vsep" />
                    <span className="obs-leg-item">
                      <span className="obs-leg-group-box" />
                      <span>{t("work:obs.legendSubHuddle")}</span>
                    </span>
                  </span>
                )}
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
            </div>
          )}
        </section>

        {/* Draggable Split Divider + Collapsible Synchronized Trace Inspector */}
        {inspectorOpen && (
          <>
            <div
              className="tr-split-divider"
              role="separator"
              aria-orientation="vertical"
              title={t("work:taskRoom.dragSplitTip")}
              onPointerDown={handleStartDragSplit}
            >
              <span className="tr-split-pill" />
            </div>

            <aside className="obs-inspector" style={{ width: `${inspectorWidth}px` }}>
              {activeUnit && activeTelemetry ? (
                <>
                  <div className="obs-insp-head">
                    <div className="obs-insp-crumb-row">
                      <span className="obs-insp-crumb">
                        {activeStage?.title} › {activeAgent?.name || activeUnit.title}
                      </span>
                      <span className="obs-insp-telemetry">
                        {formatCompactDuration(activeTelemetry.durationMs)
                          ? `${formatCompactDuration(activeTelemetry.durationMs)} · `
                          : ""}
                        {activeTelemetry.hasTokenCounts
                          ? `${formatCompactTokens(activeTelemetry.totalTokens)} tok`
                          : activeTelemetry.credits > 0
                            ? `${activeTelemetry.credits.toFixed(2)} cr`
                            : t("work:obs.stepsTelemetry", { count: activeUnitSteps.length })}
                      </span>
                    </div>

                    <div className="obs-insp-title-row">
                      <div className="obs-insp-title-left">
                        {activeAgent && (
                          <span className="obs-insp-av">
                            <AgentAvatar
                              emoji={activeAgent.avatar_emoji}
                              color={activeAgent.avatar_color}
                              size="sm"
                            />
                          </span>
                        )}
                        <h2>{activeAgent?.name || activeUnit.title}</h2>
                        <span className={`obs-insp-status-pill is-${activeUnitEff}`}>
                          <span className="obs-insp-status-dot" aria-hidden="true" />
                          <span>
                            {String(
                              t(`work:status.${activeUnitEff}` as never, {
                                defaultValue: activeUnitEff,
                              } as never)
                            )}
                          </span>
                        </span>
                      </div>
                      {activeUnitIsRunning && (
                        <span className="obs-insp-pct">
                          {t("work:obs.windowProgressLabel", { pct: activeUnitPct })}
                        </span>
                      )}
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

                    {/* First-Class 4-KPI Observability Telemetry Card (Duration / Tokens / Cache / I/O) */}
                    <ObsTelemetryPanel
                      telemetry={activeTelemetry}
                      stepsCount={activeUnitSteps.length}
                      onJumpToIO={() => setInspectorTab("io")}
                    />

                    {/* Quick Unit Switcher Card */}
                    {switcherScope && (
                      <div className="obs-switcher-card">
                        <div className="obs-switcher-head">
                          <span>{switcherScope.label}</span>
                          {handoffEntries.length > 0 && inspectorTab !== "handoff" && (
                            <button
                              type="button"
                              className="obs-switcher-link"
                              onClick={() => setInspectorTab("handoff")}
                            >
                              {t("work:obs.viewHandoffLink")}
                            </button>
                          )}
                        </div>
                        <div className="obs-switcher-pills">
                          {switcherScope.units.map((u) => {
                            const ag = agentById.get(u.agent_id);
                            const eff = effectiveUnitStatus(u);
                            const isSel = u.id === activeUnit.id;
                            return (
                              <button
                                key={u.id}
                                type="button"
                                className={`obs-switcher-pill ${isSel ? "active" : ""}`}
                                onClick={() => handleSelectUnit(u.id)}
                              >
                                {eff === "completed" || eff === "delivered" ? (
                                  <span className="tr-check-dot is-xs">✓</span>
                                ) : eff === "running" ||
                                  eff === "preparing" ||
                                  eff === "verifying" ? (
                                  <span className="obs-live-dot is-pulsing is-xs" />
                                ) : eff === "failed" ? (
                                  <span className="obs-fail-dot is-xs" />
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

                    {/* 5 Distinct Underline Tabs */}
                    <div className="obs-insp-tabs" role="tablist">
                      {(
                        [
                          { id: "trace", label: t("work:obs.tabTrace") },
                          { id: "io", label: t("work:obs.tabIO") },
                          {
                            id: "files",
                            label: t("work:obs.tabFiles", { count: displayedArtifacts.length }),
                          },
                          {
                            id: "artifacts",
                            label: t("work:obs.tabArtifacts", {
                              count: deliverableArtifacts.length,
                            }),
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
                        {/* Tool Filter Pills synced with Canvas Node Tool Chips */}
                        {activeUnitTools.length > 0 && (
                          <div className="obs-trace-tool-bar">
                            <button
                              type="button"
                              className={`obs-tool-chip ${activeToolFilter === null ? "is-active" : ""}`}
                              onClick={() => setActiveToolFilter(null)}
                            >
                              {t("work:obs.toolFilterAll", { count: activeUnitSteps.length })}
                            </button>
                            {activeUnitTools.map((tool) => {
                              const lbl = formatToolLabel(tool);
                              const isActChip = activeToolFilter === tool.key;
                              return (
                                <button
                                  key={tool.key}
                                  type="button"
                                  className={`obs-tool-chip ${
                                    tool.kind === "mcp"
                                      ? "is-mcp"
                                      : tool.kind === "command"
                                        ? "is-cmd"
                                        : ""
                                  } ${tool.errorCount > 0 ? "is-err" : ""} ${
                                    isActChip ? "is-active" : ""
                                  }`}
                                  title={
                                    tool.errorCount > 0
                                      ? `${lbl} ×${tool.count} · ${t("work:obs.toolErrorsTip", { count: tool.errorCount })}`
                                      : `${lbl} ×${tool.count}`
                                  }
                                  onClick={() =>
                                    setActiveToolFilter((cur) =>
                                      cur === tool.key ? null : tool.key
                                    )
                                  }
                                >
                                  {tool.errorCount > 0 && (
                                    <span className="obs-tool-err-dot" aria-hidden="true" />
                                  )}
                                  <span>{lbl}</span>
                                  <span className="obs-tool-cnt">×{tool.count}</span>
                                </button>
                              );
                            })}
                          </div>
                        )}

                        {activeUnitSteps.length === 0 && !activeUnitLive?.stream_text?.trim() ? (
                          activeUnit.error?.trim() ? (
                            <div className="obs-trace-item is-error">
                              <div className="obs-trace-rail">
                                <span className="obs-trace-dot is-amber" />
                              </div>
                              <div className="obs-trace-content">
                                <div className="obs-trace-row-top">
                                  <span className="obs-trace-title">
                                    {t("work:obs.errorTraceFallbackTitle")}
                                  </span>
                                </div>
                                <div className="obs-trace-detail">{activeUnit.error.trim()}</div>
                              </div>
                            </div>
                          ) : activeUnit.summary?.trim() ? (
                            <div className="obs-trace-item">
                              <div className="obs-trace-rail">
                                <span className="tr-check-dot is-sm">✓</span>
                              </div>
                              <div className="obs-trace-content">
                                <div className="obs-trace-row-top">
                                  <span className="obs-trace-title">
                                    {t("work:obs.summaryTraceFallbackTitle")}
                                  </span>
                                  {activeUnit.updated_at > 0 && (
                                    <span className="obs-trace-ts">
                                      {formatTimestamp(activeUnit.updated_at)}
                                    </span>
                                  )}
                                </div>
                                <div className="obs-trace-summary-md">
                                  <MarkdownView
                                    content={activeUnit.summary.trim()}
                                    baseCwd={activeUnitBaseCwd}
                                  />
                                </div>
                              </div>
                            </div>
                          ) : (
                            <div className="obs-insp-empty">{t("work:detail.liveNoActivityYet")}</div>
                          )
                        ) : (
                          filteredTraceSteps.map((step) => {
                            const isErr = step.status === "error";
                            const isRun = step.status === "running";
                            const durMs =
                              step.finished_at_ms && step.started_at_ms
                                ? Math.max(0, step.finished_at_ms - step.started_at_ms)
                                : isRun && step.started_at_ms
                                  ? Math.max(0, Date.now() - step.started_at_ms)
                                  : 0;
                            const durLabel = formatCompactDuration(durMs);
                            const stepDetailText =
                              step.detail || step.command || step.file_path || "";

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
                                    <div className="obs-trace-title-group">
                                      <span className="obs-trace-title">{step.title}</span>
                                      <span className="obs-step-kind-pill">
                                        {String(
                                          t(stepKindI18nKey(step.kind) as never, {
                                            defaultValue: step.kind,
                                          } as never)
                                        )}
                                      </span>
                                      {(step.added_lines || step.removed_lines) && (
                                        <span className="obs-step-diff-stat">
                                          {step.added_lines ? `+${step.added_lines}` : ""}
                                          {step.added_lines && step.removed_lines ? " " : ""}
                                          {step.removed_lines ? `-${step.removed_lines}` : ""}
                                        </span>
                                      )}
                                    </div>
                                    <span className={`obs-trace-ts ${isRun ? "is-primary" : ""}`}>
                                      {isRun
                                        ? durLabel
                                          ? `${t("work:obs.stepRunningNow")} · ${durLabel}`
                                          : t("work:obs.stepRunningNow")
                                        : `${formatClockMs(step.started_at_ms)}${
                                            durLabel ? ` · ${durLabel}` : ""
                                          }`}
                                    </span>
                                  </div>

                                  {isRun ? (
                                    <>
                                      {stepDetailText && (
                                        <div className="obs-trace-live-box">{stepDetailText}</div>
                                      )}
                                      <div className="obs-trace-live-prog">
                                        <div className="tr-progress-track is-blue">
                                          <div
                                            className="tr-progress-fill is-blue"
                                            style={{ width: `${Math.max(24, activeUnitPct)}%` }}
                                          />
                                        </div>
                                        <span>{activeUnitPct}%</span>
                                      </div>
                                    </>
                                  ) : (
                                    stepDetailText && (
                                      <div className="obs-trace-detail">{stepDetailText}</div>
                                    )
                                  )}
                                </div>
                              </div>
                            );
                          })
                        )}

                        {activeUnit.latest_verification && (
                          <div
                            className={`obs-trace-item ${
                              activeUnit.latest_verification.passed ? "" : "is-error"
                            }`}
                          >
                            <div className="obs-trace-rail">
                              {activeUnit.latest_verification.passed ? (
                                <span className="tr-check-dot is-sm">✓</span>
                              ) : (
                                <span className="obs-trace-dot is-amber" />
                              )}
                            </div>
                            <div className="obs-trace-content">
                              <div className="obs-trace-row-top">
                                <div className="obs-trace-title-group">
                                  <span className="obs-trace-title">
                                    {activeUnit.latest_verification.passed
                                      ? t("work:obs.verificationPassedTitle")
                                      : t("work:obs.verificationFailedTitle")}
                                  </span>
                                  {activeUnit.latest_verification.command_label && (
                                    <span className="obs-step-kind-pill">
                                      {activeUnit.latest_verification.command_label}
                                    </span>
                                  )}
                                </div>
                                {activeUnit.latest_verification.duration_ms >= 1000 && (
                                  <span className="obs-trace-ts">
                                    {formatCompactDuration(
                                      activeUnit.latest_verification.duration_ms
                                    )}
                                  </span>
                                )}
                              </div>
                              {activeUnit.latest_verification.summary && (
                                <div
                                  className={`obs-trace-detail ${
                                    activeUnit.latest_verification.passed ? "is-ok" : ""
                                  }`}
                                >
                                  {activeUnit.latest_verification.summary}
                                </div>
                              )}
                            </div>
                          </div>
                        )}

                        {activeUnitLive?.stream_text?.trim() && (
                          <div className="obs-trace-live-card">
                            <div className="obs-trace-row-top">
                              <span className="obs-trace-title">
                                {t("work:detail.liveOutputTitle")}
                              </span>
                              <span className="obs-live-pill-mini">
                                {t("work:board.badgeRunning")}
                              </span>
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
                    ) : inspectorTab === "io" ? (
                      /* Dedicated Input / Thinking / Output Inspector */
                      <div className="obs-io-stack">
                        {/* Input Block */}
                        <section className="obs-io-card">
                          <header className="obs-io-head">
                            <div className="obs-io-head-left">
                              <span className="obs-io-badge is-in">{t("work:obs.ioInputBadge")}</span>
                              <span className="obs-io-title">
                                {activeTelemetry.inputIsFullPrompt
                                  ? t("work:obs.ioFullPromptTitle")
                                  : t("work:obs.ioBriefFallbackTitle")}
                              </span>
                            </div>
                            <div className="obs-io-head-right">
                              <span className="obs-io-stat">
                                {activeTelemetry.totalInputTokens > 0
                                  ? `${formatCompactTokens(activeTelemetry.totalInputTokens)} tok`
                                  : `${formatCompactChars(activeTelemetry.inputChars)} ${t("work:obs.charsUnit")}`}
                              </span>
                              {activeTelemetry.inputText && (
                                <button
                                  type="button"
                                  className="obs-preview-open-btn"
                                  onClick={() =>
                                    void handleCopyText("input", activeTelemetry.inputText)
                                  }
                                >
                                  {copiedField === "input"
                                    ? t("work:obs.copiedBtn")
                                    : t("work:obs.copyBtn")}
                                </button>
                              )}
                            </div>
                          </header>

                          {linkedDocs.length > 0 && (
                            <div className="obs-io-docs-bar">
                              <span className="obs-io-docs-lbl">
                                {t("work:taskRoom.linkedDocsLabel")}
                              </span>
                              {linkedDocs.map((d) => (
                                <span key={d.id} className="obs-cli-pill">
                                  {d.title}
                                </span>
                              ))}
                            </div>
                          )}

                          <div className="obs-io-body">
                            {activeTelemetry.inputText ? (
                              <MarkdownView
                                content={activeTelemetry.inputText}
                                baseCwd={activeUnitBaseCwd}
                              />
                            ) : (
                              <div className="obs-insp-empty">{t("work:obs.ioEmptyInput")}</div>
                            )}
                          </div>
                        </section>

                        {/* Optional Collapsible Thinking Block */}
                        {activeTelemetry.thinkingText && (
                          <section className="obs-io-card is-thinking">
                            <header className="obs-io-head">
                              <div className="obs-io-head-left">
                                <span className="obs-io-badge is-think">
                                  {t("work:obs.ioThinkingBadge")}
                                </span>
                                <span className="obs-io-title">
                                  {activeTelemetry.reasoningTokens > 0
                                    ? `${formatCompactTokens(activeTelemetry.reasoningTokens)} tok`
                                    : `${formatCompactChars(activeTelemetry.thinkingText.length)} ${t("work:obs.charsUnit")}`}
                                </span>
                              </div>
                              <button
                                type="button"
                                className="obs-switcher-link"
                                onClick={() => setThinkingOpen((v) => !v)}
                              >
                                {thinkingOpen
                                  ? t("work:obs.collapseGroupBtn")
                                  : t("work:obs.expandGroupBtn")}
                              </button>
                            </header>
                            {thinkingOpen && (
                              <div className="obs-io-body">
                                <MarkdownView
                                  content={activeTelemetry.thinkingText}
                                  baseCwd={activeUnitBaseCwd}
                                />
                              </div>
                            )}
                          </section>
                        )}

                        {/* Output Block */}
                        <section className="obs-io-card">
                          <header className="obs-io-head">
                            <div className="obs-io-head-left">
                              <span className="obs-io-badge is-out">
                                {t("work:obs.ioOutputBadge")}
                              </span>
                              <span className="obs-io-title">
                                {t("work:obs.ioAgentOutputTitle")}
                              </span>
                            </div>
                            <div className="obs-io-head-right">
                              <span className="obs-io-stat">
                                {activeTelemetry.outputTokens > 0
                                  ? `${formatCompactTokens(activeTelemetry.outputTokens)} tok`
                                  : `${formatCompactChars(activeTelemetry.outputChars)} ${t("work:obs.charsUnit")}`}
                              </span>
                              {activeTelemetry.outputText && (
                                <button
                                  type="button"
                                  className="obs-preview-open-btn"
                                  onClick={() =>
                                    void handleCopyText("output", activeTelemetry.outputText)
                                  }
                                >
                                  {copiedField === "output"
                                    ? t("work:obs.copiedBtn")
                                    : t("work:obs.copyBtn")}
                                </button>
                              )}
                            </div>
                          </header>

                          <div className="obs-io-body">
                            {activeTelemetry.outputText ? (
                              <MarkdownView
                                content={activeTelemetry.outputText}
                                baseCwd={activeUnitBaseCwd}
                              />
                            ) : (
                              <div className="obs-insp-empty">{t("work:obs.ioEmptyOutput")}</div>
                            )}
                          </div>
                        </section>
                      </div>
                    ) : inspectorTab === "files" ? (
                      <div className="obs-artifacts-wrap">
                        {activeUnit.checkpoints.length > 1 && (
                          <div className="obs-cp-bar">
                            {activeUnit.checkpoints.map((cp) => (
                              <button
                                key={cp.id}
                                type="button"
                                className={`obs-cp-pill ${
                                  selectedCheckpointId === cp.id ? "active" : ""
                                }`}
                                onClick={() => setSelectedCheckpointId(cp.id)}
                              >
                                {t("work:obs.checkpointRoundLabel", { round: cp.round })}
                              </button>
                            ))}
                          </div>
                        )}

                        {displayedArtifacts.length === 0 ? (
                          <div className="obs-insp-empty">{t("work:detail.noArtifacts")}</div>
                        ) : (
                          <>
                            <div className="obs-files-list">
                              {displayedArtifacts.map((art) => {
                                const { fileName, dirName } = splitPathParts(art.relative_path);
                                const isSel = selectedArtifactPath === art.relative_path;
                                return (
                                  <button
                                    key={art.relative_path}
                                    type="button"
                                    className={`obs-file-row ${isSel ? "active" : ""}`}
                                    onClick={() => setSelectedArtifactPath(art.relative_path)}
                                  >
                                    {renderChangeKindBadge(art.change_kind)}
                                    <span className="obs-file-name" title={art.relative_path}>
                                      {fileName}
                                    </span>
                                    {dirName && (
                                      <span className="obs-file-dir" title={dirName}>
                                        {dirName}
                                      </span>
                                    )}
                                    <span className="obs-file-size">
                                      {formatFileSize(art.size_bytes)}
                                    </span>
                                  </button>
                                );
                              })}
                            </div>
                            {renderArtifactPreviewPane(displayedArtifacts)}
                          </>
                        )}
                      </div>
                    ) : inspectorTab === "artifacts" ? (
                      <div className="obs-artifacts-wrap">
                        {deliverableArtifacts.length === 0 ? (
                          <div className="obs-deliverables-empty">
                            <p>{t("work:obs.noDeliverablesHint")}</p>
                            {displayedArtifacts.length > 0 && (
                              <button
                                type="button"
                                className="obs-switcher-link"
                                onClick={() => setInspectorTab("files")}
                              >
                                {t("work:obs.viewChangedFilesLink", {
                                  count: displayedArtifacts.length,
                                })}
                              </button>
                            )}
                          </div>
                        ) : (
                          <>
                            <div className="obs-artifacts-tree-box">
                              <WorkArtifactTree
                                key={`${activeUnit.id}-deliv`}
                                artifacts={deliverableArtifacts}
                                selectedPath={selectedArtifactPath}
                                onSelect={setSelectedArtifactPath}
                              />
                            </div>
                            {renderArtifactPreviewPane(deliverableArtifacts)}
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
                                <span
                                  className={`obs-cli-pill ${
                                    item.tone === "ok"
                                      ? "is-ok"
                                      : item.tone === "warn"
                                        ? "is-warn"
                                        : ""
                                  }`}
                                >
                                  {item.badge}
                                </span>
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

                  {/* Sticky Footer Bar */}
                  <footer className="obs-insp-footer">
                    {isFinished ? (
                      <>
                        <div className="obs-foot-status">
                          <span
                            className={`obs-foot-dot ${
                              order.status === "delivered" ? "is-live" : "is-settled"
                            }`}
                          />
                          <span>
                            {order.status === "delivered"
                              ? t("work:obs.archivedReadOnlyLabel")
                              : t("work:obs.cancelledReadOnlyLabel")}
                          </span>
                        </div>
                        <div className="obs-foot-actions">
                          <button
                            type="button"
                            className="obs-foot-btn is-outline"
                            onClick={() =>
                              onOpenL1Artifacts ? onOpenL1Artifacts() : onBackToL1(false)
                            }
                          >
                            {onOpenL1Artifacts
                              ? t("work:obs.viewFinalArtifactsBtn")
                              : t("work:obs.backToOverviewBtn")}
                          </button>
                        </div>
                      </>
                    ) : nudgeOpen ? (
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
                              : `${t("work:board.metaUpdated")} ${formatTimestamp(
                                  order.updated_at
                                )}`}
                          </span>
                        </div>

                        <div className="obs-foot-actions">
                          <button
                            type="button"
                            className="obs-foot-btn is-outline"
                            disabled={busyAction}
                            onClick={() => setNudgeOpen(true)}
                          >
                            {t("work:obs.nudgeBtn")}
                          </button>
                          <button
                            type="button"
                            className={`obs-foot-btn ${
                              order.status === "running" ? "is-danger-outline" : "is-outline"
                            }`}
                            disabled={busyAction}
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
          </>
        )}
      </div>
    </div>
  );
};
