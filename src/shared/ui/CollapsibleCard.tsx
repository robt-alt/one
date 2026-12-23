import type React from "react";
import { ChevronRightIcon } from "@/shared/ui/Icons";

export interface CollapsibleCardProps {
  title: string;
  subtitle?: string;
  collapsed: boolean;
  onToggle: () => void;
  /** Live status pills displayed inline in the header so collapsed sections remain scannable. */
  summary?: React.ReactNode;
  /** Optional right-side header action buttons; clicks here will not toggle collapse. */
  actions?: React.ReactNode;
  dataTour?: string;
  className?: string;
  children: React.ReactNode;
}

/**
 * Shared collapsible card container with an accessible toggle header, inline summary pills,
 * and independent right-hand header actions.
 */
export const CollapsibleCard: React.FC<CollapsibleCardProps> = ({
  title,
  subtitle,
  collapsed,
  onToggle,
  summary,
  actions,
  dataTour,
  className = "",
  children,
}) => {
  return (
    <section
      data-tour={dataTour}
      className={`detail-card settings-sec-card ${collapsed ? "is-collapsed" : ""} ${className}`.trim()}
    >
      <div className="settings-sec-head">
        <button
          type="button"
          className="settings-sec-toggle"
          aria-expanded={!collapsed}
          onClick={onToggle}
        >
          <span
            className={`settings-sec-chevron ${collapsed ? "" : "is-open"}`}
            aria-hidden="true"
          >
            <ChevronRightIcon size={13} />
          </span>
          <div className="settings-sec-title-wrap">
            <div className="settings-sec-title-line">
              <h3>{title}</h3>
              {summary && <div className="settings-sec-summary">{summary}</div>}
            </div>
            {!collapsed && subtitle && <div className="settings-sec-subtitle">{subtitle}</div>}
          </div>
        </button>
        {actions && (
          <div className="settings-sec-actions" onClick={(e) => e.stopPropagation()}>
            {actions}
          </div>
        )}
      </div>

      {!collapsed && <div className="settings-sec-body">{children}</div>}
    </section>
  );
};
