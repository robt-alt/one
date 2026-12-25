import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { WorkOrder } from "@/shared/types/domain";
import { BoltIcon, ChevronRightIcon } from "@/shared/ui/Icons";
import { isKnowledgeOnlyOrder, workStatusBadgeClass } from "@/shared/utils/workOrder";

interface WorkFloatingProgressBarProps {
  roomId: string;
}

const DELIVERED_VISIBLE_MS = 15_000;

function toEpochMs(ts: number): number {
  if (!Number.isFinite(ts) || ts <= 0) return 0;
  return ts > 1e12 ? ts : ts * 1000;
}

interface FloatingStepNode {
  key: string;
  label: string;
  meta?: string;
  state: "pending" | "running" | "completed" | "failed" | "awaiting_gate";
}

function orderPriority(status: WorkOrder["status"]): number {
  switch (status) {
    case "running":
      return 0;
    case "awaiting_review":
      return 1;
    case "awaiting_rework":
      return 2;
    case "ready_to_deliver":
      return 3;
    case "awaiting_stage_gate":
      return 4;
    case "paused":
      return 5;
    case "pending_approval":
      return 6;
    case "failed":
      return 7;
    case "delivered":
      return 8;
    default:
      return 9;
  }
}

/**
 * Floating top-of-chat WorkOrder progress stepper pill/bar.
 * Stays pinned above the scrolling message stream; clicking opens the full detail modal.
 */
export const WorkFloatingProgressBar: React.FC<WorkFloatingProgressBarProps> = ({ roomId }) => {
  const { t } = useTranslation(["work", "common"]);
  const workOrders = useAppStore((s) => s.workOrders);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const rooms = useAppStore((s) => s.rooms);
  const openWorkDeliveryDock = useAppStore((s) => s.openWorkDeliveryDock);
  const toast = useAppStore((s) => s.toast);
  const isRoomDissolved = Boolean(rooms.find((r) => r.id === roomId)?.dissolved_at);

  const pendingCountByOrder = useMemo(() => {
    const map = new Map<string, number>();
    for (const item of pendingInteractions) {
      if (item.order_id) {
        map.set(item.order_id, (map.get(item.order_id) || 0) + 1);
      }
    }
    return map;
  }, [pendingInteractions]);

  const [nowMs, setNowMs] = useState(() => Date.now());

  // Schedule a single precise timeout to dismiss delivered orders 15s after completion
  // (zero polling overhead; older delivered orders hide immediately on room entry).
  useEffect(() => {
    const now = Date.now();
    setNowMs(now);
    let nextExpiryMs = Number.POSITIVE_INFINITY;
    for (const w of workOrders) {
      if (w.source_room_id !== roomId || w.status !== "delivered") continue;
      const doneAt = toEpochMs(w.updated_at);
      if (doneAt <= 0) continue;
      const rem = DELIVERED_VISIBLE_MS - Math.max(0, now - doneAt);
      if (rem > 0 && rem < nextExpiryMs) {
        nextExpiryMs = rem;
      }
    }
    if (!Number.isFinite(nextExpiryMs)) return;
    const timer = window.setTimeout(() => {
      setNowMs(Date.now());
    }, Math.ceil(nextExpiryMs) + 30);
    return () => window.clearTimeout(timer);
  }, [workOrders, roomId]);

  const roomOrders = useMemo(() => {
    return workOrders
      .filter((w) => {
        if (w.source_room_id !== roomId || w.status === "cancelled") return false;
        if (w.status === "delivered" && (pendingCountByOrder.get(w.id) || 0) === 0) {
          const doneAt = toEpochMs(w.updated_at);
          if (doneAt <= 0 || nowMs - doneAt >= DELIVERED_VISIBLE_MS) {
            return false;
          }
        }
        return true;
      })
      .sort((a, b) => {
        const aPending = pendingCountByOrder.get(a.id) || 0;
        const bPending = pendingCountByOrder.get(b.id) || 0;
        if ((aPending > 0) !== (bPending > 0)) return aPending > 0 ? -1 : 1;
        return orderPriority(a.status) - orderPriority(b.status) || b.updated_at - a.updated_at;
      });
  }, [workOrders, roomId, pendingCountByOrder, nowMs]);

  const [selectedIdx, setSelectedIdx] = useState(0);
  const [userCollapsed, setUserCollapsed] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);

  const totalRoomPending = useMemo(
    () => roomOrders.reduce((sum, o) => sum + (pendingCountByOrder.get(o.id) || 0), 0),
    [roomOrders, pendingCountByOrder]
  );
  const prevRoomPendingRef = useRef(0);

  // Reset pager & collapse override cleanly whenever switching rooms.
  useEffect(() => {
    setSelectedIdx(0);
    setUserCollapsed(null);
    prevRoomPendingRef.current = 0;
  }, [roomId]);

  // Auto-focus index 0 (highest-priority pending-approval order) whenever a new approval arrives.
  useEffect(() => {
    if (totalRoomPending > prevRoomPendingRef.current) {
      setSelectedIdx(0);
    }
    prevRoomPendingRef.current = totalRoomPending;
  }, [totalRoomPending]);

  if (roomOrders.length === 0) {
    return null;
  }

  const safeIdx = Math.min(selectedIdx, roomOrders.length - 1);
  const order = roomOrders[safeIdx];
  const orderPendingCount = pendingCountByOrder.get(order.id) || 0;
  const isActiveOrder =
    orderPendingCount > 0 ||
    order.status === "running" ||
    order.status === "paused" ||
    order.status === "awaiting_review" ||
    order.status === "awaiting_rework" ||
    order.status === "pending_approval" ||
    order.status === "awaiting_stage_gate" ||
    order.status === "ready_to_deliver" ||
    order.status === "failed";
  // Dissolved or completed-only rooms default to a subtle collapsed pill so chat stays unobstructed.
  const collapsed = userCollapsed !== null ? userCollapsed : isRoomDissolved || !isActiveOrder;

  const canStart =
    !isRoomDissolved &&
    (order.status === "pending_approval" ||
      order.status === "paused" ||
      order.status === "awaiting_stage_gate" ||
      order.status === "failed");
  const canStop = !isRoomDissolved && order.status === "running";

  // Build truthful progress nodes:
  // - Scoped Parent-Agent single-step orders display: Current Step -> [Parent Synthesis] -> [Chat Auto-Review / Return to Chat] -> [Deliver]
  // - Multi-stage manual Workbench orders display each explicit stage.
  const isScopedSingleStep = Boolean(order.parent_agent_id?.trim()) && order.stages.length === 1;
  const nodes: FloatingStepNode[] = [];
  if (isScopedSingleStep) {
    const st = order.stages[0];
    const doneUnits = st.units.filter(
      (u) => u.status === "completed" || u.status === "delivered"
    ).length;
    const needsSynthesis =
      st.units.length > 1 || st.units.some((u) => u.agent_id !== order.parent_agent_id);
    const execState: FloatingStepNode["state"] =
      order.status === "awaiting_rework"
        ? "awaiting_gate"
        : order.status === "awaiting_stage_gate"
          ? "completed"
          : st.status === "completed" || st.status === "synthesizing"
            ? "completed"
            : st.status === "failed"
              ? "failed"
              : st.status === "running"
                ? "running"
                : "pending";
    const metaParts: string[] = [];
    if (st.units.length > 1) metaParts.push(`${doneUnits}/${st.units.length}`);
    if (order.rework_count > 0) metaParts.push(`R${order.rework_count + 1}`);
    nodes.push({
      key: `${st.id}_exec`,
      label: st.title,
      meta: metaParts.join(" · ") || undefined,
      state: execState,
    });

    if (needsSynthesis) {
      nodes.push({
        key: `${st.id}_synth`,
        label: t("floating.nodeParentSynthesize"),
        state:
          order.status === "awaiting_rework"
            ? "pending"
            : order.status === "awaiting_stage_gate"
              ? "completed"
              : st.status === "synthesizing"
                ? "running"
                : st.status === "completed"
                  ? "completed"
                  : "pending",
      });
    }

    const knowledgeOnly = isKnowledgeOnlyOrder(order);
    if (!knowledgeOnly) {
      const hasReviewLoop =
        order.next_role === "review" ||
        order.status === "awaiting_review" ||
        order.status === "awaiting_rework" ||
        order.status === "awaiting_stage_gate" ||
        st.reviews.length > 0;
      if (hasReviewLoop) {
        nodes.push({
          key: `${st.id}_review`,
          label: t("floating.nodeChatReview"),
          state:
            order.status === "awaiting_review"
              ? "running"
              : order.status === "awaiting_rework"
                ? "failed"
                : order.status === "awaiting_stage_gate"
                  ? "awaiting_gate"
                  : order.status === "ready_to_deliver" || order.status === "delivered"
                    ? "completed"
                    : "pending",
        });
      }
      nodes.push({
        key: `${st.id}_deliver`,
        label: t("floating.nodeDeliver"),
        state:
          order.status === "delivered"
            ? "completed"
            : order.status === "ready_to_deliver"
              ? "awaiting_gate"
              : "pending",
      });
    } else {
      nodes.push({
        key: `${st.id}_return`,
        label: order.next_role
          ? t("floating.nodeReturnHandoff")
          : t("floating.nodeReturnChat"),
        state:
          order.status === "delivered"
            ? "completed"
            : st.status === "synthesizing"
              ? "running"
              : "pending",
      });
    }
  } else {
    for (const st of order.stages) {
      const doneUnits = st.units.filter(
        (u) => u.status === "completed" || u.status === "delivered"
      ).length;
      const mappedState: FloatingStepNode["state"] =
        st.status === "completed"
          ? "completed"
          : st.status === "failed" || st.status === "changes_requested"
            ? "failed"
            : st.status === "running" || st.status === "synthesizing"
              ? "running"
              : st.status === "awaiting_gate"
                ? "awaiting_gate"
                : "pending";
      nodes.push({
        key: st.id,
        label: st.title,
        meta: st.units.length > 1 ? `${doneUnits}/${st.units.length}` : undefined,
        state: mappedState,
      });
    }
    if (!isKnowledgeOnlyOrder(order)) {
      nodes.push({
        key: `${order.id}_deliver`,
        label: t("floating.nodeDeliver"),
        state:
          order.status === "delivered"
            ? "completed"
            : order.status === "ready_to_deliver"
              ? "awaiting_gate"
              : "pending",
      });
    }
  }

  const activeNodeIdx = nodes.findIndex((n) => n.state === "running" || n.state === "awaiting_gate" || n.state === "failed");
  const doneNodeCount = nodes.filter((n) => n.state === "completed").length;
  const currentStepDisplay =
    activeNodeIdx >= 0
      ? activeNodeIdx + 1
      : Math.min(Math.max(1, nodes.length), Math.max(1, doneNodeCount));
  const isLiveRunning =
    !isRoomDissolved &&
    (order.status === "running" ||
      order.status === "awaiting_review" ||
      order.status === "awaiting_rework");

  const handleQuickApprove = async (e: React.MouseEvent) => {
    e.stopPropagation();
    if (isRoomDissolved) return;
    setBusy(true);
    try {
      await ipc.approveWorkOrder(order.id);
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const handleQuickStop = async (e: React.MouseEvent) => {
    e.stopPropagation();
    if (isRoomDissolved) return;
    setBusy(true);
    try {
      await ipc.stopWorkOrder(order.id);
      toast(t("detail.stoppedToast"));
    } catch (err) {
      toast((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  if (collapsed) {
    return (
      <div className="wk-float-anchor">
        <div
          className={`wk-float-pill is-${order.status}`}
          role="button"
          tabIndex={0}
          title={t("floating.clickToInspectTip")}
          onClick={() => openWorkDeliveryDock(order.id)}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              openWorkDeliveryDock(order.id);
            }
          }}
        >
          <span className={`wk-float-lead-dot is-${order.status}`}>
            {isLiveRunning ? <BoltIcon size={11} /> : null}
          </span>
          <span className="wk-float-pill-title">{order.title}</span>
          {orderPendingCount > 0 && (
            <span className="badge warn rti-attention-badge">
              {orderPendingCount > 1
                ? t("common:interaction.floatingBadgeCount", { count: orderPendingCount })
                : t("common:interaction.floatingBadge")}
            </span>
          )}
          <span className={`badge ${workStatusBadgeClass(order.status)}`}>
            {String(t(`status.${order.status}` as never, { defaultValue: order.status } as never))}
          </span>
          <span className="wk-float-pill-step">
            {t("floating.stepProgress", {
              current: currentStepDisplay,
              total: Math.max(1, nodes.length),
            })}
          </span>
          <button
            type="button"
            className="wk-float-icon-btn"
            title={t("floating.expandTip")}
            aria-label={t("floating.expandTip")}
            onClick={(e) => {
              e.stopPropagation();
              setUserCollapsed(false);
            }}
          >
            <ChevronRightIcon size={11} className="wk-float-chev-down" />
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="wk-float-anchor">
      <div
        className={`wk-float-bar is-${order.status}`}
        role="button"
        tabIndex={0}
        title={t("floating.clickToInspectTip")}
        onClick={() => openWorkDeliveryDock(order.id)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            openWorkDeliveryDock(order.id);
          }
        }}
      >
        <div className="wk-float-top">
          <div className="wk-float-title-group">
            <span className={`wk-float-lead-dot is-${order.status}`}>
              {isLiveRunning ? <BoltIcon size={11} /> : null}
            </span>
            <strong className="wk-float-title">{order.title}</strong>
            {orderPendingCount > 0 && (
              <span className="badge warn rti-attention-badge">
                {orderPendingCount > 1
                  ? t("common:interaction.floatingBadgeCount", { count: orderPendingCount })
                  : t("common:interaction.floatingBadge")}
              </span>
            )}
            <span className={`badge ${workStatusBadgeClass(order.status)}`}>
              {String(t(`status.${order.status}` as never, { defaultValue: order.status } as never))}
            </span>
            {isRoomDissolved && (
              <span className="badge">{t("detail.dissolvedTag")}</span>
            )}
          </div>

          <div className="wk-float-acts" onClick={(e) => e.stopPropagation()}>
            {roomOrders.length > 1 && (
              <div className="wk-float-pager">
                <button
                  type="button"
                  className="wk-float-icon-btn"
                  disabled={safeIdx === 0}
                  title={t("floating.prevOrderTip")}
                  onClick={() => setSelectedIdx((i) => Math.max(0, i - 1))}
                >
                  ‹
                </button>
                <span className="wk-float-page-num">
                  {safeIdx + 1}/{roomOrders.length}
                </span>
                <button
                  type="button"
                  className="wk-float-icon-btn"
                  disabled={safeIdx >= roomOrders.length - 1}
                  title={t("floating.nextOrderTip")}
                  onClick={() => setSelectedIdx((i) => Math.min(roomOrders.length - 1, i + 1))}
                >
                  ›
                </button>
              </div>
            )}

            {canStop && (
              <button
                type="button"
                className="btn btn-sm wk-stop-btn"
                disabled={busy}
                onClick={(e) => void handleQuickStop(e)}
              >
                <span className="wk-stop-square" aria-hidden="true" />
                <span>{t("card.stopBtn")}</span>
              </button>
            )}

            {canStart && (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={busy}
                onClick={(e) => void handleQuickApprove(e)}
              >
                {order.status === "pending_approval"
                  ? t("card.approveBtn")
                  : order.status === "paused"
                    ? t("card.resumeBtn")
                    : order.status === "failed"
                      ? t("card.retryBtn")
                      : t("card.continueBtn")}
              </button>
            )}

            {!isRoomDissolved && order.status === "ready_to_deliver" && (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                onClick={() => openWorkDeliveryDock(order.id)}
              >
                {t("card.deliverBtn")}
              </button>
            )}

            <button
              type="button"
              className="wk-float-icon-btn"
              title={t("floating.collapseTip")}
              aria-label={t("floating.collapseTip")}
              onClick={() => setUserCollapsed(true)}
            >
              <ChevronRightIcon size={11} className="wk-float-chev-up" />
            </button>
          </div>
        </div>

        <div className="wk-node-stepper">
          {nodes.map((node, idx) => {
            const prevState = idx > 0 ? nodes[idx - 1].state : null;
            const connectorState =
              prevState === "completed"
                ? node.state === "running" || node.state === "awaiting_gate"
                  ? "is-active"
                  : "is-done"
                : "is-pending";
            return (
              <div key={node.key} className="wk-node-step-wrap">
                {idx > 0 && (
                  <span className={`wk-node-connector ${connectorState}`} aria-hidden="true" />
                )}
                <div className={`wk-node-step is-${node.state}`}>
                  <span className="wk-node-dot" aria-hidden="true">
                    {node.state === "completed" ? (
                      "✓"
                    ) : node.state === "failed" ? (
                      "!"
                    ) : node.state === "running" ? (
                      <span className="wk-node-pulse" />
                    ) : (
                      idx + 1
                    )}
                  </span>
                  <span className="wk-node-label">{node.label}</span>
                  {node.meta && <span className="wk-node-count">{node.meta}</span>}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
};
