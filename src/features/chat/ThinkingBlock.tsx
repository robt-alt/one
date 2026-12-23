import { memo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { ChevronRightIcon } from "@/shared/ui/Icons";

export interface ThinkingBlockProps {
  content: string;
  streaming?: boolean;
  hasAnswer?: boolean;
}

/**
 * Collapsible reasoning/thinking disclosure block shared by historical messages and live streams.
 */
export const ThinkingBlock: React.FC<ThinkingBlockProps> = memo(
  ({ content, streaming = false, hasAnswer = false }) => {
    const { t } = useTranslation("chat");
    const [userToggled, setUserToggled] = useState<boolean | null>(null);
    const isOpen = userToggled !== null ? userToggled : streaming && !hasAnswer;

    return (
      <div
        className={`thinking-block ${isOpen ? "is-open" : ""} ${
          streaming && !hasAnswer ? "is-live" : ""
        }`}
      >
        <button
          type="button"
          className="thinking-toggle"
          onClick={() => setUserToggled(!isOpen)}
        >
          <span className={`thinking-chevron ${isOpen ? "is-open" : ""}`}>
            <ChevronRightIcon size={12} />
          </span>
          <span>
            {streaming && !hasAnswer
              ? t("thinking.sectionLive")
              : t("thinking.sectionLabel")}
          </span>
        </button>
        {isOpen && (
          <div className="thinking-body">
            {content}
            {streaming && !hasAnswer && <span className="stream-cursor is-subtle" />}
          </div>
        )}
      </div>
    );
  }
);
ThinkingBlock.displayName = "ThinkingBlock";
