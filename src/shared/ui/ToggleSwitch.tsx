import type React from "react";

export interface ToggleSwitchProps {
  checked: boolean;
  disabled?: boolean;
  ariaLabel?: string;
  onChange: (next: boolean) => void;
}

/**
 * Shared matte-obsidian toggle switch (`shared/ui/`) reused across Apps, Settings, and Team.
 */
export const ToggleSwitch: React.FC<ToggleSwitchProps> = ({
  checked,
  disabled = false,
  ariaLabel,
  onChange,
}) => (
  <button
    type="button"
    role="switch"
    aria-checked={checked}
    aria-label={ariaLabel}
    disabled={disabled}
    className={`one-toggle ${checked ? "is-on" : ""}`}
    onClick={() => onChange(!checked)}
  >
    <span className="one-toggle-knob" aria-hidden="true" />
  </button>
);
