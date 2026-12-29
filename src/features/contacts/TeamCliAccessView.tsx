import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AcpAgentsModal } from "@/features/contacts/AcpAgentsModal";
import { ProviderSetupModal } from "@/features/contacts/ProviderSetupModal";
import { PlusIcon, RefreshIcon } from "@/shared/ui/Icons";

function providerMonogram(id: string, label: string): { code: string; bg: string; color: string } {
  const key = id.toLowerCase();
  if (key.includes("claude")) return { code: "CC", bg: "#18181b", color: "#ffffff" };
  if (key.includes("codex") || key.includes("openai"))
    return { code: "CX", bg: "#f1f4f8", color: "#1f2937" };
  if (key.includes("agy") || key.includes("antigravity"))
    return { code: "AG", bg: "#eef4ff", color: "#3366cc" };
  if (key.includes("qoder")) return { code: "QD", bg: "#fef3c7", color: "#b45309" };
  if (key.includes("gemini")) return { code: "GM", bg: "#eef4ff", color: "#3366cc" };
  if (key.includes("ollama")) return { code: "OL", bg: "#f1f4f8", color: "#18181b" };
  const clean = label.replace(/[^a-zA-Z0-9\u4e00-\u9fa5]/g, "");
  return {
    code: (clean.slice(0, 2) || id.slice(0, 2)).toUpperCase(),
    bg: "#f3f4f6",
    color: "#374151",
  };
}

/**
 * 03-D / 03-E · Team -> CLI Access (`CLI 接入`, 1:1 aligned with Penpot `03-D-cli-access.png`).
 * Displays installed CLI providers in a clean 5-column table with bound agents, local small-model
 * routing banner, and discoverable / custom ACP bottom cards.
 */
export const TeamCliAccessView: React.FC = () => {
  const { t } = useTranslation(["settings", "contacts", "common"]);
  const providers = useAppStore((s) => s.providers);
  const agents = useAppStore((s) => s.agents);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const installStates = useAppStore((s) => s.providerInstallStates);
  const setupProviderId = useAppStore((s) => s.setupProviderId);
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);

  const openProviderSetup = useAppStore((s) => s.openProviderSetup);
  const closeProviderSetup = useAppStore((s) => s.closeProviderSetup);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const setTab = useAppStore((s) => s.setTab);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);

  const [acpModalOpen, setAcpModalOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const installedProviders = useMemo(
    () =>
      providers
        .filter((p) => p.installed || installStates[p.id]?.status === "running")
        .sort((a, b) => {
          const rank = (p: typeof a) =>
            p.auth_status === "needs_auth" ? 1 : p.available ? 0 : 2;
          return rank(a) - rank(b);
        }),
    [providers, installStates]
  );

  const discoverableProviders = useMemo(
    () => providers.filter((p) => !p.installed && installStates[p.id]?.status !== "running"),
    [providers, installStates]
  );

  const readyCount = useMemo(
    () => providers.filter((p) => p.installed && p.auth_status !== "needs_auth").length,
    [providers]
  );

  const needsAuthList = useMemo(
    () => providers.filter((p) => p.installed && p.auth_status === "needs_auth"),
    [providers]
  );

  const agentsByProvider = useMemo(() => {
    const map = new Map<string, typeof agents>();
    for (const ag of agents) {
      const list = map.get(ag.provider) || [];
      list.push(ag);
      map.set(ag.provider, list);
    }
    return map;
  }, [agents]);

  const primaryProviderId = useMemo(
    () => agents.find((a) => a.id === defaultAdminId)?.provider || installedProviders[0]?.id || "",
    [agents, defaultAdminId, installedProviders]
  );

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
    <div className="tm-stage one-view-enter" data-tour="settings-providers">
      <header className="tm-page-header" data-tauri-drag-region>
        <div className="tm-page-header-left">
          <h1>{t("contacts:subNav.cli")}</h1>
          <span className="tm-topbar-sub">
            {t("contacts:team.cliReadySummary", {
              ready: readyCount,
              total: providers.length,
            })}
          </span>
          {needsAuthList.length > 0 && (
            <span className="tm-cli-warn-summary">
              <span className="tm-status-dot is-warn" aria-hidden="true" />
              <span>
                {t("contacts:team.cliNeedsReauthSummary", {
                  name: needsAuthList[0].label,
                })}
              </span>
            </span>
          )}
        </div>

        <div className="tm-page-header-right">
          <button
            type="button"
            className="tm-hdr-btn"
            disabled={refreshing}
            onClick={() => void handleRefresh()}
          >
            <RefreshIcon size={13} />
            <span>{t("contacts:team.scanLocalCliBtn")}</span>
          </button>
          <button
            type="button"
            className="tm-hdr-btn is-primary"
            onClick={() => setAcpModalOpen(true)}
          >
            + {t("contacts:team.addCliBtn")}
          </button>
        </div>
      </header>

      <div className="tm-scroll">
        <div className="tm-inner">
          {/* Section 1: Cloud & Coding CLI Table */}
          <section className="tm-section">
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.cliCloudHeading")}</h3>
                <span className="tm-section-count">{installedProviders.length}</span>
              </div>
              <span className="tm-section-desc">{t("contacts:team.cliCloudHint")}</span>
            </div>

            {installedProviders.length === 0 ? (
              <div className="tm-empty-card is-compact">
                <p>{t("contacts:team.cliNoneInstalledHint")}</p>
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => setAcpModalOpen(true)}
                >
                  + {t("contacts:team.addCliBtn")}
                </button>
              </div>
            ) : (
              <div className="tm-table-card">
                <div className="tm-table-head is-cli">
                  <span>{t("contacts:team.colCliEngine")}</span>
                  <span>{t("contacts:team.colCliStatus")}</span>
                  <span>{t("contacts:team.colCliAuth")}</span>
                  <span>{t("contacts:team.colCliBoundAgents")}</span>
                  <span className="is-right">{t("contacts:team.colActions")}</span>
                </div>

                {installedProviders.map((p) => {
                  const mono = providerMonogram(p.id, p.label);
                  const opState = installStates[p.id];
                  const isBusy = opState?.status === "running";
                  const isNeedsAuth = !isBusy && p.auth_status === "needs_auth";
                  const isAcp = p.id === "acp";
                  const bound = agentsByProvider.get(p.id) || [];
                  const isPrimary = p.id === primaryProviderId;

                  const openConfig = () => {
                    if (isAcp) setAcpModalOpen(true);
                    else openProviderSetup(p.id);
                  };

                  return (
                    <div
                      key={p.id}
                      className={`tm-table-row is-cli ${isNeedsAuth ? "is-row-warn" : ""}`}
                    >
                      <div className="tm-row-identity" onClick={openConfig}>
                        <span
                          className="tm-cli-mono"
                          style={{ backgroundColor: mono.bg, color: mono.color }}
                        >
                          {mono.code}
                        </span>
                        <div className="tm-row-identity-copy">
                          <div className="tm-row-name-line">
                            <strong>{p.label}</strong>
                            {isPrimary && (
                              <span className="tm-soft-badge is-blue">
                                {t("contacts:team.defaultPrimaryBadge")}
                              </span>
                            )}
                            {p.managed_install && (
                              <span className="tm-soft-badge">
                                {t("settings:providers.managedBadge")}
                              </span>
                            )}
                          </div>
                          <p>{p.resolved_path || p.description}</p>
                        </div>
                      </div>

                      <div className="tm-row-cell">
                        <span className={`tm-share-live ${isNeedsAuth ? "is-warn-text" : ""}`}>
                          <span
                            className={`tm-status-dot ${
                              isBusy || isNeedsAuth ? "is-warn" : "is-ok"
                            }`}
                            aria-hidden="true"
                          />
                          <span>
                            {isBusy
                              ? t("settings:providerSetup.installingBtn")
                              : isNeedsAuth
                                ? t("contacts:team.cliNeedsRelogin")
                                : t("contacts:team.notifConnectedTag")}
                          </span>
                        </span>
                        <span>
                          {isNeedsAuth
                            ? t("contacts:team.cliNeedsReloginSub")
                            : t("contacts:team.cliHealthySub")}
                        </span>
                      </div>

                      <div className="tm-row-cell">
                        <strong>
                          {isNeedsAuth
                            ? t("contacts:team.cliAuthExpired")
                            : t("contacts:team.cliAuthReady")}
                        </strong>
                        <span>
                          {isNeedsAuth && bound.length > 0
                            ? t("contacts:team.cliAuthImpactsAgents", { count: bound.length })
                            : p.description}
                        </span>
                      </div>

                      <div className="tm-cli-agents-cell">
                        {bound.length === 0 ? (
                          <span className="tm-muted-inline">—</span>
                        ) : (
                          <>
                            {bound.slice(0, 2).map((ag) => (
                              <span key={ag.id} className="tm-member-pill">
                                <span
                                  className="tm-mini-square"
                                  style={{
                                    color: ag.avatar_color || "#2563eb",
                                    backgroundColor: `${ag.avatar_color || "#2563eb"}18`,
                                  }}
                                >
                                  {ag.name.slice(0, 1)}
                                </span>
                                <span>{ag.name}</span>
                              </span>
                            ))}
                            {bound.length > 2 && (
                              <span className="tm-soft-badge">+{bound.length - 2}</span>
                            )}
                          </>
                        )}
                      </div>

                      <div className="tm-row-actions">
                        <button
                          type="button"
                          className={`btn btn-sm ${isNeedsAuth ? "btn-primary" : ""}`}
                          onClick={openConfig}
                        >
                          {isNeedsAuth
                            ? t("contacts:team.cliReauthBtn")
                            : isAcp
                              ? t("settings:providers.actionManageAcp")
                              : t("contacts:team.configBtn")}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>

          {/* Section 2: Local Small Model & Routing */}
          <section className="tm-section">
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.cliLocalModelHeading")}</h3>
                <span className="tm-section-count">1</span>
              </div>
              <span className="tm-section-desc">{t("contacts:team.cliLocalModelHint")}</span>
            </div>

            <div className="tm-chief-banner is-local-router">
              <div className="tm-chief-banner-left">
                <span className="tm-cli-mono is-router" style={{ backgroundColor: "#17191c", color: "#fff" }}>
                  3B
                </span>
                <div className="tm-chief-copy">
                  <div className="tm-chief-title-row">
                    <h2>{t("contacts:team.cliLocalRouterTitle")}</h2>
                    <span className="tm-soft-badge is-green">
                      {t("contacts:team.cliZeroTokenBadge")}
                    </span>
                    <span className="tm-chief-engine">
                      <span
                        className={`tm-status-dot ${
                          localRuntime?.engine_running ? "is-ok" : "is-muted"
                        }`}
                        aria-hidden="true"
                      />
                      <span>
                        {localRuntime?.engine_running
                          ? t("contacts:team.cliLocalRunning")
                          : t("contacts:team.cliLocalStandby")}
                      </span>
                    </span>
                  </div>
                  <p>
                    {localRuntime?.active_model_id
                      ? `${localRuntime.active_model_id} · ${t("contacts:team.cliLocalRouterDesc")}`
                      : t("contacts:team.cliLocalRouterDesc")}
                  </p>
                </div>
              </div>

              <div className="tm-chief-banner-acts">
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setTab("settings");
                    setSettingsNav("secretary");
                  }}
                >
                  {t("contacts:team.cliRoutePolicyBtn")}
                </button>
              </div>
            </div>
          </section>

          {/* Section 3: Discoverable CLI & Generic ACP */}
          <section className="tm-section">
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.cliDiscoverHeading")}</h3>
                <span className="tm-section-desc">{t("contacts:team.cliDiscoverHint")}</span>
              </div>
            </div>

            <div className="tm-squad-grid">
              {discoverableProviders.map((p) => {
                const mono = providerMonogram(p.id, p.label);
                return (
                  <article key={p.id} className="tm-discover-card">
                    <div className="tm-discover-top">
                      <span
                        className="tm-cli-mono is-sm"
                        style={{ backgroundColor: mono.bg, color: mono.color }}
                      >
                        {mono.code}
                      </span>
                      <div className="tm-row-identity-copy">
                        <div className="tm-row-name-line">
                          <strong>{p.label}</strong>
                          <span className="tm-soft-badge">
                            {t("settings:providers.statusNotInstalled")}
                          </span>
                        </div>
                        <p>{p.description}</p>
                      </div>
                    </div>

                    <div className="tm-discover-foot">
                      <span className="tm-squad-time">
                        {p.install_spec?.strategy === "npm_managed"
                          ? t("contacts:team.cliOneClickReadySub")
                          : t("contacts:team.cliGuideReadySub")}
                      </span>
                      <button
                        type="button"
                        className="tm-link-btn"
                        onClick={() =>
                          p.id === "acp" ? setAcpModalOpen(true) : openProviderSetup(p.id)
                        }
                      >
                        {t("contacts:team.cliConnectNowLink")} ›
                      </button>
                    </div>
                  </article>
                );
              })}

              <button
                type="button"
                className="tm-dashed-card is-compact"
                onClick={() => setAcpModalOpen(true)}
              >
                <span className="tm-dashed-ico">
                  <PlusIcon size={15} />
                </span>
                <strong>{t("contacts:team.cliAddAnyAcpTitle")}</strong>
                <span>{t("contacts:team.cliAddAnyAcpDesc")}</span>
              </button>
            </div>
          </section>
        </div>
      </div>

      {acpModalOpen && <AcpAgentsModal onClose={() => setAcpModalOpen(false)} />}
      {setupProviderId && (
        <ProviderSetupModal providerId={setupProviderId} onClose={closeProviderSetup} />
      )}
    </div>
  );
};
