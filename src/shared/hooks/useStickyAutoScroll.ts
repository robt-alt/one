import { useEffect, useRef } from "react";
import type React from "react";

interface UseStickyAutoScrollOptions {
  /** Primary container ref whose content grows during streaming. */
  containerRef: React.RefObject<HTMLElement | null>;
  /** Whether auto-follow is currently active (e.g. unit is running or stream is active). */
  enabled: boolean;
  /** Changing value whenever streaming content grows (e.g. text length + step count). */
  contentKey: string | number;
  /** Changing value when switching views/units/rooms to reset sticky follow back to bottom. */
  resetKey?: string | number;
  /**
   * When true and `containerRef` itself does not overflow vertically, fall back to its
   * nearest scrollable ancestor (e.g. `.wk-dock-body` wrapping `.wk-activity-body`).
   * Never calls `scrollIntoView` so unrelated outer containers are never hijacked.
   */
  fallbackToScrollParent?: boolean;
  /** Distance from the bottom (px) at which scrolling downward re-engages auto-follow. */
  repinThresholdPx?: number;
}

function findScrollableAncestor(el: HTMLElement | null): HTMLElement | null {
  let cur = el?.parentElement || null;
  while (cur) {
    const style = window.getComputedStyle(cur);
    const oy = style.overflowY;
    if (oy === "auto" || oy === "scroll" || oy === "overlay") {
      return cur;
    }
    cur = cur.parentElement;
  }
  return null;
}

function resolveActiveScroller(
  primary: HTMLElement | null,
  fallbackToScrollParent: boolean
): HTMLElement | null {
  if (!primary) return null;
  if (primary.scrollHeight > primary.clientHeight + 2) {
    return primary;
  }
  if (fallbackToScrollParent) {
    return findScrollableAncestor(primary);
  }
  return primary;
}

/**
 * Sticky-bottom auto-scroll hook for streaming panels (Workbench activity & Chat stream).
 * - Immediately unpins the instant the user scrolls upward (trackpad/wheel/scrollbar drag),
 *   with macOS momentum-scroll protection so gentle upward swipes never snap back down.
 * - Only re-pins when the user explicitly scrolls back down to the bottom.
 * - Directly sets `scrollTop` on the resolved scroll container instead of `scrollIntoView`.
 */
export function useStickyAutoScroll({
  containerRef,
  enabled,
  contentKey,
  resetKey,
  fallbackToScrollParent = false,
  repinThresholdPx = 20,
}: UseStickyAutoScrollOptions): void {
  const pinnedRef = useRef(true);
  const lastUpwardIntentAtRef = useRef(0);
  const programmaticAtRef = useRef(0);

  // Reset sticky pin when switching work units / chat rooms.
  useEffect(() => {
    pinnedRef.current = true;
    lastUpwardIntentAtRef.current = 0;
  }, [resetKey]);

  // Observe user scroll intent on the primary container (and its scroll parent when enabled).
  useEffect(() => {
    const primary = containerRef.current;
    if (!primary) return;

    const targets: HTMLElement[] = [primary];
    if (fallbackToScrollParent) {
      const parentScroller = findScrollableAncestor(primary);
      if (parentScroller && parentScroller !== primary) {
        targets.push(parentScroller);
      }
    }

    const lastScrollTop = new WeakMap<HTMLElement, number>();
    for (const el of targets) {
      lastScrollTop.set(el, el.scrollTop);
    }

    const handleWheel = (e: WheelEvent) => {
      if (e.deltaY < 0) {
        pinnedRef.current = false;
        lastUpwardIntentAtRef.current = performance.now();
      }
    };

    const handleScroll = (e: Event) => {
      const el = e.currentTarget as HTMLElement | null;
      if (!el) return;
      const curTop = el.scrollTop;
      const prevTop = lastScrollTop.get(el) ?? curTop;
      lastScrollTop.set(el, curTop);

      // Upward scroll is always user intent (programmatic auto-follow only scrolls downward).
      if (curTop < prevTop - 1) {
        pinnedRef.current = false;
        lastUpwardIntentAtRef.current = performance.now();
        return;
      }

      // Ignore downward scroll events fired by our own programmatic scroll-to-bottom.
      if (performance.now() - programmaticAtRef.current < 80) {
        return;
      }

      const distFromBottom = el.scrollHeight - curTop - el.clientHeight;
      if (
        curTop > prevTop &&
        distFromBottom <= repinThresholdPx &&
        performance.now() - lastUpwardIntentAtRef.current > 250
      ) {
        pinnedRef.current = true;
      }
    };

    for (const el of targets) {
      el.addEventListener("wheel", handleWheel, { passive: true });
      el.addEventListener("scroll", handleScroll, { passive: true });
    }
    return () => {
      for (const el of targets) {
        el.removeEventListener("wheel", handleWheel);
        el.removeEventListener("scroll", handleScroll);
      }
    };
  }, [containerRef, fallbackToScrollParent, repinThresholdPx, resetKey]);

  // Follow bottom only while user has not scrolled away.
  useEffect(() => {
    if (!enabled || !pinnedRef.current) return;
    const scroller = resolveActiveScroller(containerRef.current, fallbackToScrollParent);
    if (!scroller) return;
    if (scroller.scrollHeight <= scroller.clientHeight + 2) return;

    programmaticAtRef.current = performance.now();
    scroller.scrollTop = scroller.scrollHeight;
  }, [enabled, contentKey, containerRef, fallbackToScrollParent]);
}
