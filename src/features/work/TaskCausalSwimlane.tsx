import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ProjectedTaskCard,
  TaskDynamicSpawnSpec,
  TaskQuestionCard,
} from "@/features/work/taskProjection";
import type {
  Agent,
  ProjectDoc,
  RuntimeInteractionRequest,
} from "@/shared/types/domain";
import { formatTimestamp } from "@/shared/utils/formatters";
import {
  isAwaitingStageGateAction,
  isReadyToDeliverWorkOrder,
  needsHumanDecisionOnOrder,
} from "@/shared/utils/workOrder";

interface TaskCausalSwimlaneProps {
  card: ProjectedTaskCard;
  childCards: ProjectedTaskCard[];
  linkedDocs: ProjectDoc[];
  pendingInteractions: RuntimeInteractionRequest[];
  activeQuestion: TaskQuestionCard | null;
  decisionCardSelected: boolean;
  onSelectDecisionCard: () => void;
  onSelectQuestionCard: (questionId?: string) => void;
  onToggleQuestionFlag: (
    questionId: string,
    field: "understood" | "agreed" | "decided"
  ) => void;
  onCreateQuestionCard: () => void;
  onEnterObservability: () => void;
  onOpenSubtasksTab: () => void;
  onOpenArtifactsTab: () => void;
  onSelectChildOrder: (orderId: string) => void;
  onOpenDoc: (doc: ProjectDoc) => void;
  onJumpToRoom: () => void;
  onPromoteDynamicSpawn: (spec: TaskDynamicSpawnSpec) => Promise<void>;
  promotingSpawnId: string | null;
  ephemeralAgents?: Agent[];
  onRetryPlan?: () => void;
  retryingPlan?: boolean;
}

function getUnitShortLabel(title: string, agent: Agent | undefined): string {
  const raw = (agent?.name || title || "").trim();
  if (!raw) return "Agent";
  return raw.length > 4 ? raw.slice(0, 4) : raw;
}

/**
 * 01-E / 01-C · Fixed 3-Causal-Slot × 5-Lane Task Collaboration Swimlane.
 * Strictly aligned to Penpot `page-01-taskroom.mjs` parameters (`110px` lane rail + 3 equal causal slots,
 * crisp 90° orthogonal SVG connectors, independent 3-state QuestionCard, Team L2 drill-in, fractal Subtasks,
 * and right-linked Decision node + 1-click dynamic spawn promotion strip).
 */
export const TaskCausalSwimlane: React.FC<TaskCausalSwimlaneProps> = ({
  card,
  childCards,
  linkedDocs,
  pendingInteractions,
  activeQuestion,
  decisionCardSelected,
  onSelectDecisionCard,
  onSelectQuestionCard,
  onToggleQuestionFlag,
  onCreateQuestionCard,
  onEnterObservability,
  onOpenSubtasksTab,
  onOpenArtifactsTab,
  onSelectChildOrder,
  onOpenDoc,
  onJumpToRoom,
  onPromoteDynamicSpawn,
  promotingSpawnId,
  ephemeralAgents = [],
  onRetryPlan,
  retryingPlan = false,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const agents = useAppStore((s) => s.agents);
  const liveWorkProgress = useAppStore((s) => s.liveWorkProgress);
  const userProfile = useAppStore((s) => s.userProfile);

  const { order, meta } = card;
  const agentById = useMemo(() => {
    const map = new Map<string, Agent>();
    for (const a of agents) map.set(a.id, a);
    for (const ea of ephemeralAgents) map.set(ea.id, ea);
    return map;
  }, [agents, ephemeralAgents]);

  const allUnits = useMemo(
    () => order.stages.flatMap((st) => st.units.map((u) => ({ stage: st, unit: u }))),
    [order.stages]
  );

  const activeRunningEntry = useMemo(() => {
    return (
      allUnits.find(
        ({ unit }) =>
          unit.status === "running" ||
          unit.status === "preparing" ||
          unit.status === "verifying" ||
          liveWorkProgress[unit.id]?.status === "running"
      ) || allUnits[Math.min(order.current_stage_index, Math.max(0, allUnits.length - 1))]
    );
  }, [allUnits, liveWorkProgress, order.current_stage_index]);

  const teamPct =
    card.totalUnits > 0
      ? Math.round((card.completedUnits / card.totalUnits) * 100)
      : order.status === "delivered"
        ? 100
        : 0;

  const subtaskPct =
    childCards.length > 0
      ? Math.round((card.subtasksDone / childCards.length) * 100)
      : 0;

  const acceptCriterion = useMemo(
    () => (meta?.contractItems || []).find((c) => c.kind === "accept")?.text?.trim() || "",
    [meta?.contractItems]
  );

  const verbatimPreview = useMemo(() => {
    const raw = (meta?.rawInput || order.brief || order.title).trim();
    const firstLine = raw.split(/\r?\n/).map((l) => l.trim()).find(Boolean) || raw;
    return firstLine.length > 38 ? `${firstLine.slice(0, 38)}…` : firstLine;
  }, [meta?.rawInput, order.brief, order.title]);

  const firstPendingInteraction = pendingInteractions[0] || null;
  const openQuestionsCount = (meta?.questionCards || []).filter((q) => !q.decided).length;
  const isFinished = order.status === "delivered" || order.status === "cancelled";
  const planDraft = meta?.planDraft;
  const isChiefMode =
    order.execution_mode === "chief_auto" || order.execution_mode === "squad";
  const hasQuestionLane = Boolean(activeQuestion || firstPendingInteraction);
  const hasSubtaskLane = childCards.length > 0;
  const isFractalParent =
    card.totalUnits === 0 && hasSubtaskLane && !card.humanOwnerName;
  const hasTeamLane = !isFractalParent;

  const isPlanningActive =
    !isFinished &&
    !hasSubtaskLane &&
    card.totalUnits === 0 &&
    !card.humanOwnerName &&
    (planDraft?.status === "planning" || (!planDraft && isChiefMode));
  const isPlanningFailed =
    !isFinished &&
    !hasSubtaskLane &&
    card.totalUnits === 0 &&
    !card.humanOwnerName &&
    planDraft?.status === "failed";
  const needsMyDecision =
    !isFinished &&
    !isPlanningActive &&
    !isPlanningFailed &&
    (Boolean(firstPendingInteraction) ||
      openQuestionsCount > 0 ||
      needsHumanDecisionOnOrder(order) ||
      (order.status === "pending_approval" && card.totalUnits > 0));

  type VisibleLaneKind = "source" | "question" | "team" | "subtasks" | "outcome";
  const visibleLanes = useMemo<VisibleLaneKind[]>(() => {
    const out: VisibleLaneKind[] = ["source"];
    if (hasQuestionLane) out.push("question");
    if (hasTeamLane) out.push("team");
    if (hasSubtaskLane) out.push("subtasks");
    out.push("outcome");
    return out;
  }, [hasQuestionLane, hasTeamLane, hasSubtaskLane]);

  const laneCenterY = (kind: VisibleLaneKind) => {
    const idx = visibleLanes.indexOf(kind);
    return idx >= 0 ? idx * 100 + 50 : 50;
  };
  const svgHeight = visibleLanes.length * 100;
  const midLanes = visibleLanes.filter(
    (k): k is "question" | "team" | "subtasks" =>
      k === "question" || k === "team" || k === "subtasks"
  );
  const lastMidY = midLanes.length > 0 ? laneCenterY(midLanes[midLanes.length - 1]) : 150;
  const outcomeY = laneCenterY("outcome");
  const outcomeTopY = Math.max(80, outcomeY - 38);
  const convergeStroke = needsMyDecision
    ? "#D97706"
    : isFinished
      ? "#0F9D58"
      : "#CBD5E1";

  const deliveredSummaryText = useMemo(() => {
    const raw = (order.delivery_summary || "").trim();
    if (raw) {
      const firstLine = raw.split(/\r?\n/).map((l) => l.trim()).find(Boolean) || raw;
      return firstLine.length > 90 ? `${firstLine.slice(0, 90)}…` : firstLine;
    }
    return t("work:taskRoom.deliveredMetricsSummary", {
      units: Math.max(card.completedUnits, card.totalUnits),
      artifacts: card.artifactCount,
    });
  }, [order.delivery_summary, card.completedUnits, card.totalUnits, card.artifactCount, t]);

  const activeDynamicSpawns = meta?.dynamicSpawns || [];
  const meLabel = userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel");
  const initiatorMark = meLabel.slice(0, 1);

  const teamMemberBadges = useMemo(() => {
    const seen = new Set<string>();
    const list: Array<{
      id: string;
      label: string;
      status: "done" | "active" | "wait";
      isSpawn?: boolean;
    }> = [];
    for (const { unit } of allUnits) {
      const ag = agentById.get(unit.agent_id);
      const key = ag?.id || unit.id;
      if (seen.has(key)) continue;
      seen.add(key);
      const liveSt = liveWorkProgress[unit.id]?.status;
      const eff = liveSt || unit.status;
      const status =
        eff === "completed" || eff === "delivered"
          ? "done"
          : eff === "running" || eff === "preparing" || eff === "verifying"
            ? "active"
            : "wait";
      list.push({
        id: unit.id,
        label: getUnitShortLabel(unit.title, ag),
        status,
      });
      if (list.length >= 4) break;
    }
    return list;
  }, [allUnits, agentById, liveWorkProgress]);

  const decisionHeadline = firstPendingInteraction
    ? firstPendingInteraction.title
    : activeQuestion && !activeQuestion.decided
      ? activeQuestion.title
      : isReadyToDeliverWorkOrder(order)
        ? t("work:taskRoom.decisionReadyDeliver")
        : isAwaitingStageGateAction(order)
          ? t("work:taskRoom.decisionStageGate")
          : order.status === "pending_approval"
            ? t("work:taskRoom.decisionStartApproval")
            : order.status === "delivered"
              ? t("work:taskRoom.decisionDelivered")
              : t("work:taskRoom.decisionAutoAdvancing");

  const activeChildCard =
    childCards.find((c) => c.column !== "done") || childCards[0] || null;

  return (
    <div className="tr-swimlane-wrap">
      <div className="tr-swimlane-shell">
        {/* Column Header Bar (h=38px, bg #FAFBFD) */}
        <div className="tr-sl-header">
          <div className="tr-sl-corner">{t("work:taskRoom.colLaneHeader")}</div>
          <div className="tr-sl-col-head">
            <span className="tr-sl-col-title">{t("work:taskRoom.slot1Title")}</span>
            <span className="tr-sl-col-sub">{t("work:taskRoom.slot1Sub")}</span>
          </div>
          <div className="tr-sl-col-head">
            <span className="tr-sl-col-title">{t("work:taskRoom.slot2Title")}</span>
            <span className="tr-sl-col-sub">{t("work:taskRoom.slot2Sub")}</span>
          </div>
          <div className={`tr-sl-col-head ${needsMyDecision ? "is-active" : ""}`}>
            <span className="tr-sl-col-title">{t("work:taskRoom.slot3Title")}</span>
            <span className="tr-sl-col-sub">
              {needsMyDecision ? t("work:taskRoom.slot3SubPending") : t("work:taskRoom.slot3SubCalm")}
            </span>
          </div>
        </div>

        {/* Dynamic Real-Data-Only Lanes with Orthogonal SVG Connector Overlay */}
        <div className="tr-sl-grid">
          {/* Slot 2 subtle vertical wash (#FAFBFD) */}
          <div className="tr-sl-slot3-wash" aria-hidden="true" />

          {/* Exact 90° Orthogonal SVG Connectors computed from visible lanes */}
          <svg
            className="tr-sl-connectors"
            viewBox={`0 0 900 ${svgHeight}`}
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            {/* Vertical spine from Lane 0 bottom center (x=150, y=92) down to last middle lane */}
            <path
              d={`M 150 92 L 150 ${lastMidY}`}
              fill="none"
              stroke="#B4BCC8"
              strokeWidth="1.5"
              vectorEffect="non-scaling-stroke"
            />
            <circle cx="150" cy="92" r="3" fill="#B4BCC8" />

            {hasQuestionLane && (
              <>
                <path
                  d={`M 150 ${laneCenterY("question")} L 318 ${laneCenterY("question")}`}
                  fill="none"
                  stroke="#9CA3AF"
                  strokeWidth="1.5"
                  vectorEffect="non-scaling-stroke"
                />
                <path
                  d={`M 582 ${laneCenterY("question")} L 750 ${laneCenterY("question")} L 750 ${outcomeTopY}`}
                  fill="none"
                  stroke={convergeStroke}
                  strokeWidth="1.55"
                  vectorEffect="non-scaling-stroke"
                />
              </>
            )}

            {/* Branch into Team lane (brand blue) & converge into Outcome */}
            {hasTeamLane && (
              <>
                <path
                  d={`M 150 ${laneCenterY("team")} L 318 ${laneCenterY("team")}`}
                  fill="none"
                  stroke="#3366CC"
                  strokeWidth="1.55"
                  vectorEffect="non-scaling-stroke"
                />
                <path
                  d={`M 582 ${laneCenterY("team")} L 750 ${laneCenterY("team")} L 750 ${outcomeTopY}`}
                  fill="none"
                  stroke={convergeStroke}
                  strokeWidth="1.55"
                  vectorEffect="non-scaling-stroke"
                />
              </>
            )}

            {hasSubtaskLane && (
              <>
                <path
                  d={`M 150 ${laneCenterY("subtasks")} L 318 ${laneCenterY("subtasks")}`}
                  fill="none"
                  stroke="#0F9D58"
                  strokeWidth={hasTeamLane ? "1.45" : "1.55"}
                  strokeDasharray={hasTeamLane ? "4 3" : undefined}
                  vectorEffect="non-scaling-stroke"
                />
                {hasTeamLane ? (
                  <path
                    d={`M 582 ${laneCenterY("subtasks")} L 606 ${laneCenterY("subtasks")} L 606 ${outcomeY} L 618 ${outcomeY}`}
                    fill="none"
                    stroke="#0F9D58"
                    strokeWidth="1.4"
                    strokeDasharray="4 3"
                    vectorEffect="non-scaling-stroke"
                  />
                ) : (
                  <path
                    d={`M 582 ${laneCenterY("subtasks")} L 750 ${laneCenterY("subtasks")} L 750 ${outcomeTopY}`}
                    fill="none"
                    stroke={convergeStroke}
                    strokeWidth="1.55"
                    vectorEffect="non-scaling-stroke"
                  />
                )}
              </>
            )}
          </svg>

          {/* Lane 0 · 发起与负责 -> Slot 0 (内部来源与目标) */}
          <div className="tr-sl-lane">
            <div className="tr-sl-rail">
              <span className="tr-lane-avatar is-person">{initiatorMark}</span>
              <div className="tr-lane-meta">
                <span className="tr-lane-name">{meLabel}</span>
                <span className="tr-lane-sub">{t("work:taskRoom.laneSourceSub")}</span>
              </div>
            </div>
            <div className="tr-sl-cell">
              <div className="tr-node-card">
                <div className="tr-node-head">
                  <span className="tr-check-dot" aria-hidden="true">✓</span>
                  <span className="tr-node-title">{t("work:taskRoom.cardSourceTitle")}</span>
                  <span className="tr-node-time">{formatTimestamp(order.created_at)}</span>
                </div>
                <div className="tr-node-divider" />
                <div className="tr-src-rows">
                  <div className="tr-src-row">
                    <span className="tr-src-tag">{t("work:createV2.rawInputTag")}</span>
                    <span className="tr-src-text" title={meta?.rawInput || order.brief}>
                      {verbatimPreview}
                    </span>
                  </div>
                  {linkedDocs.slice(0, 1).map((doc) => (
                    <div key={doc.id} className="tr-src-row">
                      <span className="tr-src-tag">{t("work:taskRoom.srcTagDoc")}</span>
                      <span className="tr-src-text" title={doc.title}>
                        {doc.title}
                      </span>
                      <button
                        type="button"
                        className="tr-src-link"
                        onClick={() => onOpenDoc(doc)}
                      >
                        {t("work:taskRoom.openLink")}
                      </button>
                    </div>
                  ))}
                  {card.sourceRoomName && (
                    <div className="tr-src-row">
                      <span className="tr-src-tag">{t("work:taskRoom.srcTagChat")}</span>
                      <span className="tr-src-text" title={card.sourceRoomName}>
                        {card.sourceRoomName}
                      </span>
                      <button
                        type="button"
                        className="tr-src-link"
                        onClick={onJumpToRoom}
                      >
                        {t("work:taskRoom.openLink")}
                      </button>
                    </div>
                  )}
                  {acceptCriterion && (
                    <div className="tr-src-row">
                      <span className="tr-src-tag is-green">{t("work:createV2.tagAccept")}</span>
                      <span className="tr-src-text" title={acceptCriterion}>
                        {acceptCriterion}
                      </span>
                    </div>
                  )}
                </div>
              </div>
            </div>
            <div className="tr-sl-cell" />
            <div className="tr-sl-cell" />
          </div>

          {/* Lane 1 · 问题卡 -> Slot 1 (Rendered ONLY when real question cards or pending interactions exist) */}
          {hasQuestionLane && (
          <div className="tr-sl-lane">
            <div className="tr-sl-rail">
              <span className="tr-lane-avatar is-square is-neutral">
                {t("work:taskRoom.laneQuestionAvatar")}
              </span>
              <div className="tr-lane-meta">
                <span className="tr-lane-name">{t("work:taskRoom.laneQuestionName")}</span>
                <span className={`tr-lane-sub ${openQuestionsCount > 0 ? "is-amber" : ""}`}>
                  {t("work:taskRoom.laneQuestionSub")}
                </span>
              </div>
            </div>
            <div className="tr-sl-cell" />
            <div className="tr-sl-cell">
              <div
                className="tr-node-card is-interactive"
                onClick={() => onSelectQuestionCard(activeQuestion?.id)}
              >
                <div className="tr-node-head">
                  <span
                    className={`tr-node-dot ${
                      firstPendingInteraction || (activeQuestion && !activeQuestion.decided)
                        ? "is-amber"
                        : "is-green"
                    }`}
                    aria-hidden="true"
                  />
                  <span className="tr-node-title">
                    {firstPendingInteraction
                      ? firstPendingInteraction.title
                      : activeQuestion
                        ? activeQuestion.title
                        : t("work:taskRoom.noQuestionCardTitle")}
                  </span>
                  {activeQuestion && !activeQuestion.decided && (
                    <span className="tr-mini-pill is-amber">
                      {t("work:taskRoom.openDivergencePill", {
                        count:
                          activeQuestion.alignmentItems.filter((i) => i.status === "pending")
                            .length || 1,
                      })}
                    </span>
                  )}
                </div>

                {activeQuestion ? (
                  <>
                    <div
                      className="tr-qc-states"
                      onClick={(e) => e.stopPropagation()}
                    >
                      {(
                        [
                          { key: "understood", label: t("work:taskRoom.qcStateUnderstood") },
                          { key: "agreed", label: t("work:taskRoom.qcStateAgreed") },
                          { key: "decided", label: t("work:taskRoom.qcStateDecided") },
                        ] as const
                      ).map((st) => {
                        const done = activeQuestion[st.key];
                        return (
                          <button
                            key={st.key}
                            type="button"
                            className={`tr-qc-state-pill ${done ? "is-done" : "is-pending"}`}
                            onClick={() => onToggleQuestionFlag(activeQuestion.id, st.key)}
                          >
                            <span className="tr-qc-state-dot" aria-hidden="true">
                              {done ? "✓" : ""}
                            </span>
                            <span>{st.label}</span>
                          </button>
                        );
                      })}
                    </div>
                    <div className="tr-node-desc">
                      {activeQuestion.alignmentItems.find((i) => i.status === "pending")?.title ||
                        activeQuestion.originalProblem}
                    </div>
                    <div className="tr-node-divider" />
                    <div className="tr-node-foot">
                      <span className="tr-node-link">{t("work:taskRoom.qcInspectLink")}</span>
                      <span className="tr-node-muted">
                        {t("work:taskRoom.qcDiscussCount", {
                          count: activeQuestion.discussions.length,
                        })}
                      </span>
                    </div>
                  </>
                ) : (
                  <>
                    <div className="tr-node-desc">
                      {firstPendingInteraction
                        ? firstPendingInteraction.summary || firstPendingInteraction.command
                        : t("work:taskRoom.noQuestionCardDesc")}
                    </div>
                    <div className="tr-node-divider" />
                    <div className="tr-node-foot">
                      <button
                        type="button"
                        className="tr-node-link-btn"
                        onClick={(e) => {
                          e.stopPropagation();
                          onCreateQuestionCard();
                        }}
                      >
                        {t("work:taskRoom.newQuestionCardAction")}
                      </button>
                      <span className="tr-node-muted">{t("work:taskRoom.openSidebarHint")}</span>
                    </div>
                  </>
                )}
              </div>
            </div>
            <div className="tr-sl-cell" />
          </div>
          )}

          {/* Lane 2 · 执行团队 / 对方负责 -> Slot 1 (Omitted on fractal parent whose work lives in outer child tasks) */}
          {hasTeamLane && (
          <div className="tr-sl-lane">
            {card.humanOwnerName && card.totalUnits === 0 ? (
              <>
                <div className="tr-sl-rail">
                  <span className="tr-lane-avatar is-square is-human-owner">
                    {card.humanOwnerAvatarText || t("work:taskRoom.laneHumanOwnerAvatar")}
                  </span>
                  <div className="tr-lane-meta">
                    <span className="tr-lane-name">{t("work:taskRoom.laneHumanOwnerName")}</span>
                    <span className="tr-lane-sub">{t("work:taskRoom.laneHumanOwnerSub")}</span>
                  </div>
                </div>
                <div className="tr-sl-cell" />
                <div className="tr-sl-cell">
                  <div
                    className="tr-node-card is-human-owner is-interactive"
                    onClick={onSelectDecisionCard}
                  >
                    <div className="tr-node-head">
                      <span className="tr-node-dot is-blue" aria-hidden="true" />
                      <span className="tr-node-title">
                        {t("work:taskRoom.cardHumanOwnerTitle", { name: card.humanOwnerName })}
                      </span>
                      <span className="tr-mini-pill">
                        {t("work:taskRoom.cardHumanOwnerWaitingBadge")}
                      </span>
                    </div>
                    <div className="tr-node-desc">{t("work:taskRoom.cardHumanOwnerDesc")}</div>
                    <div className="tr-node-divider" />
                    <div className="tr-node-foot">
                      <span className="tr-node-muted">{t("work:taskRoom.cardHumanOwnerFootHint")}</span>
                      <span className="tr-node-link">{t("work:taskRoom.cardHumanOwnerOpenNote")}</span>
                    </div>
                  </div>
                </div>
                <div className="tr-sl-cell" />
              </>
            ) : isPlanningActive || isPlanningFailed ? (
              <>
                <div className="tr-sl-rail">
                  <span className={`tr-lane-avatar is-square ${isPlanningFailed ? "is-neutral" : "is-blue"}`}>
                    {t("work:taskRoom.laneTeamAvatar")}
                  </span>
                  <div className="tr-lane-meta">
                    <span className="tr-lane-name">{t("work:taskRoom.laneTeamName")}</span>
                    <span className={`tr-lane-sub ${isPlanningFailed ? "is-amber" : "is-blue"}`}>
                      {t("work:taskRoom.lanePlanningSub")}
                    </span>
                  </div>
                </div>
                <div className="tr-sl-cell" />
                <div className="tr-sl-cell">
                  <div className={`tr-node-card ${isPlanningFailed ? "" : "is-team"}`}>
                    <div className="tr-node-head">
                      <span
                        className={`tr-node-dot ${isPlanningFailed ? "is-blocked" : "is-blue"}`}
                        aria-hidden="true"
                      />
                      <span className="tr-node-title">
                        {isPlanningFailed
                          ? t("work:taskRoom.cardPlanFailedTitle")
                          : t("work:taskRoom.cardPlanningTitle")}
                      </span>
                      <span className={`tr-mini-pill ${isPlanningFailed ? "is-amber" : ""}`}>
                        {isPlanningFailed
                          ? t("work:taskRoom.cardPlanFailedBadge")
                          : t("work:taskRoom.cardPlanningBadge")}
                      </span>
                    </div>
                    <div className="tr-node-desc">
                      {isPlanningFailed
                        ? planDraft?.error || t("work:taskRoom.cardPlanFailedFallback")
                        : t("work:taskRoom.cardPlanningDesc", {
                            count: planDraft?.rosterCount ?? agents.length,
                          })}
                    </div>
                    {!isPlanningFailed && (
                      <div className="tr-progress-track is-blue" aria-hidden="true">
                        <div className="tr-progress-fill is-blue" style={{ width: "36%" }} />
                      </div>
                    )}
                    <div className={`tr-node-divider ${isPlanningFailed ? "" : "is-blue"}`} />
                    <div className="tr-node-foot">
                      <span className="tr-node-muted">
                        {isPlanningFailed
                          ? planDraft?.plannerProvider || t("work:taskRoom.lanePlanningSub")
                          : t("work:taskRoom.cardPlanningFootHint")}
                      </span>
                      {isPlanningFailed && onRetryPlan && (
                        <button
                          type="button"
                          className="tr-node-link-btn"
                          disabled={retryingPlan}
                          onClick={onRetryPlan}
                        >
                          {retryingPlan
                            ? t("work:taskRoom.retryingPlanBtn")
                            : t("work:taskRoom.retryPlanBtn")}
                        </button>
                      )}
                    </div>
                  </div>
                </div>
                <div className="tr-sl-cell" />
              </>
            ) : (
              <>
                <div className="tr-sl-rail">
                  <span className="tr-lane-avatar is-square is-blue">
                    {t("work:taskRoom.laneTeamAvatar")}
                  </span>
                  <div className="tr-lane-meta">
                    <span className="tr-lane-name">{t("work:taskRoom.laneTeamName")}</span>
                    <span className="tr-lane-sub is-blue">
                      {t("work:taskRoom.laneTeamSub", { count: Math.max(1, card.totalUnits) })}
                    </span>
                  </div>
                </div>
                <div className="tr-sl-cell" />
                <div className="tr-sl-cell">
                  <div
                    className="tr-node-card is-team is-interactive"
                    onClick={onEnterObservability}
                  >
                    <div className="tr-node-head">
                      <span className="tr-node-dot is-blue" aria-hidden="true" />
                      <span className="tr-node-title">
                        {t("work:taskRoom.cardTeamTitle", { count: Math.max(1, card.totalUnits) })}
                      </span>
                      <span className="tr-node-stat-blue">
                        {card.completedUnits}/{Math.max(1, card.totalUnits)}
                      </span>
                    </div>

                    <div className="tr-team-action-row">
                      <span className="tr-team-action-text">
                        {activeRunningEntry
                          ? t("work:taskRoom.currentActionLabel", {
                              name:
                                agentById.get(activeRunningEntry.unit.agent_id)?.name ||
                                activeRunningEntry.unit.title,
                            })
                          : card.activeStageTitle || t("work:board.badgeRunning")}
                      </span>
                      <span className="tr-node-time">
                        {String(
                          t(`work:status.${order.status}` as never, {
                            defaultValue: order.status,
                          } as never)
                        )}
                      </span>
                    </div>

                    <div className="tr-progress-track is-blue" aria-hidden="true">
                      <div
                        className="tr-progress-fill is-blue"
                        style={{ width: `${Math.max(order.status === "running" ? 14 : 0, teamPct)}%` }}
                      />
                    </div>

                    {teamMemberBadges.length > 0 && (
                      <div className="tr-team-mini-chips">
                        {teamMemberBadges.map((m) => (
                          <span
                            key={m.id}
                            className={`tr-team-mini-chip is-${m.status}`}
                            title={m.label}
                          >
                            <span className={`tr-mini-dot is-${m.status}`} aria-hidden="true" />
                            <span>{m.label}</span>
                          </span>
                        ))}
                      </div>
                    )}

                    <div className="tr-node-divider is-blue" />
                    <div className="tr-node-foot">
                      <span className="tr-node-muted">{t("work:taskRoom.parallelSafeHint")}</span>
                      <span className="tr-node-link">{t("work:taskRoom.enterObsLink")}</span>
                    </div>
                  </div>
                </div>
                <div className="tr-sl-cell" />
              </>
            )}
          </div>
          )}

          {/* Lane 3 · 子任务 -> Slot 1 (Rendered ONLY when real child branches exist) */}
          {hasSubtaskLane && (
          <div className="tr-sl-lane">
            <div className="tr-sl-rail">
              <span className="tr-lane-avatar is-square is-green">
                {t("work:taskRoom.laneSubtaskAvatar")}
              </span>
              <div className="tr-lane-meta">
                <span className="tr-lane-name">{t("work:taskRoom.laneSubtaskName")}</span>
                <span className="tr-lane-sub is-green">{t("work:taskRoom.laneSubtaskSub")}</span>
              </div>
            </div>
            <div className="tr-sl-cell" />
            <div className="tr-sl-cell">
              <div
                className="tr-node-card is-interactive"
                onClick={() =>
                  activeChildCard ? onSelectChildOrder(activeChildCard.order.id) : onOpenSubtasksTab()
                }
              >
                <div className="tr-node-head">
                  <svg
                    viewBox="0 0 14 14"
                    width="12"
                    height="12"
                    fill="none"
                    stroke="#0F9D58"
                    strokeWidth="1.5"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <circle cx="4" cy="3.2" r="1.4" />
                    <circle cx="4" cy="10.8" r="1.4" />
                    <circle cx="10.5" cy="7" r="1.4" />
                    <path d="M4 4.6v4.8M4 7h5.1" />
                  </svg>
                  <span className="tr-node-title">
                    {activeChildCard
                      ? activeChildCard.order.title
                      : t("work:taskRoom.noSubtasksCardTitle")}
                  </span>
                  <span className="tr-mini-pill is-green">
                    {childCards.length > 0
                      ? t("work:taskRoom.subtaskProgressPill", {
                          done: card.subtasksDone,
                          total: childCards.length,
                        })
                      : t("work:taskRoom.subtaskZeroPill")}
                  </span>
                </div>

                <div className="tr-node-desc">
                  {childCards.length > 0
                    ? t("work:taskRoom.subtaskActiveDesc")
                    : t("work:taskRoom.subtaskEmptyDesc")}
                </div>

                <div className="tr-progress-track" aria-hidden="true">
                  <div
                    className="tr-progress-fill is-green"
                    style={{ width: `${subtaskPct}%` }}
                  />
                </div>

                {childCards.length > 0 && (
                  <div className="tr-team-mini-chips">
                    {childCards.slice(0, 4).map((ch) => {
                      const chipSt =
                        ch.column === "done"
                          ? "done"
                          : ch.column === "running"
                            ? "active"
                            : "wait";
                      const shortTitle =
                        ch.order.title.length > 10
                          ? `${ch.order.title.slice(0, 10)}…`
                          : ch.order.title;
                      return (
                        <button
                          key={ch.order.id}
                          type="button"
                          className={`tr-team-mini-chip is-${chipSt}`}
                          title={ch.order.title}
                          onClick={(e) => {
                            e.stopPropagation();
                            onSelectChildOrder(ch.order.id);
                          }}
                        >
                          <span className={`tr-mini-dot is-${chipSt}`} aria-hidden="true" />
                          <span>{shortTitle}</span>
                        </button>
                      );
                    })}
                  </div>
                )}

                <div className="tr-node-divider" />
                <div className="tr-node-foot">
                  <span className="tr-node-green-hint">{t("work:taskRoom.otherBranchesContinue")}</span>
                  <button
                    type="button"
                    className="tr-node-link-btn"
                    onClick={(e) => {
                      e.stopPropagation();
                      onOpenSubtasksTab();
                    }}
                  >
                    {t("work:taskRoom.enterSubtasksLink")}
                  </button>
                </div>
              </div>
            </div>
            <div className="tr-sl-cell" />
          </div>
          )}

          {/* Lane 4 · 决定与交付 -> Slot 2 */}
          <div className="tr-sl-lane">
            <div className="tr-sl-rail">
              <span className={`tr-lane-avatar ${isFinished ? "is-green" : "is-obsidian"}`}>
                {isFinished ? "✓" : t("work:taskRoom.meLabel").slice(0, 1)}
              </span>
              <div className="tr-lane-meta">
                <span className="tr-lane-name">{t("work:taskRoom.meLabel")}</span>
                <span
                  className={`tr-lane-sub ${
                    needsMyDecision ? "is-amber" : isFinished ? "is-green" : ""
                  }`}
                >
                  {isFinished
                    ? t("work:taskRoom.laneOutcomeDoneSub")
                    : t("work:taskRoom.laneDeciderSub")}
                </span>
              </div>
            </div>
            <div className="tr-sl-cell" />
            <div className="tr-sl-cell" />
            <div className="tr-sl-cell">
              {isFinished ? (
                <div
                  className="tr-node-card tr-outcome-done-card is-interactive"
                  onClick={onOpenArtifactsTab}
                >
                  <div className="tr-node-head">
                    <span className="tr-check-dot" aria-hidden="true">✓</span>
                    <span className="tr-node-title">
                      {order.status === "delivered"
                        ? t("work:taskRoom.cardDeliveredTitle")
                        : t("work:taskRoom.cardCancelledTitle")}
                    </span>
                    <span className="tr-node-time">{formatTimestamp(order.updated_at)}</span>
                  </div>
                  <div className="tr-node-desc is-dark">{deliveredSummaryText}</div>
                  <div className="tr-node-divider" />
                  <div className="tr-node-foot">
                    <button
                      type="button"
                      className="tr-node-muted-btn"
                      onClick={(e) => {
                        e.stopPropagation();
                        onSelectDecisionCard();
                      }}
                    >
                      {t("work:taskRoom.openNotesLink")}
                    </button>
                    <span className="tr-node-link">{t("work:taskRoom.viewArtifactsLink")}</span>
                  </div>
                </div>
              ) : (
                <div
                  className={`tr-node-card tr-decision-card is-interactive ${
                    needsMyDecision ? "is-pending" : "is-calm"
                  } ${decisionCardSelected ? "is-selected" : ""}`}
                  onClick={onSelectDecisionCard}
                >
                  <div className="tr-node-head">
                    <span
                      className={`tr-node-dot ${needsMyDecision ? "is-amber" : "is-green"}`}
                      aria-hidden="true"
                    />
                    <span className="tr-node-title">
                      {needsMyDecision
                        ? t("work:taskRoom.cardDecisionTitle")
                        : t("work:taskRoom.cardDecisionCalmTitle")}
                    </span>
                    {(meta?.promisedTimeLabel || meta?.expectedTimeLabel) && (
                      <span className="tr-node-amber-time">
                        {meta?.promisedTimeLabel || meta?.expectedTimeLabel}
                      </span>
                    )}
                  </div>

                  <div className="tr-node-desc is-dark">{decisionHeadline}</div>

                  {needsMyDecision && (
                    <div className="tr-guardrail-box">
                      <span className="tr-node-dot is-green" aria-hidden="true" />
                      <span>{t("work:taskRoom.guardrailParallelOnly")}</span>
                    </div>
                  )}

                  <div className="tr-node-foot">
                    <span className="tr-node-muted">
                      {needsMyDecision
                        ? t("work:taskRoom.deciderOnlyHint")
                        : t("work:taskRoom.openSidebarHint")}
                    </span>
                    <span className="tr-node-link">{t("work:taskRoom.handleInSidebarLink")}</span>
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      </div>

      {/* Quiet on-demand question trigger when no question card exists yet */}
      {!isFinished && !hasQuestionLane && (
        <div className="tr-quick-extend-bar">
          <button
            type="button"
            className="tr-quick-extend-btn"
            onClick={onCreateQuestionCard}
          >
            {t("work:taskRoom.newQuestionCardAction")}
          </button>
        </div>
      )}

      {/* Dynamic Spawn Task-Scoped Specialists Strip (1A: 1-Click Promote to Permanent Agent) */}
      {activeDynamicSpawns.length > 0 && (
        <div className="tr-spawn-strip">
          <div className="tr-spawn-strip-left">
            <span className="tr-spawn-strip-badge">
              {t("work:taskRoom.dynamicSpawnStripBadge", { count: activeDynamicSpawns.length })}
            </span>
            <span className="tr-spawn-strip-hint">{t("work:taskRoom.dynamicSpawnStripHint")}</span>
          </div>
          <div className="tr-spawn-strip-list">
            {activeDynamicSpawns.map((sp) => (
              <div key={sp.id} className="tr-spawn-item">
                <div className="tr-spawn-item-meta">
                  <span className="tr-spawn-item-name">{sp.name}</span>
                  {sp.targetSubdir && (
                    <span className="tr-spawn-item-subdir">{sp.targetSubdir}</span>
                  )}
                  {sp.specialty && <span className="tr-spawn-item-spec">{sp.specialty}</span>}
                </div>
                {sp.promotedAgentId ? (
                  <span className="tr-spawn-promoted-tag">
                    {t("work:taskRoom.dynamicSpawnPromotedTag")}
                  </span>
                ) : (
                  <button
                    type="button"
                    className="tr-spawn-promote-btn"
                    disabled={promotingSpawnId === sp.id}
                    onClick={() => void onPromoteDynamicSpawn(sp)}
                  >
                    {promotingSpawnId === sp.id
                      ? t("common:status.loading")
                      : t("work:taskRoom.promoteDynamicSpawnBtn")}
                  </button>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
};
