import { useEffect, useState } from "react";

const MOBILE_MEDIA_QUERY = "(max-width: 768px)";

export interface ViewportMode {
  isMobile: boolean;
  isTouch: boolean;
}

function readViewportMode(): ViewportMode {
  if (typeof window === "undefined") {
    return { isMobile: false, isTouch: false };
  }
  const isMobile = window.matchMedia(MOBILE_MEDIA_QUERY).matches;
  const isTouch =
    "ontouchstart" in window ||
    (typeof navigator !== "undefined" && navigator.maxTouchPoints > 0);
  return { isMobile, isTouch };
}

/**
 * Tracks responsive desktop/mobile shell mode (`<= 768px`) and keeps `--app-vvh`,
 * `--app-vvt` (`visualViewport.offsetTop`), and `html[data-kb-open]` synchronized
 * with `visualViewport` resize + scroll so iOS Safari soft keyboards never scroll
 * the header off-screen or leave a blank gap below the chat composer.
 */
export function useViewportMode(): ViewportMode {
  const [mode, setMode] = useState<ViewportMode>(readViewportMode);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const mql = window.matchMedia(MOBILE_MEDIA_QUERY);
    const updateMode = () => setMode(readViewportMode());
    let settleTimers: number[] = [];

    const clearSettleTimers = () => {
      for (const id of settleTimers) window.clearTimeout(id);
      settleTimers = [];
    };

    const syncVisualViewport = () => {
      const root = document.documentElement;
      const vv = window.visualViewport;
      const height = vv ? Math.round(vv.height) : window.innerHeight;
      const offsetTop = vv ? Math.max(0, Math.round(vv.offsetTop)) : 0;
      const kbOpen = vv ? window.innerHeight - vv.height > 110 : false;
      root.style.setProperty("--app-vvh", `${height}px`);
      root.style.setProperty("--app-vvt", `${offsetTop}px`);
      if (kbOpen) {
        root.dataset.kbOpen = "true";
      } else {
        delete root.dataset.kbOpen;
      }
    };

    const scheduleSync = (resetScroll = false) => {
      clearSettleTimers();
      syncVisualViewport();
      settleTimers = [80, 220, 380].map((delay) =>
        window.setTimeout(() => {
          if (resetScroll && window.scrollY !== 0) {
            window.scrollTo(0, 0);
          }
          syncVisualViewport();
        }, delay)
      );
    };

    const onFocusIn = () => scheduleSync(false);
    const onFocusOut = () => scheduleSync(true);

    updateMode();
    syncVisualViewport();

    mql.addEventListener("change", updateMode);
    window.addEventListener("resize", syncVisualViewport);
    window.addEventListener("orientationchange", onFocusOut);
    window.addEventListener("focusin", onFocusIn);
    window.addEventListener("focusout", onFocusOut);
    window.visualViewport?.addEventListener("resize", syncVisualViewport);
    window.visualViewport?.addEventListener("scroll", syncVisualViewport);

    return () => {
      clearSettleTimers();
      mql.removeEventListener("change", updateMode);
      window.removeEventListener("resize", syncVisualViewport);
      window.removeEventListener("orientationchange", onFocusOut);
      window.removeEventListener("focusin", onFocusIn);
      window.removeEventListener("focusout", onFocusOut);
      window.visualViewport?.removeEventListener("resize", syncVisualViewport);
      window.visualViewport?.removeEventListener("scroll", syncVisualViewport);
    };
  }, []);

  return mode;
}
