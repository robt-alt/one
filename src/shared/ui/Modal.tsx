import type React from "react";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";

interface ModalProps {
  title: string;
  subtitle?: string;
  size?: "default" | "compact" | "wide";
  flushBody?: boolean;
  onClose: () => void;
  footer?: React.ReactNode;
  children: React.ReactNode;
}

export const Modal: React.FC<ModalProps> = ({
  title,
  subtitle,
  size = "default",
  flushBody = false,
  onClose,
  footer,
  children,
}) => {
  useEscapeKey(true, onClose);

  const sizeClass =
    size === "wide" ? "modal-wide" : size === "compact" ? "modal-compact" : "";

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className={`modal-card ${sizeClass} ${flushBody ? "modal-flush" : ""}`}
        role="dialog"
        aria-modal="true"
      >
        <div className="modal-header">
          <div>
            <h3>{title}</h3>
            {subtitle && <div className="modal-header-sub">{subtitle}</div>}
          </div>
          <button type="button" className="icon-only-btn" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </div>
        <div className="modal-body">{children}</div>
        {footer && <div className="modal-footer">{footer}</div>}
      </div>
    </div>
  );
};
