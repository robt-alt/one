import i18n from "@/i18n";
import { formatAppError } from "@/shared/api/ipcClient";
import { formatFileSize } from "@/shared/utils/formatters";
import type { BackgroundTaskItem, TaskSource, TaskStatus } from "@/features/tasks/types";

/**
 * Surfaces active desktop application update downloads/installations (and install errors)
 * inside the global Task Center without cluttering it during quiet idle/up-to-date states.
 */
export const appUpdateTaskSource: TaskSource = {
  id: "app_update",
  category: "download",
  collect(snapshot, actions) {
    const st = snapshot.appUpdateState;
    if (!st) return [];

    const isInstallError =
      st.status === "error" &&
      (st.error_code === "updater.download_failed" || st.error_code === "updater.install_failed");
    const isActive = st.status === "downloading" || st.status === "installing";

    if (!isActive && !isInstallError) {
      return [];
    }

    const status: TaskStatus = isActive ? "running" : "error";
    const versionTag = st.latest_version ? `v${st.latest_version}` : "";
    const title = versionTag
      ? i18n.t("common:tasks.appUpdateTitle", { version: versionTag })
      : i18n.t("common:tasks.appUpdateTitleGeneric");

    let subtitle = "";
    let progress: number | undefined;
    if (st.status === "downloading") {
      if (st.total_bytes > 0) {
        progress = Math.min(99, Math.round(st.percent));
        subtitle = i18n.t("common:tasks.appUpdateDownloadingBytes", {
          done: formatFileSize(st.downloaded_bytes) || "0 B",
          total: formatFileSize(st.total_bytes) || "0 B",
          percent: Math.round(st.percent),
        });
      } else {
        subtitle = i18n.t("common:tasks.appUpdateDownloading");
      }
    } else if (st.status === "installing") {
      progress = 100;
      subtitle = i18n.t("common:tasks.appUpdateInstalling");
    } else {
      subtitle = formatAppError({
        code: st.error_code || "updater.download_failed",
        detail: st.error_detail,
      });
    }

    const item: BackgroundTaskItem = {
      id: "app:update",
      sourceId: "app_update",
      category: "download",
      title,
      subtitle,
      status,
      progress,
      startedAt: isActive ? snapshot.appUpdateStartedAt || undefined : undefined,
      icon: "⬆️",
      onLocate: () => actions.openSettings(),
      locateLabel: i18n.t("common:tasks.openSettings"),
      onDismiss: isInstallError ? () => actions.dismissAppUpdate() : undefined,
    };

    return [item];
  },
};
