import { useCallback, useEffect, useRef, useState } from "react";
import type { NavTab } from "@/shared/types/domain";

const OPEN_DELAY_MS = 100;
const CLOSE_DELAY_MS = 190;

export interface RailHoverFlyoutState {
  hoveredTab: NavTab | null;
  openForTab: (tab: NavTab) => void;
  scheduleClose: () => void;
  keepOpen: () => void;
  closeNow: () => void;
}

/**
 * Isolated hover timing state machine for the 52px rail -> 248px flyout interaction.
 * Prevents flicker when scrubbing across icons and grants a brief diagonal-pointer grace period.
 */
export function useRailHoverFlyout(disabled: boolean): RailHoverFlyoutState {
  const [hoveredTab, setHoveredTab] = useState<NavTab | null>(null);
  const openTimerRef = useRef<number | null>(null);
  const closeTimerRef = useRef<number | null>(null);
  const disabledRef = useRef<boolean>(disabled);
  disabledRef.current = disabled;

  const clearTimers = useCallback(() => {
    if (openTimerRef.current !== null) {
      window.clearTimeout(openTimerRef.current);
      openTimerRef.current = null;
    }
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const closeNow = useCallback(() => {
    clearTimers();
    setHoveredTab(null);
  }, [clearTimers]);

  const keepOpen = useCallback(() => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const openForTab = useCallback(
    (tab: NavTab) => {
      clearTimers();
      if (disabledRef.current) {
        setHoveredTab(null);
        return;
      }
      if (hoveredTab !== null) {
        setHoveredTab(tab);
        return;
      }
      openTimerRef.current = window.setTimeout(() => {
        openTimerRef.current = null;
        if (!disabledRef.current) {
          setHoveredTab(tab);
        }
      }, OPEN_DELAY_MS);
    },
    [clearTimers, hoveredTab]
  );

  const scheduleClose = useCallback(() => {
    if (openTimerRef.current !== null) {
      window.clearTimeout(openTimerRef.current);
      openTimerRef.current = null;
    }
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
    }
    closeTimerRef.current = window.setTimeout(() => {
      closeTimerRef.current = null;
      setHoveredTab(null);
    }, CLOSE_DELAY_MS);
  }, []);

  useEffect(() => {
    if (disabled && hoveredTab !== null) {
      closeNow();
    }
  }, [disabled, hoveredTab, closeNow]);

  useEffect(() => () => clearTimers(), [clearTimers]);

  return {
    hoveredTab,
    openForTab,
    scheduleClose,
    keepOpen,
    closeNow,
  };
}
