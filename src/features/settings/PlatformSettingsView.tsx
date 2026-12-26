import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { applyLocale } from "@/i18n";
import { ipc, remoteApi } from "@/shared/api/ipcClient";
import { AcpAgentsModal } from "@/features/settings/AcpAgentsModal";
import { AppUpdateHeaderCard } from "@/features/settings/AppUpdateHeaderCard";
import { LocalRuntimeCard } from "@/features/settings/LocalRuntimeCard";
import { ProviderSetupModal } from "@/features/settings/ProviderSetupModal";
import { RemoteConnectionCard } from "@/features/settings/RemoteConnectionCard";
import { SettingsSubpageShell } from "@/features/settings/SettingsSubpageShell";
import {
  getCachedStorageReport,
  StorageMaintenanceCard,
} from "@/features/settings/StorageMaintenanceCard";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import type { ApprovalPolicy } from "@/shared/types/domain";
import {
  BoltIcon,
  ChatRailIcon,
  ChevronRightIcon,
  FolderIcon,
  GlobeIcon,
  MemoryLayersIcon,
  PuzzleIcon,
  QrCodeIcon,
} from "@/shared/ui/Icons";
import { isDownloadActive } from "@/shared/ui/RuntimeProgressBar";
import { Select } from "@/shared/ui/Select";
import { formatFileSize } from "@/shared/utils/formatters";

type SettingsSectionKey =
  | "remote"
  | "appearance"
  | "defaults"
  | "localRuntime"
  | "providers"
  | "storage"
  | "migration";

const ALL_SECTION_KEYS: readonly SettingsSectionKey[] = [
  "remote",
  "appearance",
  "defaults",
  "localRuntime",
  "providers",
  "storage",
  "migration",
];

interface OverviewRowItem {
  key: SettingsSectionKey;
  title: string;
  desc: string;
  icon: React.ReactNode;
  accent: "blue" | "indigo" | "emerald" | "sky" | "amber" | "teal" | "slate";
  summary?: React.ReactNode;
}

export const PlatformSettingsView: React.FC = () => {
  const { t } = useTranslation(["settings", "common", "work"]);
  const settings = useAppStore((s) => s.settings);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const providers = useAppStore((s) => s.providers);
  const installStates = useAppStore((s) => s.providerInstallStates);
  const setupProviderId = useAppStore((s) => s.setupProviderId);
  const openProviderSetup = useAppStore((s) => s.openProviderSetup);
  const closeProviderSetup = useAppStore((s) => s.closeProviderSetup);
  const refreshProviders = useAppStore((s) => s.refreshProviders);
  const localRuntime = useAppStore((s) => s.localRuntime);
  const downloadState = useAppStore((s) => s.downloadState);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);
  const maintenanceState = useAppStore((s) => s.maintenanceState);
  const transportMode = useAppStore((s) => s.transportMode);
  const connectionStatus = useAppStore((s) => s.connectionStatus);
  const remoteTunnelStatus = useAppStore((s) => s.remoteTunnelStatus);
  const setRemoteTunnelStatus = useAppStore((s) => s.setRemoteTunnelStatus);
  const remoteNodes = useAppStore((s) => s.remoteNodes);
  const setRemoteNodes = useAppStore((s) => s.setRemoteNodes);
  const activeModal = useAppStore((s) => s.activeModal);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const toast = useAppStore((s) => s.toast);

  const [activeSection, setActiveSection] = useState<SettingsSectionKey | null>(null);
  const [locale, setLocale] = useState(settings.locale || "zh-CN");
  const [autoRelay, setAutoRelay] = useState(settings.default_auto_relay);
  const [maxHops, setMaxHops] = useState(
    settings.default_max_hops > 0 ? String(settings.default_max_hops) : ""
  );
  const [docCiteTtl, setDocCiteTtl] = useState(
    String(settings.doc_citation_ttl_minutes ?? 30)
  );
  const [workAutonomy, setWorkAutonomy] = useState<ApprovalPolicy>(
    settings.work_autonomy_policy || "gate_start_and_deliver"
  );
  const [saving, setSaving] = useState(false);
  const [migrating, setMigrating] = useState(false);
  const [acpModalOpen, setAcpModalOpen] = useState(false);

  const scrollViewRef = useRef<HTMLDivElement>(null);
  const { pick } = useFolderPicker();

  const openSection = (section: SettingsSectionKey) => {
    setActiveSection(section);
    if (scrollViewRef.current) {
      scrollViewRef.current.scrollTop = 0;
    }
  };

  const backToOverview = () => {
    setActiveSection(null);
    if (scrollViewRef.current) {
      scrollViewRef.current.scrollTop = 0;
    }
  };

  // Hydrate lightweight live overview badges when entering Level-1 Settings Home.
  useEffect(() => {
    if (activeSection !== null) return;
    void remoteApi.getGatewayStatus().then((st) => {
      if (!st) return;
      if (st.tunnel) setRemoteTunnelStatus(st.tunnel);
      if (st.nodes) setRemoteNodes(st.nodes);
    });
    void refreshLocalRuntime(false);
  }, [activeSection, setRemoteTunnelStatus, setRemoteNodes, refreshLocalRuntime]);

  // Escape key returns from Level-2 subpage to Level-1 overview when no modal is active.
  useEffect(() => {
    if (!activeSection) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (activeModal || acpModalOpen || setupProviderId) return;
      e.preventDefault();
      backToOverview();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [activeSection, activeModal, acpModalOpen, setupProviderId]);

  const providerStats = useMemo(() => {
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

  useEffect(() => {
    setLocale(settings.locale || "zh-CN");
    setAutoRelay(settings.default_auto_relay);
    setMaxHops(settings.default_max_hops > 0 ? String(settings.default_max_hops) : "");
    setDocCiteTtl(String(settings.doc_citation_ttl_minutes ?? 30));
    setWorkAutonomy(settings.work_autonomy_policy || "gate_start_and_deliver");
  }, [settings]);

  // Support SpotlightTour drilling straight into a target Settings section (`providers` / `localRuntime`).
  useEffect(() => {
    const onTourExpand = (ev: Event) => {
      const section = (ev as CustomEvent<SettingsSectionKey>).detail;
      if (!section || !ALL_SECTION_KEYS.includes(section)) return;
      openSection(section);
    };
    window.addEventListener("one:tour-expand-settings", onTourExpand);
    return () => window.removeEventListener("one:tour-expand-settings", onTourExpand);
  }, []);

  const handleWorkAutonomyChange = async (nextPolicy: ApprovalPolicy) => {
    setWorkAutonomy(nextPolicy);
    try {
      await ipc.updateSettings({ work_autonomy_policy: nextPolicy });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleLocaleChange = async (nextLocale: string) => {
    setLocale(nextLocale);
    applyLocale(nextLocale);
    try {
      await ipc.updateSettings({ locale: nextLocale });
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleSaveDefaults = async () => {
    setSaving(true);
    try {
      const parsedTtl = docCiteTtl.trim() === "" ? 0 : Number(docCiteTtl);
      const safeTtl = Number.isFinite(parsedTtl)
        ? Math.max(0, Math.min(1440, Math.floor(parsedTtl)))
        : 30;
      await ipc.updateSettings({
        locale,
        default_auto_relay: autoRelay,
        default_max_hops: Math.max(0, Number(maxHops || 0)),
        doc_citation_ttl_minutes: safeTtl,
        work_autonomy_policy: workAutonomy,
      });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  };

  const handleImportLegacy = async () => {
    const picked = await pick(
      settings.default_workspace || defaultWorkspace,
      t("settings:migration.importBtn")
    );
    if (!picked) return;
    setMigrating(true);
    try {
      const report = await ipc.importLegacyData(picked);
      toast(t("settings:migration.success", { count: report.copied_files }));
      await bootstrap();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setMigrating(false);
    }
  };

  // --- Live Overview Summary Badges ---
  const isRemote = transportMode === "remote";
  const tState = remoteTunnelStatus?.state || "stopped";
  const isTunnelRunning = tState === "running";
  const isTunnelTransitioning = tState === "installing" || tState === "starting";
  const remoteBadgeClass = isRemote
    ? connectionStatus === "connected"
      ? "ok"
      : connectionStatus === "auth_required" || connectionStatus === "offline"
        ? "err"
        : "warn"
    : isTunnelRunning
      ? "ok"
      : isTunnelTransitioning
        ? "warn"
        : "";
  const remoteBadgeLabel = isRemote
    ? t(`common:remote.status.${connectionStatus}` as never, {
        defaultValue: connectionStatus,
      })
    : isTunnelRunning
      ? t("settings:remote.tunnelStateRunning")
      : isTunnelTransitioning
        ? t(
            tState === "installing"
              ? "settings:remote.tunnelStateInstalling"
              : "settings:remote.tunnelStateStarting"
          )
        : t("settings:remote.localModeBadge");
  const onlineNodeCount = remoteNodes.filter((n) => n.online).length;

  const localBusy = isDownloadActive(downloadState);
  const installedLocalModels = (localRuntime?.models || []).filter((m) => m.installed).length;

  const cachedStorage = getCachedStorageReport();
  const storageCleaning = maintenanceState?.status === "running";
  const storageSummary = storageCleaning ? (
    <span className="badge primary">{t("settings:storage.cleaningBtn")}</span>
  ) : cachedStorage ? (
    <>
      <span className="badge">{formatFileSize(cachedStorage.total_bytes) || "0 B"}</span>
      <span className={`badge ${cachedStorage.reclaimable_bytes > 0 ? "warn" : "ok"}`}>
        {cachedStorage.reclaimable_bytes > 0
          ? t("settings:storage.summaryReclaimable", {
              size: formatFileSize(cachedStorage.reclaimable_bytes) || "0 B",
            })
          : t("settings:storage.nothingToClean")}
      </span>
    </>
  ) : (
    <span className="badge">{t("settings:storage.unscannedTag")}</span>
  );

  const overviewGroups: { id: string; title: string; items: OverviewRowItem[] }[] = [
    {
      id: "connectAndCompute",
      title: t("settings:groups.connectAndCompute"),
      items: [
        {
          key: "remote",
          title: t("settings:remote.title"),
          desc: t("settings:remote.desc"),
          icon: <QrCodeIcon size={17} />,
          accent: "blue",
          summary: (
            <>
              <span className={`badge ${remoteBadgeClass}`}>{remoteBadgeLabel}</span>
              {remoteNodes.length > 0 && (
                <span className={`badge ${onlineNodeCount > 0 ? "ok" : ""}`}>
                  {t("settings:remote.nodesTitle", { count: remoteNodes.length })}
                </span>
              )}
            </>
          ),
        },
        {
          key: "providers",
          title: t("settings:providers.title"),
          desc: t("settings:providers.subtitle"),
          icon: <PuzzleIcon size={17} />,
          accent: "indigo",
          summary: (
            <>
              {providerStats.busy > 0 && (
                <span className="badge primary">
                  {t("settings:providers.summaryBusy", { count: providerStats.busy })}
                </span>
              )}
              <span className={`badge ${providerStats.ready > 0 ? "ok" : ""}`}>
                {t("settings:providers.summaryReady", { count: providerStats.ready })}
              </span>
              {providerStats.needsAuth > 0 && (
                <span className="badge warn">
                  {t("settings:providers.summaryNeedsAuth", { count: providerStats.needsAuth })}
                </span>
              )}
            </>
          ),
        },
        {
          key: "localRuntime",
          title: t("settings:localRuntime.title"),
          desc: t("settings:localRuntime.desc"),
          icon: <BoltIcon size={16} />,
          accent: "emerald",
          summary: (
            <>
              {localBusy && downloadState ? (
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
              ) : localRuntime ? (
                <span className="badge">{t("settings:localRuntime.engineMissing")}</span>
              ) : null}
              {installedLocalModels > 0 && (
                <span className="badge">
                  {t("settings:localRuntime.summaryModels", { count: installedLocalModels })}
                </span>
              )}
            </>
          ),
        },
      ],
    },
    {
      id: "preferences",
      title: t("settings:groups.preferences"),
      items: [
        {
          key: "appearance",
          title: t("settings:appearance.title"),
          desc: t("settings:appearance.desc"),
          icon: <GlobeIcon size={17} />,
          accent: "sky",
          summary: (
            <span className="badge">
              {locale === "en-US"
                ? t("settings:appearance.localeEn")
                : t("settings:appearance.localeZh")}
            </span>
          ),
        },
        {
          key: "defaults",
          title: t("settings:defaults.title"),
          desc: t("settings:defaults.desc"),
          icon: <ChatRailIcon size={17} />,
          accent: "amber",
          summary: (
            <>
              <span className={`badge ${autoRelay ? "ok" : ""}`}>
                {autoRelay
                  ? t("settings:defaults.summaryRelayOn")
                  : t("settings:defaults.summaryRelayOff")}
              </span>
              <span className="badge">
                {Number(docCiteTtl || 0) === 0
                  ? t("settings:defaults.summaryCiteNever")
                  : t("settings:defaults.summaryCiteTtl", { mins: Number(docCiteTtl || 30) })}
              </span>
              <span className="badge primary">
                {t(`work:policy.${workAutonomy}` as never)}
              </span>
            </>
          ),
        },
      ],
    },
    {
      id: "system",
      title: t("settings:groups.system"),
      items: [
        {
          key: "storage",
          title: t("settings:storage.title"),
          desc: t("settings:storage.subtitle"),
          icon: <MemoryLayersIcon size={16} />,
          accent: "teal",
          summary: storageSummary,
        },
        {
          key: "migration",
          title: t("settings:migration.title"),
          desc: t("settings:migration.desc"),
          icon: <FolderIcon size={16} />,
          accent: "slate",
          summary: <span className="badge">{t("settings:migration.summaryTag")}</span>,
        },
      ],
    },
  ];

  const renderLevelTwo = () => {
    if (activeSection === "remote") {
      return <RemoteConnectionCard onBack={backToOverview} />;
    }

    if (activeSection === "localRuntime") {
      return <LocalRuntimeCard onBack={backToOverview} />;
    }

    if (activeSection === "storage") {
      return <StorageMaintenanceCard onBack={backToOverview} />;
    }

    if (activeSection === "appearance") {
      return (
        <SettingsSubpageShell
          title={t("settings:appearance.title")}
          subtitle={t("settings:appearance.desc")}
          summary={
            <span className="badge">
              {locale === "en-US"
                ? t("settings:appearance.localeEn")
                : t("settings:appearance.localeZh")}
            </span>
          }
          onBack={backToOverview}
        >
          <div className="field" style={{ maxWidth: 280 }}>
            <label className="field-label-text">{t("settings:appearance.localeLabel")}</label>
            <Select
              value={locale}
              onChange={(v) => void handleLocaleChange(v)}
              options={[
                { value: "zh-CN", label: t("settings:appearance.localeZh") },
                { value: "en-US", label: t("settings:appearance.localeEn") },
              ]}
            />
          </div>
        </SettingsSubpageShell>
      );
    }

    if (activeSection === "defaults") {
      return (
        <SettingsSubpageShell
          title={t("settings:defaults.title")}
          subtitle={t("settings:defaults.desc")}
          summary={
            <>
              <span className={`badge ${autoRelay ? "ok" : ""}`}>
                {autoRelay
                  ? t("settings:defaults.summaryRelayOn")
                  : t("settings:defaults.summaryRelayOff")}
              </span>
              <span className="badge">
                {Number(docCiteTtl || 0) === 0
                  ? t("settings:defaults.summaryCiteNever")
                  : t("settings:defaults.summaryCiteTtl", { mins: Number(docCiteTtl || 30) })}
              </span>
              <span className="badge primary">
                {t(`work:policy.${workAutonomy}` as never)}
              </span>
            </>
          }
          actions={
            <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={saving}
              onClick={() => void handleSaveDefaults()}
            >
              {t("settings:saveBtn")}
            </button>
          }
          onBack={backToOverview}
        >
          <div className="field-row" style={{ alignItems: "end" }}>
            <div className="field">
              <label className="field-label-text">{t("settings:defaults.relayLabel")}</label>
              <label
                className="inline-check"
                style={{
                  border: "1px solid var(--border)",
                  borderRadius: 8,
                  height: 36,
                  padding: "0 11px",
                  background: "#fff",
                }}
              >
                <input
                  type="checkbox"
                  checked={autoRelay}
                  onChange={(e) => setAutoRelay(e.target.checked)}
                />
                <span>{t("settings:defaults.relayCheck")}</span>
              </label>
            </div>
            <div className="field">
              <label className="field-label-text">{t("settings:defaults.maxHopsLabel")}</label>
              <input
                type="number"
                min={0}
                max={50}
                value={maxHops}
                placeholder={t("settings:defaults.maxHopsPlaceholder")}
                onChange={(e) => setMaxHops(e.target.value)}
              />
            </div>
          </div>
          <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 8 }}>
            {t("settings:defaults.maxHopsHint")}
          </div>

          <div
            style={{
              marginTop: 16,
              paddingTop: 14,
              borderTop: "1px solid var(--border)",
            }}
          >
            <div className="field" style={{ maxWidth: 420 }}>
              <label className="field-label-text">
                {t("settings:defaults.docCitationTtlLabel")}
              </label>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <input
                  type="number"
                  min={0}
                  max={1440}
                  style={{ width: 120 }}
                  value={docCiteTtl}
                  placeholder="30"
                  onChange={(e) => setDocCiteTtl(e.target.value)}
                />
                <span style={{ fontSize: 12.5, color: "var(--text-sub)" }}>
                  {t("settings:defaults.minutesUnit")}
                </span>
                <div style={{ display: "inline-flex", gap: 5, flexWrap: "wrap" }}>
                  {[10, 30, 60, 0].map((preset) => {
                    const active = Number(docCiteTtl || 0) === preset && docCiteTtl.trim() !== "";
                    return (
                      <button
                        key={preset}
                        type="button"
                        className={`pspace-cat-pill ${active ? "active" : ""}`}
                        onClick={() => setDocCiteTtl(String(preset))}
                      >
                        {preset === 0
                          ? t("settings:defaults.ttlNever")
                          : t("settings:defaults.ttlPreset", { mins: preset })}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 6 }}>
              {t("settings:defaults.docCitationTtlHint")}
            </div>
          </div>

          <div
            style={{
              marginTop: 16,
              paddingTop: 14,
              borderTop: "1px solid var(--border)",
            }}
          >
            <div className="field" style={{ maxWidth: 480 }}>
              <label className="field-label-text">
                {t("settings:defaults.workAutonomyLabel")}
              </label>
              <Select
                value={workAutonomy}
                onChange={(v) => void handleWorkAutonomyChange(v as ApprovalPolicy)}
                options={[
                  { value: "supervised", label: t("work:policy.supervised") },
                  { value: "per_stage", label: t("work:policy.per_stage") },
                  {
                    value: "gate_start_and_deliver",
                    label: t("work:policy.gate_start_and_deliver"),
                  },
                  { value: "sandbox_auto", label: t("work:policy.sandbox_auto") },
                  { value: "full_auto", label: t("work:policy.full_auto") },
                ]}
              />
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 6 }}>
              {t(`work:policy.${workAutonomy}_desc` as never)}
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 4 }}>
              {t("settings:defaults.workAutonomyHint")}
            </div>
          </div>
        </SettingsSubpageShell>
      );
    }

    if (activeSection === "providers") {
      return (
        <SettingsSubpageShell
          title={t("settings:providers.title")}
          subtitle={t("settings:providers.subtitle")}
          dataTour="settings-providers"
          summary={
            <>
              {providerStats.busy > 0 && (
                <span className="badge primary">
                  {t("settings:providers.summaryBusy", { count: providerStats.busy })}
                </span>
              )}
              <span className={`badge ${providerStats.ready > 0 ? "ok" : ""}`}>
                {t("settings:providers.summaryReady", { count: providerStats.ready })}
              </span>
              {providerStats.needsAuth > 0 && (
                <span className="badge warn">
                  {t("settings:providers.summaryNeedsAuth", { count: providerStats.needsAuth })}
                </span>
              )}
            </>
          }
          actions={
            <>
              <button type="button" className="btn btn-sm" onClick={() => setAcpModalOpen(true)}>
                {t("settings:acp.addBtn")}
              </button>
              <button type="button" className="btn btn-sm" onClick={() => void refreshProviders()}>
                {t("settings:providers.refreshBtn")}
              </button>
            </>
          }
          onBack={backToOverview}
        >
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
        </SettingsSubpageShell>
      );
    }

    if (activeSection === "migration") {
      return (
        <SettingsSubpageShell
          title={t("settings:migration.title")}
          subtitle={t("settings:migration.desc")}
          summary={<span className="badge">{t("settings:migration.summaryTag")}</span>}
          onBack={backToOverview}
        >
          <div style={{ fontSize: 13, color: "var(--text-sub)", marginBottom: 14 }}>
            {t("settings:migration.desc")}
          </div>
          <button
            type="button"
            className="btn btn-primary"
            disabled={migrating}
            onClick={() => void handleImportLegacy()}
          >
            <FolderIcon size={15} />
            <span>
              {migrating ? t("settings:migration.importing") : t("settings:migration.importBtn")}
            </span>
          </button>
        </SettingsSubpageShell>
      );
    }

    return null;
  };

  return (
    <div ref={scrollViewRef} className="detail-view">
      <div className="detail-shell">
        {activeSection ? (
          renderLevelTwo()
        ) : (
          <>
            <AppUpdateHeaderCard
              title={t("settings:heading")}
              subtitle={t("settings:subtitle")}
            />

            <div className="settings-overview-groups">
              {overviewGroups.map((group) => (
                <section key={group.id} className="settings-overview-group">
                  <div className="settings-overview-group-title">{group.title}</div>
                  <div className="settings-overview-card">
                    {group.items.map((item) => (
                      <button
                        key={item.key}
                        type="button"
                        className="settings-overview-row"
                        onClick={() => openSection(item.key)}
                      >
                        <span
                          className={`settings-overview-icon is-${item.accent}`}
                          aria-hidden="true"
                        >
                          {item.icon}
                        </span>
                        <div className="settings-overview-center">
                          <div className="settings-overview-main">
                            <div className="settings-overview-title">{item.title}</div>
                            <div className="settings-overview-desc">{item.desc}</div>
                          </div>
                          {item.summary && (
                            <div className="settings-overview-badges">{item.summary}</div>
                          )}
                        </div>
                        <ChevronRightIcon size={15} className="settings-overview-chevron" />
                      </button>
                    ))}
                  </div>
                </section>
              ))}
            </div>
          </>
        )}
      </div>

      {acpModalOpen && <AcpAgentsModal onClose={() => setAcpModalOpen(false)} />}
      {setupProviderId && (
        <ProviderSetupModal
          providerId={setupProviderId}
          onClose={closeProviderSetup}
        />
      )}
    </div>
  );
};
