import { useEffect, useRef } from "react";
import type React from "react";

/**
 * Listen for Escape key presses while `enabled` is true.
 * Uses a ref for `onEscape` so inline callbacks never re-register the global listener.
 */
export function useEscapeKey(
  enabled: boolean,
  onEscape: (event: KeyboardEvent) => void
): void {
  const cbRef = useRef(onEscape);
  cbRef.current = onEscape;

  useEffect(() => {
    if (!enabled) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        cbRef.current(e);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [enabled]);
}

export interface ClickOutsideOptions {
  /** Pointer event type to listen to (default: `"mousedown"`). */
  event?: "mousedown" | "pointerdown";
  /** Optional CSS selector whose ancestors should be treated as inside clicks (e.g. portaled menus). */
  ignoreSelector?: string;
}

/**
 * Invoke `onOutside` when a pointer press lands outside all provided refs.
 */
export function useClickOutside(
  refs: React.RefObject<HTMLElement | null> | Array<React.RefObject<HTMLElement | null>>,
  enabled: boolean,
  onOutside: (event: MouseEvent | PointerEvent) => void,
  options?: ClickOutsideOptions
): void {
  const cbRef = useRef(onOutside);
  cbRef.current = onOutside;
  const refsRef = useRef(refs);
  refsRef.current = refs;

  const eventType = options?.event ?? "mousedown";
  const ignoreSelector = options?.ignoreSelector;

  useEffect(() => {
    if (!enabled) return;
    const onPress = (e: MouseEvent | PointerEvent) => {
      const target = e.target as HTMLElement | null;
      if (!target) return;
      const list = Array.isArray(refsRef.current) ? refsRef.current : [refsRef.current];
      for (const ref of list) {
        if (ref.current?.contains(target)) return;
      }
      if (ignoreSelector && typeof target.closest === "function" && target.closest(ignoreSelector)) {
        return;
      }
      cbRef.current(e);
    };
    document.addEventListener(eventType, onPress as EventListener);
    return () => document.removeEventListener(eventType, onPress as EventListener);
  }, [enabled, eventType, ignoreSelector]);
}

export interface DismissibleLayerOptions extends ClickOutsideOptions {
  /** Optional Escape handler; defaults to `onDismiss`. Pass `false` to disable Escape dismissal. */
  onEscape?: ((event: KeyboardEvent) => void) | false;
}

/**
 * Combined outside-click + Escape dismissal hook for popovers, menus, and floating panels.
 */
export function useDismissibleLayer(
  refs: React.RefObject<HTMLElement | null> | Array<React.RefObject<HTMLElement | null>>,
  enabled: boolean,
  onDismiss: () => void,
  options?: DismissibleLayerOptions
): void {
  useClickOutside(refs, enabled, onDismiss, options);
  const escapeEnabled = enabled && options?.onEscape !== false;
  useEscapeKey(escapeEnabled, (e) => {
    if (typeof options?.onEscape === "function") {
      options.onEscape(e);
    } else {
      onDismiss();
    }
  });
}
