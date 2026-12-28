import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AcpAgentsModal } from "@/features/contacts/AcpAgentsModal";
import { ProviderSetupModal } from "@/features/contacts/ProviderSetupModal";
import { RefreshIcon } from "@/shared/ui/Icons";

/**
 * 03-D / 03-E · Team -> CLI Provider Access view (`features/contacts/`).
 * Owns all local CLI engine probing, one-click install/auth, and custom ACP registration
 * cleanly inside the Team domain with zero cross-feature imports from Settings.
 */
export const TeamCliAccessView: React.FC = () => {
  const { t } = useTranslation(["settings", "common"]);
  const providers = useAppStore((s) => s.providers);
  const installStates = useAppStore((s) => s.providerInstallStates);
  const setupProviderId = useAppStore((s) => s.setupProviderId);
  const openProviderSetup = useAppStore((s) => s.openProviderSetup);
  const closeProviderSetup = useAppStore((s) => s.closeProviderSetup);
  const refreshProviders = useAppStore((s) => s.refreshProviders);

  const [acpModalOpen, setAcpModalOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const stats = useMemo(() => {
    let ready = 0;
    let needsAuth = 0;
    let busy = 0;
    for (const p of providers) {
      if (installStates[p.id]?.status === "running") {
        busy += 1;
      } else if (p.installed && p.auth_status === "needs_auth") {
        needsAuth += 1;
      } else if (p.installed) {
        ready += 1;
      }
    }
    return { ready, needsAuth, busy };
  }, [providers, installStates]);

  const handleRefresh = async () => {
    if (refreshing) return;
    setRefreshing(true);
    try {
      await refreshProviders();
    } finally {
      setRefreshing(false);
    }
  };

  return (
    <div className="detail-view">
      <div className="team-cli-stage" data-tour="settings-providers">
        <header className="team-cli-header" data-tauri-drag-region>
          <div>
            <h1>{t("settings:providers.title")}</h1>
            <p>{t("settings:providers.subtitle")}</p>
          </div>
          <div className="team-cli-header-actions">
            <button type="button" className="btn btn-sm" onClick={() => setAcpModalOpen(true)}>
              + {t("settings:acp.addBtn")}
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={refreshing}
              onClick={() => void handleRefresh()}
            >
              <RefreshIcon size={13} />
              <span>{t("settings:providers.refreshBtn")}</span>
            </button>
          </div>
        </header>

        <div className="team-cli-summary-row">
          {stats.busy > 0 && (
            <span className="badge primary">
              {t("settings:providers.summaryBusy", { count: stats.busy })}
            </span>
          )}
          <span className={`badge ${stats.ready > 0 ? "ok" : ""}`}>
            {t("settings:providers.summaryReady", { count: stats.ready })}
          </span>
          {stats.needsAuth > 0 && (
            <span className="badge warn">
              {t("settings:providers.summaryNeedsAuth", { count: stats.needsAuth })}
            </span>
          )}
        </div>

        <div className="card-grid">
          {providers.map((p) => {
            const opState = installStates[p.id];
            const isBusy = opState?.status === "running";
            const isUninstalling = isBusy && opState?.action === "uninstall";
            const isAcp = p.id === "acp";
            const configurable = Boolean(isAcp || p.install_spec || p.auth_spec);
            const badgeCls = isBusy
              ? "warn"
              : !p.installed
                ? "err"
                : p.auth_status === "needs_auth"
                  ? "warn"
                  : "ok";
            const badgeLabel = isUninstalling
              ? t("settings:providerSetup.uninstallingBtn")
              : isBusy
                ? t("settings:providerSetup.installingBtn")
                : !p.installed
                  ? t("settings:providers.statusNotInstalled")
                  : p.auth_status === "needs_auth"
                    ? t("settings:providers.statusNeedsAuth")
                    : t("settings:providers.statusReady");

            const actionLabel = isAcp
              ? t("settings:providers.actionManageAcp")
              : isBusy
                ? t("settings:providers.actionViewProgress")
                : !p.installed && p.install_spec?.strategy === "npm_managed"
                  ? t("settings:providers.actionInstall")
                  : p.installed && p.auth_status === "needs_auth"
                    ? t("settings:providers.actionAuth")
                    : !p.installed && p.install_spec?.strategy === "external_guide"
                      ? t("settings:providers.actionGuide")
                      : configurable
                        ? t("settings:providers.actionConfigure")
                        : "";

            const actionPrimary =
              !isBusy &&
              ((!p.installed && p.install_spec?.strategy === "npm_managed") ||
                (p.installed && p.auth_status === "needs_auth"));

            const openCard = () => {
              if (isAcp) setAcpModalOpen(true);
              else if (configurable) openProviderSetup(p.id);
            };

            return (
              <div
                key={p.id}
                className={`item-card ${configurable ? "provider-card-interactive" : ""}`}
                role={configurable ? "button" : undefined}
                tabIndex={configurable ? 0 : undefined}
                onClick={configurable ? openCard : undefined}
                onKeyDown={
                  configurable
                    ? (e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          openCard();
                        }
                      }
                    : undefined
                }
              >
                <div className="item-card-head">
                  <span className="item-card-title">
                    {p.default_emoji} {p.label}
                  </span>
                  <span className={`badge ${badgeCls}`}>{badgeLabel}</span>
                </div>
                <div className="item-card-body">{p.description}</div>
                {isBusy && (
                  <div className="ps-card-progress">
                    <div className="ps-progress-track is-thin">
                      <div className="ps-progress-fill is-indeterminate" />
                    </div>
                  </div>
                )}
                <div className="provider-card-foot">
                  <div className="provider-card-path">
                    {p.managed_install && (
                      <span className="ps-managed-tag">{t("settings:providers.managedBadge")}</span>
                    )}
                    <span>{p.resolved_path || t("settings:providers.pathNone")}</span>
                  </div>
                  {actionLabel && (
                    <button
                      type="button"
                      className={`btn btn-sm ${actionPrimary ? "btn-primary" : ""}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        openCard();
                      }}
                    >
                      {actionLabel}
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {acpModalOpen && <AcpAgentsModal onClose={() => setAcpModalOpen(false)} />}
      {setupProviderId && (
        <ProviderSetupModal providerId={setupProviderId} onClose={closeProviderSetup} />
      )}
    </div>
  );
};
