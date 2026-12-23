import { useCallback, useRef } from "react";
import type React from "react";

/**
 * Unified IME-safe keyboard handler (Chinese/Japanese/Korean input methods).
 * Prevents Enter/Escape actions from firing while IME composition is active.
 */
export function useImeInput(onEnter?: () => void) {
  const composingRef = useRef(false);

  const onCompositionStart = useCallback(() => {
    composingRef.current = true;
  }, []);

  const onCompositionEnd = useCallback(() => {
    composingRef.current = false;
  }, []);

  const isComposingEvent = useCallback((e: React.KeyboardEvent) => {
    return composingRef.current || e.nativeEvent.isComposing || e.keyCode === 229;
  }, []);

  const onKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      if (e.key === "Enter" && !e.shiftKey && !isComposingEvent(e)) {
        if (onEnter) {
          e.preventDefault();
          onEnter();
        }
      }
    },
    [isComposingEvent, onEnter]
  );

  return {
    onCompositionStart,
    onCompositionEnd,
    isComposingEvent,
    onKeyDown,
  };
}
