import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { SettingsSubpageShell } from "@/features/settings/SettingsSubpageShell";
import { CollapsibleCard } from "@/shared/ui/CollapsibleCard";
import { isDownloadActive, RuntimeProgressBar } from "@/shared/ui/RuntimeProgressBar";
import { formatFileSize } from "@/shared/utils/formatters";

interface LocalRuntimeCardProps {
  collapsed?: boolean;
  onToggle?: () => void;
  onBack?: () => void;
}

export const LocalRuntimeCard: React.FC<LocalRuntimeCardProps> = ({
  collapsed = false,
  onToggle,
  onBack,
}) => {
  const { t } = useTranslation(["settings", "onboarding", "common"]);
  const settings = useAppStore((s) => s.settings);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const clearDownloadState = useAppStore((s) => s.clearDownloadState);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [ollamaUrl, setOllamaUrl] = useState(
    settings.ollama_base_url || "http://127.0.0.1:11434"
  );
  const [pullModelName, setPullModelName] = useState("");
  const [testing, setTesting] = useState(false);

  // Defer local runtime probe until the user actually expands this section (and honor 30s TTL).
  useEffect(() => {
    if (collapsed) return;
    void refreshLocalRuntime(false);
  }, [collapsed, refreshLocalRuntime]);

  useEffect(() => {
    setOllamaUrl(settings.ollama_base_url || "http://127.0.0.1:11434");
  }, [settings.ollama_base_url]);

  const busy = isDownloadActive(downloadState);
  const hw = localRuntime?.hardware;
  const models = localRuntime?.models || [];
  const ollama = localRuntime?.ollama;

  const handleDownloadModel = async (modelId: string) => {
    try {
      const bindAdmin = !settings.admin_onboarding_completed;
      await ipc.startBuiltinSetup(modelId, bindAdmin);
      if (bindAdmin) {
        window.dispatchEvent(new Event("one:tour-admin-configured"));
      }
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleUseBuiltinAsAdmin = async (modelId: string) => {
    try {
      await ipc.configureAdmin({
        provider: "builtin",
        model: modelId,
        effort: "",
        mark_onboarded: settings.admin_onboarding_completed,
      });
      await refreshProviders();
      toast(t("onboarding:builtin.readyToast"));
      window.dispatchEvent(new Event("one:tour-admin-configured"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleSaveOllamaUrl = async () => {
    setTesting(true);
    try {
      await ipc.updateSettings({ ollama_base_url: ollamaUrl.trim() });
      const res = await ipc.testOllama(ollamaUrl.trim());
      await refreshLocalRuntime();
      await refreshProviders();
      toast(
        res.running
          ? t("settings:localRuntime.ollamaOnline", { count: res.models.length })
          : t("settings:localRuntime.ollamaSaved")
      );
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTesting(false);
    }
  };

  const handlePullOllama = async () => {
    const clean = pullModelName.trim();
    if (!clean) return;
    try {
      const bindAdmin = !settings.admin_onboarding_completed;
      await ipc.startOllamaPull(clean, bindAdmin);
      if (bindAdmin) {
        window.dispatchEvent(new Event("one:tour-admin-configured"));
      }
      setPullModelName("");
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const installedCount = models.filter((m) => m.installed).length;
  const headerSummary = (
    <>
      {busy && downloadState ? (
        <span className="badge primary">
          {t("settings:localRuntime.summaryDownloading", {
            percent: Math.round(downloadState.percent || 0),
          })}
        </span>
      ) : localRuntime?.engine_running ? (
        <span className="badge ok">
          {t("settings:localRuntime.engineRunning", { port: localRuntime.engine_port })}
        </span>
      ) : localRuntime?.engine_installed ? (
        <span className="badge ok">{t("settings:localRuntime.engineInstalled")}</span>
      ) : (
        <span className="badge">{t("settings:localRuntime.engineMissing")}</span>
      )}
      {installedCount > 0 && (
        <span className="badge">
          {t("settings:localRuntime.summaryModels", { count: installedCount })}
        </span>
      )}
    </>
  );

  const headerActions = (
    <button
      type="button"
      className="btn btn-sm"
      onClick={() => openModal({ type: "adminOnboarding" })}
    >
      {t("settings:localRuntime.openWizardBtn")}
    </button>
  );

  const bodyContent = (
    <>

      {hw && (
        <div className="onboarding-hw-bar" style={{ marginBottom: 14 }}>
          <span className={`badge ${hw.has_gpu ? "ok" : ""}`}>
            {hw.has_gpu
              ? t("onboarding:hardwareBadgeGpu", { gpu: hw.gpu_name })
              : t("onboarding:hardwareBadgeCpu", { gpu: hw.gpu_name })}
          </span>
          <span className={`badge ${localRuntime?.engine_installed ? "ok" : ""}`}>
            {localRuntime?.engine_running
              ? t("settings:localRuntime.engineRunning", { port: localRuntime.engine_port })
              : localRuntime?.engine_installed
                ? t("settings:localRuntime.engineInstalled")
                : t("settings:localRuntime.engineMissing")}
          </span>
          <span className="onboarding-hw-variant">{hw.active_variant}</span>
        </div>
      )}

      {downloadState && downloadState.stage !== "idle" && (
        <div style={{ marginBottom: 14 }}>
          <RuntimeProgressBar
            download={downloadState}
            onDismiss={clearDownloadState}
            onCancel={async () => {
              try {
                await ipc.cancelLocalDownload();
              } catch (e) {
                toast((e as Error).message);
              }
            }}
          />
        </div>
      )}

      <div style={{ fontSize: 13, fontWeight: 600, marginBottom: 8 }}>
        {t("settings:localRuntime.managedModelsTitle")}
      </div>
      <div className="runtime-model-rows">
        {models.map((m) => {
          const isCurrentAdmin =
            settings.default_admin_provider === "builtin" &&
            (settings.default_admin_model === m.id ||
              (!settings.default_admin_model && m.is_active));
          return (
          <div key={m.id} className="runtime-model-row">
            <div style={{ minWidth: 0, flex: 1 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <strong style={{ fontSize: 13 }}>{m.label}</strong>
                {m.tier === "accurate" && (
                  <span className="badge provider">{t("onboarding:builtin.modelAccurate")}</span>
                )}
                {m.recommended && (
                  <span className="badge provider">{t("onboarding:builtin.modelRecommended")}</span>
                )}
                {m.tier === "light" && (
                  <span className="badge">{t("onboarding:builtin.modelLight")}</span>
                )}
                {m.installed && (
                  <span className="badge ok">{t("onboarding:builtin.installedTag")}</span>
                )}
                {isCurrentAdmin && (
                  <span className="badge admin-gold">{t("settings:localRuntime.currentAdmin")}</span>
                )}
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                {m.filename} · {formatFileSize(m.installed ? m.installed_size_bytes : m.size_bytes)}
              </div>
            </div>
            <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
              {m.installed ? (
                <>
                  {!isCurrentAdmin && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busy}
                      onClick={() => void handleUseBuiltinAsAdmin(m.id)}
                    >
                      {t("settings:localRuntime.useAsAdmin")}
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-sm btn-danger-ghost"
                    disabled={busy}
                    onClick={() =>
                      openModal({
                        type: "confirm",
                        title: t("common:actions.delete"),
                        message: t("settings:localRuntime.deleteModelConfirm", { name: m.label }),
                        danger: true,
                        confirmLabel: t("common:actions.delete"),
                        onConfirm: async () => {
                          await ipc.deleteManagedModel(m.id);
                          await refreshLocalRuntime();
                          await refreshProviders();
                          toast(t("settings:localRuntime.deletedToast", { name: m.label }));
                        },
                      })
                    }
                  >
                    {t("common:actions.delete")}
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={busy}
                  onClick={() => void handleDownloadModel(m.id)}
                >
                  {t("settings:localRuntime.downloadBtn")}
                </button>
              )}
            </div>
          </div>
          );
        })}
      </div>

      <div
        style={{
          marginTop: 16,
          paddingTop: 14,
          borderTop: "1px solid var(--border)",
          display: "flex",
          flexDirection: "column",
          gap: 10,
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <span style={{ fontSize: 13, fontWeight: 600 }}>
            {t("settings:localRuntime.ollamaTitle")}
          </span>
          {ollama && (
            <span className={`badge ${ollama.running ? "ok" : ""}`}>
              {ollama.running
                ? t("settings:localRuntime.ollamaOnline", { count: ollama.models.length })
                : t("settings:localRuntime.ollamaOffline")}
            </span>
          )}
        </div>

        <div style={{ display: "flex", gap: 8 }}>
          <input
            type="text"
            className="runtime-inline-input"
            value={ollamaUrl}
            placeholder={t("settings:localRuntime.ollamaUrlPlaceholder")}
            onChange={(e) => setOllamaUrl(e.target.value)}
          />
          <button
            type="button"
            className="btn btn-sm"
            disabled={testing}
            onClick={() => void handleSaveOllamaUrl()}
          >
            {t("settings:localRuntime.saveUrlBtn")}
          </button>
        </div>

        {ollama?.running && (
          <div style={{ display: "flex", gap: 8 }}>
            <input
              type="text"
              className="runtime-inline-input"
              value={pullModelName}
              placeholder={t("settings:localRuntime.pullPlaceholder")}
              onChange={(e) => setPullModelName(e.target.value)}
            />
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy || !pullModelName.trim()}
              onClick={() => void handlePullOllama()}
            >
              {t("settings:localRuntime.pullBtn")}
            </button>
          </div>
        )}
      </div>
    </>
  );

  if (onBack) {
    return (
      <SettingsSubpageShell
        title={t("settings:localRuntime.title")}
        subtitle={t("settings:localRuntime.desc")}
        dataTour="settings-local-runtime"
        summary={headerSummary}
        actions={headerActions}
        onBack={onBack}
      >
        {bodyContent}
      </SettingsSubpageShell>
    );
  }

  return (
    <CollapsibleCard
      title={t("settings:localRuntime.title")}
      dataTour="settings-local-runtime"
      collapsed={collapsed}
      onToggle={() => onToggle?.()}
      summary={headerSummary}
      actions={headerActions}
    >
      {bodyContent}
    </CollapsibleCard>
  );
};
