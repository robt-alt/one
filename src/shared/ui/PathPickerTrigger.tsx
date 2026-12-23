import type React from "react";
import { FileTextIcon, FolderIcon } from "@/shared/ui/Icons";

export interface PathPickerTriggerProps {
  /** Leading icon kind: directory picker or file picker. */
  kind?: "folder" | "file";
  /** Display text shown inside the button. */
  label: string;
  /** Whether a concrete path/value is currently selected (controls placeholder styling). */
  hasValue: boolean;
  /** Native tooltip text (typically full resolved path). */
  title?: string;
  /** Disable interactions while OS file/folder dialog is open. */
  disabled?: boolean;
  /** Triggered when clicking the button to open the OS picker. */
  onPick: () => void;
  /** Optional clear callback; when provided and `canClear` is true, renders the inline `✕` clear action. */
  onClear?: () => void;
  /** Override whether the clear action is visible (defaults to `hasValue && !disabled`). */
  canClear?: boolean;
  /** Tooltip for the inline clear action. */
  clearTitle?: string;
  /** Optional trailing inline element (e.g. an "auto-create" badge) rendered before the clear button. */
  trailing?: React.ReactNode;
}

/**
 * Unified native folder/file picker trigger button (`.pp-trigger-btn`).
 * Reused across WorkspaceModal, ImportHarnessModal, and ProviderSetupModal.
 */
export const PathPickerTrigger: React.FC<PathPickerTriggerProps> = ({
  kind = "folder",
  label,
  hasValue,
  title,
  disabled = false,
  onPick,
  onClear,
  canClear,
  clearTitle,
  trailing,
}) => {
  const showClear = Boolean(onClear && (canClear ?? (hasValue && !disabled)));

  return (
    <button
      type="button"
      className="pp-trigger-btn"
      disabled={disabled}
      title={title || undefined}
      onClick={onPick}
    >
      <span className={`pp-trigger-left ${hasValue && !disabled ? "" : "is-placeholder"}`}>
        {kind === "file" ? <FileTextIcon size={15} /> : <FolderIcon size={15} />}
        <span className="pp-trigger-text">{label}</span>
      </span>
      {(trailing || showClear) && (
        <span style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
          {trailing}
          {showClear && (
            <span
              className="pp-trigger-clear"
              title={clearTitle}
              onClick={(e) => {
                e.stopPropagation();
                onClear?.();
              }}
            >
              ✕
            </span>
          )}
        </span>
      )}
    </button>
  );
};
