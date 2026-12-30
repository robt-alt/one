import { useCallback, useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { StorageReport } from "@/shared/types/domain";
import { SettingsSubpageShell } from "@/features/settings/SettingsSubpageShell";
import { formatFileSize, formatFullDateTime } from "@/shared/utils/formatters";

interface StorageMaintenanceCardProps {
  collapsed?: boolean;
  onToggle?: () => void;
  onBack?: () => void;
}

const CATEGORY_COLORS: Record<string, string> = {
  database: "#1456f0",
  uploads: "#7c5cff",
  models: "#10a37f",
  managed_clis: "#f59e0b",
  logs_cache: "#64748b",
};

const RETENTION_PRESETS = [7, 14, 30] as const;
const STORAGE_REPORT_CACHE_TTL_MS = 60_000;
let cachedStorageReport: StorageReport | null = null;
let cachedStorageReportAt = 0;
let storageReportInFlight: Promise<StorageReport> | null = null;

export function getCachedStorageReport(): StorageReport | null {
  return cachedStorageReport;
}

function displayBytes(bytes?: number): string {
  return formatFileSize(bytes) || "0 B";
}

/**
 * Settings card for disk usage breakdown, one-click safe cleanup, and daily background schedule.
 * Strictly honors the zero-data-loss contract: only prunes expired logs, unreferenced orphan
 * uploads (past 24h grace), interrupted temp files, and SQLite WAL/free-page bloat.
 */
export const StorageMaintenanceCard: React.FC<StorageMaintenanceCardProps> = ({
  collapsed = false,
  onBack,
}) => {
  const { t } = useTranslation(["settings", "common"]);
  const settings = useAppStore((s) => s.settings);
  const maintenanceState = useAppStore((s) => s.maintenanceState);
  const toast = useAppStore((s) => s.toast);

  const [report, setReport] = useState<StorageReport | null>(() => cachedStorageReport);
  const [scanning, setScanning] = useState(false);
  const [savingSchedule, setSavingSchedule] = useState(false);

  const isRunning = maintenanceState?.status === "running";

  const loadReport = useCallback(
    async (force = false) => {
      if (
        !force &&
        cachedStorageReport &&
        Date.now() - cachedStorageReportAt < STORAGE_REPORT_CACHE_TTL_MS
      ) {
        setReport(cachedStorageReport);
        return;
      }
      setScanning(true);
      try {
        const req =
          !force && storageReportInFlight
            ? storageReportInFlight
            : (storageReportInFlight = ipc.getStorageReport().finally(() => {
                storageReportInFlight = null;
              }));
        const next = await req;
        cachedStorageReport = next;
        cachedStorageReportAt = Date.now();
        setReport(next);
      } catch (e) {
        toast((e as Error).message);
      } finally {
        setScanning(false);
      }
    },
    [toast]
  );

  // Only auto-scan when section is expanded and cache is absent/stale (avoids full disk walk on every Settings click).
  useEffect(() => {
    if (collapsed) return;
    void loadReport(false);
  }, [collapsed, loadReport]);

  // Auto-refresh storage breakdown once a manual or scheduled cleanup finishes.
  useEffect(() => {
    if (maintenanceState?.status === "done") {
      cachedStorageReportAt = 0;
      if (!collapsed) {
        void loadReport(true);
      }
    }
  }, [maintenanceState?.status, maintenanceState?.report?.finished_at, collapsed, loadReport]);

  const handleRunCleanup = async () => {
    try {
      await ipc.runCleanup();
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleToggleAutoCleanup = async (enabled: boolean) => {
    setSavingSchedule(true);
    try {
      await ipc.updateSettings({ auto_cleanup_enabled: enabled });
      toast(t("settings:storage.scheduleSaved"));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingSchedule(false);
    }
  };

  const handleRetentionChange = async (days: number) => {
    setSavingSchedule(true);
    try {
      await ipc.updateSettings({ log_retention_days: days });
      toast(t("settings:storage.scheduleSaved"));
      void loadReport(true);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingSchedule(false);
    }
  };

  const totalBytes = report?.total_bytes ?? 0;
  const reclaimableBytes = report?.reclaimable_bytes ?? 0;
  const lastCleanupAt = settings.last_cleanup_at || report?.last_cleanup_at || 0;
  const autoEnabled = settings.auto_cleanup_enabled ?? report?.auto_cleanup_enabled ?? true;
  const retentionDays = settings.log_retention_days || report?.log_retention_days || 7;

  const progressPct =
    isRunning && maintenanceState && maintenanceState.total_rules > 0
      ? Math.min(99, Math.round((maintenanceState.completed_rules / maintenanceState.total_rules) * 100))
      : 0;

  const activeRuleLabel = maintenanceState?.current_rule
    ? String(
        t(`settings:storage.rules.${maintenanceState.current_rule}.label` as never, {
          defaultValue: maintenanceState.current_rule,
        } as never)
      )
    : "";

  const headerSummary = isRunning ? (
    <span className="badge primary">
      {t("settings:storage.cleaningBtn")} {progressPct}%
    </span>
  ) : report ? (
    <>
      <span className="badge">{displayBytes(totalBytes)}</span>
      <span className={`badge ${reclaimableBytes > 0 ? "warn" : "ok"}`}>
        {reclaimableBytes > 0
          ? t("settings:storage.summaryReclaimable", { size: displayBytes(reclaimableBytes) })
          : t("settings:storage.nothingToClean")}
      </span>
    </>
  ) : null;

  const headerActions = (
    <>
      <button
        type="button"
        className="btn btn-sm"
        disabled={scanning || isRunning}
        onClick={() => void loadReport(true)}
      >
        {scanning ? t("settings:storage.scanningBtn") : t("settings:storage.rescanBtn")}
      </button>
      <button
        type="button"
        className="btn btn-sm btn-primary"
        disabled={isRunning}
        onClick={() => void handleRunCleanup()}
      >
        {isRunning ? t("settings:storage.cleaningBtn") : t("settings:storage.cleanNowBtn")}
      </button>
    </>
  );

  const bodyContent = (
    <>

      {/* Live cleanup progress strip */}
      {isRunning && maintenanceState && (
        <div className="sm-progress-banner">
          <div className="sm-progress-top">
            <span className="sm-progress-label">
              {activeRuleLabel
                ? t("settings:storage.runningRule", {
                    rule: activeRuleLabel,
                    done: maintenanceState.completed_rules,
                    total: maintenanceState.total_rules,
                  })
                : t("settings:storage.cleaningBtn")}
            </span>
            <span className="sm-progress-pct">{progressPct}%</span>
          </div>
          <div className="ps-progress-track is-thin">
            <div
              className="ps-progress-fill"
              style={{ width: `${Math.max(8, progressPct)}%` }}
            />
          </div>
        </div>
      )}

      {/* Total footprint & reclaimable summary */}
      <div className="sm-summary-row">
        <div className="sm-metric">
          <span className="sm-metric-label">{t("settings:storage.totalUsed")}</span>
          <span className="sm-metric-val">
            {report ? displayBytes(totalBytes) : t("common:status.loading")}
          </span>
        </div>
        <div className="sm-metric">
          <span className="sm-metric-label">{t("settings:storage.reclaimable")}</span>
          <span className={`sm-metric-val ${reclaimableBytes > 0 ? "is-reclaimable" : "is-clean"}`}>
            {report
              ? reclaimableBytes > 0
                ? displayBytes(reclaimableBytes)
                : t("settings:storage.nothingToClean")
              : "—"}
          </span>
        </div>
        <div className="sm-metric sm-metric-right">
          <span className="sm-metric-label">{t("settings:storage.lastCleanupLabel")}</span>
          <span className="sm-metric-time">
            {lastCleanupAt > 0
              ? formatFullDateTime(lastCleanupAt)
              : t("settings:storage.neverCleaned")}
          </span>
        </div>
      </div>

      {/* Proportional stacked storage bar */}
      {report && (
        <>
          <div className="sm-stack-bar" role="img" aria-label={t("settings:storage.totalUsed")}>
            {report.categories.map((cat) => {
              if (totalBytes <= 0 || cat.bytes <= 0) return null;
              const pct = Math.max(1.2, (cat.bytes / totalBytes) * 100);
              return (
                <div
                  key={cat.key}
                  className="sm-stack-seg"
                  style={{
                    width: `${pct}%`,
                    background: CATEGORY_COLORS[cat.key] || "#94a3b8",
                  }}
                  title={`${t(`settings:storage.categories.${cat.key}` as never, { defaultValue: cat.key } as never)}: ${displayBytes(cat.bytes)}`}
                />
              );
            })}
          </div>

          <div className="sm-cat-grid">
            {report.categories.map((cat) => (
              <div key={cat.key} className="sm-cat-chip">
                <span
                  className="sm-cat-dot"
                  style={{ background: CATEGORY_COLORS[cat.key] || "#94a3b8" }}
                  aria-hidden="true"
                />
                <div className="sm-cat-meta">
                  <span className="sm-cat-name">
                    {String(
                      t(`settings:storage.categories.${cat.key}` as never, {
                        defaultValue: cat.key,
                      } as never)
                    )}
                  </span>
                  <span className="sm-cat-size">{displayBytes(cat.bytes)}</span>
                </div>
              </div>
            ))}
          </div>

          {/* Pluggable cleanup rules breakdown */}
          <div className="sm-rules-box">
            <div className="sm-rules-head">
              <span>{t("settings:storage.rulesTitle")}</span>
              <span className="sm-safety-pill">{t("settings:storage.safetyBadge")}</span>
            </div>
            <div className="sm-rules-list">
              {report.rules.map((rule) => {
                const hasWork = rule.reclaimable_bytes > 0 || rule.item_count > 0;
                return (
                  <div key={rule.rule_id} className="sm-rule-row">
                    <div className="sm-rule-info">
                      <div className="sm-rule-title">
                        {String(
                          t(`settings:storage.rules.${rule.rule_id}.label` as never, {
                            defaultValue: rule.rule_id,
                          } as never)
                        )}
                      </div>
                      <div className="sm-rule-desc">
                        {String(
                          t(`settings:storage.rules.${rule.rule_id}.desc` as never, {
                            defaultValue: "",
                          } as never)
                        )}
                      </div>
                    </div>
                    <div className={`sm-rule-stat ${hasWork ? "has-work" : ""}`}>
                      {hasWork
                        ? t("settings:storage.ruleEstimate", {
                            size: displayBytes(rule.reclaimable_bytes),
                            count: rule.item_count,
                          })
                        : t("settings:storage.ruleClean")}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        </>
      )}

      {/* Auto-cleanup schedule & retention controls */}
      <div className="sm-schedule-row">
        <label className="inline-check sm-auto-toggle">
          <input
            type="checkbox"
            checked={autoEnabled}
            disabled={savingSchedule}
            onChange={(e) => void handleToggleAutoCleanup(e.target.checked)}
          />
          <span>{t("settings:storage.autoCleanupCheck")}</span>
        </label>

        <div className="sm-retention-group">
          <span className="sm-retention-label">{t("settings:storage.retentionLabel")}</span>
          <div className="sm-retention-pills">
            {RETENTION_PRESETS.map((days) => (
              <button
                key={days}
                type="button"
                disabled={savingSchedule}
                className={`pspace-cat-pill ${retentionDays === days ? "active" : ""}`}
                onClick={() => void handleRetentionChange(days)}
              >
                {t("settings:storage.retentionDays", { days })}
              </button>
            ))}
          </div>
        </div>
      </div>
    </>
  );

  if (onBack) {
    return (
      <SettingsSubpageShell
        title={t("settings:storage.title")}
        subtitle={t("settings:storage.subtitle")}
        summary={headerSummary}
        actions={headerActions}
        onBack={onBack}
      >
        {bodyContent}
      </SettingsSubpageShell>
    );
  }

  return (
    <div className="set2-card">
      <div className="set2-row">
        <div className="set2-row-copy">
          <div className="set2-title-inline">
            <strong>{t("settings:storage.title")}</strong>
            {isRunning ? (
              <span className="set2-state-pill primary">
                {t("settings:storage.cleaningBtn")} {progressPct}%
              </span>
            ) : report ? (
              <>
                <span className="set2-state-pill">{displayBytes(totalBytes)}</span>
                <span className={`set2-state-pill ${reclaimableBytes > 0 ? "warn" : "ok"}`}>
                  {reclaimableBytes > 0
                    ? t("settings:storage.summaryReclaimable", {
                        size: displayBytes(reclaimableBytes),
                      })
                    : t("settings:storage.nothingToClean")}
                </span>
              </>
            ) : null}
          </div>
          <span>{t("settings:storage.subtitle")}</span>
        </div>
        <div className="set2-inline-actions">{headerActions}</div>
      </div>

      <div className="set2-divider" />

      <div className="set2-storage-body">{bodyContent}</div>
    </div>
  );
};
