import i18n from "@/i18n";
import { formatFileSize } from "@/shared/utils/formatters";
import type { BackgroundTaskItem, TaskSource, TaskStatus } from "@/features/tasks/types";

/**
 * Collects built-in GGUF model / llama-server engine downloads and Ollama model pulls.
 */
export const localRuntimeDownloadTaskSource: TaskSource = {
  id: "local_runtime_download",
  category: "download",
  collect(snapshot, actions) {
    const dl = snapshot.downloadState;
    if (!dl || dl.stage === "idle") {
      return [];
    }

    const status: TaskStatus =
      dl.stage === "ready"
        ? "done"
        : dl.stage === "error"
          ? "error"
          : dl.stage === "cancelled"
            ? "cancelled"
            : "running";

    const progress =
      typeof dl.percent === "number" && Number.isFinite(dl.percent) && dl.percent > 0
        ? Math.min(100, Math.max(0, Math.round(dl.percent)))
        : status === "done"
          ? 100
          : undefined;

    const parts: string[] = [];
    if (dl.message) parts.push(dl.message);
    if (dl.total_bytes > 0) {
      parts.push(`${formatFileSize(dl.downloaded_bytes)} / ${formatFileSize(dl.total_bytes)}`);
    }
    if (status === "running" && dl.speed_bytes_per_sec > 0) {
      parts.push(`${formatFileSize(dl.speed_bytes_per_sec)}/s`);
    }
    if (status === "error" && dl.error) {
      parts.push(dl.error);
    }

    const title =
      dl.kind === "ollama_pull"
        ? i18n.t("common:tasks.ollamaPullTitle", { name: dl.target_id || "Ollama" })
        : i18n.t("common:tasks.modelDownloadTitle", { name: dl.target_id || "One Local" });

    const item: BackgroundTaskItem = {
      id: `download:${dl.kind}:${dl.target_id}`,
      sourceId: "local_runtime_download",
      category: "download",
      title,
      subtitle: parts.join(" · "),
      status,
      progress,
      icon: dl.kind === "ollama_pull" ? "🦙" : "⚡",
      onLocate: () => actions.openSettings(),
      locateLabel: i18n.t("common:tasks.openSettings"),
      onCancel: status === "running" ? () => actions.cancelLocalDownload() : undefined,
      cancelLabel: i18n.t("common:actions.cancel"),
      onDismiss: status !== "running" ? () => actions.dismissLocalDownload() : undefined,
    };

    return [item];
  },
};
