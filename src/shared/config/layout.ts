import { isTauriRuntime } from "@/shared/api/runtimeEnv";

/**
 * Single source of truth for desktop shell geometry constants (synced with `tokens.css`).
 * Uses a unified 38px chrome topbar (holding macOS traffic lights + centered global search)
 * seamlessly fused with a true 52px ultra-slim far-left icon rail.
 */
export const DESKTOP_RAIL_WIDTH = 52;
export const DESKTOP_TOPBAR_HEIGHT = 42;
export const DESKTOP_FLYOUT_WIDTH = 248;

export function isMacDesktopOverlay(): boolean {
  if (typeof navigator === "undefined" || !isTauriRuntime()) return false;
  return /Mac|Macintosh|MacIntel/i.test(navigator.platform || navigator.userAgent || "");
}

export function getDesktopRailWidth(): number {
  return DESKTOP_RAIL_WIDTH;
}
