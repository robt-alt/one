import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useFilePicker, useFolderPicker } from "@/shared/hooks/useFolderPicker";
import type { ProviderAuthField } from "@/shared/types/domain";
import { PathPickerTrigger } from "@/shared/ui/PathPickerTrigger";

export interface ProviderAuthFieldInputProps {
  field: ProviderAuthField;
  value: string;
  onChange: (next: string) => void;
}

/**
 * Schema-driven single provider configuration field supporting OS folder/file pickers,
 * plain text inputs, and maskable secret inputs.
 */
export const ProviderAuthFieldInput: React.FC<ProviderAuthFieldInputProps> = ({
  field,
  value,
  onChange,
}) => {
  const { t } = useTranslation(["settings"]);
  const [revealed, setRevealed] = useState(false);
  const folderPicker = useFolderPicker();
  const filePicker = useFilePicker();

  const labelText = t(`settings:providerSetup.fields.${field.label_key}`, {
    defaultValue: field.env_key,
  });
  const isFolder = field.input_kind === "folder";
  const isFile = field.input_kind === "file";

  return (
    <div className="field">
      <div className="ps-field-head">
        <label className="field-label-text">{labelText}</label>
        <code className="ps-env-chip">{field.env_key}</code>
      </div>
      {isFolder || isFile ? (
        <PathPickerTrigger
          kind={isFolder ? "folder" : "file"}
          label={
            value ||
            (isFolder
              ? t("settings:providerSetup.pickFolderPlaceholder")
              : t("settings:providerSetup.pickFilePlaceholder"))
          }
          hasValue={Boolean(value)}
          title={value || undefined}
          disabled={isFolder ? folderPicker.picking : filePicker.picking}
          onPick={async () => {
            const picked = isFolder
              ? await folderPicker.pick(value || field.placeholder, labelText)
              : await filePicker.pick(value || field.placeholder, labelText);
            if (picked) {
              onChange(picked);
            }
          }}
          clearTitle={t("settings:providerSetup.clearPathTip")}
          onClear={() => onChange("")}
        />
      ) : (
        <div className="ps-input-wrap">
          <input
            type={field.secret && !revealed ? "password" : "text"}
            className={field.secret ? "has-eye" : ""}
            value={value}
            placeholder={field.placeholder || field.default_value || field.env_key}
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => onChange(e.target.value)}
          />
          {field.secret && (
            <button
              type="button"
              className="ps-eye-btn"
              title={
                revealed
                  ? t("settings:providerSetup.hideSecret")
                  : t("settings:providerSetup.showSecret")
              }
              aria-label={
                revealed
                  ? t("settings:providerSetup.hideSecret")
                  : t("settings:providerSetup.showSecret")
              }
              onClick={() => setRevealed((v) => !v)}
            >
              {revealed ? (
                <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94" />
                  <path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19" />
                  <line x1="1" y1="1" x2="23" y2="23" />
                </svg>
              ) : (
                <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
                  <circle cx="12" cy="12" r="3" />
                </svg>
              )}
            </button>
          )}
        </div>
      )}
    </div>
  );
};
