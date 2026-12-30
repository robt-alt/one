import type React from "react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { WorkflowStep } from "@/shared/types/domain";

export interface ActiveWorkflowStepDrag {
  step: WorkflowStep;
  fromIndex: number;
  targetIndex: number | null;
  position: "before" | "after" | null;
}

interface UseWorkflowStepDragOptions {
  enabled: boolean;
  stepCount: number;
  treeRef: React.RefObject<HTMLDivElement | null>;
  canvasRef: React.RefObject<HTMLDivElement | null>;
  onDragStart?: () => void;
  onReorder: (fromIndex: number, toIndex: number) => void;
}

/**
 * High-FPS Pointer-Event drag-to-reorder hook for Workflow trunk steps.
 * Replaces native HTML5 `draggable` (which Tauri/WKWebView intercepts and drops)
 * with zero-re-render `translate3d` ghost tracking and midpoint/adjacent drop resolution.
 */
export function useWorkflowStepDrag({
  enabled,
  stepCount,
  treeRef,
  canvasRef,
  onDragStart,
  onReorder,
}: UseWorkflowStepDragOptions) {
  const [activeDrag, setActiveDrag] = useState<ActiveWorkflowStepDrag | null>(null);
  const ghostRef = useRef<HTMLDivElement | null>(null);
  const ghostCoordsRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
  const ghostRafRef = useRef<number | null>(null);
  const justDraggedRef = useRef(false);
  const cleanupRef = useRef<(() => void) | null>(null);

  useLayoutEffect(() => {
    if (activeDrag && ghostRef.current) {
      const { x, y } = ghostCoordsRef.current;
      ghostRef.current.style.transform = `translate3d(${x + 14}px, ${y + 12}px, 0)`;
    }
  }, [activeDrag]);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
      cleanupRef.current = null;
    };
  }, []);

  const startStepDrag = (
    e: React.PointerEvent<HTMLDivElement>,
    step: WorkflowStep,
    fromIndex: number
  ) => {
    if (!enabled || stepCount < 2 || e.button !== 0) return;
    // Prevent WKWebView from starting native text selection during the initial 5px press-drag
    e.preventDefault();

    const startX = e.clientX;
    const startY = e.clientY;
    let dragging = false;
    let latestTarget: { targetIndex: number; position: "before" | "after" } | null = null;

    type CardBox = { index: number; top: number; bottom: number; mid: number };
    let cachedCards: CardBox[] = [];

    const snapshotCards = () => {
      const tree = treeRef.current;
      if (!tree) {
        cachedCards = [];
        return;
      }
      const els = tree.querySelectorAll<HTMLElement>("[data-wf-trunk-idx]");
      const boxes: CardBox[] = [];
      for (let i = 0; i < els.length; i++) {
        const el = els[i];
        const idx = Number(el.dataset.wfTrunkIdx);
        if (Number.isNaN(idx)) continue;
        const r = el.getBoundingClientRect();
        boxes.push({ index: idx, top: r.top, bottom: r.bottom, mid: r.top + r.height / 2 });
      }
      boxes.sort((a, b) => a.index - b.index);
      cachedCards = boxes;
    };

    const computeTarget = (
      clientY: number
    ): { targetIndex: number; position: "before" | "after" } | null => {
      if (cachedCards.length < 2) return null;

      let hit: CardBox | null = null;
      if (clientY <= cachedCards[0].top) {
        hit = cachedCards[0];
      } else if (clientY >= cachedCards[cachedCards.length - 1].bottom) {
        hit = cachedCards[cachedCards.length - 1];
      } else {
        let bestDist = Infinity;
        for (const box of cachedCards) {
          if (clientY >= box.top && clientY <= box.bottom) {
            hit = box;
            break;
          }
          const dist = Math.abs(clientY - box.mid);
          if (dist < bestDist) {
            bestDist = dist;
            hit = box;
          }
        }
      }

      if (!hit || hit.index === fromIndex) return null;

      let position: "before" | "after";
      if (hit.index === fromIndex + 1) {
        // Adjacent next card: any hover immediately means swap after it
        position = "after";
      } else if (hit.index === fromIndex - 1) {
        // Adjacent previous card: any hover immediately means swap before it
        position = "before";
      } else {
        position = clientY < hit.mid ? "before" : "after";
      }

      return { targetIndex: hit.index, position };
    };

    const resolveToIndex = (targetIndex: number, position: "before" | "after"): number | null => {
      const insertAt = position === "before" ? targetIndex : targetIndex + 1;
      if (insertAt === fromIndex || insertAt === fromIndex + 1) return null;
      return insertAt > fromIndex ? insertAt - 1 : insertAt;
    };

    const moveGhost = (x: number, y: number) => {
      ghostCoordsRef.current = { x, y };
      if (ghostRafRef.current !== null) return;
      ghostRafRef.current = window.requestAnimationFrame(() => {
        ghostRafRef.current = null;
        if (ghostRef.current) {
          const { x: gx, y: gy } = ghostCoordsRef.current;
          ghostRef.current.style.transform = `translate3d(${gx + 14}px, ${gy + 12}px, 0)`;
        }
      });
    };

    const onScroll = () => {
      if (dragging) snapshotCards();
    };

    const finish = (commit: boolean) => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("blur", onCancel);
      canvasRef.current?.removeEventListener("scroll", onScroll);
      cleanupRef.current = null;

      if (ghostRafRef.current !== null) {
        window.cancelAnimationFrame(ghostRafRef.current);
        ghostRafRef.current = null;
      }

      if (dragging) {
        document.body.style.userSelect = "";
        document.body.style.webkitUserSelect = "";
        document.body.style.cursor = "";
        setActiveDrag(null);
        if (commit && latestTarget) {
          const toIndex = resolveToIndex(latestTarget.targetIndex, latestTarget.position);
          if (toIndex !== null && toIndex !== fromIndex) {
            onReorder(fromIndex, toIndex);
          }
        }
        window.setTimeout(() => {
          justDraggedRef.current = false;
        }, 0);
      }
    };

    const onMove = (ev: PointerEvent) => {
      const dx = ev.clientX - startX;
      const dy = ev.clientY - startY;
      if (!dragging) {
        if (Math.hypot(dx, dy) < 5) return;
        dragging = true;
        justDraggedRef.current = true;
        onDragStart?.();
        document.body.style.userSelect = "none";
        document.body.style.webkitUserSelect = "none";
        document.body.style.cursor = "grabbing";
        window.getSelection()?.removeAllRanges();
        snapshotCards();
        ghostCoordsRef.current = { x: ev.clientX, y: ev.clientY };
        const firstTarget = computeTarget(ev.clientY);
        latestTarget = firstTarget;
        setActiveDrag({
          step,
          fromIndex,
          targetIndex: firstTarget?.targetIndex ?? null,
          position: firstTarget?.position ?? null,
        });
        return;
      }

      moveGhost(ev.clientX, ev.clientY);
      const nextTarget = computeTarget(ev.clientY);
      if (
        nextTarget?.targetIndex !== latestTarget?.targetIndex ||
        nextTarget?.position !== latestTarget?.position
      ) {
        latestTarget = nextTarget;
        setActiveDrag({
          step,
          fromIndex,
          targetIndex: nextTarget?.targetIndex ?? null,
          position: nextTarget?.position ?? null,
        });
      }
    };

    const onUp = () => finish(true);
    const onCancel = () => finish(false);
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") finish(false);
    };

    cleanupRef.current = () => finish(false);
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("blur", onCancel);
    canvasRef.current?.addEventListener("scroll", onScroll, { passive: true });
  };

  return {
    activeDrag,
    ghostRef,
    justDraggedRef,
    startStepDrag,
  };
}
