import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { AppsMarketplaceScene } from "@/app/store/types";
import {
  MARKETPLACE_CATALOG,
  type MarketplaceItemSpec,
} from "@/features/apps/catalog";
import { ipc } from "@/shared/api/ipcClient";
import { AppBrandIcon } from "@/shared/ui/AppBrandIcon";
import { SearchIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";

export interface AppsMarketplaceViewProps {
  installedCount: number;
  onBackToInstalled: () => void;
}

/**
 * 07-C Marketplace stage (pure wide single-column by default; category & scene filters live
 * in the unified `AppsSideNav` hover flyout / dockable sidebar).
 */
export const AppsMarketplaceView: React.FC<AppsMarketplaceViewProps> = ({
  installedCount,
  onBackToInstalled,
}) => {
  const { t } = useTranslation(["apps", "common"]);
  const skills = useAppStore((s) => s.skills);
  const typeFilter = useAppStore((s) => s.appsMarketplaceType);
  const sceneFilter = useAppStore((s) => s.appsMarketplaceScene);
  const setSceneFilter = useAppStore((s) => s.setAppsMarketplaceScene);
  const query = useAppStore((s) => s.appsMarketplaceQuery);
  const setQuery = useAppStore((s) => s.setAppsMarketplaceQuery);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [installingId, setInstallingId] = useState<string | null>(null);

  const installedSkillNames = useMemo(
    () => new Set(skills.map((s) => s.name.trim().toLowerCase())),
    [skills]
  );

  const resolveCopy = (item: MarketplaceItemSpec) => {
    if (item.source === "plugin") {
      return {
        name: String(t(`apps:builtinPlugins.${item.prefix}Name` as never)),
        desc: String(t(`apps:builtinPlugins.${item.prefix}Desc` as never)),
        meta: String(t(`apps:builtinPlugins.${item.prefix}Meta` as never)),
        instructions: "",
      };
    }
    return {
      name: String(t(`apps:marketSkills.${item.prefix}Name` as never)),
      desc: String(t(`apps:marketSkills.${item.prefix}Desc` as never)),
      meta: String(t(`apps:marketSkills.${item.prefix}Meta` as never)),
      instructions: String(t(`apps:marketSkills.${item.prefix}Instructions` as never)),
    };
  };

  const filteredItems = useMemo(() => {
    const q = query.trim().toLowerCase();
    return MARKETPLACE_CATALOG.filter((item) => {
      if (typeFilter === "plugins" && item.kind !== "plugin") return false;
      if (typeFilter === "skills" && item.kind !== "skill") return false;
      if (sceneFilter !== "all" && item.scene !== sceneFilter) return false;
      if (!q) return true;
      const copy = resolveCopy(item);
      return (
        copy.name.toLowerCase().includes(q) ||
        copy.desc.toLowerCase().includes(q) ||
        copy.meta.toLowerCase().includes(q)
      );
    });
  }, [typeFilter, sceneFilter, query, t]);

  const handleInstall = async (item: MarketplaceItemSpec) => {
    const copy = resolveCopy(item);
    if (item.kind === "plugin") {
      toast(t("apps:marketplace.pluginComingSoon", { name: copy.name }));
      return;
    }
    if (installingId) return;
    setInstallingId(item.id);
    try {
      await ipc.createSkill({
        name: copy.name,
        description: copy.desc,
        instructions: copy.instructions,
      });
      toast(t("apps:marketplace.installSkillSuccess", { name: copy.name }));
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setInstallingId(null);
    }
  };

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

  return (
    <div className="apps-mkt-stage one-view-enter">
      <header className="apps-mkt-topbar" data-tauri-drag-region>
        <div className="apps-mkt-breadcrumb">
          <span className="apps-mkt-crumb-muted">{t("apps:marketplace.breadcrumb")}</span>
          <span className="apps-mkt-crumb-sep">/</span>
          <strong className="apps-mkt-crumb-cur">{String(activeTypeLabel)}</strong>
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
              <p>{t("apps:marketplace.spotlightDesc")}</p>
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
            <span>{t("apps:marketplace.sectionHint")}</span>
          </div>

          <div className="apps-mkt-grid">
            {filteredItems.map((item) => {
              const copy = resolveCopy(item);
              const isInstalled =
                item.kind === "skill" && installedSkillNames.has(copy.name.trim().toLowerCase());
              const isBusy = installingId === item.id;
              return (
                <article key={item.id} className="apps-mkt-card">
                  <div className="apps-mkt-card-top">
                    <AppBrandIcon kind={item.glyph} size={42} />
                    <div className="apps-card-head">
                      <h4 className="apps-card-title">{copy.name}</h4>
                      <div className="apps-card-pills">
                        <span className="apps-pill-neutral">
                          {item.kind === "plugin"
                            ? t("apps:badges.plugin")
                            : t("apps:badges.skill")}
                        </span>
                        <span className={item.tagGreen ? "apps-pill-green" : "apps-pill-subtle"}>
                          {t(`apps:badges.${item.tagKey}` as never)}
                        </span>
                      </div>
                    </div>
                    <button
                      type="button"
                      className={`apps-soft-capsule ${isInstalled ? "is-installed" : ""}`}
                      disabled={isInstalled || isBusy}
                      onClick={() => void handleInstall(item)}
                    >
                      {isInstalled ? t("apps:badges.installed") : t("apps:badges.get")}
                    </button>
                  </div>
                  <p className="apps-card-desc">{copy.desc}</p>
                  <div className="apps-mkt-card-meta">{copy.meta}</div>
                </article>
              );
            })}
          </div>
        </div>
    </div>
  );
};
