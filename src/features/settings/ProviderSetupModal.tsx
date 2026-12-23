import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ProviderAuthFieldInput } from "@/features/settings/ProviderAuthFieldInput";
import { ProviderInstallSection } from "@/features/settings/ProviderInstallSection";
import { ipc } from "@/shared/api/ipcClient";
import { useFilePicker } from "@/shared/hooks/useFolderPicker";
import type { ProviderAuthField, ProviderInfo, ProviderTestResult } from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { Modal } from "@/shared/ui/Modal";
import { PathPickerTrigger } from "@/shared/ui/PathPickerTrigger";
import { copyTextToClipboard } from "@/shared/utils/clipboard";

interface ProviderSetupModalProps {
  providerId: string;
  onClose: () => void;
}

function resolveStatusKey(provider: ProviderInfo): {
  cls: string;
  key:
    | "settings:providers.statusNotInstalled"
    | "settings:providers.statusNeedsAuth"
    | "settings:providers.statusReady";
} {
  if (!provider.installed) {
    return { cls: "err", key: "settings:providers.statusNotInstalled" };
  }
  if (provider.auth_status === "needs_auth") {
    return { cls: "warn", key: "settings:providers.statusNeedsAuth" };
  }
  return { cls: "ok", key: "settings:providers.statusReady" };
}

function isAdvancedField(f: ProviderAuthField): boolean {
  return f.input_kind === "folder" || f.input_kind === "file";
}

/**
 * Schema-driven setup modal for any provider adapter:
 * renders one-click managed installation (or external guide), OAuth login trigger,
 * scoped API key / environment fields, collapsible advanced path overrides, and
 * connectivity test purely from `ProviderInfo.install_spec` and `ProviderInfo.auth_spec`.
 */
export const ProviderSetupModal: React.FC<ProviderSetupModalProps> = ({
  providerId,
  onClose,
}) => {
  const { t } = useTranslation(["settings", "common"]);
  const providers = useAppStore((s) => s.providers);
  const settings = useAppStore((s) => s.settings);
  const installStates = useAppStore((s) => s.providerInstallStates);
  const installStartedAt = useAppStore((s) => s.providerInstallStartedAt);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const provider = providers.find((p) => p.id === providerId) || null;
  const savedCfg = settings.provider_configs?.[providerId];

  const [binaryPath, setBinaryPath] = useState(savedCfg?.binary_path || "");
  const [envDraft, setEnvDraft] = useState<Record<string, string>>(() => ({
    ...(savedCfg?.env || {}),
  }));
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<ProviderTestResult | null>(null);
  const [elapsedSec, setElapsedSec] = useState(0);
  const filePicker = useFilePicker();

  const installState = installStates[providerId];
  const isBusy = installState?.status === "running";
  const isUninstallOp = installState?.action === "uninstall";
  const isInstalling = isBusy && !isUninstallOp;
  const isUninstalling = isBusy && isUninstallOp;
  const startedAtMs = installStartedAt[providerId] || 0;

  useEffect(() => {
    setBinaryPath(savedCfg?.binary_path || "");
    setEnvDraft({ ...(savedCfg?.env || {}) });
    setTestResult(null);
    const hasCustomAdv = Boolean(
      savedCfg?.binary_path?.trim() ||
        Object.entries(savedCfg?.env || {}).some(
          ([k, v]) =>
            v.trim() &&
            provider?.auth_spec?.fields.some((f) => f.env_key === k && isAdvancedField(f))
        )
    );
    setAdvancedOpen(hasCustomAdv);
  }, [providerId, savedCfg, provider?.auth_spec]);

  useEffect(() => {
    if (!isBusy) {
      setElapsedSec(0);
      return;
    }
    const base = startedAtMs || Date.now();
    const tick = () => setElapsedSec(Math.max(0, Math.floor((Date.now() - base) / 1000)));
    tick();
    const timer = window.setInterval(tick, 1000);
    return () => window.clearInterval(timer);
  }, [isBusy, startedAtMs]);

  useEffect(() => {
    let cancelled = false;
    void ipc
      .getProviderInstallState(providerId)
      .then((st) => {
        if (!cancelled && st && st.status !== "idle") {
          useAppStore.setState((s) => ({
            providerInstallStates: {
              ...s.providerInstallStates,
              [providerId]: st,
            },
          }));
        }
      })
      .catch(() => {
        // ignore
      });
    return () => {
      cancelled = true;
    };
  }, [providerId]);

  if (!provider) return null;

  const installSpec = provider.install_spec;
  const authSpec = provider.auth_spec;
  const statusMeta = resolveStatusKey(provider);
  const pill = { cls: statusMeta.cls, label: t(statusMeta.key) };

  const primaryFields = (authSpec?.fields || []).filter((f) => !isAdvancedField(f));
  const advancedFields = (authSpec?.fields || []).filter((f) => isAdvancedField(f));

  const hasAdvancedSection = Boolean(
    advancedFields.length > 0 ||
      authSpec?.supports_custom_binary ||
      (provider.installed && installSpec?.command_hint)
  );
  const hasAdvancedValues = Boolean(
    binaryPath.trim() || advancedFields.some((f) => (envDraft[f.env_key] || "").trim())
  );
  const showInstallPanel = Boolean(
    installSpec &&
      installSpec.strategy !== "none" &&
      (!provider.installed || (installState && installState.status !== "idle"))
  );
  const hasPrimaryAuth = Boolean(
    authSpec && (authSpec.supports_oauth_login || primaryFields.length > 0)
  );

  const buildCleanedConfig = () => {
    const cleanEnv: Record<string, string> = {};
    for (const [k, v] of Object.entries(envDraft)) {
      const kt = k.trim();
      const vt = v.trim();
      if (kt && vt) cleanEnv[kt] = vt;
    }
    return {
      binary_path: binaryPath.trim(),
      env: cleanEnv,
    };
  };

  const handleSave = async (silent = false) => {
    setSaving(true);
    try {
      await ipc.saveProviderConfig(provider.id, buildCleanedConfig());
      await refreshProviders();
      if (!silent) {
        toast(t("settings:providerSetup.savedToast", { name: provider.label }));
      }
      return true;
    } catch (e) {
      toast((e as Error).message);
      return false;
    } finally {
      setSaving(false);
    }
  };

  const handleInstall = async () => {
    try {
      const st = await ipc.installProvider(provider.id);
      useAppStore.setState((s) => ({
        providerInstallStates: {
          ...s.providerInstallStates,
          [provider.id]: st,
        },
        providerInstallStartedAt: {
          ...s.providerInstallStartedAt,
          [provider.id]: s.providerInstallStartedAt[provider.id] || Date.now(),
        },
      }));
      toast(t("settings:providerSetup.installStartedToast", { name: provider.label }));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleUninstall = () => {
    openModal({
      type: "confirm",
      title: t("settings:providerSetup.uninstallConfirmTitle"),
      message: t("settings:providerSetup.uninstallConfirmMsg", { name: provider.label }),
      danger: true,
      confirmLabel: t("settings:providerSetup.uninstallBtn"),
      onConfirm: async () => {
        try {
          const st = await ipc.uninstallProvider(provider.id);
          setTestResult(null);
          useAppStore.setState((s) => ({
            providerInstallStates: {
              ...s.providerInstallStates,
              [provider.id]: st,
            },
            providerInstallStartedAt: {
              ...s.providerInstallStartedAt,
              [provider.id]: s.providerInstallStartedAt[provider.id] || Date.now(),
            },
          }));
          toast(t("settings:providerSetup.uninstallStartedToast", { name: provider.label }));
        } catch (e) {
          toast((e as Error).message);
        }
      },
    });
  };

  const handleLaunchLogin = async () => {
    await handleSave(true);
    try {
      await ipc.launchProviderLogin(provider.id);
      toast(t("settings:providerSetup.oauthLaunchedToast"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleOpenDocs = async () => {
    try {
      await ipc.openProviderDocs(provider.id);
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleCopyCommand = async (cmd: string) => {
    const ok = await copyTextToClipboard(cmd);
    toast(ok ? t("settings:providerSetup.copiedCmd") : cmd);
  };

  const handleTest = async () => {
    setTesting(true);
    setTestResult(null);
    try {
      const ok = await handleSave(true);
      if (!ok) return;
      const res = await ipc.testProvider(provider.id);
      setTestResult(res);
      await refreshProviders();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setTesting(false);
    }
  };

  const updateEnvField = (envKey: string, nextVal: string) => {
    setEnvDraft((prev) => ({
      ...prev,
      [envKey]: nextVal,
    }));
  };

  return (
    <Modal
      title={`${provider.default_emoji} ${provider.label}`}
      subtitle={provider.description}
      onClose={() => {
        if (useAppStore.getState().activeModal) return;
        onClose();
      }}
      footer={
        <>
          <button
            type="button"
            className="btn btn-footer-left"
            disabled={saving || testing || isBusy}
            onClick={() => void handleTest()}
          >
            {testing ? t("settings:providerSetup.testingBtn") : t("settings:providerSetup.testBtn")}
          </button>
          <button type="button" className="btn" onClick={onClose}>
            {t("common:actions.close")}
          </button>
          {(hasPrimaryAuth || hasAdvancedSection) && (
            <button
              type="button"
              className="btn btn-primary"
              disabled={saving}
              onClick={async () => {
                const ok = await handleSave(false);
                if (ok) onClose();
              }}
            >
              {t("common:actions.save")}
            </button>
          )}
        </>
      }
    >
      {/* Compact Hero Status Card */}
      <div className={`ps-hero-card is-${pill.cls}`}>
        <div className="ps-hero-top">
          <div className="ps-hero-badges">
            <span className={`badge ${pill.cls}`}>{pill.label}</span>
            {provider.managed_install && (
              <span className="ps-managed-tag">{t("settings:providers.managedBadge")}</span>
            )}
            {provider.installed && provider.auth_detail && (
              <span className="ps-hero-auth-note">
                {provider.auth_status === "ready"
                  ? t("settings:providerSetup.statusReadyHint", { detail: provider.auth_detail })
                  : t("settings:providerSetup.statusNeedsAuthHint", {
                      detail: provider.auth_detail,
                    })}
              </span>
            )}
          </div>
          <div className="ps-hero-actions">
            {provider.installed && installSpec?.strategy === "npm_managed" && (
              <button
                type="button"
                className="btn btn-sm"
                disabled={isBusy}
                onClick={() => void handleInstall()}
              >
                {isInstalling
                  ? t("settings:providerSetup.installingBtn")
                  : t("settings:providerSetup.reinstallBtn")}
              </button>
            )}
            {provider.managed_install && installSpec?.strategy === "npm_managed" && (
              <button
                type="button"
                className="btn btn-sm btn-danger-ghost"
                disabled={isBusy}
                onClick={handleUninstall}
              >
                {isUninstalling
                  ? t("settings:providerSetup.uninstallingBtn")
                  : t("settings:providerSetup.uninstallBtn")}
              </button>
            )}
            {installSpec?.docs_url && (
              <button
                type="button"
                className="ps-doc-link"
                onClick={() => void handleOpenDocs()}
              >
                {t("settings:providerSetup.openDocsBtn")} ↗
              </button>
            )}
          </div>
        </div>
        <div
          className="ps-hero-path"
          title={provider.resolved_path || t("settings:providers.pathNone")}
        >
          {provider.resolved_path || t("settings:providers.pathNone")}
        </div>
      </div>

      {/* Section 1: Installation */}
      {showInstallPanel && installSpec && (
        <ProviderInstallSection
          provider={provider}
          installSpec={installSpec}
          installState={installState}
          isBusy={isBusy}
          isInstalling={isInstalling}
          isUninstalling={isUninstalling}
          isUninstallOp={isUninstallOp}
          elapsedSec={elapsedSec}
          onInstall={() => void handleInstall()}
          onCopyCommand={(cmd) => void handleCopyCommand(cmd)}
          onOpenDocs={() => void handleOpenDocs()}
          onRefreshProviders={() => void refreshProviders()}
        />
      )}

      {/* Section 2: Core Authentication */}
      {hasPrimaryAuth && authSpec && (
        <div className="ps-section">
          <div className="ps-section-head">
            <span className="ps-section-title">{t("settings:providerSetup.authSection")}</span>
          </div>

          {authSpec.supports_oauth_login && (
            <div className="ps-oauth-card">
              <div className="ps-oauth-main">
                <div className="ps-oauth-title">{t("settings:providerSetup.oauthTitle")}</div>
                <div className="ps-oauth-desc">{t("settings:providerSetup.oauthDesc")}</div>
                {authSpec.login_hint && (
                  <code className="ps-oauth-cmd">{authSpec.login_hint}</code>
                )}
              </div>
              <div className="ps-oauth-actions">
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={!provider.installed || isBusy}
                  title={
                    provider.installed ? undefined : t("settings:providerSetup.oauthInstallFirst")
                  }
                  onClick={() => void handleLaunchLogin()}
                >
                  {t("settings:providerSetup.oauthLaunchBtn")}
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={isBusy}
                  onClick={() => void refreshProviders()}
                >
                  {t("settings:providers.refreshBtn")}
                </button>
              </div>
            </div>
          )}

          {primaryFields.length > 0 && (
            <div className="ps-fields-wrap">
              <div className="ps-section-hint">{t("settings:providerSetup.envHint")}</div>
              {primaryFields.map((f) => (
                <ProviderAuthFieldInput
                  key={f.env_key}
                  field={f}
                  value={envDraft[f.env_key] ?? ""}
                  onChange={(v) => updateEnvField(f.env_key, v)}
                />
              ))}
            </div>
          )}
        </div>
      )}

      {/* Section 3: Collapsible Advanced Settings */}
      {hasAdvancedSection && (
        <div className="ps-advanced-box">
          <button
            type="button"
            className="ps-advanced-toggle"
            aria-expanded={advancedOpen}
            onClick={() => setAdvancedOpen((v) => !v)}
          >
            <span className="ps-advanced-left">
              <ChevronRightIcon
                size={13}
                className={`ps-advanced-chevron ${advancedOpen ? "is-open" : ""}`}
              />
              <span className="ps-advanced-title">
                {t("settings:providerSetup.advancedToggle")}
              </span>
              {hasAdvancedValues && (
                <span className="ps-managed-tag">
                  {t("settings:providerSetup.advancedConfiguredTag")}
                </span>
              )}
            </span>
            <span className="ps-advanced-sub">{t("settings:providerSetup.advancedHint")}</span>
          </button>

          {advancedOpen && (
            <div className="ps-advanced-body">
              {advancedFields.map((f) => (
                <ProviderAuthFieldInput
                  key={f.env_key}
                  field={f}
                  value={envDraft[f.env_key] ?? ""}
                  onChange={(v) => updateEnvField(f.env_key, v)}
                />
              ))}

              {authSpec?.supports_custom_binary && (
                <div className="field">
                  <label className="field-label-text">
                    {t("settings:providerSetup.binarySection")}
                  </label>
                  <PathPickerTrigger
                    kind="file"
                    label={
                      binaryPath ||
                      t("settings:providerSetup.binaryPlaceholder", { cli: provider.cli })
                    }
                    hasValue={Boolean(binaryPath)}
                    title={binaryPath || undefined}
                    disabled={filePicker.picking}
                    onPick={async () => {
                      const picked = await filePicker.pick(
                        binaryPath || provider.resolved_path || "",
                        t("settings:providerSetup.binarySection")
                      );
                      if (picked) {
                        setBinaryPath(picked);
                      }
                    }}
                    clearTitle={t("settings:providerSetup.clearPathTip")}
                    onClear={() => setBinaryPath("")}
                  />
                  <div className="ps-section-hint">{t("settings:providerSetup.binaryHint")}</div>
                </div>
              )}

              {provider.installed && installSpec?.command_hint && (
                <div className="ps-cmd-box">
                  <span className="ps-cmd-label">{t("settings:providerSetup.manualCmdLabel")}</span>
                  <code>{installSpec.command_hint}</code>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleCopyCommand(installSpec.command_hint)}
                  >
                    {t("common:actions.copy")}
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* Connectivity Test Result Banner */}
      {testResult && (
        <div
          className={`ps-test-banner ${
            testResult.ok
              ? "is-ok"
              : testResult.installed && testResult.auth_status === "needs_auth"
                ? "is-warn"
                : "is-err"
          }`}
        >
          {testResult.ok
            ? t("settings:providerSetup.testOk", {
                version: testResult.version ? ` (${testResult.version})` : "",
              })
            : !testResult.installed
              ? t("settings:providerSetup.testNotInstalled")
              : testResult.auth_status === "needs_auth"
                ? t("settings:providerSetup.testNeedsAuth", {
                    version: testResult.version ? ` (${testResult.version})` : "",
                    detail: testResult.detail,
                  })
                : t("settings:providerSetup.testFail", {
                    detail: testResult.detail || testResult.auth_status,
                  })}
        </div>
      )}
    </Modal>
  );
};
