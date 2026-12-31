import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { TaskCausalSwimlane } from "@/features/work/TaskCausalSwimlane";
import { TaskObservabilityView } from "@/features/work/TaskObservabilityView";
import { TaskQuestionSidebar } from "@/features/work/TaskQuestionSidebar";
import type {
  ProjectedTaskCard,
  TaskDynamicSpawnSpec,
  TaskQuestionCard,
} from "@/features/work/taskProjection";
import { WorkDeliveryDock } from "@/features/work/WorkDeliveryDock";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import type { Agent, ProjectDoc } from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { PlusIcon, RightPanelToggleIcon } from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";
import {
  getPrimaryExecutionWait,
  isAwaitingStageGateAction,
  isReadyToDeliverWorkOrder,
  needsHumanDecisionOnOrder,
  workWaitReasonI18nKey,
} from "@/shared/utils/workOrder";

interface TaskDetailViewProps {
  card: ProjectedTaskCard;
  allCards: ProjectedTaskCard[];
  onSelectOrder: (orderId: string) => void;
}

type TaskRoomTab = "overview" | "subtasks" | "artifacts";

/**
 * 01-E / 01-C / 01-D · Full-Page Task Collaboration Room & L2 Observability Drill-Down.
 * - L1 (`01-E`): Header (Breadcrumb + Status Pill + Three-Time Capsule + Stacked Participant Avatars +
 *   `拆分分支` & `结案归档` outline buttons) + 3 underline tabs (`总览` / `子任务` / `成果与依据`) +
 *   draggable split divider + 3-state Right Question/Decision Sidebar (Collapsed / 450px / 58% Focus).
 * - L2 (`01-D`): Clicking `进入观测 ›` switches full-page into `TaskObservabilityView` (dot-grid DAG +
 *   expandable multi-unit sub-huddle + 488px synchronized trace inspector; `Esc` returns to L1).
 */
export const TaskDetailView: React.FC<TaskDetailViewProps> = ({
  card,
  allCards,
  onSelectOrder,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const userProfile = useAppStore((s) => s.userProfile);
  const detailLayer = useAppStore((s) => s.activeWorkOrderLayer);
  const setDetailLayer = useAppStore((s) => s.setActiveWorkOrderLayer);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const saveTaskOrderMeta = useAppStore((s) => s.saveTaskOrderMeta);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const { order, meta } = card;
  const isFinished = order.status === "delivered" || order.status === "cancelled";
  const initialHasPendingDecision =
    !isFinished &&
    (pendingInteractions.some((i) => i.order_id === order.id) ||
      (meta?.questionCards || []).some((q) => !q.decided) ||
      needsHumanDecisionOnOrder(order));

  const [activeTab, setActiveTab] = useState<TaskRoomTab>("overview");
  const [sidebarOpen, setSidebarOpen] = useState(initialHasPendingDecision);
  const [sidebarWidth, setSidebarWidth] = useState(396);
  const [sidebarFocusWide, setSidebarFocusWide] = useState(false);
  const [activeQuestionId, setActiveQuestionId] = useState<string | null>(null);
  const [timePopOpen, setTimePopOpen] = useState(false);
  const [invitePopOpen, setInvitePopOpen] = useState(false);
  const [expectedDraft, setExpectedDraft] = useState(meta?.expectedTimeLabel || "");
  const [promisedDraft, setPromisedDraft] = useState(meta?.promisedTimeLabel || "");
  const [busyAction, setBusyAction] = useState(false);
  const [promotingSpawnId, setPromotingSpawnId] = useState<string | null>(null);
  const [retryingPlan, setRetryingPlan] = useState(false);
  const [ephemeralAgents, setEphemeralAgents] = useState<Agent[]>([]);

  const splitContainerRef = useRef<HTMLDivElement>(null);
  const timePopRef = useRef<HTMLDivElement>(null);
  const invitePopRef = useRef<HTMLDivElement>(null);
  const draggingRef = useRef(false);

  const closeTimePop = useCallback(() => setTimePopOpen(false), []);
  const closeInvitePop = useCallback(() => setInvitePopOpen(false), []);
  useDismissibleLayer(timePopRef, timePopOpen, closeTimePop);
  useDismissibleLayer(invitePopRef, invitePopOpen, closeInvitePop);

  useEffect(() => {
    setActiveTab("overview");
    setActiveQuestionId(null);
    setExpectedDraft(meta?.expectedTimeLabel || "");
    setPromisedDraft(meta?.promisedTimeLabel || "");
    const finished = order.status === "delivered" || order.status === "cancelled";
    const shouldAutoOpen =
      !finished &&
      (pendingInteractions.some((i) => i.order_id === order.id) ||
        (meta?.questionCards || []).some((q) => !q.decided) ||
        needsHumanDecisionOnOrder(order));
    setSidebarOpen(shouldAutoOpen);
    setSidebarFocusWide(false);
    // Only re-evaluate default open state when switching to a different task order.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [order.id]);

  // Pointer drag resizing for the Penpot 1px + 6×32 pill split divider
  const handleStartDragSplit = (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    draggingRef.current = true;
    const container = splitContainerRef.current;
    if (!container) return;

    const onMove = (ev: PointerEvent) => {
      if (!draggingRef.current) return;
      const rect = container.getBoundingClientRect();
      const rawRight = rect.right - ev.clientX;
      const minW = 340;
      const maxW = Math.max(460, Math.round(rect.width * 0.56));
      const clamped = Math.min(maxW, Math.max(minW, Math.round(rawRight)));
      setSidebarFocusWide(false);
      setSidebarWidth(clamped);
    };

    const onUp = () => {
      draggingRef.current = false;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  const parentCard = useMemo(
    () =>
      card.parentOrderId
        ? allCards.find((c) => c.order.id === card.parentOrderId) || null
        : null,
    [card.parentOrderId, allCards]
  );

  const childCards = useMemo(
    () =>
      card.childOrderIds
        .map((id) => allCards.find((c) => c.order.id === id))
        .filter((c): c is ProjectedTaskCard => Boolean(c)),
    [card.childOrderIds, allCards]
  );

  const linkedDocs = useMemo(() => {
    if (!order.source_doc_ids?.length) return [] as ProjectDoc[];
    return projectDocs.filter((d) => order.source_doc_ids.includes(d.id));
  }, [projectDocs, order.source_doc_ids]);

  const orderPendingInteractions = useMemo(
    () => pendingInteractions.filter((i) => i.order_id === order.id),
    [pendingInteractions, order.id]
  );

  const questionCards = meta?.questionCards || [];
  const activeQuestion = useMemo(() => {
    if (activeQuestionId) {
      const hit = questionCards.find((q) => q.id === activeQuestionId);
      if (hit) return hit;
    }
    return questionCards.find((q) => !q.decided) || questionCards[0] || null;
  }, [questionCards, activeQuestionId]);

  const designatedMembers = useMemo(
    () =>
      (meta?.designatedMemberIds || [])
        .map((id) => humanMembers.find((m) => m.id === id))
        .filter((m): m is NonNullable<typeof m> => Boolean(m)),
    [meta?.designatedMemberIds, humanMembers]
  );

  const pendingDecisionCount =
    orderPendingInteractions.length +
    questionCards.filter((q) => !q.decided).length;

  const handleUpsertQuestionCard = (next: TaskQuestionCard) => {
    const cur = meta?.questionCards || [];
    const exists = cur.some((q) => q.id === next.id);
    const updated = exists ? cur.map((q) => (q.id === next.id ? next : q)) : [next, ...cur];
    return saveTaskOrderMeta(order.id, { questionCards: updated });
  };

  const handleToggleQuestionFlag = (
    questionId: string,
    field: "understood" | "agreed" | "decided"
  ) => {
    const target = questionCards.find((q) => q.id === questionId);
    if (!target) return;
    handleUpsertQuestionCard({ ...target, [field]: !target[field] });
  };

  const handleCreateQuickQuestion = () => {
    const me = userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel");
    const created: TaskQuestionCard = {
      id: `qc_${Date.now()}`,
      code: `Q${questionCards.length + 1}`,
      title: t("work:taskRoom.defaultQuestionTitle", { title: order.title }),
      originalProblem: (meta?.rawInput || order.brief || order.title).trim(),
      initiatorName: me,
      deadlineLabel: meta?.promisedTimeLabel || meta?.expectedTimeLabel,
      understood: true,
      agreed: false,
      decided: false,
      alignmentItems: (meta?.contractItems || [])
        .filter((c) => c.text.trim())
        .map((c, idx) => ({
          id: `al_${idx}_${Date.now()}`,
          title: c.text.trim(),
          summary: c.defaultHint || "",
          status: c.kind === "gap" ? "pending" : "confirmed",
          confirmedBy: c.kind === "gap" ? undefined : me,
          pendingOwner: c.kind === "gap" ? me : undefined,
        })),
      discussions: [],
      createdAt: Math.floor(Date.now() / 1000),
    };
    handleUpsertQuestionCard(created);
    setActiveQuestionId(created.id);
    setSidebarOpen(true);
  };

  useEffect(() => {
    let cancelled = false;
    void ipc
      .listOrderEphemeralAgents(order.id)
      .then((list) => {
        if (!cancelled) setEphemeralAgents(list);
      })
      .catch(() => {
        if (!cancelled) setEphemeralAgents([]);
      });
    return () => {
      cancelled = true;
    };
  }, [order.id, order.stages.length, meta?.dynamicSpawns?.length]);

  const handleRetryPlan = async () => {
    setRetryingPlan(true);
    try {
      await ipc.planWorkOrder(order.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setRetryingPlan(false);
    }
  };

  const handlePromoteDynamicSpawn = async (spec: TaskDynamicSpawnSpec) => {
    if (spec.promotedAgentId || !spec.ephemeralAgentId) return;
    setPromotingSpawnId(spec.id);
    try {
      const promotedAgent = await ipc.promoteEphemeralAgent(spec.ephemeralAgentId, spec.name);
      const updated = (meta?.dynamicSpawns || []).map((item) =>
        item.id === spec.id ? { ...item, promotedAgentId: promotedAgent.id } : item
      );
      saveTaskOrderMeta(order.id, { dynamicSpawns: updated });
      toast(t("work:taskRoom.promoteSuccessToast", { name: promotedAgent.name }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setPromotingSpawnId(null);
    }
  };

  const handleApproveOrder = async () => {
    setBusyAction(true);
    try {
      await ipc.approveWorkOrder(order.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleReworkOrder = async (feedback: string) => {
    setBusyAction(true);
    try {
      await ipc.reworkWorkOrder(order.id, { feedback, target_unit_ids: [] });
      toast(t("work:detail.reworkSentToast"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleDeliverOrder = async () => {
    setBusyAction(true);
    try {
      await ipc.deliverWorkOrder(order.id, {
        mode: "squash",
        commit_message: "",
        apply_deletes: false,
        cleanup_sandboxes: true,
        target_subdir: "",
      });
      toast(t("work:detail.deliveredToast", { title: order.title }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setBusyAction(false);
    }
  };

  const handleArchiveAction = () => {
    if (isAwaitingStageGateAction(order) && !isReadyToDeliverWorkOrder(order)) {
      // 4.2 fix: `awaiting_stage_gate` MUST advance the stage gate via approve, NEVER route straight to deliver!
      void handleApproveOrder();
      return;
    }
    if (isReadyToDeliverWorkOrder(order)) {
      void handleDeliverOrder();
      return;
    }
    if (order.status === "delivered" || order.status === "cancelled") {
      toast(t("work:board.archivedReadOnlyFoot"));
      return;
    }
    openModal({
      type: "confirm",
      title: t("work:taskRoom.archiveConfirmTitle"),
      message: t("work:taskRoom.archiveConfirmMsg", { title: order.title }),
      confirmLabel: t("work:taskRoom.archiveBtn"),
      onConfirm: async () => {
        await ipc.cancelWorkOrder(order.id, true);
        toast(t("work:detail.cancelledToast"));
      },
    });
  };

  const handleToggleCollaborator = (memberId: string) => {
    const cur = meta?.designatedMemberIds || [];
    const next = cur.includes(memberId)
      ? cur.filter((id) => id !== memberId)
      : [...cur, memberId];
    saveTaskOrderMeta(order.id, { designatedMemberIds: next });
  };

  // Full-Page L2 Team Observability (`01-D`)
  if (detailLayer === "l2") {
    return (
      <TaskObservabilityView
        card={card}
        pendingDecisionCount={pendingDecisionCount}
        onBackToL1={(openSidebar) => {
          setDetailLayer("l1");
          if (openSidebar) setSidebarOpen(true);
        }}
        onOpenL1Artifacts={() => {
          setDetailLayer("l1");
          setActiveTab("artifacts");
        }}
        onPromoteDynamicSpawn={handlePromoteDynamicSpawn}
        promotingSpawnId={promotingSpawnId}
        ephemeralAgents={ephemeralAgents}
      />
    );
  }

  const effectiveSidebarStyle: React.CSSProperties = sidebarFocusWide
    ? { width: "52%", minWidth: 420 }
    : { width: `${sidebarWidth}px`, minWidth: 340 };

  const showTimeCapsule =
    !isFinished || Boolean(meta?.expectedTimeLabel || meta?.promisedTimeLabel);
  const primaryWait = !isFinished ? getPrimaryExecutionWait(order) : null;

  return (
    <div className="tr-shell one-view-enter" ref={splitContainerRef}>
      {/* Full-Width Header Row 1 (never crushed by the right sidebar!) */}
      <header className="tr-header-row1" data-tauri-drag-region>
        <div className="tr-header-left">
          {parentCard ? (
            <>
              <button
                type="button"
                className="tr-crumb-back"
                onClick={() => onSelectOrder(parentCard.order.id)}
              >
                {parentCard.order.title}
              </button>
              <span className="tr-crumb-sep" aria-hidden="true">/</span>
            </>
          ) : (
            <>
              <span className="tr-crumb-proj">{card.workspaceName}</span>
              <span className="tr-crumb-sep" aria-hidden="true">/</span>
            </>
          )}
          <h1 className="tr-task-title" title={order.title}>
            {order.title}
          </h1>
          <span className={`tr-status-pill is-${card.column}`}>
            {String(
              t(`work:status.${order.status}` as never, { defaultValue: order.status } as never)
            )}
          </span>
          {primaryWait && primaryWait.reason !== "approval" && (
            <span
              className="tr-status-pill is-attention"
              title={
                primaryWait.node_id
                  ? `${primaryWait.reason} · ${primaryWait.node_id}`
                  : primaryWait.reason
              }
            >
              {String(
                t(workWaitReasonI18nKey(primaryWait.reason) as never, {
                  defaultValue: primaryWait.reason,
                } as never)
              )}
            </span>
          )}

          {/* Three-Time Capsule (hidden on finished tasks when unset to avoid noise) */}
          {showTimeCapsule && (
            <div className="tkc-pop-anchor" ref={timePopRef}>
              <button
                type="button"
                className="tr-time-capsule"
                onClick={() => setTimePopOpen((v) => !v)}
              >
                <span className="tr-time-muted">
                  {t("work:taskRoom.expectedShort")}{" "}
                  {meta?.expectedTimeLabel || t("work:taskRoom.timeUnset")}
                </span>
                <span className="tr-time-dot-sep">·</span>
                <span className="tr-time-strong">
                  {t("work:taskRoom.promisedShort")}{" "}
                  {meta?.promisedTimeLabel || t("work:taskRoom.timeUnset")}
                </span>
                {card.urgency === "attention" || card.urgency === "blocked" ? (
                  <>
                    <span className="tr-time-vsep" aria-hidden="true" />
                    <span
                      className={`tr-node-dot ${
                        card.urgency === "blocked" ? "is-blocked" : "is-amber"
                      }`}
                    />
                    <span className="tr-time-amber">
                      {card.urgency === "blocked"
                        ? t("work:board.badgeBlocked")
                        : t("work:board.badgeNeedsMe")}
                    </span>
                  </>
                ) : null}
              </button>

              {timePopOpen && (
                <div className="tkc-menu tr-time-popover one-popover-up">
                  <div className="tkc-menu-head">{t("work:taskRoom.adjustScheduleTitle")}</div>
                  <label className="tr-pop-field">
                    <span>{t("work:taskRoom.expectedShort")}</span>
                    <input
                      type="text"
                      className="tr-qside-input is-sm"
                      value={expectedDraft}
                      onChange={(e) => setExpectedDraft(e.target.value)}
                      placeholder={t("work:taskRoom.timeExamplePlaceholder")}
                    />
                  </label>
                  <label className="tr-pop-field">
                    <span>{t("work:taskRoom.promisedShort")}</span>
                    <input
                      type="text"
                      className="tr-qside-input is-sm"
                      value={promisedDraft}
                      onChange={(e) => setPromisedDraft(e.target.value)}
                      placeholder={t("work:taskRoom.timeExamplePlaceholder")}
                    />
                  </label>
                  <div className="tr-pop-foot">
                    <button
                      type="button"
                      className="tr-btn-obsidian is-sm"
                      onClick={() => {
                        saveTaskOrderMeta(order.id, {
                          expectedTimeLabel: expectedDraft.trim() || undefined,
                          promisedTimeLabel: promisedDraft.trim() || undefined,
                        });
                        setTimePopOpen(false);
                      }}
                    >
                      {t("common:actions.save")}
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        <div className="tr-header-right">
          {/* Compact View Switch (总览 / 子任务 / 成果) inside single top bar */}
          <div
            className="tr-view-switch"
            role="tablist"
            aria-label={t("work:taskRoom.tabOverview")}
          >
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "overview"}
              className={`tr-view-switch-btn ${activeTab === "overview" ? "active" : ""}`}
              onClick={() => setActiveTab("overview")}
            >
              {t("work:taskRoom.tabOverview")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "subtasks"}
              className={`tr-view-switch-btn ${activeTab === "subtasks" ? "active" : ""}`}
              onClick={() => setActiveTab("subtasks")}
            >
              {childCards.length > 0
                ? t("work:taskRoom.tabSubtasksCount", {
                    done: card.subtasksDone,
                    total: childCards.length,
                  })
                : t("work:taskRoom.tabSubtasks")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === "artifacts"}
              className={`tr-view-switch-btn ${activeTab === "artifacts" ? "active" : ""}`}
              onClick={() => setActiveTab("artifacts")}
            >
              {t("work:taskRoom.tabArtifactsShort")}
            </button>
          </div>

          {/* Stacked 24px Participant Avatars + Optional Invite Circle */}
          <div className="tr-participants-wrap" ref={invitePopRef}>
            <div className="tr-avatar-stack">
              {card.humanOwnerName && (
                <span className="tr-stack-av is-owner" title={card.humanOwnerName}>
                  {card.humanOwnerAvatarText || card.humanOwnerName.slice(0, 1)}
                </span>
              )}
              {designatedMembers.slice(0, 2).map((m) => (
                <span key={m.id} className="tr-stack-av is-human" title={m.name}>
                  {m.avatarText || m.name.slice(0, 1)}
                </span>
              ))}
              {card.assignees.slice(0, 2).map((ag) => (
                <span key={ag.id} className="tr-stack-av-wrap" title={ag.name}>
                  <AgentAvatar emoji={ag.avatar_emoji} color={ag.avatar_color} size="sm" />
                </span>
              ))}
              <span
                className="tr-stack-av is-me"
                title={userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel")}
              >
                {(userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel")).slice(0, 1)}
              </span>
            </div>

            {!isFinished && (
              <div className="tkc-pop-anchor">
                <button
                  type="button"
                  className="tr-invite-circle"
                  title={t("work:taskRoom.inviteCollaboratorTip")}
                  aria-label={t("work:taskRoom.inviteCollaboratorTip")}
                  onClick={() => setInvitePopOpen((v) => !v)}
                >
                  <PlusIcon size={11} />
                </button>
                {invitePopOpen && (
                  <div className="tkc-menu tkc-menu-wide tr-menu-right one-popover-up">
                    <div className="tkc-menu-head">{t("work:taskRoom.inviteCollaboratorTip")}</div>
                    {humanMembers.filter((m) => !m.isSelf && m.id !== meta?.humanOwnerMemberId)
                      .length === 0 ? (
                      <div className="tkc-menu-empty">{t("work:createV2.noHumanMembersHint")}</div>
                    ) : (
                      humanMembers
                        .filter((m) => !m.isSelf && m.id !== meta?.humanOwnerMemberId)
                        .map((m) => {
                          const picked = (meta?.designatedMemberIds || []).includes(m.id);
                          return (
                            <button
                              key={m.id}
                              type="button"
                              className={`tkc-menu-item ${picked ? "active" : ""}`}
                              onClick={() => handleToggleCollaborator(m.id)}
                            >
                              <span className="tkc-human-dot">
                                {m.avatarText || m.name.slice(0, 1)}
                              </span>
                              <span className="tkc-menu-item-name">{m.name}</span>
                              {picked && <span className="tkc-menu-item-sub">✓</span>}
                            </button>
                          );
                        })
                    )}
                  </div>
                )}
              </div>
            )}
          </div>

          {!isFinished && (
            <button
              type="button"
              className="tr-btn-outline"
              disabled={busyAction}
              onClick={handleArchiveAction}
            >
              {t("work:taskRoom.archiveBtn")}
            </button>
          )}

          {/* Right Sidebar Collapse/Expand Toggle */}
          <button
            type="button"
            className={`tr-panel-toggle-btn ${sidebarOpen ? "is-open" : ""}`}
            title={
              sidebarOpen
                ? t("work:taskRoom.collapseDecisionSidebar")
                : isFinished
                  ? t("work:taskRoom.viewDiscussionLog")
                  : t("work:taskRoom.reopenDecisionSidebar")
            }
            aria-label={
              sidebarOpen
                ? t("work:taskRoom.collapseDecisionSidebar")
                : t("work:taskRoom.reopenDecisionSidebar")
            }
            aria-pressed={sidebarOpen}
            onClick={() => setSidebarOpen((v) => !v)}
          >
            <RightPanelToggleIcon size={15} />
            {!sidebarOpen && !isFinished && pendingDecisionCount > 0 && (
              <span className="tr-panel-toggle-dot" aria-hidden="true" />
            )}
          </button>
        </div>
      </header>

      {/* Split Workspace Body (Full-width canvas when sidebar collapsed; clean split when open) */}
      <div className="tr-workspace-split">
        <div className="tr-main-col">
          <div className="tr-main-body">
            {activeTab === "overview" ? (
              <div className="tr-overview-scroll">
                <TaskCausalSwimlane
                  card={card}
                  childCards={childCards}
                  linkedDocs={linkedDocs}
                  pendingInteractions={orderPendingInteractions}
                  activeQuestion={activeQuestion}
                  decisionCardSelected={sidebarOpen && !isFinished}
                  onSelectDecisionCard={() => setSidebarOpen(true)}
                  onSelectQuestionCard={(qId) => {
                    if (qId) setActiveQuestionId(qId);
                    setSidebarOpen(true);
                  }}
                  onToggleQuestionFlag={handleToggleQuestionFlag}
                  onCreateQuestionCard={handleCreateQuickQuestion}
                  onEnterObservability={() => setDetailLayer("l2")}
                  onOpenSubtasksTab={() => setActiveTab("subtasks")}
                  onOpenArtifactsTab={() => setActiveTab("artifacts")}
                  onSelectChildOrder={(childId) => onSelectOrder(childId)}
                  onOpenDoc={(doc) => openProjectSpace(doc.root_workspace_id || card.workspaceId, doc.id)}
                  onJumpToRoom={() => {
                    if (order.source_room_id) void selectRoom(order.source_room_id);
                  }}
                  onPromoteDynamicSpawn={handlePromoteDynamicSpawn}
                  promotingSpawnId={promotingSpawnId}
                  ephemeralAgents={ephemeralAgents}
                  onRetryPlan={() => void handleRetryPlan()}
                  retryingPlan={retryingPlan}
                />
              </div>
            ) : activeTab === "subtasks" ? (
              <div className="tr-subtasks-pane">
                <div className="tr-subtasks-head">
                  <div>
                    <h3>{t("work:taskRoom.subtasksPaneTitle")}</h3>
                    <p>{t("work:taskRoom.subtasksPaneDesc")}</p>
                  </div>
                </div>

                {childCards.length === 0 ? (
                  <div className="tr-subtasks-empty">
                    <p>{t("work:taskRoom.subtasksEmptyGuide")}</p>
                  </div>
                ) : (
                <div className="tr-subtasks-list">
                  {childCards.map((child) => {
                    const pct =
                      child.totalUnits > 0
                        ? Math.round((child.completedUnits / child.totalUnits) * 100)
                        : child.column === "done"
                          ? 100
                          : 0;
                    const rollup = (meta?.childRollups || []).find(
                      (r) => r.childOrderId === child.order.id
                    );
                    return (
                      <button
                        key={child.order.id}
                        type="button"
                        className="tr-subtask-row-card"
                        onClick={() => onSelectOrder(child.order.id)}
                      >
                        <div className="tr-subtask-row-top">
                          <span className={`tk-nav-dot is-${child.column}`} />
                          <span className="tr-subtask-row-title">{child.order.title}</span>
                          {child.unmetDependencyTitles.length > 0 && (
                            <span className="tr-mini-pill is-amber">
                              {t("work:board.waitingPredecessor", {
                                title: child.unmetDependencyTitles[0],
                              })}
                            </span>
                          )}
                          <span className="tr-subtask-row-status">
                            {String(
                              t(`work:status.${child.order.status}` as never, {
                                defaultValue: child.order.status,
                              } as never)
                            )}
                          </span>
                        </div>

                        {rollup?.summary && (
                          <div className="tr-subtask-rollup">
                            <span className="tr-subtask-rollup-tag">
                              {t("work:taskRoom.childRollupLabel")}
                            </span>
                            <span className="tr-subtask-rollup-text">{rollup.summary}</span>
                            {rollup.artifactCount > 0 && (
                              <span className="tr-subtask-rollup-cnt">
                                {t("work:taskRoom.childRollupArtifacts", {
                                  count: rollup.artifactCount,
                                })}
                              </span>
                            )}
                          </div>
                        )}

                        <div className="tr-subtask-row-foot">
                          <div className="tr-subtask-row-owners">
                            {child.assignees.slice(0, 3).map((ag) => (
                              <AgentAvatar
                                key={ag.id}
                                emoji={ag.avatar_emoji}
                                color={ag.avatar_color}
                                size="sm"
                              />
                            ))}
                            <span className="tr-node-muted">
                              {child.assignees.map((a) => a.name).join("、") ||
                                (child.meta?.dynamicSpawns || [])
                                  .map((sp) => sp.name)
                                  .filter(Boolean)
                                  .join("、") ||
                                t("work:taskRoom.laneTeamName")}
                            </span>
                          </div>
                          <div className="tr-subtask-row-prog">
                            <div className="tr-progress-track">
                              <div
                                className="tr-progress-fill is-green"
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                            <span>{formatTimestamp(child.order.updated_at)}</span>
                            <span className="tr-node-link">{t("work:taskRoom.enterSubtasksLink")}</span>
                          </div>
                        </div>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          ) : (
            <div className="tr-artifacts-dock-wrap">
              {linkedDocs.length > 0 && (
                <div className="tr-linked-docs-bar">
                  <span className="tr-linked-docs-label">{t("work:taskRoom.linkedDocsLabel")}</span>
                  {linkedDocs.map((doc) => (
                    <button
                      key={doc.id}
                      type="button"
                      className="tr-linked-doc-pill"
                      onClick={() => openProjectSpace(doc.root_workspace_id || card.workspaceId, doc.id)}
                    >
                      {doc.title} ↗
                    </button>
                  ))}
                </div>
              )}
              <div className="tk-detail-dock-host">
                <WorkDeliveryDock
                  orderId={order.id}
                  hideHeader
                  preferredBodyTab="artifacts"
                />
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Draggable Split Divider + On-Demand Right Question/Decision Sidebar */}
      {sidebarOpen && (
        <>
          <div
            className="tr-split-divider"
            role="separator"
            aria-orientation="vertical"
            title={t("work:taskRoom.dragSplitTip")}
            onPointerDown={handleStartDragSplit}
          >
            <div className="tr-split-handle" aria-hidden="true">
              <span />
              <span />
              <span />
            </div>
          </div>

          <div className="tr-qside-host" style={effectiveSidebarStyle}>
            <TaskQuestionSidebar
              card={card}
              linkedDocs={linkedDocs}
              pendingInteractions={orderPendingInteractions}
              ephemeralAgents={ephemeralAgents}
              activeQuestionId={activeQuestion?.id || null}
              isFocusWide={sidebarFocusWide}
              onToggleFocusWide={() => setSidebarFocusWide((v) => !v)}
              onClose={() => setSidebarOpen(false)}
              onSelectQuestionId={setActiveQuestionId}
              onUpsertQuestionCard={handleUpsertQuestionCard}
              onApproveOrder={handleApproveOrder}
              onDeliverOrder={handleDeliverOrder}
              onReworkOrder={handleReworkOrder}
              busyAction={busyAction}
            />
          </div>
        </>
      )}
      </div>
    </div>
  );
};
