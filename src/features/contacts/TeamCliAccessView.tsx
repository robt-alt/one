import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { AcpAgentsModal } from "@/features/contacts/AcpAgentsModal";
import { LocalModelsModal } from "@/features/contacts/LocalModelsModal";
import { ProviderSetupModal } from "@/features/contacts/ProviderSetupModal";
import { ipc } from "@/shared/api/ipcClient";
import { PlusIcon } from "@/shared/ui/Icons";
import { isDownloadActive } from "@/shared/ui/RuntimeProgressBar";

const LOCAL_PROVIDER_IDS = new Set(["builtin", "ollama"]);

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

function friendlyProviderDesc(
  id: string,
  fallbackDesc: string,
  t: (key: string) => string
): string {
  const key = id.toLowerCase();
  if (key.includes("claude")) return t("contacts:team.cliDescClaude");
  if (key.includes("codex") || key.includes("openai")) return t("contacts:team.cliDescCodex");
  if (key.includes("agy") || key.includes("antigravity")) return t("contacts:team.cliDescAgy");
  if (key.includes("qoder")) return t("contacts:team.cliDescQoder");
  if (key.includes("gemini")) return t("contacts:team.cliDescGemini");
  if (key.includes("deepseek")) return t("contacts:team.cliDescDeepseek");
  if (key === "acp") return t("contacts:team.cliDescAcp");
  if (key === "ollama") return t("contacts:team.cliDescOllama");
  const clean = (fallbackDesc || "").trim();
  if (!clean || /^([A-Za-z]:\\|\/|~\/)/.test(clean)) {
    return t("contacts:team.cliDescGeneric");
  }
  return clean;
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
  const settings = useAppStore((s) => s.settings);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const installStates = useAppStore((s) => s.providerInstallStates);
  const setupProviderId = useAppStore((s) => s.setupProviderId);
  const localModelsModalTab = useAppStore((s) => s.localModelsModalTab);
  const defaultAdminId = useAppStore((s) => s.settings.default_admin_agent_id);

  const openProviderSetup = useAppStore((s) => s.openProviderSetup);
  const closeProviderSetup = useAppStore((s) => s.closeProviderSetup);
  const openTeamLocalModels = useAppStore((s) => s.openTeamLocalModels);
  const closeTeamLocalModels = useAppStore((s) => s.closeTeamLocalModels);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const setTab = useAppStore((s) => s.setTab);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);
  const toast = useAppStore((s) => s.toast);

  const [acpModalOpen, setAcpModalOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    void refreshLocalRuntime(false);
  }, [refreshLocalRuntime]);

  const installedProviders = useMemo(
    () =>
      providers
        .filter(
          (p) =>
            !LOCAL_PROVIDER_IDS.has(p.id) &&
            (p.installed || installStates[p.id]?.status === "running")
        )
        .sort((a, b) => {
          const rank = (p: typeof a) =>
            p.auth_status === "needs_auth" ? 1 : p.available ? 0 : 2;
          return rank(a) - rank(b);
        }),
    [providers, installStates]
  );

  const discoverableProviders = useMemo(
    () =>
      providers.filter((p) => {
        if (p.id === "builtin") return false;
        if (p.id === "ollama") return true;
        return !p.installed && installStates[p.id]?.status !== "running";
      }),
    [providers, installStates]
  );

  const installedGgufModels = useMemo(
    () => (localRuntime?.models || []).filter((m) => m.installed),
    [localRuntime?.models]
  );

  const activeLocalModelLabel = useMemo(() => {
    if (settings.default_admin_provider === "ollama" && settings.default_admin_model) {
      return `Ollama · ${settings.default_admin_model}`;
    }
    const list = localRuntime?.models || [];
    const active =
      list.find(
        (m) =>
          m.installed &&
          (m.id === settings.default_admin_model ||
            m.id === localRuntime?.active_model_id ||
            m.is_active)
      ) || installedGgufModels[0];
    return active?.label || localRuntime?.active_model_id || "";
  }, [
    settings.default_admin_provider,
    settings.default_admin_model,
    localRuntime?.models,
    localRuntime?.active_model_id,
    installedGgufModels,
  ]);

  const isBgDownloading = isDownloadActive(downloadState);
  const bgDlPercent = isBgDownloading
    ? Math.max(0, Math.min(100, Math.round(downloadState?.percent || 0)))
    : 0;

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
      await Promise.all([refreshProviders(), refreshLocalRuntime(true)]);
    } finally {
      setRefreshing(false);
    }
  };

  return (
    <div className="tm-stage one-view-enter">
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
            {t("contacts:team.scanLocalCliBtn")}
          </button>
          <button
            type="button"
            className="tm-hdr-btn is-primary"
            onClick={() => setAcpModalOpen(true)}
          >
            {t("contacts:team.addCliBtn")}
          </button>
        </div>
      </header>

      <div className="tm-scroll">
        <div className="tm-inner">
          {/* Section 1: Cloud & Coding CLI Table */}
          <section
            className="tm-section"
            data-tour={installedProviders.length > 0 ? "settings-providers" : undefined}
          >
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
                  {t("contacts:team.addCliBtn")}
                </button>
              </div>
            ) : (
              <div className="tm-table-card is-scroll-card">
                <div className="tm-table-head is-cli">
                  <span>{t("contacts:team.colCliEngine")}</span>
                  <span>{t("contacts:team.colCliStatus")}</span>
                  <span>{t("contacts:team.colCliAuth")}</span>
                  <span>{t("contacts:team.colCliBoundAgents")}</span>
                  <span className="is-right">{t("contacts:team.colActions")}</span>
                </div>

                <div className="tm-table-body is-cli-scroll">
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
                          <p>{friendlyProviderDesc(p.id, p.description, (k) => String(t(k as never)))}</p>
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
                            : isNeedsAuth
                              ? t("contacts:team.cliAuthExpiredSub")
                              : t("contacts:team.cliAuthReadySub")}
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
                                    color: ag.avatar_color || "#3366cc",
                                    backgroundColor: `${ag.avatar_color || "#3366cc"}18`,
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
                              ? t("contacts:team.cliManageCustomBtn")
                              : t("contacts:team.configBtn")}
                        </button>
                      </div>
                    </div>
                  );
                })}
                </div>
              </div>
            )}
          </section>

          {/* Section 2: Local Small Model & Routing */}
          <section className="tm-section" data-tour="settings-local-runtime">
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.cliLocalModelHeading")}</h3>
                <span className="tm-section-count">
                  {installedGgufModels.length > 0
                    ? t("contacts:team.cliLocalInstalledCount", {
                        count: installedGgufModels.length,
                      })
                    : "0"}
                </span>
              </div>
              <span className="tm-section-desc">{t("contacts:team.cliLocalModelHint")}</span>
            </div>

            <div className="tm-local-router-shell">
              <div className="tm-chief-banner is-local-router">
                <div className="tm-chief-banner-left">
                  <span
                    className="tm-cli-mono is-router"
                    style={{ backgroundColor: "#17191c", color: "#fff" }}
                  >
                    {t("contacts:team.cliLocalBadgeMark")}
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
                            ? t("contacts:team.cliLocalRunning")
                            : localRuntime?.engine_installed
                              ? t("contacts:team.cliLocalReady")
                              : t("contacts:team.cliLocalStandby")}
                        </span>
                      </span>
                    </div>
                    <p>
                      {activeLocalModelLabel
                        ? t("contacts:team.cliLocalActiveDesc", { model: activeLocalModelLabel })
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
                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    onClick={() => openTeamLocalModels("gguf")}
                  >
                    {t("contacts:team.cliManageModelsBtn")}
                  </button>
                </div>
              </div>

              {isBgDownloading && downloadState && (
                <div className="tm-local-dl-strip">
                  <div className="tm-local-dl-strip-top">
                    <span className="tm-local-dl-label">
                      {downloadState.message ||
                        t("settings:localRuntime.summaryDownloading", { percent: bgDlPercent })}
                    </span>
                    <div className="tm-local-dl-meta">
                      <span>{bgDlPercent}%</span>
                      <button
                        type="button"
                        className="tm-local-refresh-link"
                        onClick={() => {
                          void ipc.cancelLocalDownload().catch((e) => toast((e as Error).message));
                        }}
                      >
                        {t("common:actions.cancel")}
                      </button>
                    </div>
                  </div>
                  <div className="tm-local-progress-track" aria-hidden="true">
                    <div className="tm-local-progress-fill" style={{ width: `${bgDlPercent}%` }} />
                  </div>
                </div>
              )}
            </div>
          </section>

          {/* Section 3: Discoverable CLI & Generic ACP */}
          <section
            className="tm-section"
            data-tour={installedProviders.length === 0 ? "settings-providers" : undefined}
          >
            <div className="tm-section-head">
              <div className="tm-section-head-left">
                <h3>{t("contacts:team.cliDiscoverHeading")}</h3>
                <span className="tm-section-desc">{t("contacts:team.cliDiscoverHint")}</span>
              </div>
            </div>

            <div className="tm-squad-grid">
              {discoverableProviders.map((p) => {
                const mono = providerMonogram(p.id, p.label);
                const isOllama = p.id === "ollama";
                const ollamaOnline = Boolean(isOllama && localRuntime?.ollama?.running);
                const ollamaCount = localRuntime?.ollama?.models.length || 0;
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
                          <span className={`tm-soft-badge ${ollamaOnline ? "is-green" : ""}`}>
                            {isOllama
                              ? ollamaOnline
                                ? t("contacts:team.cliOllamaRunningBadge")
                                : t("contacts:team.localModalOfflineShort")
                              : t("settings:providers.statusNotInstalled")}
                          </span>
                        </div>
                        <p>
                          {isOllama && ollamaOnline
                            ? t("contacts:team.cliOllamaDetectedDesc", { count: ollamaCount })
                            : friendlyProviderDesc(p.id, p.description, (k) => String(t(k as never)))}
                        </p>
                      </div>
                    </div>

                    <div className="tm-discover-foot">
                      <span className="tm-squad-time">
                        {isOllama
                          ? t("contacts:team.cliOllamaFootSub")
                          : p.install_spec?.strategy === "npm_managed"
                            ? t("contacts:team.cliOneClickReadySub")
                            : t("contacts:team.cliGuideReadySub")}
                      </span>
                      <button
                        type="button"
                        className="tm-link-btn"
                        onClick={() =>
                          isOllama
                            ? openTeamLocalModels("ollama")
                            : p.id === "acp"
                              ? setAcpModalOpen(true)
                              : openProviderSetup(p.id)
                        }
                      >
                        {isOllama
                          ? t("contacts:team.cliManageOllamaLink")
                          : t("contacts:team.cliConnectNowLink")}{" "}
                        ›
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
      {localModelsModalTab !== null && (
        <LocalModelsModal initialTab={localModelsModalTab} onClose={closeTeamLocalModels} />
      )}
    </div>
  );
};
