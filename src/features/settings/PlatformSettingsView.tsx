import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { applyLocale } from "@/i18n";
import { ipc } from "@/shared/api/ipcClient";
import { AcpAgentsModal } from "@/features/settings/AcpAgentsModal";
import { AppUpdateHeaderCard } from "@/features/settings/AppUpdateHeaderCard";
import { LocalRuntimeCard } from "@/features/settings/LocalRuntimeCard";
import { ProviderSetupModal } from "@/features/settings/ProviderSetupModal";
import { StorageMaintenanceCard } from "@/features/settings/StorageMaintenanceCard";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import type { ApprovalPolicy } from "@/shared/types/domain";
import { CollapsibleCard } from "@/shared/ui/CollapsibleCard";
import { FolderIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";

type SettingsSectionKey =
  | "appearance"
  | "defaults"
  | "localRuntime"
  | "providers"
  | "storage"
  | "migration";

const ALL_SECTION_KEYS: readonly SettingsSectionKey[] = [
  "appearance",
  "defaults",
  "localRuntime",
  "providers",
  "storage",
  "migration",
];

const SETTINGS_COLLAPSED_STORAGE_KEY = "one_settings_collapsed_v1";

const DEFAULT_COLLAPSED_SECTIONS: Record<SettingsSectionKey, boolean> = {
  appearance: false,
  defaults: false,
  localRuntime: true,
  providers: false,
  storage: false,
  migration: true,
};

function loadCollapsedSections(): Record<SettingsSectionKey, boolean> {
  try {
    const raw = localStorage.getItem(SETTINGS_COLLAPSED_STORAGE_KEY);
    if (!raw) return { ...DEFAULT_COLLAPSED_SECTIONS };
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      const next = { ...DEFAULT_COLLAPSED_SECTIONS };
      for (const key of ALL_SECTION_KEYS) {
        if (typeof parsed[key] === "boolean") {
          next[key] = parsed[key] as boolean;
        }
      }
      return next;
    }
  } catch {
    // ignore storage errors
  }
  return { ...DEFAULT_COLLAPSED_SECTIONS };
}

function saveCollapsedSections(map: Record<SettingsSectionKey, boolean>): void {
  try {
    localStorage.setItem(SETTINGS_COLLAPSED_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // ignore storage errors
  }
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
  const bootstrap = useAppStore((s) => s.bootstrap);
  const toast = useAppStore((s) => s.toast);

  const [locale, setLocale] = useState(settings.locale || "zh-CN");
  const [autoRelay, setAutoRelay] = useState(settings.default_auto_relay);
  const [maxHops, setMaxHops] = useState(settings.default_max_hops > 0 ? String(settings.default_max_hops) : "");
  const [docCiteTtl, setDocCiteTtl] = useState(
    String(settings.doc_citation_ttl_minutes ?? 30)
  );
  const [workAutonomy, setWorkAutonomy] = useState<ApprovalPolicy>(
    settings.work_autonomy_policy || "gate_start_and_deliver"
  );
  const [saving, setSaving] = useState(false);
  const [migrating, setMigrating] = useState(false);
  const [acpModalOpen, setAcpModalOpen] = useState(false);
  const [collapsedMap, setCollapsedMap] = useState<Record<SettingsSectionKey, boolean>>(
    loadCollapsedSections
  );

  const { pick } = useFolderPicker();

  const toggleSection = (key: SettingsSectionKey) => {
    setCollapsedMap((prev) => {
      const next = { ...prev, [key]: !prev[key] };
      saveCollapsedSections(next);
      return next;
    });
  };

  const allCollapsed = ALL_SECTION_KEYS.every((k) => collapsedMap[k]);
  const handleToggleAllSections = () => {
    const target = !allCollapsed;
    const next = { ...DEFAULT_COLLAPSED_SECTIONS };
    for (const k of ALL_SECTION_KEYS) {
      next[k] = target;
    }
    saveCollapsedSections(next);
    setCollapsedMap(next);
  };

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

  useEffect(() => {
    const onTourExpand = (ev: Event) => {
      const section = (ev as CustomEvent<SettingsSectionKey>).detail;
      if (!section || !ALL_SECTION_KEYS.includes(section)) return;
      setCollapsedMap((prev) => {
        if (!prev[section]) return prev;
        const next = { ...prev, [section]: false };
        saveCollapsedSections(next);
        return next;
      });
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

  const handleSave = async () => {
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

  return (
    <div className="detail-view">
      <div className="detail-shell">
        <AppUpdateHeaderCard
          title={t("settings:heading")}
          subtitle={t("settings:subtitle")}
          actions={
            <>
              <button
                type="button"
                className="btn"
                onClick={handleToggleAllSections}
              >
                {allCollapsed ? t("settings:expandAllBtn") : t("settings:collapseAllBtn")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={saving}
                onClick={() => void handleSave()}
              >
                {t("settings:saveBtn")}
              </button>
            </>
          }
        />

        <CollapsibleCard
          title={t("settings:appearance.title")}
          collapsed={collapsedMap.appearance}
          onToggle={() => toggleSection("appearance")}
          summary={
            <span className="badge">
              {locale === "en-US" ? t("settings:appearance.localeEn") : t("settings:appearance.localeZh")}
            </span>
          }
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
        </CollapsibleCard>

        <CollapsibleCard
          title={t("settings:defaults.title")}
          collapsed={collapsedMap.defaults}
          onToggle={() => toggleSection("defaults")}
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
        </CollapsibleCard>

        <LocalRuntimeCard
          collapsed={collapsedMap.localRuntime}
          onToggle={() => toggleSection("localRuntime")}
        />

        <CollapsibleCard
          title={t("settings:providers.title")}
          subtitle={t("settings:providers.subtitle")}
          dataTour="settings-providers"
          collapsed={collapsedMap.providers}
          onToggle={() => toggleSection("providers")}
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
        </CollapsibleCard>

        <StorageMaintenanceCard
          collapsed={collapsedMap.storage}
          onToggle={() => toggleSection("storage")}
        />

        <CollapsibleCard
          title={t("settings:migration.title")}
          collapsed={collapsedMap.migration}
          onToggle={() => toggleSection("migration")}
          summary={
            <span className="badge">{t("settings:migration.summaryTag")}</span>
          }
        >
          <div style={{ fontSize: 13, color: "var(--text-sub)", marginBottom: 12 }}>
            {t("settings:migration.desc")}
          </div>
          <button
            type="button"
            className="btn"
            disabled={migrating}
            onClick={() => void handleImportLegacy()}
          >
            <FolderIcon size={15} />
            <span>{migrating ? t("settings:migration.importing") : t("settings:migration.importBtn")}</span>
          </button>
        </CollapsibleCard>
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
