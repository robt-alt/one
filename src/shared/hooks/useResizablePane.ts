import { useCallback, useEffect, useRef, useState } from "react";
import type React from "react";

export interface ResizablePaneOptions {
  /** localStorage key to persist user's preferred size */
  storageKey: string;
  /** "x" drags right edge; "x-left" drags left edge (right-docked panel); "y-top" drags top edge upward */
  direction: "x" | "x-left" | "y-top";
  defaultSize: number;
  minSize: number;
  /** Computes dynamic upper bound from current viewport so sibling panes always keep safe space */
  getMaxSize: () => number;
}

function clampSize(value: number, minSize: number, maxSize: number): number {
  const safeMax = Math.max(minSize, Math.floor(maxSize));
  return Math.min(safeMax, Math.max(minSize, Math.round(value)));
}

function readStoredSize(storageKey: string, fallback: number): number {
  try {
    const raw = localStorage.getItem(storageKey);
    const parsed = raw ? Number(raw) : NaN;
    return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
  } catch {
    return fallback;
  }
}

/**
 * Reusable pointer-drag pane resizer with viewport-aware safe bounds,
 * double-click reset, and localStorage persistence.
 */
export function useResizablePane({
  storageKey,
  direction,
  defaultSize,
  minSize,
  getMaxSize,
}: ResizablePaneOptions) {
  const getMaxRef = useRef(getMaxSize);
  getMaxRef.current = getMaxSize;

  const [size, setSize] = useState<number>(() =>
    clampSize(readStoredSize(storageKey, defaultSize), minSize, getMaxSize())
  );
  const [dragging, setDragging] = useState(false);

  const persist = useCallback(
    (next: number) => {
      try {
        localStorage.setItem(storageKey, String(next));
      } catch {
        // ignore storage quota errors
      }
    },
    [storageKey]
  );

  // Re-clamp cleanly whenever the window resizes so sibling panes always retain safe space.
  useEffect(() => {
    const onResize = () => {
      setSize((cur) => clampSize(cur, minSize, getMaxRef.current()));
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [minSize]);

  const onMouseDown = useCallback(
    (e: React.MouseEvent) => {
      if (e.button !== 0) return;
      e.preventDefault();

      const isHorizontal = direction === "x" || direction === "x-left";
      const startPos = isHorizontal ? e.clientX : e.clientY;
      const startSize = size;
      let latest = startSize;

      setDragging(true);
      const bodyClass = isHorizontal ? "is-resizing-x" : "is-resizing-y";
      document.body.classList.add(bodyClass);

      const onMove = (ev: MouseEvent) => {
        const delta =
          direction === "x"
            ? ev.clientX - startPos
            : direction === "x-left"
              ? startPos - ev.clientX
              : startPos - ev.clientY;
        latest = clampSize(startSize + delta, minSize, getMaxRef.current());
        setSize(latest);
      };

      const onUp = () => {
        setDragging(false);
        document.body.classList.remove(bodyClass);
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", onUp);
        persist(latest);
      };

      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    },
    [direction, minSize, persist, size]
  );

  const onDoubleClick = useCallback(() => {
    const reset = clampSize(defaultSize, minSize, getMaxRef.current());
    setSize(reset);
    persist(reset);
  }, [defaultSize, minSize, persist]);

  return {
    size,
    dragging,
    handleProps: {
      onMouseDown,
      onDoubleClick,
    },
  };
}
