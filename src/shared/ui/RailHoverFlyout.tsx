import { useRef } from "react";
import type React from "react";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";

export interface RailHoverFlyoutProps {
  open: boolean;
  title: string;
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
        {headerAction && <div className="rail-flyout-header-actions">{headerAction}</div>}
      </header>
      <div className="rail-flyout-body">{children}</div>
      {footer && <footer className="rail-flyout-footer">{footer}</footer>}
    </aside>
  );
};
