import type React from "react";
import { useCallback, useEffect, useState } from "react";

export const MIN_WORKFLOW_ZOOM = 0.45;
export const MAX_WORKFLOW_ZOOM = 1.6;
const ZOOM_STEP = 0.1;

function clampZoom(val: number): number {
  return Math.round(Math.min(MAX_WORKFLOW_ZOOM, Math.max(MIN_WORKFLOW_ZOOM, val)) * 100) / 100;
}

interface UseWorkflowCanvasZoomOptions {
  canvasRef: React.RefObject<HTMLDivElement | null>;
  contentRef: React.RefObject<HTMLDivElement | null>;
  /** Key that triggers re-measuring natural flow bounds (e.g. workflow id + step version). */
  measureKey: string;
}

/**
 * Manages smooth workflow canvas zoom (45%–160%) with:
 * - Trackpad pinch-to-zoom (`wheel` with `ctrlKey` / `metaKey`)
 * - Keyboard shortcuts (`Cmd/Ctrl +` / `-` / `0`) when not typing in an input
 * - Exact ResizeObserver-backed layout spacer so `transform: scale()` preserves
 *   centered alignment, exact scrollbars, and pixel-accurate `getBoundingClientRect()`
 *   for both drag-reorder and pull-wire overlays.
 */
export function useWorkflowCanvasZoom({
  canvasRef,
  contentRef,
  measureKey,
}: UseWorkflowCanvasZoomOptions) {
  const [zoom, setZoom] = useState(1);
  const [naturalSize, setNaturalSize] = useState<{ width: number; height: number }>({
    width: 0,
    height: 0,
  });

  // Measure unscaled natural dimensions of `.auto-flow-inner`
  useEffect(() => {
    const el = contentRef.current;
    if (!el) return;

    const updateSize = () => {
      // offsetWidth / offsetHeight / scrollWidth / scrollHeight are unscaled layout pixels
      const width = Math.max(el.offsetWidth, el.scrollWidth);
      const height = Math.max(el.offsetHeight, el.scrollHeight);
      setNaturalSize((prev) =>
        prev.width === width && prev.height === height ? prev : { width, height }
      );
    };

    updateSize();
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => ro.disconnect();
  }, [contentRef, measureKey]);

  const zoomIn = useCallback(() => {
    setZoom((z) => clampZoom(z + ZOOM_STEP));
  }, []);

  const zoomOut = useCallback(() => {
    setZoom((z) => clampZoom(z - ZOOM_STEP));
  }, []);

  const resetZoom = useCallback(() => {
    setZoom(1);
  }, []);

  const fitToCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    const content = contentRef.current;
    if (!canvas || !content) return;
    const availW = Math.max(320, canvas.clientWidth - 40);
    // Reserve breathing room above the bottom floating NL bar
    const availH = Math.max(280, canvas.clientHeight - 96);
    const natW = Math.max(1, content.offsetWidth, content.scrollWidth);
    const natH = Math.max(1, content.offsetHeight, content.scrollHeight);
    const fitted = Math.min(1, availW / natW, availH / natH);
    setZoom(clampZoom(fitted));
    canvas.scrollTo({ top: 0, left: 0, behavior: "smooth" });
  }, [canvasRef, contentRef]);

  // macOS trackpad pinch-to-zoom & Ctrl/Cmd + Wheel zoom on canvas
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      // Smooth continuous pinch delta (clamped per frame so fast scrolls feel controlled)
      const factor = Math.max(-0.14, Math.min(0.14, -e.deltaY * 0.0045));
      setZoom((z) => clampZoom(z + factor));
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [canvasRef]);

  // Keyboard shortcuts: Cmd/Ctrl + '+', '-', '0'
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!e.metaKey && !e.ctrlKey) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.key === "=" || e.key === "+") {
        e.preventDefault();
        zoomIn();
      } else if (e.key === "-") {
        e.preventDefault();
        zoomOut();
      } else if (e.key === "0") {
        e.preventDefault();
        resetZoom();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [zoomIn, zoomOut, resetZoom]);

  return {
    zoom,
    zoomPercent: Math.round(zoom * 100),
    naturalSize,
    canZoomIn: zoom < MAX_WORKFLOW_ZOOM - 0.001,
    canZoomOut: zoom > MIN_WORKFLOW_ZOOM + 0.001,
    zoomIn,
    zoomOut,
    resetZoom,
    fitToCanvas,
  };
}
