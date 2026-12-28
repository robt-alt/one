import { useRef } from "react";
import type React from "react";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { PinIcon } from "@/shared/ui/Icons";

export interface RailHoverFlyoutProps {
  open: boolean;
  title: string;
  pinned: boolean;
  pinLabel: string;
  unpinLabel: string;
  onTogglePin: () => void;
  onClose: () => void;
  onPointerEnter?: () => void;
  onPointerLeave?: () => void;
  headerAction?: React.ReactNode;
  footer?: React.ReactNode;
  ignoreOutsideSelector?: string;
  children: React.ReactNode;
}

/**
 * Shared 248px floating secondary navigation flyout anchored beside the 52px rail.
 * Pure presentational + dismissible layer primitive (zero coupling to app store or features).
 */
export const RailHoverFlyout: React.FC<RailHoverFlyoutProps> = ({
  open,
  title,
  pinned,
  pinLabel,
  unpinLabel,
  onTogglePin,
  onClose,
  onPointerEnter,
  onPointerLeave,
  headerAction,
  footer,
  ignoreOutsideSelector = ".nav-rail",
  children,
}) => {
  const panelRef = useRef<HTMLDivElement>(null);

  useDismissibleLayer(panelRef, open, onClose, {
    event: "pointerdown",
    ignoreSelector: ignoreOutsideSelector,
  });

  if (!open) return null;

  return (
    <aside
      ref={panelRef}
      className="rail-flyout"
      aria-label={title}
      onMouseEnter={onPointerEnter}
      onMouseLeave={onPointerLeave}
    >
      <header className="rail-flyout-header">
        <h3 className="rail-flyout-title">{title}</h3>
        <div className="rail-flyout-header-actions">
          {headerAction}
          <button
            type="button"
            className={`rail-flyout-icon-btn ${pinned ? "is-pinned" : ""}`}
            title={pinned ? unpinLabel : pinLabel}
            aria-label={pinned ? unpinLabel : pinLabel}
            aria-pressed={pinned}
            onClick={onTogglePin}
          >
            <PinIcon size={13} />
          </button>
        </div>
      </header>
      <div className="rail-flyout-body">{children}</div>
      {footer && <footer className="rail-flyout-footer">{footer}</footer>}
    </aside>
  );
};
