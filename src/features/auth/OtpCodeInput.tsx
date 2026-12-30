import { useEffect, useRef } from "react";
import type React from "react";

interface OtpCodeInputProps {
  value: string;
  length?: number;
  disabled?: boolean;
  hasError?: boolean;
  shakeNonce?: number;
  autoFocus?: boolean;
  ariaLabel: string;
  onChange: (nextCode: string) => void;
  onComplete?: (fullCode: string) => void;
}

/**
 * Tactile segmented 6-digit OTP input with 3+3 visual chunking:
 * - Single-digit auto-advance, smart Backspace step-back, ArrowLeft/ArrowRight navigation
 * - Full multi-digit paste from any cell (strips spaces/dashes)
 * - Fires `onComplete` once when all digits are filled
 */
export const OtpCodeInput: React.FC<OtpCodeInputProps> = ({
  value,
  length = 6,
  disabled = false,
  hasError = false,
  shakeNonce = 0,
  autoFocus = true,
  ariaLabel,
  onChange,
  onComplete,
}) => {
  const inputRefs = useRef<Array<HTMLInputElement | null>>([]);
  const lastCompletedRef = useRef<string>("");

  const digits = Array.from({ length }, (_, idx) => value[idx] || "");

  useEffect(() => {
    if (!autoFocus) return;
    const timer = window.setTimeout(() => {
      const targetIdx = Math.min(value.length, length - 1);
      inputRefs.current[targetIdx]?.focus();
    }, 60);
    return () => window.clearTimeout(timer);
    // Focus only on mount / when autoFocus turns on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoFocus]);

  useEffect(() => {
    if (value.length < length) {
      lastCompletedRef.current = "";
    }
  }, [value, length]);

  const commitDigits = (rawDigits: string[], focusIndex: number) => {
    const clean = rawDigits.join("").replace(/\D+/g, "").slice(0, length);
    onChange(clean);

    const clamped = Math.max(0, Math.min(focusIndex, length - 1));
    window.requestAnimationFrame(() => {
      inputRefs.current[clamped]?.focus();
      inputRefs.current[clamped]?.select();
    });

    if (clean.length === length && clean !== lastCompletedRef.current) {
      lastCompletedRef.current = clean;
      onComplete?.(clean);
    }
  };

  const handleChange = (idx: number, raw: string) => {
    const numeric = raw.replace(/\D+/g, "");
    if (!numeric) {
      const next = [...digits];
      next[idx] = "";
      onChange(next.join("").slice(0, length));
      return;
    }

    if (numeric.length > 1) {
      // Multi-digit input (e.g. OS SMS/email autofill or paste via onChange)
      const next = [...digits];
      let cursor = idx;
      for (const ch of numeric) {
        if (cursor >= length) break;
        next[cursor] = ch;
        cursor += 1;
      }
      commitDigits(next, Math.min(cursor, length - 1));
      return;
    }

    const next = [...digits];
    next[idx] = numeric;
    commitDigits(next, Math.min(idx + 1, length - 1));
  };

  const handleKeyDown = (idx: number, e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Backspace") {
      e.preventDefault();
      if (digits[idx]) {
        const next = [...digits];
        next[idx] = "";
        onChange(next.join(""));
        return;
      }
      if (idx > 0) {
        const next = [...digits];
        next[idx - 1] = "";
        onChange(next.join(""));
        inputRefs.current[idx - 1]?.focus();
      }
      return;
    }

    if (e.key === "ArrowLeft" && idx > 0) {
      e.preventDefault();
      inputRefs.current[idx - 1]?.focus();
      return;
    }

    if (e.key === "ArrowRight" && idx < length - 1) {
      e.preventDefault();
      inputRefs.current[idx + 1]?.focus();
      return;
    }

    if (e.key === "Enter" && value.length === length) {
      e.preventDefault();
      onComplete?.(value);
    }
  };

  const handlePaste = (idx: number, e: React.ClipboardEvent<HTMLInputElement>) => {
    const pasted = e.clipboardData.getData("text").replace(/\D+/g, "");
    if (!pasted) return;
    e.preventDefault();

    const start = pasted.length >= length ? 0 : idx;
    const next = pasted.length >= length ? Array(length).fill("") : [...digits];
    let cursor = start;
    for (const ch of pasted) {
      if (cursor >= length) break;
      next[cursor] = ch;
      cursor += 1;
    }
    commitDigits(next, Math.min(cursor, length - 1));
  };

  return (
    <div
      key={shakeNonce}
      className={`cauth-otp-cells ${hasError ? "is-error" : ""} ${shakeNonce > 0 ? "is-shaking" : ""}`}
      role="group"
      aria-label={ariaLabel}
    >
      {digits.map((digit, idx) => (
        <input
          key={idx}
          ref={(el) => {
            inputRefs.current[idx] = el;
          }}
          type="text"
          inputMode="numeric"
          pattern="[0-9]*"
          autoComplete={idx === 0 ? "one-time-code" : "off"}
          maxLength={length}
          className={`cauth-otp-cell ${digit ? "is-filled" : ""} ${idx === 2 ? "is-mid-gap" : ""}`}
          value={digit}
          disabled={disabled}
          aria-label={`${ariaLabel} ${idx + 1}`}
          onFocus={(e) => e.currentTarget.select()}
          onChange={(e) => handleChange(idx, e.target.value)}
          onKeyDown={(e) => handleKeyDown(idx, e)}
          onPaste={(e) => handlePaste(idx, e)}
        />
      ))}
    </div>
  );
};
