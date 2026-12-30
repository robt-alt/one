import type React from "react";
import { useEffect, useRef, useState } from "react";

export type WirePullOrigin =
  | {
      kind: "trunk_append";
      index: number;
      sourceStepId: string;
    }
  | {
      kind: "trunk_after";
      /** Index of the trunk step whose bottom port is being pulled. */
      afterIndex: number;
      sourceStepId: string;
      /** True when a downstream non-fork step exists so pulling sideways can split into parallel/condition. */
      canSplitBranch: boolean;
    }
  | {
      kind: "condition_route";
      conditionStepId: string;
      sourceStepId: string;
    }
  | {
      kind: "parallel_lane";
      parallelStepId: string;
      sourceStepId: string;
    }
  | {
      kind: "route_after";
      conditionStepId: string;
      routeId: string;
      afterIndex: number;
      index: number;
      sourceStepId: string;
      isEnd: boolean;
      canSplitBranch: boolean;
    }
  | {
      kind: "parallel_branch_after";
      parallelStepId: string;
      branchId: string;
      afterIndex: number;
      index: number;
      sourceStepId: string;
      isEnd: boolean;
      canSplitBranch: boolean;
    };

export type WirePullIntent =
  | "append"
  | "insert"
  | "branch_parallel"
  | "branch_condition"
  | "add_route"
  | "add_parallel_lane";

export interface WirePullState {
  status: "pulling" | "dropped";
  origin: WirePullOrigin;
  originX: number;
  originY: number;
  curX: number;
  curY: number;
  intent: WirePullIntent;
  /** Clamped top-left anchor for the floating node picker when status === "dropped". */
  menuLeft: number;
  menuTop: number;
}

interface UseWorkflowWirePullOptions {
  enabled: boolean;
  canvasRef: React.RefObject<HTMLDivElement | null>;
  onPullActivate?: () => void;
}

const MENU_WIDTH = 296;
const MENU_ESTIMATED_HEIGHT = 336;
const VIEWPORT_MARGIN = 16;
const SIDEWAYS_BRANCH_THRESHOLD_PX = 68;

function resolveIntent(origin: WirePullOrigin, dx: number): WirePullIntent {
  if (origin.kind === "condition_route") return "add_route";
  if (origin.kind === "parallel_lane") return "add_parallel_lane";
  if (origin.kind === "trunk_append") return "append";
  if (origin.kind === "route_after" || origin.kind === "parallel_branch_after") {
    if (origin.isEnd) return "append";
    if (origin.canSplitBranch && Math.abs(dx) >= SIDEWAYS_BRANCH_THRESHOLD_PX) {
      return "branch_parallel";
    }
    return "insert";
  }
  // trunk_after (middle normal step that already has a downstream step):
  // Pulling sideways defaults to "parallel" (most natural first-instinct fork),
  // with a 1-click switch to "condition" right inside the drop picker header.
  if (origin.canSplitBranch && Math.abs(dx) >= SIDEWAYS_BRANCH_THRESHOLD_PX) {
    return "branch_parallel";
  }
  return "insert";
}

function clampMenuPosition(dropX: number, dropY: number): { menuLeft: number; menuTop: number } {
  const vw = typeof window !== "undefined" ? window.innerWidth : 1280;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const menuLeft = Math.max(
    VIEWPORT_MARGIN,
    Math.min(vw - MENU_WIDTH - VIEWPORT_MARGIN, Math.round(dropX - MENU_WIDTH / 2))
  );
  const menuTop = Math.max(
    VIEWPORT_MARGIN + 48,
    Math.min(vh - MENU_ESTIMATED_HEIGHT - VIEWPORT_MARGIN, Math.round(dropY + 8))
  );
  return { menuLeft, menuTop };
}

/**
 * Smooth cubic Bézier SVG path between source port and wire endpoint.
 * Naturally curves vertically for serial flow and arcs smoothly outward for sideways branches.
 */
export function buildWirePath(x1: number, y1: number, x2: number, y2: number): string {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const verticalSpan = Math.max(36, Math.min(140, Math.abs(dy) * 0.55 + Math.abs(dx) * 0.18));
  const c1x = x1;
  const c1y = y1 + (dy >= -20 ? verticalSpan : 32);
  const c2x = x2;
  const c2y = y2 - verticalSpan * 0.72;
  return `M ${x1} ${y1} C ${c1x} ${c1y}, ${c2x} ${c2y}, ${x2} ${y2}`;
}

/**
 * Pointer-Event pull-out wire hook for "拉线生节点" (drag wire from any node port -> release to spawn node).
 * - Quick click (< 6px): delegates to `onQuickClick` so click-to-insert keeps working seamlessly.
 * - Drag (>= 6px): draws a 60fps cubic Bézier wire from port center to cursor; on release,
 *   pins the wire to the floating node selector right at the drop point.
 */
export function useWorkflowWirePull({
  enabled,
  canvasRef,
  onPullActivate,
}: UseWorkflowWirePullOptions) {
  const [wireState, setWireState] = useState<WirePullState | null>(null);
  const cleanupRef = useRef<(() => void) | null>(null);
  const rafRef = useRef<number | null>(null);

  const cancelWire = () => {
    cleanupRef.current?.();
    cleanupRef.current = null;
    setWireState(null);
  };

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
      cleanupRef.current = null;
    };
  }, []);

  // Dismiss dropped wire menu if canvas scrolls so the anchored port doesn't drift visually
  useEffect(() => {
    if (!wireState || wireState.status !== "dropped") return;
    const canvas = canvasRef.current;
    const onScroll = () => setWireState(null);
    canvas?.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      canvas?.removeEventListener("scroll", onScroll);
    };
  }, [wireState, canvasRef]);

  const startWirePull = (
    e: React.PointerEvent<HTMLElement>,
    origin: WirePullOrigin,
    onQuickClick?: () => void
  ) => {
    if (!enabled || e.button !== 0) return;
    e.stopPropagation();
    e.preventDefault();

    const rect = e.currentTarget.getBoundingClientRect();
    const originX = rect.left + rect.width / 2;
    const originY = rect.top + rect.height / 2;
    const startX = e.clientX;
    const startY = e.clientY;

    let pulling = false;
    let latestX = originX;
    let latestY = originY;
    let latestIntent: WirePullIntent = resolveIntent(origin, 0);

    const teardown = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("blur", onCancel);
      cleanupRef.current = null;
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      if (pulling) {
        document.body.style.userSelect = "";
        document.body.style.webkitUserSelect = "";
        document.body.style.cursor = "";
      }
    };

    const flushPullState = () => {
      rafRef.current = null;
      const { menuLeft, menuTop } = clampMenuPosition(latestX, latestY);
      setWireState({
        status: "pulling",
        origin,
        originX,
        originY,
        curX: latestX,
        curY: latestY,
        intent: latestIntent,
        menuLeft,
        menuTop,
      });
    };

    const onMove = (ev: PointerEvent) => {
      const dx = ev.clientX - startX;
      const dy = ev.clientY - startY;
      if (!pulling) {
        if (Math.hypot(dx, dy) < 6) return;
        pulling = true;
        onPullActivate?.();
        document.body.style.userSelect = "none";
        document.body.style.webkitUserSelect = "none";
        document.body.style.cursor = "crosshair";
        window.getSelection()?.removeAllRanges();
      }
      latestX = ev.clientX;
      latestY = ev.clientY;
      latestIntent = resolveIntent(origin, latestX - originX);
      if (rafRef.current === null) {
        rafRef.current = window.requestAnimationFrame(flushPullState);
      }
    };

    const onUp = (ev: PointerEvent) => {
      const wasPulling = pulling;
      teardown();
      if (!wasPulling) {
        if (onQuickClick) {
          onQuickClick();
          return;
        }
        // No dedicated quick-click handler: open the floating picker neatly below the port
        const finalIntent = resolveIntent(origin, 0);
        const { menuLeft, menuTop } = clampMenuPosition(originX, originY + 6);
        setWireState({
          status: "dropped",
          origin,
          originX,
          originY,
          curX: menuLeft + MENU_WIDTH / 2,
          curY: menuTop,
          intent: finalIntent,
          menuLeft,
          menuTop,
        });
        return;
      }
      const dropX = ev.clientX;
      const dropY = ev.clientY;
      const finalIntent = resolveIntent(origin, dropX - originX);
      const { menuLeft, menuTop } = clampMenuPosition(dropX, dropY);
      setWireState({
        status: "dropped",
        origin,
        originX,
        originY,
        // Pin wire end cleanly to the top-center edge of the dropped picker card
        curX: menuLeft + MENU_WIDTH / 2,
        curY: menuTop,
        intent: finalIntent,
        menuLeft,
        menuTop,
      });
    };

    const onCancel = () => {
      teardown();
      setWireState(null);
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") onCancel();
    };

    cleanupRef.current = teardown;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("blur", onCancel);
  };

  const setWireIntent = (intent: WirePullIntent) => {
    setWireState((prev) => (prev ? { ...prev, intent } : prev));
  };

  return {
    wireState,
    startWirePull,
    setWireIntent,
    cancelWire,
  };
}
