import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { Modal } from "@/shared/ui/Modal";
import { ModelEffortSelect } from "@/shared/ui/ModelEffortSelect";
import { isDownloadActive, RuntimeProgressBar } from "@/shared/ui/RuntimeProgressBar";
import { Select } from "@/shared/ui/Select";
import { formatFileSize } from "@/shared/utils/formatters";

interface AdminOnboardingModalProps {
  onClose: () => void;
}

type SetupMode = "builtin" | "ollama" | "custom";

export const AdminOnboardingModal: React.FC<AdminOnboardingModalProps> = ({ onClose }) => {
  const { t } = useTranslation(["onboarding", "common"]);
  const providers = useAppStore((s) => s.providers);
  const settings = useAppStore((s) => s.settings);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const toast = useAppStore((s) => s.toast);

  const [mode, setMode] = useState<SetupMode>("builtin");
  const [selectedModelId, setSelectedModelId] = useState(
    settings.builtin_model_id || "qwen2.5-1.5b"
  );

  // Ollama state
  const [ollamaUrl, setOllamaUrl] = useState(
    settings.ollama_base_url || "http://127.0.0.1:11434"
  );
  const [ollamaModel, setOllamaModel] = useState("");
  const [ollamaPullName, setOllamaPullName] = useState("qwen2.5:1.5b");
  const [testingOllama, setTestingOllama] = useState(false);

  // Manual CLI / external protocol state
  const cliProviders = useMemo(
    () => providers.filter((p) => p.capabilities?.transport !== "local_http"),
    [providers]
  );
  const [cliProvider, setCliProvider] = useState(() => {
    const cur = settings.default_admin_provider;
    const curInfo = providers.find((p) => p.id === cur);
    if (cur && curInfo?.capabilities?.transport !== "local_http") return cur;
    const avail = cliProviders.find((p) => p.available);
    return avail?.id || cliProviders[0]?.id || "agy";
  });
  const [cliModel, setCliModel] = useState(settings.default_admin_model || "");
  const [cliEffort, setCliEffort] = useState(settings.default_admin_effort || "low");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    void refreshLocalRuntime();
  }, [refreshLocalRuntime]);

  useEffect(() => {
    if (localRuntime?.ollama.models.length && !ollamaModel) {
      setOllamaModel(localRuntime.ollama.models[0]);
    }
  }, [localRuntime, ollamaModel]);

  const activeDownload = isDownloadActive(downloadState);
  const managedModels = localRuntime?.models || [];
  const chosenManaged = managedModels.find((m) => m.id === selectedModelId) || managedModels[0];
  const builtinReady =
    Boolean(localRuntime?.engine_installed) && Boolean(chosenManaged?.installed);

  const hw = localRuntime?.hardware;
  const hwBadgeText = hw
    ? hw.has_gpu
      ? t("onboarding:hardwareBadgeGpu", { gpu: hw.gpu_name })
      : t("onboarding:hardwareBadgeCpu", { gpu: hw.gpu_name })
    : "";

  const inTour = !settings.admin_onboarding_completed;

  const handleSkip = async () => {
    if (!inTour) {
      try {
        await ipc.completeAdminOnboarding();
      } catch {
        // ignore
      }
    }
    onClose();
  };

  const handleBuiltinAction = async () => {
    setSaving(true);
    try {
      if (builtinReady) {
        await ipc.configureAdmin({
          provider: "builtin",
          model: selectedModelId,
          effort: "",
          mark_onboarded: !inTour,
        });
        await refreshProviders();
        toast(t("onboarding:builtin.readyToast"));
        window.dispatchEvent(new Event("one:tour-admin-configured"));
        onClose();
      } else {
        await ipc.startBuiltinSetup(selectedModelId, true);
        window.dispatchEvent(new Event("one:tour-admin-configured"));
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleTestOllama = async () => {
    setTestingOllama(true);
    try {
      await ipc.updateSettings({ ollama_base_url: ollamaUrl.trim() });
      const res = await ipc.testOllama(ollamaUrl.trim());
      await refreshLocalRuntime();
      if (res.running && res.models.length) {
        setOllamaModel(res.models[0]);
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTestingOllama(false);
    }
  };

  const handleUseOllamaModel = async () => {
    if (!ollamaModel) return;
    setSaving(true);
    try {
      await ipc.updateSettings({ ollama_base_url: ollamaUrl.trim() });
      await ipc.configureAdmin({
        provider: "ollama",
        model: ollamaModel,
        effort: "",
        mark_onboarded: !inTour,
      });
      await refreshProviders();
      toast(t("onboarding:actions.savedToast", { provider: `Ollama (${ollamaModel})` }));
      window.dispatchEvent(new Event("one:tour-admin-configured"));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handlePullOllama = async () => {
    const clean = ollamaPullName.trim();
    if (!clean) return;
    setSaving(true);
    try {
      await ipc.updateSettings({ ollama_base_url: ollamaUrl.trim() });
      await ipc.startOllamaPull(clean, true);
      window.dispatchEvent(new Event("one:tour-admin-configured"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleSaveManualCli = async () => {
    setSaving(true);
    try {
      await ipc.configureAdmin({
        provider: cliProvider,
        model: cliModel,
        effort: cliEffort,
        mark_onboarded: !inTour,
      });
      const label = providers.find((p) => p.id === cliProvider)?.label || cliProvider;
      toast(t("onboarding:actions.savedToast", { provider: label }));
      window.dispatchEvent(new Event("one:tour-admin-configured"));
      onClose();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleCancelDownload = async () => {
    try {
      await ipc.cancelLocalDownload();
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleHideToBackground = async () => {
    if (!inTour) {
      try {
        await ipc.completeAdminOnboarding();
      } catch {
        // ignore
      }
    } else {
      window.dispatchEvent(new Event("one:tour-admin-configured"));
    }
    onClose();
  };

  return (
    <Modal
      title={t("onboarding:title")}
      onClose={() => void handleSkip()}
      footer={
        <>
          <button type="button" className="btn" onClick={() => void handleSkip()}>
            {t("onboarding:actions.skipForNow")}
          </button>

          {mode === "builtin" &&
            (activeDownload ? (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleHideToBackground()}
              >
                {t("onboarding:builtin.hideToBackground")}
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                disabled={saving}
                onClick={() => void handleBuiltinAction()}
              >
                {builtinReady
                  ? t("onboarding:builtin.enableInstalled")
                  : t("onboarding:builtin.downloadAndEnable")}
              </button>
            ))}

          {mode === "ollama" && (
            <button
              type="button"
              className="btn btn-primary"
              disabled={saving || activeDownload || !ollamaModel}
              onClick={() => void handleUseOllamaModel()}
            >
              {t("onboarding:ollama.useSelectedBtn")}
            </button>
          )}

          {mode === "custom" && (
            <button
              type="button"
              className="btn btn-primary"
              disabled={saving}
              onClick={() => void handleSaveManualCli()}
            >
              {t("onboarding:custom.saveBtn")}
            </button>
          )}
        </>
      }
    >
      {hwBadgeText && (
        <div className="onboarding-hw-bar">
          <span className={`badge ${hw?.has_gpu ? "ok" : ""}`}>
            {hw?.has_gpu ? "⚡ " : "🖥️ "}
            {hwBadgeText}
          </span>
          {hw && (
            <span className="onboarding-hw-variant">
              {t("onboarding:variantLabel", { variant: hw.active_variant })}
            </span>
          )}
        </div>
      )}

      <div className="onboarding-mode-list">
        {/* Mode 1: Built-in Auto-Download Fast Local Model */}
        <div
          className={`onboarding-card ${mode === "builtin" ? "active" : ""}`}
          onClick={() => setMode("builtin")}
        >
          <div className="onboarding-card-head">
            <span className={`onboarding-radio ${mode === "builtin" ? "checked" : ""}`} />
            <span className="onboarding-card-title">{t("onboarding:modes.builtin.title")}</span>
            <span className="badge provider">{t("onboarding:modes.builtin.badge")}</span>
          </div>
          <div className="onboarding-card-desc">{t("onboarding:modes.builtin.desc")}</div>

          {mode === "builtin" && (
            <div className="onboarding-card-body" onClick={(e) => e.stopPropagation()}>
              <div className="managed-model-grid">
                {managedModels.map((m) => {
                  const selected = m.id === selectedModelId;
                  return (
                    <button
                      key={m.id}
                      type="button"
                      className={`managed-model-chip ${selected ? "selected" : ""}`}
                      disabled={activeDownload}
                      onClick={() => setSelectedModelId(m.id)}
                    >
                      <div className="managed-model-chip-top">
                        <strong>{m.label}</strong>
                        {m.installed ? (
                          <span className="badge ok">{t("onboarding:builtin.installedTag")}</span>
                        ) : (
                          <span className={`badge ${m.tier === "accurate" || m.recommended ? "provider" : ""}`}>
                            {m.tier === "accurate"
                              ? t("onboarding:builtin.modelAccurate")
                              : m.recommended
                                ? t("onboarding:builtin.modelRecommended")
                                : t("onboarding:builtin.modelLight")}
                          </span>
                        )}
                      </div>
                      <div className="managed-model-chip-sub">
                        {formatFileSize(m.installed ? m.installed_size_bytes : m.size_bytes)}
                      </div>
                    </button>
                  );
                })}
              </div>

              {downloadState && downloadState.kind === "builtin_setup" && (
                <RuntimeProgressBar
                  download={downloadState}
                  onCancel={() => void handleCancelDownload()}
                />
              )}
            </div>
          )}
        </div>

        {/* Mode 2: Local Ollama */}
        <div
          className={`onboarding-card ${mode === "ollama" ? "active" : ""}`}
          onClick={() => setMode("ollama")}
        >
          <div className="onboarding-card-head">
            <span className={`onboarding-radio ${mode === "ollama" ? "checked" : ""}`} />
            <span className="onboarding-card-title">{t("onboarding:modes.ollama.title")}</span>
            {localRuntime && (
              <span className={`badge ${localRuntime.ollama.running ? "ok" : ""}`}>
                {localRuntime.ollama.running
                  ? t("onboarding:ollama.connected", { count: localRuntime.ollama.models.length })
                  : t("onboarding:ollama.notRunning")}
              </span>
            )}
          </div>
          <div className="onboarding-card-desc">{t("onboarding:modes.ollama.desc")}</div>

          {mode === "ollama" && (
            <div className="onboarding-card-body" onClick={(e) => e.stopPropagation()}>
              <div className="field">
                <label className="field-label-text">{t("onboarding:ollama.urlLabel")}</label>
                <div style={{ display: "flex", gap: 8 }}>
                  <input
                    type="text"
                    style={{ flex: 1 }}
                    value={ollamaUrl}
                    onChange={(e) => setOllamaUrl(e.target.value)}
                  />
                  <button
                    type="button"
                    className="btn"
                    disabled={testingOllama}
                    onClick={() => void handleTestOllama()}
                  >
                    {t("onboarding:ollama.testBtn")}
                  </button>
                </div>
              </div>

              {localRuntime?.ollama.running && (
                <>
                  <div className="field">
                    <label className="field-label-text">
                      {t("onboarding:ollama.selectModelLabel")}
                    </label>
                    <Select
                      value={ollamaModel}
                      onChange={setOllamaModel}
                      placeholder={t("onboarding:ollama.noModelsPlaceholder")}
                      disabled={localRuntime.ollama.models.length === 0}
                      options={localRuntime.ollama.models.map((m) => ({
                        value: m,
                        label: m,
                      }))}
                    />
                  </div>

                  <div className="field">
                    <label className="field-label-text">{t("onboarding:ollama.pullLabel")}</label>
                    <div style={{ display: "flex", gap: 8 }}>
                      <input
                        type="text"
                        style={{ flex: 1 }}
                        value={ollamaPullName}
                        placeholder={t("onboarding:ollama.pullPlaceholder")}
                        onChange={(e) => setOllamaPullName(e.target.value)}
                      />
                      <button
                        type="button"
                        className="btn"
                        disabled={activeDownload || !ollamaPullName.trim()}
                        onClick={() => void handlePullOllama()}
                      >
                        {t("onboarding:ollama.pullBtn")}
                      </button>
                    </div>
                  </div>
                </>
              )}

              {downloadState && downloadState.kind === "ollama_pull" && (
                <RuntimeProgressBar
                  download={downloadState}
                  onCancel={() => void handleCancelDownload()}
                />
              )}
            </div>
          )}
        </div>

        {/* Mode 3: Manual CLI Configuration */}
        <div
          className={`onboarding-card ${mode === "custom" ? "active" : ""}`}
          onClick={() => setMode("custom")}
        >
          <div className="onboarding-card-head">
            <span className={`onboarding-radio ${mode === "custom" ? "checked" : ""}`} />
            <span className="onboarding-card-title">{t("onboarding:modes.custom.title")}</span>
          </div>
          <div className="onboarding-card-desc">{t("onboarding:modes.custom.desc")}</div>

          {mode === "custom" && (
            <div className="onboarding-card-body" onClick={(e) => e.stopPropagation()}>
              <div className="field">
                <label className="field-label-text">{t("onboarding:custom.providerLabel")}</label>
                <Select
                  value={cliProvider}
                  onChange={(next) => {
                    setCliProvider(next);
                    setCliModel("");
                    setCliEffort("low");
                  }}
                  options={cliProviders.map((p) => ({
                    value: p.id,
                    label: p.label,
                    description: p.available
                      ? t("common:status.available")
                      : t("common:status.unavailable"),
                  }))}
                />
              </div>
              <ModelEffortSelect
                provider={cliProvider}
                model={cliModel}
                effort={cliEffort}
                onModelChange={setCliModel}
                onEffortChange={setCliEffort}
              />
            </div>
          )}
        </div>
      </div>
    </Modal>
  );
};
