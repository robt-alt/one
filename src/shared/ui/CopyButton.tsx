import { useEffect, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { CheckIcon, CopyIcon } from "@/shared/ui/Icons";
import { copyTextToClipboard } from "@/shared/utils/clipboard";

export interface CopyButtonProps {
  text: string;
  className?: string;
  copiedClassName?: string;
  iconSize?: number;
  iconOnly?: boolean;
  label?: string;
  copiedLabel?: string;
  title?: string;
  onCopied?: () => void;
}

/**
 * Reusable clipboard copy button with transient visual confirmation (`复制` -> `已复制`).
 */
export const CopyButton: React.FC<CopyButtonProps> = ({
  text,
  className = "chip-btn",
  copiedClassName = "is-copied",
  iconSize = 12,
  iconOnly = false,
  label,
  copiedLabel,
  title,
  onCopied,
}) => {
  const { t } = useTranslation("common");
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  if (!text) return null;

  const idleText = label ?? t("actions.copy");
  const doneText = copiedLabel ?? t("actions.copied");

  const handleClick = async (e: React.MouseEvent<HTMLButtonElement>) => {
    e.stopPropagation();
    const ok = await copyTextToClipboard(text);
    if (!ok) return;
    setCopied(true);
    onCopied?.();
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    timerRef.current = window.setTimeout(() => {
      setCopied(false);
      timerRef.current = null;
    }, 1600);
  };

  return (
    <button
      type="button"
      className={`${className} ${iconOnly ? "is-icon-only" : ""} ${copied ? copiedClassName : ""}`.trim()}
      title={title ?? (copied ? doneText : idleText)}
      aria-label={copied ? doneText : idleText}
      onClick={(e) => void handleClick(e)}
    >
      {copied ? <CheckIcon size={iconSize} /> : <CopyIcon size={iconSize} />}
      {!iconOnly && <span>{copied ? doneText : idleText}</span>}
    </button>
  );
};
