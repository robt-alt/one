import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type React from "react";
import type { ProjectDoc } from "@/shared/types/domain";
import { getDocDescendantIds, isDocFolder } from "@/shared/utils/projectDocTree";

export type DropIndicator =
  | { kind: "root" }
  | {
      kind: "node";
      targetId: number;
      position: "before" | "inside" | "after";
    };

export interface ActiveDocDragUi {
  doc: ProjectDoc;
  indicator: DropIndicator | null;
}

interface CachedRowRect {
  targetId: number;
  top: number;
  bottom: number;
  height: number;
  isFolder: boolean;
}

interface CachedTreeGeometry {
  treeLeft: number;
  treeRight: number;
  treeBottom: number;
  rootDropTop: number | null;
  rootDropBottom: number | null;
  rows: CachedRowRect[];
}

function indicatorsEqual(a: DropIndicator | null, b: DropIndicator | null): boolean {
  if (a === b) return true;
  if (!a || !b || a.kind !== b.kind) return false;
  if (a.kind === "root") return true;
  return b.kind === "node" && a.targetId === b.targetId && a.position === b.position;
}

export interface UseProjectDocDragOptions {
  rootElRef: React.RefObject<HTMLDivElement | null>;
  docs: ProjectDoc[];
  docById: Map<number, ProjectDoc>;
  childrenMap: Map<number | null, ProjectDoc[]>;
  collapsedIds: Set<number>;
  visibleIds: Set<number> | null;
  expandNode: (id: number) => void;
  onDragStarted?: () => void;
  onMoveNode?: (
    doc: ProjectDoc,
    targetParentId: number | null,
    insertIndex?: number
  ) => Promise<void>;
}

/**
 * High-FPS pointer drag-and-drop reorder state machine for `ProjectDocTree`:
 * - Moves the floating ghost pill via GPU `translate3d` ref (0 React re-renders per mouse move)
 * - Snapshots row rects once on drag start and refreshes only on scroll / auto-expand
 */
export function useProjectDocDrag({
  rootElRef,
  docs,
  docById,
  childrenMap,
  collapsedIds,
  visibleIds,
  expandNode,
  onDragStarted,
  onMoveNode,
}: UseProjectDocDragOptions) {
  const [activeDrag, setActiveDrag] = useState<ActiveDocDragUi | null>(null);
  const ghostRef = useRef<HTMLDivElement | null>(null);
  const ghostCoordsRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
  const ghostRafRef = useRef<number | null>(null);
  const geoRefreshRef = useRef<(() => void) | null>(null);
  const justDraggedRef = useRef(false);
  const autoExpandTimerRef = useRef<number | null>(null);
  const autoExpandTargetRef = useRef<number | null>(null);

  useLayoutEffect(() => {
    if (activeDrag && ghostRef.current) {
      const { x, y } = ghostCoordsRef.current;
      ghostRef.current.style.transform = `translate3d(${x + 14}px, ${y + 10}px, 0)`;
    }
  }, [activeDrag]);

  useEffect(() => {
    return () => {
      if (autoExpandTimerRef.current !== null) {
        window.clearTimeout(autoExpandTimerRef.current);
      }
    };
  }, []);

  const clearAutoExpand = useCallback(() => {
    if (autoExpandTimerRef.current !== null) {
      window.clearTimeout(autoExpandTimerRef.current);
      autoExpandTimerRef.current = null;
    }
    autoExpandTargetRef.current = null;
  }, []);

  const scheduleAutoExpand = useCallback(
    (nodeId: number) => {
      if (autoExpandTargetRef.current === nodeId) return;
      clearAutoExpand();
      autoExpandTargetRef.current = nodeId;
      autoExpandTimerRef.current = window.setTimeout(() => {
        expandNode(nodeId);
        autoExpandTimerRef.current = null;
        window.requestAnimationFrame(() => geoRefreshRef.current?.());
      }, 520);
    },
    [clearAutoExpand, expandNode]
  );

  const startPointerDrag = (e: React.PointerEvent<HTMLDivElement>, node: ProjectDoc) => {
    if (!onMoveNode || e.button !== 0) return;
    const targetEl = e.target as HTMLElement | null;
    if (targetEl?.closest("button")) return;

    const startX = e.clientX;
    const startY = e.clientY;
    const descendants = getDocDescendantIds(docs, node.id);
    let dragging = false;
    let latestIndicator: DropIndicator | null = null;
    let cachedGeo: CachedTreeGeometry | null = null;

    const snapshotGeometry = () => {
      const treeEl = rootElRef.current;
      if (!treeEl) {
        cachedGeo = null;
        return;
      }
      const treeRect = treeEl.getBoundingClientRect();
      const rootDropEl = treeEl.querySelector<HTMLElement>("[data-ptree-root-drop]");
      const rootRect = rootDropEl ? rootDropEl.getBoundingClientRect() : null;
      const rows: CachedRowRect[] = [];

      const rowEls = treeEl.querySelectorAll<HTMLElement>("[data-ptree-row-id]");
      for (let i = 0; i < rowEls.length; i++) {
        const el = rowEls[i];
        const targetId = Number(el.dataset.ptreeRowId);
        if (!Number.isFinite(targetId)) continue;
        const targetDoc = docById.get(targetId);
        if (!targetDoc) continue;
        const r = el.getBoundingClientRect();
        rows.push({
          targetId,
          top: r.top,
          bottom: r.bottom,
          height: Math.max(1, r.height),
          isFolder: isDocFolder(targetDoc),
        });
      }

      cachedGeo = {
        treeLeft: treeRect.left,
        treeRight: treeRect.right,
        treeBottom: treeRect.bottom,
        rootDropTop: rootRect ? rootRect.top : null,
        rootDropBottom: rootRect ? rootRect.bottom : null,
        rows,
      };
    };

    const computeIndicator = (clientX: number, clientY: number): DropIndicator | null => {
      const geo = cachedGeo;
      if (!geo) return null;
      if (clientX < geo.treeLeft - 48 || clientX > geo.treeRight + 48) {
        return null;
      }

      if (
        geo.rootDropTop !== null &&
        geo.rootDropBottom !== null &&
        clientY >= geo.rootDropTop - 6 &&
        clientY <= geo.rootDropBottom + 6
      ) {
        return { kind: "root" };
      }

      for (let i = 0; i < geo.rows.length; i++) {
        const row = geo.rows[i];
        if (clientY < row.top || clientY > row.bottom) continue;
        if (row.targetId === node.id || descendants.has(row.targetId)) {
          return null;
        }
        const ratio = (clientY - row.top) / row.height;
        const edgeBand = row.isFolder ? 0.2 : 0.28;
        if (ratio < edgeBand) {
          return { kind: "node", targetId: row.targetId, position: "before" };
        }
        if (ratio > 1 - edgeBand) {
          return { kind: "node", targetId: row.targetId, position: "after" };
        }
        return { kind: "node", targetId: row.targetId, position: "inside" };
      }

      if (geo.rows.length > 0) {
        const last = geo.rows[geo.rows.length - 1];
        if (clientY > last.bottom && clientY <= geo.treeBottom + 140) {
          return { kind: "root" };
        }
      }
      return null;
    };

    const scheduleGhostTransform = () => {
      if (ghostRafRef.current !== null) return;
      ghostRafRef.current = window.requestAnimationFrame(() => {
        ghostRafRef.current = null;
        if (ghostRef.current) {
          const { x, y } = ghostCoordsRef.current;
          ghostRef.current.style.transform = `translate3d(${x + 14}px, ${y + 10}px, 0)`;
        }
      });
    };

    const onScroll = () => {
      if (dragging) snapshotGeometry();
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", onScroll, true);
      geoRefreshRef.current = null;
      if (ghostRafRef.current !== null) {
        window.cancelAnimationFrame(ghostRafRef.current);
        ghostRafRef.current = null;
      }
      document.body.classList.remove("is-ptree-dragging");
      clearAutoExpand();
      setActiveDrag(null);
    };

    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        cleanup();
      }
    };

    const onMove = (ev: PointerEvent) => {
      ghostCoordsRef.current = { x: ev.clientX, y: ev.clientY };

      if (!dragging) {
        if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < 5) return;
        dragging = true;
        justDraggedRef.current = true;
        onDragStarted?.();
        window.getSelection()?.removeAllRanges();
        document.body.classList.add("is-ptree-dragging");
        geoRefreshRef.current = snapshotGeometry;
        window.addEventListener("scroll", onScroll, true);
        snapshotGeometry();
        if (node.parent_id !== null) {
          window.requestAnimationFrame(snapshotGeometry);
        }
        latestIndicator = computeIndicator(ev.clientX, ev.clientY);
        setActiveDrag({ doc: node, indicator: latestIndicator });
        return;
      }

      scheduleGhostTransform();

      const nextIndicator = computeIndicator(ev.clientX, ev.clientY);
      if (nextIndicator?.kind === "node" && nextIndicator.position === "inside") {
        const targetDoc = docById.get(nextIndicator.targetId);
        if (
          targetDoc &&
          (isDocFolder(targetDoc) || (childrenMap.get(targetDoc.id)?.length || 0) > 0)
        ) {
          scheduleAutoExpand(targetDoc.id);
        } else {
          clearAutoExpand();
        }
      } else {
        clearAutoExpand();
      }

      if (!indicatorsEqual(latestIndicator, nextIndicator)) {
        latestIndicator = nextIndicator;
        setActiveDrag({ doc: node, indicator: nextIndicator });
      }
    };

    const onUp = () => {
      const wasDragging = dragging;
      const drop = latestIndicator;
      cleanup();

      if (wasDragging) {
        window.setTimeout(() => {
          justDraggedRef.current = false;
        }, 0);
      }
      if (!wasDragging || !drop) return;

      if (drop.kind === "root") {
        const rootSiblings = (childrenMap.get(null) || []).filter((d) => d.id !== node.id);
        void onMoveNode(node, null, rootSiblings.length);
        return;
      }

      const targetDoc = docById.get(drop.targetId);
      if (!targetDoc) return;

      if (drop.position === "inside") {
        expandNode(targetDoc.id);
        const existingChildren = (childrenMap.get(targetDoc.id) || []).filter(
          (d) => d.id !== node.id
        );
        void onMoveNode(node, targetDoc.id, existingChildren.length);
        return;
      }

      // If dropping "after" an expanded node with visible children, insert as its first child.
      const targetChildren = childrenMap.get(targetDoc.id) || [];
      const targetExpandedWithChildren =
        drop.position === "after" &&
        !collapsedIds.has(targetDoc.id) &&
        targetChildren.some((c) => !visibleIds || visibleIds.has(c.id));

      if (targetExpandedWithChildren) {
        void onMoveNode(node, targetDoc.id, 0);
        return;
      }

      const targetParentId = targetDoc.parent_id ?? null;
      const siblings = (childrenMap.get(targetParentId) || []).filter((d) => d.id !== node.id);
      const targetIdx = siblings.findIndex((d) => d.id === targetDoc.id);
      if (targetIdx < 0) return;

      const insertIndex = drop.position === "before" ? targetIdx : targetIdx + 1;
      void onMoveNode(node, targetParentId, insertIndex);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("keydown", onKey);
  };

  return {
    activeDrag,
    ghostRef,
    justDraggedRef,
    startPointerDrag,
  };
}
