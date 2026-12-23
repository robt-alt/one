import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { ChevronRightIcon } from "@/shared/ui/Icons";

export interface MessageActionItem {
  key: string;
  label: React.ReactNode;
  onClick: () => void;
  title?: string;
}

interface MessageActionChipsProps {
  actions: MessageActionItem[];
}

/**
 * Collapsible message-footer action chip bar:
 * shows only the primary (first) action by default with a compact `+N` toggle pill,
 * smoothly gliding open inline to reveal remaining actions on click.
 */
export const MessageActionChips: React.FC<MessageActionChipsProps> = ({ actions }) => {
  const { t } = useTranslation("chat");
  const [expanded, setExpanded] = useState(false);

  if (actions.length === 0) return null;

  const [primary, ...secondary] = actions;

  return (
    <span className="msg-action-bar">
      <button
        key={primary.key}
        type="button"
        className="chip-btn"
        title={primary.title}
        onClick={primary.onClick}
      >
        {primary.label}
      </button>

      {secondary.length > 0 && (
        <>
          <span
            className={`msg-action-tray ${expanded ? "is-expanded" : ""}`}
            aria-hidden={!expanded}
          >
            <span className="msg-action-tray-inner">
              {secondary.map((action, idx) => (
                <button
                  key={action.key}
                  type="button"
                  className="chip-btn msg-action-extra"
                  style={{ "--chip-idx": idx } as React.CSSProperties}
                  tabIndex={expanded ? 0 : -1}
                  title={action.title}
                  onClick={action.onClick}
                >
                  {action.label}
                </button>
              ))}
            </span>
          </span>

          <button
            type="button"
            className={`chip-btn chip-btn-toggle ${expanded ? "is-expanded" : ""}`}
            aria-expanded={expanded}
            title={expanded ? t("message.collapseActionsTip") : t("message.expandActionsTip")}
            onClick={() => setExpanded((prev) => !prev)}
          >
            <span className="chip-toggle-label">
              {expanded ? t("message.collapseActions") : `+${secondary.length}`}
            </span>
            <span className={`chip-toggle-chevron ${expanded ? "is-expanded" : ""}`}>
              <ChevronRightIcon size={11} />
            </span>
          </button>
        </>
      )}
    </span>
  );
};
