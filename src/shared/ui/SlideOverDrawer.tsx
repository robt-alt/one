import type React from "react";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";

export interface SlideOverDrawerProps {
  /** Extra CSS classes on the `<aside>` drawer panel (e.g. `is-explorer`). */
  panelClassName?: string;
  /** Enable Escape-key dismissal (defaults to `true`). */
  escapeEnabled?: boolean;
  /** Optional guard evaluated before dismissing on Escape (e.g. yield to active modal/lightbox). */
  canDismissOnEscape?: () => boolean;
  onClose: () => void;
  children: React.ReactNode;
}

/**
 * Shared right-aligned slide-over drawer overlay with backdrop click & Escape dismissal.
 */
export const SlideOverDrawer: React.FC<SlideOverDrawerProps> = ({
  panelClassName = "",
  escapeEnabled = true,
  canDismissOnEscape,
  onClose,
  children,
}) => {
  useEscapeKey(escapeEnabled, () => {
    if (canDismissOnEscape && !canDismissOnEscape()) return;
    onClose();
  });

  return (
    <div
      className="drawer-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <aside className={`settings-drawer ${panelClassName}`.trim()} role="dialog" aria-modal="true">
        {children}
      </aside>
    </div>
  );
};
