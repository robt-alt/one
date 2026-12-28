import { useEffect, useRef } from "react";

export interface GlobalShortcutOptions {
  /** Require Cmd (macOS) or Ctrl (Windows/Linux). */
  mod?: boolean;
  shift?: boolean;
  alt?: boolean;
  /** Disable the shortcut temporarily (e.g. while a modal is open). */
  enabled?: boolean;
  /** Optional predicate checked right before invoking `handler`. */
  shouldTrigger?: (event: KeyboardEvent) => boolean;
}

/**
 * Shared global keyboard shortcut hook (`shared/hooks/`).
 * Keeps raw `window.addEventListener("keydown", ...)` out of page/shell components
 * and respects IME composition (`event.isComposing`).
 */
export function useGlobalShortcut(
  key: string,
  handler: (event: KeyboardEvent) => void,
  options?: GlobalShortcutOptions
): void {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  const shouldTriggerRef = useRef(options?.shouldTrigger);
  shouldTriggerRef.current = options?.shouldTrigger;

  const mod = options?.mod ?? false;
  const shift = options?.shift ?? false;
  const alt = options?.alt ?? false;
  const enabled = options?.enabled ?? true;
  const targetKey = key.toLowerCase();

  useEffect(() => {
    if (!enabled) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      const hasMod = e.metaKey || e.ctrlKey;
      if (mod !== hasMod || shift !== e.shiftKey || alt !== e.altKey) return;
      if (e.key.toLowerCase() !== targetKey) return;
      if (shouldTriggerRef.current && !shouldTriggerRef.current(e)) return;
      e.preventDefault();
      handlerRef.current(e);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [enabled, mod, shift, alt, targetKey]);
}
