import type React from "react";
import { useTranslation } from "react-i18next";
import type { ArtifactViewerProps } from "@/features/work/viewers/types";
import { fileBadgeInfo, formatFileSize } from "@/shared/utils/formatters";

export const BinaryAssetViewer: React.FC<ArtifactViewerProps> = ({
  preview,
  onOpenExternal,
  onAnnotate,
}) => {
  const { t } = useTranslation("work");
  const badge = fileBadgeInfo(preview.relative_path);

  return (
    <div className="wk-binary-card">
      <div
        className="wk-binary-badge"
        style={{ background: badge.bg, color: badge.color }}
      >
        {badge.label}
      </div>
      <div className="wk-binary-name">{preview.relative_path}</div>
      <div className="wk-binary-meta">
        <span>{formatFileSize(preview.size_bytes) || "0 B"}</span>
        <span>·</span>
        <span>{preview.change_kind}</span>
      </div>
      <div className="wk-binary-hint">{t("detail.binaryMetaHint")}</div>
      <div className="wk-binary-actions">
        {onOpenExternal && (
          <button type="button" className="btn btn-primary btn-sm" onClick={onOpenExternal}>
            {t("detail.openAssetBtn")}
          </button>
        )}
        {onAnnotate && (
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => onAnnotate(`[${preview.relative_path}] `)}
          >
            {t("detail.reworkBtn")}
          </button>
        )}
      </div>
    </div>
  );
};
