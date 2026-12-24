import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { formatAppError, ipc } from "@/shared/api/ipcClient";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { Modal } from "@/shared/ui/Modal";
import { formatFileSize, formatFullDateTime } from "@/shared/utils/formatters";

interface AppUpdateHeaderCardProps {
  title: string;
  subtitle: string;
  actions: React.ReactNode;
}

const PLATFORM_LABELS: Record<string, string> = {
  "macos-arm64": "macOS (Apple Silicon)",
  "macos-x64": "macOS (Intel x86_64)",
  "windows-x64": "Windows (x64)",
  "windows-arm64": "Windows (ARM64)",
  "linux-x64": "Linux (x64)",
  "linux-arm64": "Linux (ARM64)",
  "win-x64-gpu": "Windows (x64 · GPU)",
  "win-x64-cpu": "Windows (x64 · CPU)",
};

/**
 * Top Settings header card integrating current version badge and inline update actions.
 * Keeps the Settings page compact when idle/up-to-date while revealing release notes,
 * streaming download progress, or error details inline only when relevant.
 */
export const AppUpdateHeaderCard: React.FC<AppUpdateHeaderCardProps> = ({
  title,
  subtitle,
  actions,
}) => {
  const { t } = useTranslation(["settings", "common"]);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const refreshAppUpdateState = useAppStore((s) => s.refreshAppUpdateState);
  const workOrders = useAppStore((s) => s.workOrders);
  const thinkingByRoom = useAppStore((s) => s.thinkingByRoom);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [checkingLocal, setCheckingLocal] = useState(false);
  const [notesOpen, setNotesOpen] = useState(false);

  useEffect(() => {
    if (!appUpdateState) {
      void refreshAppUpdateState();
    }
  }, [appUpdateState, refreshAppUpdateState]);

  // Silently trigger a wall-clock-gated catch-up check when opening Settings
  // (no-op on Rust side if checked within 30 minutes or inside 60s cooldown).
  useEffect(() => {
    void ipc.checkAppUpdate(true).catch(() => {});
  }, []);

  const status = appUpdateState?.status || "idle";
  const currentVersion = appUpdateState?.current_version || "";
  const versionDisplay = currentVersion ? `v${currentVersion}` : "—";
  const platformKey = appUpdateState?.platform_target || "";
  const platformLabel = PLATFORM_LABELS[platformKey] || platformKey || "";
  const latestVersion = appUpdateState?.latest_version || "";
  const releaseNotes = appUpdateState?.release_notes || "";
  const publishedAt = appUpdateState?.published_at || 0;
  const lastCheckedAt = appUpdateState?.last_checked_at || 0;
  const downloadedBytes = appUpdateState?.downloaded_bytes || 0;
  const totalBytes = appUpdateState?.total_bytes || 0;
  const percent = appUpdateState?.percent || 0;

  const isChecking = checkingLocal || status === "checking";
  const isDownloading = status === "downloading";
  const isInstalling = status === "installing";
  const isBusy = isChecking || isDownloading || isInstalling;
  const hasAvailableUpdate =
    Boolean(latestVersion) && (status === "available" || status === "error");

  const activeWorkCount = useMemo(
    () => workOrders.filter((w) => w.status === "running").length,
    [workOrders]
  );
  const activeChatCount = useMemo(
    () => Object.values(thinkingByRoom).reduce((acc, list) => acc + list.length, 0),
    [thinkingByRoom]
  );

  const handleCheck = async () => {
    setCheckingLocal(true);
    try {
      const next = await ipc.checkAppUpdate();
      if (next.status === "unconfigured") {
        toast(t("settings:updates.unconfiguredDesc"));
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setCheckingLocal(false);
    }
  };

  const runInstall = async () => {
    try {
      await ipc.installAppUpdate();
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleInstallClick = () => {
    if (activeWorkCount > 0 || activeChatCount > 0) {
      openModal({
        type: "confirm",
        title: t("settings:updates.busyConfirmTitle"),
        message: t("settings:updates.busyConfirmMessage", {
          workCount: activeWorkCount,
          chatCount: activeChatCount,
        }),
        confirmLabel: t("settings:updates.busyConfirmBtn"),
        onConfirm: async () => {
          await runInstall();
        },
      });
      return;
    }
    void runInstall();
  };

  const errorText =
    status === "error"
      ? formatAppError({
          code: appUpdateState?.error_code || "updater.check_failed",
          detail: appUpdateState?.error_detail || "",
        })
      : "";

  const versionTooltip = [
    platformLabel,
    lastCheckedAt > 0
      ? `${t("settings:updates.lastCheckedLabel")}: ${formatFullDateTime(lastCheckedAt)}`
      : t("settings:updates.cadenceHint"),
  ]
    .filter(Boolean)
    .join(" · ");

  const releaseNotesModalSubtitle = [
    currentVersion && latestVersion ? `v${currentVersion} → v${latestVersion}` : "",
    publishedAt > 0 ? formatFullDateTime(publishedAt) : "",
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div className="detail-card">
      <div className="au-head-row">
        <div className="au-head-main">
          <div className="au-head-title-line">
            <h2 className="au-head-title">{title}</h2>
            <span className="badge au-ver-badge" title={versionTooltip}>
              {versionDisplay}
            </span>

            {hasAvailableUpdate && !isDownloading && !isInstalling && (
              <>
                <button
                  type="button"
                  className="au-update-pill-btn"
                  disabled={isBusy}
                  onClick={handleInstallClick}
                >
                  <span className="au-update-pill-dot" aria-hidden="true" />
                  <span>
                    {status === "error"
                      ? t("settings:updates.retryInstallBtn")
                      : t("settings:updates.updateToBtn", { version: `v${latestVersion}` })}
                  </span>
                </button>
                <button
                  type="button"
                  className="au-link-btn"
                  onClick={() => setNotesOpen(true)}
                >
                  {t("settings:updates.viewNotesBtn")}
                </button>
              </>
            )}

            {isDownloading && (
              <span className="badge primary">
                {t("settings:updates.badgeDownloading", { percent: Math.round(percent) })}
              </span>
            )}

            {isInstalling && (
              <span className="badge primary">{t("settings:updates.badgeInstalling")}</span>
            )}

            {!hasAvailableUpdate && !isDownloading && !isInstalling && (
              <>
                {status === "up_to_date" && (
                  <span className="badge ok">{t("settings:updates.badgeUpToDate")}</span>
                )}
                <button
                  type="button"
                  className="au-check-pill-btn"
                  disabled={isBusy}
                  title={t("settings:updates.cadenceHint")}
                  onClick={() => void handleCheck()}
                >
                  {isChecking
                    ? t("settings:updates.checkingBtn")
                    : t("settings:updates.checkNowBtn")}
                </button>
              </>
            )}
          </div>

          <div className="au-head-subtitle">{subtitle}</div>
        </div>

        <div className="au-head-actions">{actions}</div>
      </div>

      {notesOpen && hasAvailableUpdate && (
        <Modal
          title={t("settings:updates.releaseNotesModalTitle", { version: `v${latestVersion}` })}
          subtitle={releaseNotesModalSubtitle || undefined}
          onClose={() => setNotesOpen(false)}
          footer={
            <>
              <button
                type="button"
                className="btn secondary"
                onClick={() => setNotesOpen(false)}
              >
                {t("common:actions.close")}
              </button>
              <button
                type="button"
                className="btn primary"
                disabled={isBusy}
                onClick={() => {
                  setNotesOpen(false);
                  handleInstallClick();
                }}
              >
                {status === "error"
                  ? t("settings:updates.retryInstallBtn")
                  : t("settings:updates.installNowBtn")}
              </button>
            </>
          }
        >
          <div className="au-notes-modal-body">
            {releaseNotes.trim() ? (
              <MarkdownView content={releaseNotes.trim()} />
            ) : (
              <div className="au-notes-modal-empty">{t("settings:updates.emptyNotes")}</div>
            )}
          </div>
        </Modal>
      )}

      {(isDownloading || isInstalling) && (
        <div className="sm-progress-banner au-progress-banner">
          <div className="sm-progress-top">
            <span className="sm-progress-label">
              {isInstalling
                ? t("settings:updates.installingLabel", { version: `v${latestVersion}` })
                : totalBytes > 0
                  ? t("settings:updates.downloadingBytes", {
                      version: `v${latestVersion}`,
                      done: formatFileSize(downloadedBytes) || "0 B",
                      total: formatFileSize(totalBytes) || "0 B",
                    })
                  : t("settings:updates.downloadingLabel", { version: `v${latestVersion}` })}
            </span>
            <span className="sm-progress-pct">{Math.round(percent)}%</span>
          </div>
          <div className="ps-progress-track is-thin">
            <div
              className="ps-progress-fill"
              style={{ width: `${Math.max(isInstalling ? 100 : 6, Math.min(100, percent))}%` }}
            />
          </div>
        </div>
      )}

      {status === "error" && errorText && (
        <div className="au-error-box">
          <div className="au-error-text">{errorText}</div>
        </div>
      )}
    </div>
  );
};
