import { useEffect, useRef } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import i18n from "@/i18n";
import type {
  ProviderInfo,
  ProviderInstallSpec,
  ProviderInstallState,
} from "@/shared/types/domain";

export interface ProviderInstallSectionProps {
  provider: ProviderInfo;
  installSpec: ProviderInstallSpec;
  installState: ProviderInstallState | undefined;
  isBusy: boolean;
  isInstalling: boolean;
  isUninstalling: boolean;
  isUninstallOp: boolean;
  elapsedSec: number;
  onInstall: () => void;
  onCopyCommand: (cmd: string) => void;
  onOpenDocs: () => void;
  onRefreshProviders: () => void;
}

/**
 * Installation & uninstall log section inside ProviderSetupModal (npm-managed or external guide).
 */
export const ProviderInstallSection: React.FC<ProviderInstallSectionProps> = ({
  provider,
  installSpec,
  installState,
  isBusy,
  isInstalling,
  isUninstalling,
  isUninstallOp,
  elapsedSec,
  onInstall,
  onCopyCommand,
  onOpenDocs,
  onRefreshProviders,
}) => {
  const { t } = useTranslation(["settings", "common"]);
  const logBoxRef = useRef<HTMLPreElement>(null);

  useEffect(() => {
    const el = logBoxRef.current;
    if (el) {
      el.scrollTop = el.scrollHeight;
    }
  }, [installState?.logs.length]);

  return (
    <div className="ps-section">
      <div className="ps-section-head">
        <span className="ps-section-title">{t("settings:providerSetup.installSection")}</span>
      </div>

      {installSpec.strategy === "npm_managed" ? (
        <>
          {!provider.installed && (
            <div className="ps-install-row">
              <div className="ps-install-desc">
                {t("settings:providerSetup.installManagedHint")}
              </div>
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={isBusy}
                onClick={onInstall}
              >
                {isInstalling
                  ? t("settings:providerSetup.installingBtn")
                  : isUninstalling
                    ? t("settings:providerSetup.uninstallingBtn")
                    : t("settings:providerSetup.installBtn")}
              </button>
            </div>
          )}

          {!provider.installed && installSpec.command_hint && (
            <div className="ps-cmd-box">
              <span className="ps-cmd-label">{t("settings:providerSetup.manualCmdLabel")}</span>
              <code>{installSpec.command_hint}</code>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => onCopyCommand(installSpec.command_hint)}
              >
                {t("common:actions.copy")}
              </button>
            </div>
          )}

          {installState && installState.status !== "idle" && (
            <div className={`ps-log-panel is-${installState.status}`}>
              <div className="ps-log-head">
                <span>
                  {isUninstallOp
                    ? t("settings:providerSetup.uninstallLogTitle")
                    : t("settings:providerSetup.installLogTitle")}
                </span>
                {installState.status === "done" && (
                  <span className="badge ok">
                    {isUninstallOp
                      ? t("settings:providerSetup.uninstallDoneTag")
                      : t("settings:providers.statusReady")}
                  </span>
                )}
                {installState.status === "running" && (
                  <span className="badge warn">
                    {isUninstallOp
                      ? t("settings:providerSetup.uninstallingBtn")
                      : t("settings:providerSetup.installingBtn")}
                  </span>
                )}
                {installState.status === "error" && (
                  <span className="badge err">{t("common:status.error")}</span>
                )}
              </div>
              <div className="ps-progress-wrap">
                <div className="ps-progress-track">
                  <div
                    className={`ps-progress-fill ${
                      installState.status === "running"
                        ? "is-indeterminate"
                        : installState.status === "done"
                          ? "is-done"
                          : "is-error"
                    }`}
                  />
                </div>
                {installState.status === "running" && (
                  <div className="ps-progress-hint">
                    {isUninstallOp
                      ? t("settings:providerSetup.uninstallBgHint", { seconds: elapsedSec })
                      : t("settings:providerSetup.installBgHint", { seconds: elapsedSec })}
                  </div>
                )}
              </div>
              {installState.status === "done" && (
                <div className="ps-log-banner is-ok">
                  {isUninstallOp
                    ? t("settings:providerSetup.uninstallDoneBanner")
                    : t("settings:providerSetup.installDoneBanner")}
                </div>
              )}
              {(installState.error_code || installState.error) && (
                <div className="ps-log-banner is-err">
                  {installState.error_code &&
                  i18n.exists(`errors:${installState.error_code}`)
                    ? String(
                        i18n.t(`errors:${installState.error_code}` as never, {
                          package: installSpec.npm_package,
                          cli: provider.cli,
                          provider: provider.label,
                          detail: installState.error || "",
                        } as never)
                      )
                    : installState.error || installState.error_code}
                </div>
              )}
              {installState.logs.length > 0 && (
                <pre ref={logBoxRef} className="ps-log-pre">
                  {installState.logs.join("\n")}
                </pre>
              )}
            </div>
          )}
        </>
      ) : (
        <div className="ps-install-row">
          <div className="ps-install-desc">
            {t("settings:providerSetup.installExternalHint")}
          </div>
          <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
            {installSpec.docs_url && (
              <button
                type="button"
                className="btn btn-sm btn-primary"
                onClick={onOpenDocs}
              >
                {t("settings:providerSetup.openDocsBtn")} ↗
              </button>
            )}
            <button type="button" className="btn btn-sm" onClick={onRefreshProviders}>
              {t("settings:providers.refreshBtn")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
};
