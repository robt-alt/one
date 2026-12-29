import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { isAsciiSubdirPath, suggestOneOutputSubdir } from "@/features/work/outputPath";
import { useWorkArtifactInspector } from "@/features/work/useWorkArtifactInspector";
import { WorkArtifactsPane } from "@/features/work/WorkArtifactsPane";
import { WorkCollapsibleSummary } from "@/features/work/WorkCollapsibleSummary";
import { WorkDeliveryFooter } from "@/features/work/WorkDeliveryFooter";
import { WorkLiveActivityPanel } from "@/features/work/WorkLiveActivityPanel";
import { WorkStageReviewSection } from "@/features/work/WorkStageReviewSection";
import { WorkUnitToolbar } from "@/features/work/WorkUnitToolbar";
import { ipc } from "@/shared/api/ipcClient";
import type {
  LiveWorkUnitState,
  RuntimeInteractionRequest,
  WorkOrder,
  WorkStage,
} from "@/shared/types/domain";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { RuntimeInteractionBanner } from "@/shared/ui/RuntimeInteractionBanner";
import { Select } from "@/shared/ui/Select";
import { normalizeAgentRoleKey } from "@/shared/utils/agentRoles";
import { hasZeroDiskArtifactsDelivery, workStatusBadgeClass } from "@/shared/utils/workOrder";

const ACTIVE_UNIT_STATUSES = new Set(["preparing", "running", "verifying"]);
const ATTENTION_UNIT_STATUSES = new Set(["failed", "changes_requested"]);

function isUnitLiveActive(
  unit: { id: string; status: string },
  orderRunning: boolean,
  liveWorkProgress: Record<string, LiveWorkUnitState>
): boolean {
  if (ACTIVE_UNIT_STATUSES.has(unit.status)) return true;
  if (orderRunning && unit.status === "pending") {
    const liveStatus = liveWorkProgress[unit.id]?.status;
    if (liveStatus && ACTIVE_UNIT_STATUSES.has(liveStatus)) return true;
  }
  return false;
}

/** Pick the highest-priority unit within a stage: pending approval -> running -> failed/rework -> paused pending -> first. */
function pickPreferredUnitId(
  stage: WorkStage | null | undefined,
  orderId: string,
  orderRunning: boolean,
  orderPaused: boolean,
  liveWorkProgress: Record<string, LiveWorkUnitState>,
  pendingInteractions: RuntimeInteractionRequest[]
): string | null {
  if (!stage || stage.units.length === 0) return null;
  const pendingUnitIds = new Set(
    pendingInteractions
      .filter((i) => i.order_id === orderId && Boolean(i.unit_id))
      .map((i) => i.unit_id)
  );
  const pendingHit = stage.units.find((u) => pendingUnitIds.has(u.id));
  if (pendingHit) return pendingHit.id;

  const runningHit = stage.units.find((u) =>
    isUnitLiveActive(u, orderRunning, liveWorkProgress)
  );
  if (runningHit) return runningHit.id;

  const attentionHit = stage.units.find((u) => ATTENTION_UNIT_STATUSES.has(u.status));
  if (attentionHit) return attentionHit.id;

  if (orderPaused) {
    const pausedHit = stage.units.find((u) => u.status === "pending");
    if (pausedHit) return pausedHit.id;
  }

  return stage.units[0].id;
}

/** Pick the active stage + unit when opening or switching to an order. */
function pickPreferredStageAndUnit(
  order: WorkOrder | null,
  liveWorkProgress: Record<string, LiveWorkUnitState>,
  pendingInteractions: RuntimeInteractionRequest[]
): { stageIdx: number; unitId: string | null } {
  if (!order || order.stages.length === 0) {
    return { stageIdx: 0, unitId: null };
  }
  const orderRunning = order.status === "running";
  const orderPaused = order.status === "paused";
  const pendingUnitIds = new Set(
    pendingInteractions
      .filter((i) => i.order_id === order.id && Boolean(i.unit_id))
      .map((i) => i.unit_id)
  );

  // 1. Any stage containing a unit awaiting human approval
  if (pendingUnitIds.size > 0) {
    for (let i = 0; i < order.stages.length; i += 1) {
      const hit = order.stages[i].units.find((u) => pendingUnitIds.has(u.id));
      if (hit) return { stageIdx: i, unitId: hit.id };
    }
  }

  // 2. Any stage with an actively executing unit
  for (let i = 0; i < order.stages.length; i += 1) {
    const hit = order.stages[i].units.find((u) =>
      isUnitLiveActive(u, orderRunning, liveWorkProgress)
    );
    if (hit) return { stageIdx: i, unitId: hit.id };
  }

  // 3. Fallback to the order's current_stage_index and its best unit
  const defaultStage = Math.min(
    Math.max(0, order.current_stage_index),
    Math.max(0, order.stages.length - 1)
  );
  return {
    stageIdx: defaultStage,
    unitId: pickPreferredUnitId(
      order.stages[defaultStage],
      order.id,
      orderRunning,
      orderPaused,
      liveWorkProgress,
      pendingInteractions
    ),
  };
}

interface WorkDeliveryDockProps {
  /** Explicit order ID (used in WorkHubView); if omitted, uses active/room orders. */
  orderId?: string | null;
  roomId?: string;
  /** When provided, renders the compact dock header with collapse control. */
  onCollapse?: () => void;
  /** Show jump-to-source-chat button (used in standalone WorkHubView). */
  showJumpToChat?: boolean;
  /** Hide the internal dock header when hosted inside full-page TaskDetailView. */
  hideHeader?: boolean;
  /** External L1/L2 layer preference ("artifacts" for L1, "activity" for L2). */
  preferredBodyTab?: "auto" | "activity" | "artifacts";
}

/**
 * Symmetric Right-Side Work & Delivery Inspector (reused inside Chat's right collapsible dock
 * and inside the standalone cross-project WorkHubView).
 */
export const WorkDeliveryDock: React.FC<WorkDeliveryDockProps> = ({
  orderId,
  roomId,
  onCollapse,
  showJumpToChat = false,
  hideHeader = false,
  preferredBodyTab,
}) => {
  const { t, i18n } = useTranslation(["work", "common", "errors"]);
  const workOrders = useAppStore((s) => s.workOrders);
  const rooms = useAppStore((s) => s.rooms);
  const agents = useAppStore((s) => s.agents);
  const activeWorkOrderId = useAppStore((s) => s.activeWorkOrderId);
  const liveWorkProgress = useAppStore((s) => s.liveWorkProgress);
  const workUnitLogs = useAppStore((s) => s.workUnitLogs);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const selectWorkOrder = useAppStore((s) => s.selectWorkOrder);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openLocalFileDock = useAppStore((s) => s.openLocalFileDock);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const scopedOrders = useMemo(() => {
    if (roomId) {
      return workOrders.filter((w) => w.source_room_id === roomId);
    }
    return workOrders;
  }, [workOrders, roomId]);

  const order: WorkOrder | null = useMemo(() => {
    const preferred = orderId ?? activeWorkOrderId;
    if (preferred) {
      const hit =
        scopedOrders.find((w) => w.id === preferred) ||
        workOrders.find((w) => w.id === preferred);
      if (hit) return hit;
    }
    return scopedOrders[0] || null;
  }, [orderId, activeWorkOrderId, scopedOrders, workOrders]);

  const [initialSelection] = useState(() =>
    pickPreferredStageAndUnit(order, liveWorkProgress, pendingInteractions)
  );
  const [selectedStageIdx, setSelectedStageIdx] = useState(initialSelection.stageIdx);
  const [selectedUnitId, setSelectedUnitId] = useState<string | null>(initialSelection.unitId);
  const activeStageTabRef = useRef<HTMLButtonElement | null>(null);
  const activeUnitPillRef = useRef<HTMLButtonElement | null>(null);
  const [showVerifyLog, setShowVerifyLog] = useState(false);
  const [parentSummaryExpanded, setParentSummaryExpanded] = useState<boolean | null>(null);
  const [summaryExpanded, setSummaryExpanded] = useState<boolean | null>(null);
  const [reworkOpen, setReworkOpen] = useState(false);
  const [reworkFeedback, setReworkFeedback] = useState("");
  const [assignReviewOpen, setAssignReviewOpen] = useState(false);
  const prevStageFollowRef = useRef<{
    orderId: string;
    stageIdx: number;
    stageCount: number;
  } | null>(null);
  const [deliveryMode, setDeliveryMode] = useState("squash");
  const [fileDeliveryMode, setFileDeliveryMode] = useState<"one_outputs" | "apply_merge_back">(
    "one_outputs"
  );
  const [commitMsg, setCommitMsg] = useState("");
  const [targetSubdir, setTargetSubdir] = useState("");
  const subdirTouchedRef = useRef(false);
  const [applyDeletes, setApplyDeletes] = useState(false);
  const [busyAction, setBusyAction] = useState(false);
  const [userBodyTab, setUserBodyTab] = useState<"auto" | "activity" | "artifacts">(
    preferredBodyTab || "auto"
  );

  useEffect(() => {
    if (preferredBodyTab) {
      setUserBodyTab(preferredBodyTab);
    }
  }, [preferredBodyTab]);

  const activeStage = order?.stages[selectedStageIdx] || order?.stages[0] || null;
  const activeUnit = useMemo(() => {
    if (!activeStage) return null;
    if (selectedUnitId) {
      const hit = activeStage.units.find((u) => u.id === selectedUnitId);
      if (hit) return hit;
    }
    return activeStage.units[0] || null;
  }, [activeStage, selectedUnitId]);

  const {
    selectedCheckpointId,
    setSelectedCheckpointId,
    displayedArtifacts,
    selectedArtifactPath,
    setSelectedArtifactPath,
    preview,
    loadingPreview,
    resetSelection,
  } = useWorkArtifactInspector(order?.id ?? null, activeUnit);

  const fileProduceArtifactPaths = useMemo(() => {
    if (!order) return [] as string[];
    const fileUnits = order.stages
      .filter((s) => s.stage_kind === "produce")
      .flatMap((s) => s.units)
      .filter((u) => u.driver_id === "file_asset");
    return fileUnits.flatMap((u) => u.latest_artifacts.map((a) => a.relative_path));
  }, [order]);

  const suggestedOutputSubdir = useMemo(() => {
    if (!order) return "";
    const metaHint = order.stages
      .filter((s) => s.stage_kind === "produce")
      .flatMap((s) => s.units)
      .map((u) =>
        typeof u.sandbox_meta?.suggested_target_subdir === "string"
          ? u.sandbox_meta.suggested_target_subdir.trim()
          : ""
      )
      .find(Boolean);
    if (metaHint) return metaHint;
    return suggestOneOutputSubdir(
      order.title,
      order.id,
      order.created_at,
      fileProduceArtifactPaths
    );
  }, [order, fileProduceArtifactPaths]);

  // Keep stage/unit selections in sync when opening or switching orders,
  // auto-focusing the currently executing (or awaiting-approval) node.
  useEffect(() => {
    if (!order) return;
    const picked = pickPreferredStageAndUnit(order, liveWorkProgress, pendingInteractions);
    setSelectedStageIdx(picked.stageIdx);
    setSelectedUnitId(picked.unitId);
    const anyGitProduce = order.stages.some(
      (s) => s.stage_kind === "produce" && s.units.some((u) => u.driver_id === "git_worktree")
    );
    setDeliveryMode(anyGitProduce ? "squash" : "one_outputs");
    setFileDeliveryMode("one_outputs");
    subdirTouchedRef.current = false;
    setTargetSubdir(suggestedOutputSubdir);
    setUserBodyTab("auto");
    resetSelection();
    setReworkOpen(false);
    setReworkFeedback("");
    setAssignReviewOpen(false);
    setShowVerifyLog(false);
    setParentSummaryExpanded(null);
    setSummaryExpanded(null);
    prevStageFollowRef.current = {
      orderId: order.id,
      stageIdx: picked.stageIdx,
      stageCount: order.stages.length,
    };
  }, [order?.id]);

  // Auto-follow when the active order advances or dynamically appends a running Review stage.
  useEffect(() => {
    if (!order) return;
    const prev = prevStageFollowRef.current;
    const clampedIdx = Math.min(
      Math.max(0, order.current_stage_index),
      Math.max(0, order.stages.length - 1)
    );
    if (
      prev &&
      prev.orderId === order.id &&
      order.status === "running" &&
      (clampedIdx !== prev.stageIdx || order.stages.length > prev.stageCount)
    ) {
      const picked = pickPreferredStageAndUnit(order, liveWorkProgress, pendingInteractions);
      setSelectedStageIdx(picked.stageIdx);
      setSelectedUnitId(picked.unitId);
      setUserBodyTab("auto");
      setSummaryExpanded(null);
    }
    prevStageFollowRef.current = {
      orderId: order.id,
      stageIdx: clampedIdx,
      stageCount: order.stages.length,
    };
  }, [order?.id, order?.status, order?.current_stage_index, order?.stages.length]);

  // Refine default `one-outputs/YYYY-MM-DD/<slug>` once sandbox artifacts arrive (unless manually edited).
  useEffect(() => {
    if (!order || subdirTouchedRef.current || !suggestedOutputSubdir) return;
    setTargetSubdir(suggestedOutputSubdir);
  }, [order?.id, suggestedOutputSubdir]);

  // Keep the focused stage tab and unit pill visible in horizontally scrollable strips.
  useEffect(() => {
    activeStageTabRef.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
    activeUnitPillRef.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [order?.id, selectedStageIdx, activeUnit?.id]);

  const dockRoom = roomId ? rooms.find((r) => r.id === roomId) || null : null;
  if (!order) {
    return (
      <div className="wk-dock-empty">
        <div className="wk-dock-empty-title">{t("work:dock.noOrderInRoom")}</div>
        {roomId && !dockRoom?.dissolved_at && (
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => openModal({ type: "createWorkOrder", prefill: { roomId } })}
          >
            {t("work:dock.createFromRoom")}
          </button>
        )}
      </div>
    );
  }

  const liveProg = activeUnit ? liveWorkProgress[activeUnit.id] : undefined;
  const savedUnitLog = activeUnit ? workUnitLogs[activeUnit.id] : undefined;
  const unitActivityState = liveProg || savedUnitLog;
  const persistedUnitSteps = activeUnit?.activity_steps || [];
  const hasPersistedSteps = persistedUnitSteps.length > 0;
  const effectiveUnitStatus =
    order.status === "running" &&
    liveProg &&
    (liveProg.status === "preparing" ||
      liveProg.status === "running" ||
      liveProg.status === "verifying")
      ? liveProg.status
      : activeUnit?.status || "pending";
  const isUnitRunning =
    effectiveUnitStatus === "preparing" ||
    effectiveUnitStatus === "running" ||
    effectiveUnitStatus === "verifying";
  const isBlankSandboxUnit = Boolean(activeUnit?.sandbox_meta?.blank_sandbox === true);
  const isLazyInPlaceUnit = Boolean(activeUnit?.sandbox_meta?.lazy_inplace === true);
  const activeAgent = activeUnit ? agents.find((a) => a.id === activeUnit.agent_id) || null : null;
  const isGitUnit = activeUnit?.driver_id === "git_worktree";
  const isKnowledgeUnit = activeUnit?.driver_id === "knowledge_doc";
  const sourceRoom = order.source_room_id
    ? rooms.find((r) => r.id === order.source_room_id) || null
    : null;
  const isSourceRoomDissolved = Boolean(sourceRoom?.dissolved_at);
  const canPostToSourceRoom = Boolean(sourceRoom && !sourceRoom.dissolved_at);
  const canStart =
    !isSourceRoomDissolved &&
    (order.status === "pending_approval" ||
      order.status === "paused" ||
      order.status === "awaiting_stage_gate" ||
      order.status === "failed");
  const canStop = !isSourceRoomDissolved && order.status === "running";
  const canDeliverOrder =
    !isSourceRoomDissolved &&
    (order.status === "ready_to_deliver" ||
      order.status === "awaiting_stage_gate" ||
      order.status === "awaiting_review");
  const hasGitProduce = order.stages.some(
    (s) => s.stage_kind === "produce" && s.units.some((u) => u.driver_id === "git_worktree")
  );
  const hasFileProduce = order.stages.some(
    (s) => s.stage_kind === "produce" && s.units.some((u) => u.driver_id === "file_asset")
  );
  const firstFileProduceUnit = order.stages
    .filter((s) => s.stage_kind === "produce")
    .flatMap((s) => s.units)
    .find((u) => u.driver_id === "file_asset");
  const blankSandboxUnit = order.stages
    .filter((s) => s.stage_kind === "produce")
    .flatMap((s) => s.units)
    .find((u) => u.sandbox_meta?.blank_sandbox === true);
  const hasBlankSandboxProduce = Boolean(blankSandboxUnit);
  const isInPlaceFileOrder = order.isolation_mode === "in_place" && hasFileProduce;
  const usesIsolatedOutputSubdir =
    hasBlankSandboxProduce ||
    (hasFileProduce && !isInPlaceFileOrder && fileDeliveryMode === "one_outputs");
  const outputPreviewBaseCwd =
    blankSandboxUnit?.target_cwd || firstFileProduceUnit?.target_cwd || "";
  const isKnowledgeOnlyOrder = hasZeroDiskArtifactsDelivery(order);
  const produceStages = order.stages.filter((s) => s.stage_kind === "produce");
  const produceAgentIds = new Set<string>(
    produceStages.flatMap((s) => s.units.map((u) => u.agent_id))
  );
  if (order.parent_agent_id?.trim()) {
    produceAgentIds.add(order.parent_agent_id.trim());
  }
  const hasIntactSandboxForReview =
    produceStages.length > 0 &&
    (isKnowledgeOnlyOrder ||
      produceStages.some((s) =>
        s.units.some(
          (u) =>
            u.driver_id !== "knowledge_doc" &&
            (Boolean(u.sandbox_path?.trim()) || order.isolation_mode === "in_place")
        )
      ));
  const canAssignReview =
    !isSourceRoomDissolved &&
    hasIntactSandboxForReview &&
    order.status !== "running" &&
    order.status !== "paused" &&
    order.status !== "delivered" &&
    order.status !== "cancelled" &&
    order.status !== "pending_approval";
  const hasAnyReviewStage = order.stages.some((s) => s.stage_kind === "review");
  const sourceRoomHasDedicatedReviewer = Boolean(
    sourceRoom &&
      !sourceRoom.dissolved_at &&
      sourceRoom.members.some(
        (m) =>
          m.id !== sourceRoom.admin_agent_id &&
          !produceAgentIds.has(m.id) &&
          normalizeAgentRoleKey(m.title) === "review"
      )
  );
  const showNoReviewerNotice =
    canAssignReview &&
    !isKnowledgeOnlyOrder &&
    order.status === "ready_to_deliver" &&
    !hasAnyReviewStage &&
    !sourceRoomHasDedicatedReviewer;

  const formatVerdictLabel = (verdict: string): string => {
    if (verdict === "approved") return t("work:detail.reviewApproved");
    if (verdict === "changes_requested") return t("work:detail.reviewRejected");
    if (verdict === "blocked_upstream") return t("work:detail.reviewBlockedUpstream");
    return t("work:detail.reviewUncertain");
  };
  const combinedConclusionText =
    order.parent_summary?.trim() ||
    order.stages
      .flatMap((st) =>
        st.stage_kind === "produce"
          ? st.units
              .filter((u) => u.summary.trim())
              .map((u) => `## ${st.title} · ${u.title}\n\n${u.summary.trim()}`)
          : st.reviews
              .slice(0, Math.max(1, st.units.length))
              .map(
                (r) =>
                  `### ${st.title} · ${r.reviewer_name} (${formatVerdictLabel(r.verdict)})\n\n${r.summary.trim()}`
              )
      )
      .join("\n\n");

  const handleApprove = async () => {
    setBusyAction(true);
    try {
      await ipc.approveWorkOrder(order.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleStopOrder = async () => {
    setBusyAction(true);
    try {
      await ipc.stopWorkOrder(order.id);
      toast(t("work:detail.stoppedToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleRetryWithMode = async (mode: "blank_sandbox" | "in_place") => {
    setBusyAction(true);
    try {
      await ipc.retryWorkOrderWithMode(order.id, mode);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleDeliver = async () => {
    if (usesIsolatedOutputSubdir && !isKnowledgeOnlyOrder) {
      if (!targetSubdir.trim()) {
        toast(t("work:detail.targetSubdirRequired"));
        return;
      }
      if (!isAsciiSubdirPath(targetSubdir.trim())) {
        toast(t("work:detail.targetSubdirAsciiOnly"));
        return;
      }
    }
    setBusyAction(true);
    try {
      const effectiveMode = hasGitProduce ? deliveryMode : fileDeliveryMode;
      await ipc.deliverWorkOrder(order.id, {
        mode: effectiveMode,
        commit_message: commitMsg.trim(),
        apply_deletes: usesIsolatedOutputSubdir ? false : applyDeletes,
        cleanup_sandboxes: true,
        target_subdir: usesIsolatedOutputSubdir ? targetSubdir.trim() : "",
      });
      toast(t("work:detail.deliveredToast", { title: order.title }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleSendRework = async () => {
    if (!reworkFeedback.trim()) return;
    setBusyAction(true);
    try {
      const targetUnitIds =
        activeStage?.stage_kind === "produce" && activeUnit ? [activeUnit.id] : [];
      await ipc.reworkWorkOrder(order.id, {
        feedback: reworkFeedback.trim(),
        target_unit_ids: targetUnitIds,
      });
      toast(t("work:detail.reworkSentToast"));
      setReworkFeedback("");
      setReworkOpen(false);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleAssignReviewers = async (agentIds: string[]) => {
    if (agentIds.length === 0) return;
    setBusyAction(true);
    try {
      const updated = await ipc.appendWorkReviewStage(order.id, agentIds);
      const nextIdx = Math.max(0, updated.stages.length - 1);
      setSelectedStageIdx(nextIdx);
      setSelectedUnitId(updated.stages[nextIdx]?.units[0]?.id || null);
      setAssignReviewOpen(false);
      toast(t("work:detail.assignReviewStartedToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleRestoreCheckpoint = () => {
    if (!activeUnit || !selectedCheckpointId) return;
    const cp = activeUnit.checkpoints.find((c) => c.id === selectedCheckpointId);
    if (!cp) return;
    openModal({
      type: "confirm",
      title: t("work:detail.restoreConfirmTitle"),
      message: t("work:detail.restoreConfirmMsg", {
        unit: activeUnit.title,
        round: cp.round,
      }),
      danger: true,
      confirmLabel: t("work:detail.restoreBtn"),
      onConfirm: async () => {
        await ipc.restoreWorkCheckpoint(order.id, activeUnit.id, cp.id);
        toast(t("work:detail.restoredToast", { round: cp.round }));
      },
    });
  };

  const handleCancelOrder = () => {
    openModal({
      type: "confirm",
      title: t("work:detail.cancelConfirmTitle"),
      message: t("work:detail.cancelConfirmMsg", { title: order.title }),
      danger: true,
      confirmLabel: t("work:detail.cancelOrderBtn"),
      onConfirm: async () => {
        await ipc.cancelWorkOrder(order.id, true);
        toast(t("work:detail.cancelledToast"));
      },
    });
  };

  const handleDeleteOrder = () => {
    openModal({
      type: "confirm",
      title: t("work:detail.deleteConfirmTitle"),
      message: t("work:detail.deleteConfirmMsg", { title: order.title }),
      danger: true,
      confirmLabel: t("work:detail.deleteOrderBtn"),
      onConfirm: async () => {
        await ipc.deleteWorkOrder(order.id);
        selectWorkOrder(null);
        toast(t("work:detail.deletedToast", { title: order.title }));
      },
    });
  };

  const handleOpenExternal = async (target: string, relPath?: string | null) => {
    if (!activeUnit) return;
    try {
      await ipc.openWorkExternally(order.id, activeUnit.id, relPath ?? null, target);
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const activeUnitBaseCwd = activeUnit
    ? order.status === "delivered" || order.status === "cancelled"
      ? activeUnit.target_cwd
      : activeUnit.sandbox_path || activeUnit.target_cwd
    : "";
  const cleanUnitBaseCwd = activeUnitBaseCwd.trim().replace(/[\\/]+$/, "");
  const artifactRelDir = preview?.relative_path
    ? preview.relative_path.replace(/\\/g, "/").split("/").slice(0, -1).join("/")
    : "";
  const artifactBaseCwd =
    cleanUnitBaseCwd && artifactRelDir
      ? `${cleanUnitBaseCwd}/${artifactRelDir}`
      : cleanUnitBaseCwd;

  const handleSelectTimelineFile = (rawPath: string) => {
    const cleaned = rawPath.trim().replace(/\\/g, "/");
    if (!cleaned) return;
    const normalizedBase = cleanUnitBaseCwd.replace(/\\/g, "/");
    let rel = cleaned;
    if (normalizedBase && rel.startsWith(`${normalizedBase}/`)) {
      rel = rel.slice(normalizedBase.length + 1);
    }
    rel = rel.replace(/^\.\//, "");
    const matched =
      displayedArtifacts.find((a) => a.relative_path === rel) ||
      displayedArtifacts.find(
        (a) => rel.endsWith(`/${a.relative_path}`) || a.relative_path.endsWith(`/${rel}`)
      );
    if (matched) {
      setSelectedArtifactPath(matched.relative_path);
      setUserBodyTab("artifacts");
      return;
    }
    openLocalFileDock(rawPath, activeUnitBaseCwd);
  };

  return (
    <div className="wk-dock">
      {/* Header */}
      {!hideHeader && (
      <div className="wk-dock-header">
        <div className="wk-dock-title-block">
          {scopedOrders.length > 1 && onCollapse ? (
            <div style={{ minWidth: 160, maxWidth: 240 }}>
              <Select
                value={order.id}
                onChange={(id) => selectWorkOrder(id)}
                options={scopedOrders.map((o) => ({ value: o.id, label: o.title }))}
              />
            </div>
          ) : (
            <h3 className="wk-dock-title" title={order.title}>
              {order.title}
            </h3>
          )}
          <span className={`badge ${workStatusBadgeClass(order.status)}`}>
            {String(
              t(`work:status.${order.status}` as never, { defaultValue: order.status } as never)
            )}
          </span>
          {isSourceRoomDissolved && (
            <span className="badge">{t("work:detail.dissolvedReadOnlyBadge")}</span>
          )}
        </div>

        <div className="wk-dock-head-acts">
          {showJumpToChat && order.source_room_id && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void selectRoom(order.source_room_id)}
            >
              {t("work:hub.jumpToChat")}
            </button>
          )}
          {onCollapse && (
            <button
              type="button"
              className="icon-only-btn"
              title={t("work:dock.collapseTip")}
              aria-label={t("work:dock.collapseTip")}
              onClick={onCollapse}
            >
              ✕
            </button>
          )}
        </div>
      </div>
      )}

      {/* Serial Stage Stepper */}
      {order.stages.length > 1 && (
        <div className="wk-stage-bar">
          {order.stages.map((st, idx) => (
            <button
              key={st.id}
              ref={selectedStageIdx === idx ? activeStageTabRef : undefined}
              type="button"
              className={`wk-stage-tab is-${st.status} ${selectedStageIdx === idx ? "active" : ""}`}
              onClick={() => {
                setSelectedStageIdx(idx);
                setSelectedUnitId(
                  pickPreferredUnitId(
                    st,
                    order.id,
                    order.status === "running",
                    order.status === "paused",
                    liveWorkProgress,
                    pendingInteractions
                  )
                );
                setUserBodyTab("auto");
                setSummaryExpanded(null);
              }}
            >
              <span className="wk-stage-num">{idx + 1}</span>
              <span>{st.title}</span>
              {st.units.length > 1 && <span className="wk-stage-par">×{st.units.length}</span>}
            </button>
          ))}
        </div>
      )}

      {/* Parallel Units switcher within active Stage */}
      {activeStage && activeStage.units.length > 1 && (
        <div className="wk-unit-pills">
          {activeStage.units.map((u) => {
            const isSelected = activeUnit?.id === u.id;
            const liveStatus =
              order.status === "running" && u.status === "pending"
                ? liveWorkProgress[u.id]?.status
                : undefined;
            const pillStatus =
              liveStatus && ACTIVE_UNIT_STATUSES.has(liveStatus) ? liveStatus : u.status;
            return (
              <button
                key={u.id}
                ref={isSelected ? activeUnitPillRef : undefined}
                type="button"
                className={`wk-unit-pill ${isSelected ? "active" : ""}`}
                onClick={() => {
                  setSelectedUnitId(u.id);
                  setUserBodyTab("auto");
                }}
              >
                <span className={`wk-unit-dot is-${pillStatus}`} />
                <span>{u.title}</span>
                {activeStage.stage_kind === "produce" && u.driver_id !== "knowledge_doc" && (
                  <span className="wk-unit-pill-cnt">{u.latest_artifacts.length}</span>
                )}
              </button>
            );
          })}
        </div>
      )}

      {/* Main Scroll Body */}
      <div className="wk-dock-body">
        {order.parent_summary &&
          order.parent_summary.trim().length > 0 &&
          (() => {
            const isParentOpen =
              parentSummaryExpanded !== null
                ? parentSummaryExpanded
                : isKnowledgeOnlyOrder && !isUnitRunning;
            return (
              <WorkCollapsibleSummary
                variant="parent"
                title={t("work:detail.parentSummaryTitle")}
                hint={t("work:detail.parentSummaryHint")}
                content={order.parent_summary}
                baseCwd={activeUnitBaseCwd}
                expanded={isParentOpen}
                onToggle={() => setParentSummaryExpanded(!isParentOpen)}
              />
            );
          })()}

        {activeUnit && (
          <>
            <WorkUnitToolbar
              orderStatus={order.status}
              activeStage={activeStage}
              activeUnit={activeUnit}
              activeAgent={activeAgent}
              isGitUnit={isGitUnit}
              isKnowledgeUnit={isKnowledgeUnit}
              isBlankSandboxUnit={isBlankSandboxUnit}
              isLazyInPlaceUnit={isLazyInPlaceUnit}
              isSourceRoomDissolved={isSourceRoomDissolved}
              selectedCheckpointId={selectedCheckpointId}
              onSelectCheckpoint={setSelectedCheckpointId}
              onRestoreCheckpoint={handleRestoreCheckpoint}
              onOpenExternal={(target) => void handleOpenExternal(target)}
            />

            {activeUnit.error &&
              (() => {
                const errCode =
                  typeof activeUnit.sandbox_meta?.error_code === "string"
                    ? activeUnit.sandbox_meta.error_code
                    : "";
                const errParams =
                  activeUnit.sandbox_meta?.error_params &&
                  typeof activeUnit.sandbox_meta.error_params === "object"
                    ? (activeUnit.sandbox_meta.error_params as Record<string, unknown>)
                    : undefined;
                const isLegacyOversized =
                  !errCode &&
                  activeUnit.error.includes("exceeds the file-sandbox safety limit");
                const isOversizedSandboxError =
                  errCode === "work.sandbox_dir_too_large" || isLegacyOversized;
                const displayUnitError =
                  activeUnit.error === "interrupted_by_restart"
                    ? t("work:detail.interruptedByRestart")
                    : errCode && i18n.exists(errCode, { ns: "errors" })
                      ? String(t(`errors:${errCode}` as never, (errParams || {}) as never))
                      : isLegacyOversized
                        ? t("work:detail.oversizedSandboxLegacyError")
                        : activeUnit.error;
                const showOversizedRecovery =
                  isOversizedSandboxError &&
                  !isSourceRoomDissolved &&
                  order.status === "failed";
                return (
                  <div className="wk-error-banner">
                    <div>{displayUnitError}</div>
                    {showOversizedRecovery && (
                      <div className="wk-error-recovery">
                        <span className="wk-error-recovery-hint">
                          {t("work:detail.oversizedRecoveryHint")}
                        </span>
                        <div className="wk-error-recovery-actions">
                          <button
                            type="button"
                            className="btn btn-sm btn-primary"
                            disabled={busyAction}
                            onClick={() => void handleRetryWithMode("blank_sandbox")}
                          >
                            {t("work:detail.retryBlankSandboxBtn")}
                          </button>
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busyAction}
                            onClick={() => void handleRetryWithMode("in_place")}
                          >
                            {t("work:detail.retryLazyInPlaceBtn")}
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                );
              })()}

            <RuntimeInteractionBanner
              items={pendingInteractions.filter((i) => i.order_id === order.id)}
              variant="workbench"
            />

            {order.status === "paused" && !isUnitRunning && (
              <div className="wk-notice-banner">
                <span className="wk-notice-banner-text">
                  {t("work:detail.pausedResumeNotice")}
                </span>
              </div>
            )}

            {showNoReviewerNotice && (
              <div className="wk-notice-banner">
                <span className="wk-notice-banner-text">
                  {t("work:detail.noReviewerNotice")}
                </span>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={busyAction}
                  onClick={() => {
                    setReworkOpen(false);
                    setAssignReviewOpen(true);
                  }}
                >
                  {t("work:detail.assignReviewBtn")}
                </button>
              </div>
            )}

            {activeStage?.stage_kind === "produce" &&
              activeStage.role_key === "execution" &&
              !isKnowledgeUnit &&
              !isUnitRunning &&
              activeUnit.status === "completed" &&
              activeUnit.checkpoints.length > 0 &&
              displayedArtifacts.length === 0 && (
                <div className="wk-warn-banner">
                  <span>{t("work:detail.zeroArtifactsGuard")}</span>
                  {!isSourceRoomDissolved &&
                    order.status !== "running" &&
                    order.status !== "delivered" && (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => {
                          setReworkOpen(true);
                          if (!reworkFeedback.trim()) {
                            setReworkFeedback(t("work:detail.zeroArtifactsReworkPrefill"));
                          }
                        }}
                      >
                        {t("work:detail.zeroArtifactsReworkBtn")}
                      </button>
                    )}
                </div>
              )}

            <WorkStageReviewSection
              verification={activeUnit.latest_verification}
              showVerifyLog={showVerifyLog}
              onToggleVerifyLog={() => setShowVerifyLog((v) => !v)}
              stage={activeStage}
              baseCwd={activeUnitBaseCwd}
            />

            {isKnowledgeUnit ? (
              (() => {
                const hasSummary = Boolean(activeUnit.summary?.trim());
                const hasActivity =
                  isUnitRunning || Boolean(unitActivityState) || hasPersistedSteps;
                const resolvedKnowledgeTab: "activity" | "artifacts" = !hasActivity
                  ? "artifacts"
                  : userBodyTab === "auto"
                    ? isUnitRunning || !hasSummary
                      ? "activity"
                      : "artifacts"
                    : userBodyTab;
                return (
                  <>
                    {hasSummary && hasActivity && (
                      <div className="wk-body-tabs">
                        <button
                          type="button"
                          className={`wk-body-tab ${resolvedKnowledgeTab === "artifacts" ? "active" : ""}`}
                          onClick={() => setUserBodyTab("artifacts")}
                        >
                          <span>{t("work:detail.tabConclusion")}</span>
                        </button>
                        <button
                          type="button"
                          className={`wk-body-tab ${resolvedKnowledgeTab === "activity" ? "active" : ""}`}
                          onClick={() => setUserBodyTab("activity")}
                        >
                          {isUnitRunning && <span className="tc-live-dot" />}
                          <span>{t("work:detail.tabActivity")}</span>
                        </button>
                      </div>
                    )}
                    {resolvedKnowledgeTab === "activity" && hasActivity ? (
                      <WorkLiveActivityPanel
                        key={activeUnit.id}
                        unit={activeUnit}
                        agent={activeAgent}
                        liveState={unitActivityState}
                        isRunning={isUnitRunning}
                        effectiveStatus={effectiveUnitStatus}
                        onSelectArtifactFile={handleSelectTimelineFile}
                      />
                    ) : (
                      hasSummary && (
                        <div className="wk-unit-summary is-expanded">
                          <MarkdownView content={activeUnit.summary} baseCwd={activeUnitBaseCwd} />
                        </div>
                      )
                    )}
                  </>
                );
              })()
            ) : (
              <>
                {activeUnit.summary &&
                  !(activeStage?.stage_kind === "review" && activeStage.reviews.length > 0) &&
                  (() => {
                    if (displayedArtifacts.length === 0) {
                      return (
                        <div className="wk-unit-summary">
                          <MarkdownView content={activeUnit.summary} baseCwd={activeUnitBaseCwd} />
                        </div>
                      );
                    }
                    const isSummaryOpen = summaryExpanded === true;
                    return (
                      <WorkCollapsibleSummary
                        variant="unit"
                        title={t("work:detail.summaryLabel")}
                        content={activeUnit.summary}
                        baseCwd={activeUnitBaseCwd}
                        expanded={isSummaryOpen}
                        onToggle={() => setSummaryExpanded(!isSummaryOpen)}
                      />
                    );
                  })()}

                {activeStage?.stage_kind !== "produce" &&
                  (isUnitRunning || Boolean(unitActivityState) || hasPersistedSteps) && (
                    <WorkLiveActivityPanel
                      key={activeUnit.id}
                      unit={activeUnit}
                      agent={activeAgent}
                      liveState={unitActivityState}
                      isRunning={isUnitRunning}
                      effectiveStatus={effectiveUnitStatus}
                      onSelectArtifactFile={handleSelectTimelineFile}
                    />
                  )}
              </>
            )}

            {activeStage?.stage_kind === "produce" && !isKnowledgeUnit && (
              <WorkArtifactsPane
                activeUnit={activeUnit}
                activeAgent={activeAgent}
                unitActivityState={unitActivityState}
                hasPersistedSteps={hasPersistedSteps}
                isUnitRunning={isUnitRunning}
                effectiveUnitStatus={effectiveUnitStatus}
                userBodyTab={userBodyTab}
                onChangeBodyTab={setUserBodyTab}
                displayedArtifacts={displayedArtifacts}
                selectedArtifactPath={selectedArtifactPath}
                onSelectArtifactPath={setSelectedArtifactPath}
                loadingPreview={loadingPreview}
                preview={preview}
                selectedCheckpointId={selectedCheckpointId}
                artifactBaseCwd={artifactBaseCwd}
                canAnnotate={
                  !isSourceRoomDissolved &&
                  order.status !== "running" &&
                  order.status !== "delivered"
                }
                onAnnotate={(quote) => {
                  setReworkOpen(true);
                  setReworkFeedback((prev) => (prev ? `${prev}\n${quote}` : quote));
                }}
                onOpenArtifactExternal={(relPath) => void handleOpenExternal("default", relPath)}
                onSelectTimelineFile={handleSelectTimelineFile}
              />
            )}
          </>
        )}
      </div>

      {/* Footer Delivery / Approval / Rework / Review Assignment Controls */}
      <WorkDeliveryFooter
        order={order}
        sourceRoom={sourceRoom}
        agents={agents}
        produceAgentIds={produceAgentIds}
        isSourceRoomDissolved={isSourceRoomDissolved}
        canPostToSourceRoom={canPostToSourceRoom}
        canStart={canStart}
        canStop={canStop}
        canDeliverOrder={canDeliverOrder}
        canAssignReview={canAssignReview}
        isKnowledgeOnlyOrder={isKnowledgeOnlyOrder}
        hasGitProduce={hasGitProduce}
        hasFileProduce={hasFileProduce}
        hasBlankSandboxProduce={hasBlankSandboxProduce}
        isInPlaceFileOrder={isInPlaceFileOrder}
        usesIsolatedOutputSubdir={usesIsolatedOutputSubdir}
        outputPreviewBaseCwd={outputPreviewBaseCwd}
        combinedConclusionText={combinedConclusionText}
        busyAction={busyAction}
        assignReviewOpen={assignReviewOpen}
        onSetAssignReviewOpen={setAssignReviewOpen}
        onToggleAssignReview={() => {
          setReworkOpen(false);
          setAssignReviewOpen((v) => !v);
        }}
        onConfirmAssignReviewers={handleAssignReviewers}
        reworkOpen={reworkOpen}
        reworkFeedback={reworkFeedback}
        onChangeReworkFeedback={setReworkFeedback}
        onSetReworkOpen={setReworkOpen}
        onToggleRework={() => {
          setAssignReviewOpen(false);
          setReworkOpen((v) => !v);
        }}
        onSendRework={handleSendRework}
        deliveryMode={deliveryMode}
        onChangeDeliveryMode={setDeliveryMode}
        fileDeliveryMode={fileDeliveryMode}
        onChangeFileDeliveryMode={setFileDeliveryMode}
        commitMsg={commitMsg}
        onChangeCommitMsg={setCommitMsg}
        targetSubdir={targetSubdir}
        onChangeTargetSubdir={(val) => {
          subdirTouchedRef.current = true;
          setTargetSubdir(val);
        }}
        applyDeletes={applyDeletes}
        onChangeApplyDeletes={setApplyDeletes}
        onApprove={handleApprove}
        onStopOrder={handleStopOrder}
        onDeliver={handleDeliver}
        onCancelOrder={handleCancelOrder}
        onDeleteOrder={handleDeleteOrder}
        onSaveConclusionToSpace={() =>
          openModal({
            type: "projectDoc",
            existing: null,
            workspaceId: order.root_workspace_id,
            prefill: {
              title: order.title,
              category: "design",
              content: combinedConclusionText,
              source_room_id: order.source_room_id,
            },
          })
        }
      />
    </div>
  );
};
