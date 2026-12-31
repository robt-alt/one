import { useCallback, useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { AppsMarketplaceScene } from "@/app/store/types";
import { ipc } from "@/shared/api/ipcClient";
import type {
  DependencyResolutionPlan,
  MarketplaceCatalogItemView,
  MarketplaceCatalogView,
  PluginUpgradeImpactReport,
} from "@/shared/types/domain";
import { AppBrandIcon, type AppBrandGlyphKind } from "@/shared/ui/AppBrandIcon";
import { SearchIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";

export interface AppsMarketplaceViewProps {
  installedCount: number;
  onBackToInstalled: () => void;
  onPluginsChanged?: () => void | Promise<void>;
}

const VALID_GLYPHS: ReadonlySet<AppBrandGlyphKind> = new Set([
  "premiere",
  "git",
  "figma",
  "blender",
  "penpot",
  "notion",
  "postgres",
  "gateway",
  "skillSpark",
  "skillChecklist",
]);

function resolveGlyph(raw: string, kind: string): AppBrandGlyphKind {
  if (VALID_GLYPHS.has(raw as AppBrandGlyphKind)) {
    return raw as AppBrandGlyphKind;
  }
  return kind === "skill" ? "skillSpark" : "penpot";
}

function resolveKindBadgeLabel(kind: string, t: (k: never) => string): string {
  if (kind === "skill") return String(t("apps:badges.skill" as never));
  if (kind === "composite") return "组合包";
  if (kind === "workflow") return "工作流";
  return String(t("apps:badges.plugin" as never));
}

function resolveSyncStatusBadge(view: MarketplaceCatalogView | null): {
  label: string;
  tone: "ok" | "warn" | "muted";
} {
  if (!view) return { label: "正在加载目录...", tone: "muted" };
  if (view.syncStatus === "synced") return { label: "官方索引已同步", tone: "ok" };
  if (view.syncStatus === "offline_cache") return { label: "本地离线缓存", tone: "warn" };
  return { label: "内置官方目录", tone: "muted" };
}

/**
 * 07-C Marketplace stage (`Wave 2D — Slice 2D-4`):
 * Backed by the real verified GitHub static index & SQLite offline cache (`plugins/marketplace.rs`),
 * with D26 recursive dependency preview, one-click install progress, and D27 upgrade inspection /
 * auto-rollback feedback.
 */
export const AppsMarketplaceView: React.FC<AppsMarketplaceViewProps> = ({
  installedCount,
  onBackToInstalled,
  onPluginsChanged,
}) => {
  const { t } = useTranslation(["apps", "common"]);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const typeFilter = useAppStore((s) => s.appsMarketplaceType);
  const sceneFilter = useAppStore((s) => s.appsMarketplaceScene);
  const setSceneFilter = useAppStore((s) => s.setAppsMarketplaceScene);
  const query = useAppStore((s) => s.appsMarketplaceQuery);
  const setQuery = useAppStore((s) => s.setAppsMarketplaceQuery);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [catalogView, setCatalogView] = useState<MarketplaceCatalogView | null>(null);
  const [loading, setLoading] = useState(true);
  const [syncing, setSyncing] = useState(false);

  // D26 Dependency preview & install progress state
  const [previewTarget, setPreviewTarget] = useState<MarketplaceCatalogItemView | null>(null);
  const [previewPlan, setPreviewPlan] = useState<DependencyResolutionPlan | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [installingId, setInstallingId] = useState<string | null>(null);

  // D27 Upgrade impact inspection & upgrade execution state
  const [upgradeTarget, setUpgradeTarget] = useState<MarketplaceCatalogItemView | null>(null);
  const [upgradeImpact, setUpgradeImpact] = useState<PluginUpgradeImpactReport | null>(null);
  const [upgradeLoading, setUpgradeLoading] = useState(false);
  const [upgradingId, setUpgradingId] = useState<string | null>(null);

  const loadCatalog = useCallback(async () => {
    setLoading(true);
    try {
      const view = await ipc.listMarketplaceCatalog(activeSpaceId);
      setCatalogView(view);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setLoading(false);
    }
  }, [activeSpaceId, toast]);

  useEffect(() => {
    void loadCatalog();
  }, [loadCatalog]);

  const handleSyncIndex = async () => {
    if (syncing) return;
    setSyncing(true);
    try {
      const view = await ipc.syncMarketplaceIndex(activeSpaceId);
      setCatalogView(view);
      if (view.offlineNotice) {
        toast(view.offlineNotice);
      } else {
        toast(`官方市场索引已更新（共 ${view.items.length} 项，${view.availableUpdateCount} 项可升级）`);
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSyncing(false);
    }
  };

  const handleOpenInstallPreview = async (item: MarketplaceCatalogItemView) => {
    if (installingId || previewLoading) return;
    setPreviewTarget(item);
    setPreviewPlan(null);
    setPreviewLoading(true);
    try {
      const plan = await ipc.previewMarketplaceInstall(item.pluginId, {
        version: item.latestVersion,
      });
      setPreviewPlan(plan);
    } catch (e) {
      toast((e as Error).message);
      setPreviewTarget(null);
    } finally {
      setPreviewLoading(false);
    }
  };

  const handleConfirmInstall = async () => {
    if (!previewTarget || installingId) return;
    const target = previewTarget;
    setInstallingId(target.pluginId);
    try {
      const res = await ipc.installFromMarketplace(target.pluginId, {
        spaceId: activeSpaceId,
        version: target.latestVersion,
      });
      const extraCount = Math.max(0, res.installedPlugins.length - 1);
      const reuseMsg = res.reusedPlugins.length > 0 ? `，复用 ${res.reusedPlugins.length} 项本地依赖` : "";
      const depMsg = extraCount > 0 ? `（含 ${extraCount} 项依赖补齐${reuseMsg}）` : "";
      toast(`已安装 ${target.name} v${res.rootVersion}${depMsg}`);
      setPreviewTarget(null);
      setPreviewPlan(null);
      await loadCatalog();
      await onPluginsChanged?.();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setInstallingId(null);
    }
  };

  const handleOpenUpgradeInspect = async (item: MarketplaceCatalogItemView) => {
    if (upgradingId || upgradeLoading) return;
    setUpgradeTarget(item);
    setUpgradeImpact(null);
    setUpgradeLoading(true);
    try {
      const report = await ipc.inspectMarketplaceUpgrade(item.pluginId, {
        version: item.latestVersion,
      });
      setUpgradeImpact(report);
    } catch (e) {
      toast((e as Error).message);
      setUpgradeTarget(null);
    } finally {
      setUpgradeLoading(false);
    }
  };

  const handleConfirmUpgrade = async (allowBreakingOverride = false) => {
    if (!upgradeTarget || upgradingId) return;
    const target = upgradeTarget;
    setUpgradingId(target.pluginId);
    try {
      const res = await ipc.upgradeFromMarketplace(target.pluginId, {
        spaceId: activeSpaceId,
        version: target.latestVersion,
        allowBreakingOverride,
      });
      if (res.status === "switched") {
        toast(`${target.name} 已升级至 v${target.latestVersion}`);
      } else if (res.status === "staged_pending_active_runs") {
        toast(`存在 ${res.activeRunIds.length} 条在途运行，升级已暂存并将在运行完成后切换`);
      } else if (res.status === "rolled_back") {
        toast(`升级校验失败，已自动回滚：${res.detail}`);
      } else if (res.status === "blocked_breaking_impact") {
        toast(`新版移除了下游仍在引用的输出字段，请先核对影响`);
      } else {
        toast(res.detail);
      }
      setUpgradeTarget(null);
      setUpgradeImpact(null);
      await loadCatalog();
      await onPluginsChanged?.();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setUpgradingId(null);
    }
  };

  const filteredItems = useMemo(() => {
    const items = catalogView?.items ?? [];
    const q = query.trim().toLowerCase();
    return items.filter((item) => {
      if (typeFilter === "plugins" && item.kind === "skill") return false;
      if (typeFilter === "skills" && item.kind !== "skill") return false;
      if (sceneFilter !== "all" && item.scene !== sceneFilter) return false;
      if (!q) return true;
      return (
        item.name.toLowerCase().includes(q) ||
        item.pluginId.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q) ||
        item.metaSummary.toLowerCase().includes(q) ||
        item.categories.some((c) => c.toLowerCase().includes(q))
      );
    });
  }, [catalogView, typeFilter, sceneFilter, query]);

  const sceneOptions = useMemo(
    () => [
      { value: "all", label: t("apps:marketplace.scenes.all") },
      { value: "designVideo", label: t("apps:marketplace.scenes.designVideo") },
      { value: "engineering", label: t("apps:marketplace.scenes.engineering") },
      { value: "knowledge", label: t("apps:marketplace.scenes.knowledge") },
      { value: "data", label: t("apps:marketplace.scenes.data") },
      { value: "marketing", label: t("apps:marketplace.scenes.marketing") },
    ],
    [t]
  );

  const activeTypeLabel = t(`apps:marketplace.types.${typeFilter}` as never);
  const syncBadge = resolveSyncStatusBadge(catalogView);

  return (
    <div className="apps-mkt-stage one-view-enter">
      <header className="apps-mkt-topbar" data-tauri-drag-region>
        <div className="apps-mkt-breadcrumb">
          <span className="apps-mkt-crumb-muted">{t("apps:marketplace.breadcrumb")}</span>
          <span className="apps-mkt-crumb-sep">/</span>
          <strong className="apps-mkt-crumb-cur">{String(activeTypeLabel)}</strong>
          <span className={`apps-mkt-sync-pill is-${syncBadge.tone}`}>
            {syncBadge.label}
          </span>
          {(catalogView?.availableUpdateCount ?? 0) > 0 && (
            <span className="apps-pill-warn">
              {catalogView?.availableUpdateCount} 项可升级
            </span>
          )}
        </div>
        <div className="apps-mkt-topbar-right">
          <Select
            size="sm"
            value={sceneFilter}
            onChange={(v) => setSceneFilter(v as AppsMarketplaceScene)}
            options={sceneOptions}
            style={{ width: 136, height: 30, flexShrink: 0 }}
          />
          <div className="apps-search-box">
            <SearchIcon size={14} className="apps-search-ico" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("apps:marketplace.searchPlaceholder")}
            />
          </div>
          <button
            type="button"
            className="btn btn-sm"
            disabled={syncing}
            onClick={() => void handleSyncIndex()}
          >
            {syncing ? "同步中..." : "检查更新"}
          </button>
          <button type="button" className="btn btn-sm" onClick={onBackToInstalled}>
            {t("apps:marketplace.backToInstalled", { count: installedCount })}
          </button>
        </div>
      </header>

      <div className="apps-mkt-content">
        <section className="apps-spotlight-banner">
          <div className="apps-spotlight-icons">
            <AppBrandIcon kind="figma" size={40} />
            <AppBrandIcon kind="blender" size={40} className="apps-spotlight-overlap" />
          </div>
          <div className="apps-spotlight-copy">
            <h3>{t("apps:marketplace.spotlightTitle")}</h3>
            <p>
              {catalogView?.offlineNotice
                ? catalogView.offlineNotice
                : t("apps:marketplace.spotlightDesc")}
            </p>
          </div>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => openModal({ type: "skill", existing: null })}
          >
            {t("apps:marketplace.spotlightCta")}
          </button>
        </section>

        <div className="apps-section-row">
          <h3>{t("apps:marketplace.sectionTitle")}</h3>
          <span>
            {loading
              ? "正在读取已校验官方市场索引..."
              : `已通过官方审核与摘要校验 · 共 ${filteredItems.length} 项`}
          </span>
        </div>

        <div className="apps-mkt-grid">
          {filteredItems.map((item) => {
            const isBusy =
              installingId === item.pluginId || upgradingId === item.pluginId;
            return (
              <article key={item.pluginId} className="apps-mkt-card">
                <div className="apps-mkt-card-top">
                  <AppBrandIcon kind={resolveGlyph(item.glyph, item.kind)} size={42} />
                  <div className="apps-card-head">
                    <h4 className="apps-card-title">{item.name}</h4>
                    <div className="apps-card-pills">
                      <span className="apps-pill-neutral">
                        {resolveKindBadgeLabel(item.kind, t as unknown as (k: never) => string)}
                      </span>
                      <span className={item.tagGreen ? "apps-pill-green" : "apps-pill-subtle"}>
                        v{item.latestVersion}
                      </span>
                      {item.dependencyIds.length > 0 && (
                        <span className="apps-pill-subtle">
                          含 {item.dependencyIds.length} 项依赖
                        </span>
                      )}
                    </div>
                  </div>
                  {item.hasUpdate ? (
                    <button
                      type="button"
                      className="apps-soft-capsule is-upgrade"
                      disabled={isBusy}
                      onClick={() => void handleOpenUpgradeInspect(item)}
                    >
                      {upgradingId === item.pluginId ? "升级中..." : `升级 v${item.latestVersion}`}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className={`apps-soft-capsule ${item.installed ? "is-installed" : ""}`}
                      disabled={item.installed || isBusy}
                      onClick={() => void handleOpenInstallPreview(item)}
                    >
                      {installingId === item.pluginId
                        ? "安装中..."
                        : item.installed
                          ? t("apps:badges.installed")
                          : t("apps:badges.get")}
                    </button>
                  )}
                </div>
                <p className="apps-card-desc">{item.description}</p>
                <div className="apps-mkt-card-meta">
                  {item.installed && item.installedVersion
                    ? `当前版本 v${item.installedVersion} · ${item.metaSummary}`
                    : item.metaSummary}
                </div>
              </article>
            );
          })}
        </div>
      </div>

      {/* D26 Dependency Preview & One-Click Install Modal */}
      {previewTarget && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          onClick={() => {
            if (!installingId) {
              setPreviewTarget(null);
              setPreviewPlan(null);
            }
          }}
        >
          <div className="modal-card apps-mkt-preview-modal" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <div>
                <h3>安装预览 · {previewTarget.name}</h3>
                <p className="apps-mkt-modal-sub">
                  {previewTarget.pluginId} · v{previewTarget.latestVersion} · 官方已审核
                </p>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                disabled={Boolean(installingId)}
                onClick={() => {
                  setPreviewTarget(null);
                  setPreviewPlan(null);
                }}
              >
                关闭
              </button>
            </div>

            <div className="apps-mkt-preview-body">
              {previewLoading && <p className="apps-mkt-modal-muted">正在递归解析依赖图...</p>}
              {previewPlan && (
                <>
                  {(previewPlan.bundledSkills.length > 0 ||
                    previewPlan.bundledWorkflows.length > 0) && (
                    <div className="apps-mkt-preview-group">
                      <div className="apps-mkt-preview-label">随包提供</div>
                      <ul className="apps-mkt-preview-list">
                        {previewPlan.bundledSkills.map((s) => (
                          <li key={s}>Skill · {s}</li>
                        ))}
                        {previewPlan.bundledWorkflows.map((w) => (
                          <li key={w}>工作流模板 · {w}</li>
                        ))}
                      </ul>
                    </div>
                  )}

                  {previewPlan.reusedInstalled.length > 0 && (
                    <div className="apps-mkt-preview-group">
                      <div className="apps-mkt-preview-label">复用本机兼容版本</div>
                      <ul className="apps-mkt-preview-list">
                        {previewPlan.reusedInstalled.map((dep) => (
                          <li key={dep.pluginId}>
                            <strong>{dep.pluginId}</strong> v{dep.version}（复用现有安装）
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  <div className="apps-mkt-preview-group">
                    <div className="apps-mkt-preview-label">本次将安装</div>
                    <ul className="apps-mkt-preview-list">
                      {previewPlan.toInstall.map((node) => (
                        <li key={`${node.pluginId}@${node.version}`}>
                          <strong>{node.pluginId}</strong> v{node.version}
                          {node.action === "install_root" ? "（主插件）" : "（自动补齐依赖）"}
                        </li>
                      ))}
                    </ul>
                  </div>

                  {previewPlan.missing.length > 0 && (
                    <div className="apps-mkt-preview-alert">
                      <strong>存在缺失依赖：</strong>
                      {previewPlan.missing.map((m) => m.pluginId).join("、")}
                    </div>
                  )}
                  {previewPlan.cycles.length > 0 && (
                    <div className="apps-mkt-preview-alert">
                      <strong>检测到循环依赖：</strong>
                      {previewPlan.cycles.map((c) => c.join(" → ")).join("；")}
                    </div>
                  )}
                  {previewPlan.conflicts.length > 0 && (
                    <div className="apps-mkt-preview-alert">
                      <strong>版本冲突：</strong>
                      {previewPlan.conflicts.map((c) => c.reason).join("；")}
                    </div>
                  )}
                </>
              )}
            </div>

            <div className="modal-foot">
              <button
                type="button"
                className="btn"
                disabled={Boolean(installingId)}
                onClick={() => {
                  setPreviewTarget(null);
                  setPreviewPlan(null);
                }}
              >
                取消
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={!previewPlan?.canInstall || Boolean(installingId)}
                onClick={() => void handleConfirmInstall()}
              >
                {installingId
                  ? "正在校验并安装..."
                  : previewPlan && previewPlan.toInstall.length > 1
                    ? `一键安装及补齐依赖 (${previewPlan.toInstall.length})`
                    : "确认安装"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* D27 Upgrade Impact & Safe Switch Modal */}
      {upgradeTarget && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          onClick={() => {
            if (!upgradingId) {
              setUpgradeTarget(null);
              setUpgradeImpact(null);
            }
          }}
        >
          <div className="modal-card apps-mkt-preview-modal" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <div>
                <h3>升级检查 · {upgradeTarget.name}</h3>
                <p className="apps-mkt-modal-sub">
                  v{upgradeTarget.installedVersion} → v{upgradeTarget.latestVersion}
                  （升级失败自动回滚旧版）
                </p>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                disabled={Boolean(upgradingId)}
                onClick={() => {
                  setUpgradeTarget(null);
                  setUpgradeImpact(null);
                }}
              >
                关闭
              </button>
            </div>

            <div className="apps-mkt-preview-body">
              {upgradeLoading && <p className="apps-mkt-modal-muted">正在核对依赖、权限与受影响工作流...</p>}
              {upgradeImpact && (
                <>
                  {upgradeImpact.changelog && (
                    <div className="apps-mkt-preview-group">
                      <div className="apps-mkt-preview-label">变更说明</div>
                      <p className="apps-mkt-modal-muted">{upgradeImpact.changelog}</p>
                    </div>
                  )}
                  {upgradeImpact.newHighRiskPermissions.length > 0 && (
                    <div className="apps-mkt-preview-alert">
                      <strong>新增权限：</strong>
                      {upgradeImpact.newHighRiskPermissions.join("、")}
                    </div>
                  )}
                  {upgradeImpact.breakingFieldImpacts.length > 0 && (
                    <div className="apps-mkt-preview-alert">
                      <strong>受影响的下游映射：</strong>
                      {upgradeImpact.breakingFieldImpacts
                        .map((b) => `${b.workflowName}/${b.consumerStepId} (${b.removedField})`)
                        .join("；")}
                    </div>
                  )}
                  {upgradeImpact.activeRunIds.length > 0 && (
                    <div className="apps-mkt-preview-group">
                      <div className="apps-mkt-preview-label">在途运行保护</div>
                      <p className="apps-mkt-modal-muted">
                        当前有 {upgradeImpact.activeRunIds.length} 条运行正在使用旧版本；确认后将暂存并在运行结束后自动切换。
                      </p>
                    </div>
                  )}
                </>
              )}
            </div>

            <div className="modal-foot">
              <button
                type="button"
                className="btn"
                disabled={Boolean(upgradingId)}
                onClick={() => {
                  setUpgradeTarget(null);
                  setUpgradeImpact(null);
                }}
              >
                暂不更新
              </button>
              <button
                type="button"
                className="btn btn-primary"
                disabled={
                  !upgradeImpact ||
                  Boolean(upgradingId) ||
                  upgradeImpact.breakingFieldImpacts.length > 0
                }
                onClick={() => void handleConfirmUpgrade(false)}
              >
                {upgradingId ? "正在升级..." : "确认升级"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
