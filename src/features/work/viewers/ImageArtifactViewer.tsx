import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { ArtifactViewerProps } from "@/features/work/viewers/types";

export const ImageArtifactViewer: React.FC<ArtifactViewerProps> = ({
  preview,
  onAnnotate,
}) => {
  const { t } = useTranslation("work");
  const openLightbox = useAppStore((s) => s.openLightbox);
  const hasBefore = Boolean(preview.before_image_data_url);
  const hasAfter = Boolean(preview.image_data_url);
  const canCompare = hasBefore && hasAfter;
  const [compareSplit, setCompareSplit] = useState(hasBefore);

  return (
    <div className="wk-img-viewer">
      <div className="wk-viewer-bar">
        {canCompare && (
          <div className="pdoc-mode-switch">
            <button
              type="button"
              className={`pdoc-mode-btn ${compareSplit ? "active" : ""}`}
              onClick={() => setCompareSplit(true)}
            >
              {t("detail.compareModeSplit")}
            </button>
            <button
              type="button"
              className={`pdoc-mode-btn ${!compareSplit ? "active" : ""}`}
              onClick={() => setCompareSplit(false)}
            >
              {t("detail.compareModeAfter")}
            </button>
          </div>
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

      <div className={`wk-img-grid ${compareSplit && canCompare ? "is-split" : ""}`}>
        {((compareSplit && canCompare) || (hasBefore && !hasAfter)) && (
          <figure className="wk-img-frame">
            <figcaption>{t("detail.beforeImg")}</figcaption>
            <img
              src={preview.before_image_data_url}
              alt={preview.relative_path}
              onClick={() => openLightbox(preview.before_image_data_url)}
            />
          </figure>
        )}
        {hasAfter && (
          <figure className="wk-img-frame">
            {hasBefore && <figcaption>{t("detail.afterImg")}</figcaption>}
            <img
              src={preview.image_data_url}
              alt={preview.relative_path}
              onClick={() => openLightbox(preview.image_data_url)}
            />
          </figure>
        )}
      </div>
    </div>
  );
};
