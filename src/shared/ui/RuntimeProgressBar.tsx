import type React from "react";
import { useTranslation } from "react-i18next";
import type { DownloadTaskState } from "@/shared/types/domain";
import { formatFileSize } from "@/shared/utils/formatters";

interface RuntimeProgressBarProps {
  download: DownloadTaskState | null;
  onCancel?: () => void;
  onDismiss?: () => void;
}

export function isDownloadActive(download: DownloadTaskState | null): boolean {
  if (!download) return false;
  return [
    "preparing",
    "downloading_engine",
    "extracting_engine",
    "downloading_model",
    "pulling",
  ].includes(download.stage);
}

export const RuntimeProgressBar: React.FC<RuntimeProgressBarProps> = ({
  download,
  onCancel,
  onDismiss,
}) => {
  const { t } = useTranslation("onboarding");
  if (!download || download.stage === "idle") return null;

  const active = isDownloadActive(download);
  const pct = Math.max(0, Math.min(100, Number(download.percent || 0)));

  let statusText = "";
  switch (download.stage) {
    case "preparing":
      statusText = t("progress.preparing");
      break;
    case "downloading_engine":
      statusText = t("progress.downloading_engine", { msg: download.message });
      break;
    case "extracting_engine":
      statusText = t("progress.extracting_engine");
      break;
    case "downloading_model":
      statusText = t("progress.downloading_model", { msg: download.message });
      break;
    case "pulling":
      statusText = t("progress.pulling", { msg: download.message });
      break;
    case "ready":
      statusText = t("progress.ready");
      break;
    case "cancelled":
      statusText = t("progress.cancelled");
      break;
    case "error":
      statusText = t("progress.error", { error: download.error });
      break;
  }

  const sizeSummary =
    download.total_bytes > 0
      ? `${formatFileSize(download.downloaded_bytes)} / ${formatFileSize(download.total_bytes)}`
      : download.downloaded_bytes > 0
        ? formatFileSize(download.downloaded_bytes)
        : "";
  const speedText =
    download.speed_bytes_per_sec > 0
      ? `${formatFileSize(download.speed_bytes_per_sec)}/s`
      : "";

  return (
    <div
      className={`runtime-progress-box ${
        download.stage === "error"
          ? "is-error"
          : download.stage === "ready"
            ? "is-ready"
            : ""
      }`}
    >
      <div className="runtime-progress-head">
        <span className="runtime-progress-title">{statusText}</span>
        {active && onCancel ? (
          <button type="button" className="btn btn-sm" onClick={onCancel}>
            {t("builtin.cancelDownload")}
          </button>
        ) : (
          !active &&
          onDismiss && (
            <button type="button" className="icon-only-btn" onClick={onDismiss}>
              ✕
            </button>
          )
        )}
      </div>

      {(active || download.stage === "ready") && (
        <>
          <div className="runtime-progress-track">
            <div className="runtime-progress-fill" style={{ width: `${pct}%` }} />
          </div>
          <div className="runtime-progress-meta">
            <span>
              {[sizeSummary, speedText].filter(Boolean).join(" · ")}
            </span>
            <span>{pct.toFixed(0)}%</span>
          </div>
        </>
      )}
    </div>
  );
};
