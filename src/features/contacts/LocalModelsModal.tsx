import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import { isDownloadActive, RuntimeProgressBar } from "@/shared/ui/RuntimeProgressBar";
import { formatFileSize } from "@/shared/utils/formatters";

export type LocalModelsModalTab = "gguf" | "ollama";

interface LocalModelsModalProps {
  initialTab?: LocalModelsModalTab;
  onClose: () => void;
}

/**
 * 03-J / 03-K · Local Small Model Management Modal (`本地小模型管理`).
 * 1:1 aligned with Penpot `780x540` split 2-pane frameless modal grammar:
 * left rail switches between Built-in Offline GGUF Models & Local Ollama Service
 * alongside live hardware/port telemetry; right pane manages downloads, default routing,
 * deletion, Ollama URL testing, and model pulling without nested boxes.
 */
export const LocalModelsModal: React.FC<LocalModelsModalProps> = ({
  initialTab = "gguf",
  onClose,
}) => {
  const { t } = useTranslation(["contacts", "settings", "onboarding", "common"]);
  const settings = useAppStore((s) => s.settings);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const clearDownloadState = useAppStore((s) => s.clearDownloadState);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [activeTab, setActiveTab] = useState<LocalModelsModalTab>(initialTab);
  const [ollamaUrl, setOllamaUrl] = useState(
    settings.ollama_base_url || "http://127.0.0.1:11434"
  );
  const [pullModelName, setPullModelName] = useState("");
  const [testingOllama, setTestingOllama] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [switchingId, setSwitchingId] = useState<string | null>(null);

  useEscapeKey(true, onClose);

  useEffect(() => {
    setActiveTab(initialTab);
  }, [initialTab]);

  useEffect(() => {
    void refreshLocalRuntime(false);
  }, [refreshLocalRuntime]);

  useEffect(() => {
    setOllamaUrl(settings.ollama_base_url || "http://127.0.0.1:11434");
  }, [settings.ollama_base_url]);

  const busy = isDownloadActive(downloadState);
  const hw = localRuntime?.hardware;
  const models = localRuntime?.models || [];
  const ollama = localRuntime?.ollama;

  const installedModels = useMemo(() => models.filter((m) => m.installed), [models]);
  const totalInstalledBytes = useMemo(
    () =>
      installedModels.reduce(
        (sum, m) => sum + Math.max(0, m.installed_size_bytes || m.size_bytes || 0),
        0
      ),
    [installedModels]
  );

  const activeRouterSummary = useMemo(() => {
    if (settings.default_admin_provider === "ollama" && settings.default_admin_model) {
      return settings.default_admin_model;
    }
    const found =
      models.find(
        (m) =>
          m.installed &&
          (m.id === settings.default_admin_model || m.id === localRuntime?.active_model_id || m.is_active)
      ) || installedModels[0];
    return found?.label || localRuntime?.active_model_id || t("contacts:team.localModalNoDefault");
  }, [
    settings.default_admin_provider,
    settings.default_admin_model,
    models,
    localRuntime?.active_model_id,
    installedModels,
    t,
  ]);

  const handleRefreshStatus = async () => {
    if (refreshing) return;
    setRefreshing(true);
    try {
      await refreshLocalRuntime(true);
      await refreshProviders();
    } finally {
      setRefreshing(false);
    }
  };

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

  const handleCancelDownload = async () => {
    try {
      await ipc.cancelLocalDownload();
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleUseAsDefault = async (provider: "builtin" | "ollama", modelId: string) => {
    setSwitchingId(`${provider}:${modelId}`);
    try {
      await ipc.configureAdmin({
        provider,
        model: modelId,
        effort: "",
        mark_onboarded: settings.admin_onboarding_completed,
      });
      await refreshLocalRuntime(true);
      await refreshProviders();
      toast(t("onboarding:builtin.readyToast"));
      window.dispatchEvent(new Event("one:tour-admin-configured"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSwitchingId(null);
    }
  };

  const handleDeleteModel = (modelId: string, label: string) => {
    openModal({
      type: "confirm",
      title: t("common:actions.delete"),
      message: t("settings:localRuntime.deleteModelConfirm", { name: label }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        await ipc.deleteManagedModel(modelId);
        await refreshLocalRuntime(true);
        await refreshProviders();
        toast(t("settings:localRuntime.deletedToast", { name: label }));
      },
    });
  };

  const handleSaveOllamaUrl = async () => {
    setTestingOllama(true);
    try {
      const cleanUrl = ollamaUrl.trim() || "http://127.0.0.1:11434";
      await ipc.updateSettings({ ollama_base_url: cleanUrl });
      const res = await ipc.testOllama(cleanUrl);
      await refreshLocalRuntime(true);
      await refreshProviders();
      toast(
        res.running
          ? t("settings:localRuntime.ollamaOnline", { count: res.models.length })
          : t("settings:localRuntime.ollamaSaved")
      );
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTestingOllama(false);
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

  const inlineDownloadingModelId =
    busy && downloadState && models.some((m) => m.id === downloadState.target_id)
      ? downloadState.target_id
      : null;

  const showTopProgressBarInGguf =
    Boolean(downloadState && downloadState.stage !== "idle") &&
    downloadState?.kind !== "ollama_pull" &&
    (!inlineDownloadingModelId || downloadState?.stage === "error");

  const showProgressBarInOllama =
    Boolean(downloadState && downloadState.stage !== "idle") &&
    downloadState?.kind === "ollama_pull";

  return (
    <div
      className="modal-backdrop tm-modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal-card tm-split-modal tm-local-modal"
        role="dialog"
        aria-modal="true"
        aria-label={t("contacts:team.localModalTitle")}
      >
        {/* Left 236px Rail */}
        <aside className="tm-split-left">
          <div className="tm-local-left-head">
            <h3>{t("contacts:team.localModalTitle")}</h3>
            <p>{t("contacts:team.localModalLeftSub")}</p>
          </div>

          <div className="tm-local-left-body">
            <div className="tm-split-cat">{t("contacts:team.localModalModeGroup")}</div>

            <button
              type="button"
              className={`tm-local-nav-row ${activeTab === "gguf" ? "active" : ""}`}
              onClick={() => setActiveTab("gguf")}
            >
              <span className="tm-local-nav-left">
                <span
                  className={`tm-status-dot ${
                    localRuntime?.engine_running || installedModels.length > 0
                      ? "is-ok"
                      : "is-muted"
                  }`}
                  aria-hidden="true"
                />
                <span className="tm-local-nav-label">
                  {t("contacts:team.localModalTabGguf")}
                </span>
              </span>
              <span className="tm-local-nav-meta">
                {t("contacts:team.localModalBuiltinMeta")}
              </span>
            </button>

            <button
              type="button"
              className={`tm-local-nav-row ${activeTab === "ollama" ? "active" : ""}`}
              onClick={() => setActiveTab("ollama")}
            >
              <span className="tm-local-nav-left">
                <span
                  className={`tm-status-dot ${ollama?.running ? "is-ok" : "is-muted"}`}
                  aria-hidden="true"
                />
                <span className="tm-local-nav-label">
                  {t("contacts:team.localModalTabOllama")}
                </span>
              </span>
              <span className="tm-local-nav-meta">
                {ollama?.running
                  ? t("contacts:team.localModalOllamaCountShort", {
                      count: ollama.models.length,
                    })
                  : t("contacts:team.localModalOfflineShort")}
              </span>
            </button>

            <div className="tm-local-left-divider" />

            <div className="tm-split-cat">{t("contacts:team.localModalEnvGroup")}</div>
            <div className="tm-local-env-list">
              <div className="tm-local-env-primary">
                <span
                  className={`tm-status-dot ${hw?.has_gpu ? "is-ok" : "is-muted"}`}
                  aria-hidden="true"
                />
                <span>
                  {hw
                    ? hw.has_gpu
                      ? t("contacts:team.localModalGpuReady")
                      : t("contacts:team.localModalCpuMode")
                    : t("contacts:team.localModalDetectingHw")}
                </span>
              </div>
              <div className="tm-local-env-sub">
                {localRuntime?.engine_running
                  ? t("contacts:team.cliLocalRunning")
                  : localRuntime?.engine_installed
                    ? t("contacts:team.cliLocalReady")
                    : t("contacts:team.cliLocalStandby")}
              </div>
              <div className="tm-local-env-sub">
                {t("contacts:team.localModalDefaultRouterLine", { name: activeRouterSummary })}
              </div>
              <div className="tm-local-env-sub is-faint">
                {t("contacts:team.localModalDiskLine", {
                  size: totalInstalledBytes > 0 ? formatFileSize(totalInstalledBytes) : "0 B",
                })}
              </div>
            </div>
          </div>

          <div className="tm-split-left-foot">
            <button
              type="button"
              className="tm-foot-ghost-btn"
              onClick={() => {
                onClose();
                openModal({ type: "adminOnboarding" });
              }}
            >
              {t("contacts:team.localModalRunWizardLink")} ›
            </button>
          </div>
        </aside>

        {/* Right 544px Frameless Pane */}
        <section className="tm-split-right">
          {activeTab === "gguf" ? (
            <>
              <header className="tm-split-right-head">
                <div className="tm-local-head-left">
                  <span
                    className="tm-cli-mono is-sm"
                    style={{ backgroundColor: "#17191c", color: "#ffffff" }}
                  >
                    {t("contacts:team.cliLocalBadgeMark")}
                  </span>
                  <div className="tm-local-head-copy">
                    <div className="tm-local-head-title-row">
                      <h3>{t("contacts:team.localModalGgufTitle")}</h3>
                      <span className="tm-soft-badge is-green">
                        {t("contacts:team.cliZeroTokenBadge")}
                      </span>
                    </div>
                    <p>{t("contacts:team.localModalGgufDesc")}</p>
                  </div>
                </div>
                <button
                  type="button"
                  className="tm-modal-close-btn"
                  aria-label={t("common:actions.close")}
                  onClick={onClose}
                >
                  ×
                </button>
              </header>

              <div className="tm-split-right-body tm-local-right-body">
                {/* Quiet Status Strip */}
                <div className="tm-local-status-strip">
                  <div className="tm-local-status-strip-left">
                    <span
                      className={`tm-status-dot ${
                        localRuntime?.engine_running
                          ? "is-ok"
                          : localRuntime?.engine_installed
                            ? "is-blue"
                            : "is-muted"
                      }`}
                      aria-hidden="true"
                    />
                    <span>
                      {localRuntime?.engine_running
                        ? t("contacts:team.localModalStatusRunning", {
                            count: installedModels.length,
                            size: formatFileSize(totalInstalledBytes),
                          })
                        : localRuntime?.engine_installed
                          ? t("contacts:team.localModalStatusReady", {
                              count: installedModels.length,
                              size: formatFileSize(totalInstalledBytes),
                            })
                          : t("contacts:team.localModalStatusMissing")}
                    </span>
                  </div>
                  <button
                    type="button"
                    className="tm-local-refresh-link"
                    disabled={refreshing}
                    onClick={() => void handleRefreshStatus()}
                  >
                    {refreshing
                      ? t("contacts:team.localModalRefreshing")
                      : t("contacts:team.localModalRefreshBtn")}
                  </button>
                </div>

                {showTopProgressBarInGguf && downloadState && (
                  <RuntimeProgressBar
                    download={downloadState}
                    onDismiss={clearDownloadState}
                    onCancel={handleCancelDownload}
                  />
                )}

                {models.length === 0 ? (
                  <div className="tm-inline-empty">{t("contacts:team.localModalNoModels")}</div>
                ) : (
                  <div className="tm-local-model-list">
                    {models.map((m) => {
                      const isCurrentAdmin =
                        settings.default_admin_provider === "builtin" &&
                        (settings.default_admin_model === m.id ||
                          (!settings.default_admin_model && m.is_active));
                      const isThisDownloading = inlineDownloadingModelId === m.id && downloadState;
                      const pct = isThisDownloading
                        ? Math.max(0, Math.min(100, Math.round(downloadState.percent || 0)))
                        : 0;
                      const isSwitching = switchingId === `builtin:${m.id}`;

                      return (
                        <div key={m.id} className="tm-local-model-row">
                          <div className="tm-local-model-copy">
                            <div className="tm-local-model-title-row">
                              <strong>{m.label}</strong>
                              {m.tier === "accurate" && (
                                <span className="tm-soft-badge">
                                  {t("onboarding:builtin.modelAccurate")}
                                </span>
                              )}
                              {m.recommended && (
                                <span className="tm-soft-badge">
                                  {t("onboarding:builtin.modelRecommended")}
                                </span>
                              )}
                              {m.tier === "light" && (
                                <span className="tm-soft-badge">
                                  {t("onboarding:builtin.modelLight")}
                                </span>
                              )}
                              {isThisDownloading ? (
                                <span className="tm-soft-badge is-blue">
                                  {t("settings:localRuntime.summaryDownloading", { percent: pct })}
                                </span>
                              ) : isCurrentAdmin ? (
                                <span className="tm-soft-badge is-blue">
                                  {t("contacts:team.localModalCurrentDefault")}
                                </span>
                              ) : m.installed ? (
                                <span className="tm-soft-badge is-green">
                                  {t("onboarding:builtin.installedTag")}
                                </span>
                              ) : null}
                            </div>

                            <div className="tm-local-model-sub">
                              {formatFileSize(m.installed ? m.installed_size_bytes : m.size_bytes)} ·{" "}
                              {m.tier === "accurate"
                                ? t("contacts:team.localModalTierAccurateDesc")
                                : m.tier === "light"
                                  ? t("contacts:team.localModalTierLightDesc")
                                  : t("contacts:team.localModalTierBalancedDesc")}
                            </div>

                            {isThisDownloading && (
                              <div className="tm-local-progress-track" aria-hidden="true">
                                <div
                                  className="tm-local-progress-fill"
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                            )}
                          </div>

                          <div className="tm-local-model-acts">
                            {isThisDownloading ? (
                              <button
                                type="button"
                                className="btn btn-sm"
                                onClick={() => void handleCancelDownload()}
                              >
                                {t("common:actions.cancel")}
                              </button>
                            ) : m.installed ? (
                              <>
                                {!isCurrentAdmin && (
                                  <button
                                    type="button"
                                    className="btn btn-sm"
                                    disabled={busy || isSwitching}
                                    onClick={() => void handleUseAsDefault("builtin", m.id)}
                                  >
                                    {t("contacts:team.localModalSetDefaultBtn")}
                                  </button>
                                )}
                                <button
                                  type="button"
                                  className="btn btn-sm"
                                  disabled={busy || isSwitching}
                                  onClick={() => handleDeleteModel(m.id, m.label)}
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
                )}
              </div>

              <footer className="tm-split-right-foot">
                <span className="tm-foot-tip">{t("contacts:team.localModalGgufFootTip")}</span>
                <button type="button" className="btn btn-primary" onClick={onClose}>
                  {t("contacts:team.localModalDoneBtn")}
                </button>
              </footer>
            </>
          ) : (
            <>
              <header className="tm-split-right-head">
                <div className="tm-local-head-left">
                  <span
                    className="tm-cli-mono is-sm"
                    style={{ backgroundColor: "#f1f4f8", color: "#18181b" }}
                  >
                    OL
                  </span>
                  <div className="tm-local-head-copy">
                    <div className="tm-local-head-title-row">
                      <h3>{t("settings:localRuntime.ollamaTitle")}</h3>
                      <span className={`tm-soft-badge ${ollama?.running ? "is-green" : ""}`}>
                        {ollama?.running
                          ? t("contacts:team.localModalOllamaConnectedPill", {
                              count: ollama.models.length,
                            })
                          : t("contacts:team.localModalOfflineShort")}
                      </span>
                    </div>
                    <p>{t("contacts:team.localModalOllamaDesc")}</p>
                  </div>
                </div>
                <button
                  type="button"
                  className="tm-modal-close-btn"
                  aria-label={t("common:actions.close")}
                  onClick={onClose}
                >
                  ×
                </button>
              </header>

              <div className="tm-split-right-body tm-local-right-body">
                {/* Section 1: Ollama Endpoint URL */}
                <div className="field">
                  <div className="tm-field-label-row">
                    <label className="field-label-text" htmlFor="tm-ollama-url-input">
                      {t("contacts:team.localModalOllamaUrlLabel")}
                    </label>
                    <span className="tm-local-inline-status">
                      <span
                        className={`tm-status-dot ${ollama?.running ? "is-ok" : "is-muted"}`}
                        aria-hidden="true"
                      />
                      <span>
                        {ollama?.running
                          ? t("settings:localRuntime.ollamaOnline", {
                              count: ollama.models.length,
                            })
                          : t("settings:localRuntime.ollamaOffline")}
                      </span>
                    </span>
                  </div>
                  <div className="tm-local-inline-row">
                    <input
                      id="tm-ollama-url-input"
                      type="text"
                      className="tm-input-primary"
                      value={ollamaUrl}
                      placeholder={t("settings:localRuntime.ollamaUrlPlaceholder")}
                      onChange={(e) => setOllamaUrl(e.target.value)}
                    />
                    <button
                      type="button"
                      className="btn btn-primary tm-local-inline-btn"
                      disabled={testingOllama}
                      onClick={() => void handleSaveOllamaUrl()}
                    >
                      {t("contacts:team.localModalTestSaveBtn")}
                    </button>
                  </div>
                </div>

                {/* Section 2: Pull New Ollama Model */}
                <div className="tm-local-section-sep">
                  <div className="field">
                    <div className="tm-field-label-row">
                      <label className="field-label-text" htmlFor="tm-ollama-pull-input">
                        {t("contacts:team.localModalPullLabel")}
                      </label>
                      <span className="tm-squad-optional-hint">
                        {t("contacts:team.localModalPullHint")}
                      </span>
                    </div>
                    <div className="tm-local-inline-row">
                      <input
                        id="tm-ollama-pull-input"
                        type="text"
                        className="tm-input-sub"
                        value={pullModelName}
                        disabled={!ollama?.running || busy}
                        placeholder={t("settings:localRuntime.pullPlaceholder")}
                        onChange={(e) => setPullModelName(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && ollama?.running && pullModelName.trim() && !busy) {
                            void handlePullOllama();
                          }
                        }}
                      />
                      <button
                        type="button"
                        className="btn tm-local-inline-btn"
                        disabled={!ollama?.running || busy || !pullModelName.trim()}
                        onClick={() => void handlePullOllama()}
                      >
                        {t("contacts:team.localModalPullBtn")}
                      </button>
                    </div>
                  </div>
                </div>

                {showProgressBarInOllama && downloadState && (
                  <RuntimeProgressBar
                    download={downloadState}
                    onDismiss={clearDownloadState}
                    onCancel={handleCancelDownload}
                  />
                )}

                {/* Section 3: Synced Ollama Models */}
                <div className="tm-local-section-sep">
                  <div className="tm-field-label-row">
                    <span className="field-label-text">
                      {t("contacts:team.localModalSyncedOllamaTitle")}
                    </span>
                    <span className="tm-squad-optional-hint">{ollama?.models.length || 0}</span>
                  </div>

                  {!ollama?.running || ollama.models.length === 0 ? (
                    <div className="tm-inline-empty">
                      {ollama?.running
                        ? t("contacts:team.localModalOllamaEmptyOnline")
                        : t("contacts:team.localModalOllamaEmptyOffline")}
                    </div>
                  ) : (
                    <div className="tm-local-model-list">
                      {ollama.models.map((modelName) => {
                        const isCurrent =
                          settings.default_admin_provider === "ollama" &&
                          settings.default_admin_model === modelName;
                        const isSwitching = switchingId === `ollama:${modelName}`;
                        return (
                          <div key={modelName} className="tm-local-model-row is-compact">
                            <div className="tm-local-model-copy">
                              <div className="tm-local-model-title-row">
                                <strong>{modelName}</strong>
                                {isCurrent && (
                                  <span className="tm-soft-badge is-blue">
                                    {t("contacts:team.localModalCurrentDefault")}
                                  </span>
                                )}
                              </div>
                              <div className="tm-local-model-sub">
                                {t("contacts:team.localModalOllamaModelSub")}
                              </div>
                            </div>
                            <div className="tm-local-model-acts">
                              {!isCurrent && (
                                <button
                                  type="button"
                                  className="btn btn-sm"
                                  disabled={busy || isSwitching}
                                  onClick={() => void handleUseAsDefault("ollama", modelName)}
                                >
                                  {t("contacts:team.localModalSetDefaultBtn")}
                                </button>
                              )}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              </div>

              <footer className="tm-split-right-foot">
                <span className="tm-foot-tip">{t("contacts:team.localModalOllamaFootTip")}</span>
                <button type="button" className="btn btn-primary" onClick={onClose}>
                  {t("contacts:team.localModalDoneBtn")}
                </button>
              </footer>
            </>
          )}
        </section>
      </div>
    </div>
  );
};
