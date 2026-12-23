import type React from "react";
import { useTranslation } from "react-i18next";
import {
  describeMessageReference,
  openMessageReference,
} from "@/shared/mentions/registry";
import type { ReferenceOpenActions } from "@/shared/mentions/types";
import type { MessageReference } from "@/shared/types/domain";
import { FileTextIcon, FolderIcon, VaultRailIcon } from "@/shared/ui/Icons";

export interface ReferenceChipBarProps {
  references: MessageReference[];
  variant?: "composer" | "message";
  openActions?: ReferenceOpenActions;
  onRemove?: (ref: MessageReference) => void;
}

const RefChipIcon: React.FC<{ iconKind: string }> = ({ iconKind }) => {
  if (iconKind === "folder") return <FolderIcon size={12} />;
  if (iconKind === "doc") return <FileTextIcon size={12} />;
  if (iconKind === "skill") return <VaultRailIcon size={12} />;
  return <span>@</span>;
};

/**
 * Generic reference chip strip used both in `Composer` (removable context pills)
 * and in `MessageRow` (clickable reference badges). Delegates styling and click
 * navigation to the registered `MentionSource` plugin via injected `openActions`.
 */
export const ReferenceChipBar: React.FC<ReferenceChipBarProps> = ({
  references,
  variant = "message",
  openActions,
  onRemove,
}) => {
  const { t } = useTranslation(["chat", "common", "projectSpace"]);

  if (!references.length) return null;

  return (
    <div className={`ref-chip-bar variant-${variant}`}>
      {references.map((ref) => {
        const desc = describeMessageReference(ref, t);
        return (
          <span
            key={`${ref.kind}:${ref.id}`}
            className={`ref-chip ${desc.toneClass}`}
            title={ref.subtitle ? `${desc.tagLabel} · ${ref.label} (${ref.subtitle})` : `${desc.tagLabel} · ${ref.label}`}
          >
            <button
              type="button"
              className="ref-chip-main"
              onClick={() => {
                if (openActions) {
                  openMessageReference(ref, openActions);
                }
              }}
            >
              <RefChipIcon iconKind={desc.iconKind} />
              <span className="ref-chip-tag">{desc.tagLabel}</span>
              <span className="ref-chip-label">{ref.label}</span>
            </button>
            {onRemove && (
              <button
                type="button"
                className="ref-chip-remove"
                aria-label={t("chat:mentions.removeRef")}
                onClick={(e) => {
                  e.stopPropagation();
                  onRemove(ref);
                }}
              >
                ✕
              </button>
            )}
          </span>
        );
      })}
    </div>
  );
};
