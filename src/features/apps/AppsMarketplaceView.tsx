import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  MARKETPLACE_CATALOG,
  type AppWorkflowScene,
  type MarketplaceItemSpec,
} from "@/features/apps/catalog";
import { ipc } from "@/shared/api/ipcClient";
import { AppBrandIcon } from "@/shared/ui/AppBrandIcon";
import { SearchIcon } from "@/shared/ui/Icons";

type MarketplaceTypeFilter = "featured" | "plugins" | "skills";

export interface AppsMarketplaceViewProps {
  installedCount: number;
  onBackToInstalled: () => void;
}

/**
 * 07-C Marketplace stage: 248px category & workflow sidebar + borderless 2-column extension grid.
 * Single matte-obsidian primary CTA in spotlight banner; soft tactile Get/Installed pills per card.
 */
export const AppsMarketplaceView: React.FC<AppsMarketplaceViewProps> = ({
  installedCount,
  onBackToInstalled,
}) => {
  const { t } = useTranslation(["apps", "common"]);
  const skills = useAppStore((s) => s.skills);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [typeFilter, setTypeFilter] = useState<MarketplaceTypeFilter>("featured");
  const [sceneFilter, setSceneFilter] = useState<AppWorkflowScene>("all");
  const [query, setQuery] = useState("");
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

  const pluginTotal = MARKETPLACE_CATALOG.filter((i) => i.kind === "plugin").length;
  const skillTotal = MARKETPLACE_CATALOG.filter((i) => i.kind === "skill").length;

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

  const typeRows: Array<{ id: MarketplaceTypeFilter; label: string; count: number }> = [
    { id: "featured", label: t("apps:marketplace.types.featured"), count: MARKETPLACE_CATALOG.length },
    { id: "plugins", label: t("apps:marketplace.types.plugins"), count: pluginTotal },
    { id: "skills", label: t("apps:marketplace.types.skills"), count: skillTotal },
  ];

  const sceneRows: Array<{ id: AppWorkflowScene; label: string }> = [
    { id: "all", label: t("apps:marketplace.scenes.all") },
    { id: "designVideo", label: t("apps:marketplace.scenes.designVideo") },
    { id: "engineering", label: t("apps:marketplace.scenes.engineering") },
    { id: "knowledge", label: t("apps:marketplace.scenes.knowledge") },
    { id: "data", label: t("apps:marketplace.scenes.data") },
    { id: "marketing", label: t("apps:marketplace.scenes.marketing") },
  ];

  const activeBreadcrumb =
    typeRows.find((r) => r.id === typeFilter)?.label || t("apps:marketplace.types.featured");

  return (
    <div className="apps-marketplace-shell">
      <aside className="apps-mkt-sidebar">
        <div className="apps-mkt-sidebar-head" data-tauri-drag-region>
          <h2>{t("apps:marketplace.title")}</h2>
        </div>

        <div className="apps-mkt-search">
          <SearchIcon size={14} className="apps-search-ico" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("apps:marketplace.searchPlaceholder")}
          />
        </div>

        <div className="apps-mkt-scroll">
          <div className="apps-mkt-group-label">{t("apps:marketplace.browseByType")}</div>
          {typeRows.map((row) => (
            <button
              key={row.id}
              type="button"
              className={`apps-mkt-nav-row ${typeFilter === row.id ? "active" : ""}`}
              onClick={() => setTypeFilter(row.id)}
            >
              <span>{row.label}</span>
              <span className="apps-mkt-nav-count">{row.count}</span>
            </button>
          ))}

          <div className="apps-mkt-divider" />

          <div className="apps-mkt-group-label">{t("apps:marketplace.browseByScene")}</div>
          {sceneRows.map((row) => (
            <button
              key={row.id}
              type="button"
              className={`apps-mkt-nav-row ${sceneFilter === row.id ? "active" : ""}`}
              onClick={() => setSceneFilter(row.id)}
            >
              <span>{row.label}</span>
            </button>
          ))}
        </div>

        <footer className="apps-mkt-sidebar-foot">{t("apps:marketplace.footerHint")}</footer>
      </aside>

      <div className="apps-mkt-stage">
        <header className="apps-mkt-topbar" data-tauri-drag-region>
          <div className="apps-mkt-breadcrumb">
            <span className="apps-mkt-crumb-muted">{t("apps:marketplace.breadcrumb")}</span>
            <span className="apps-mkt-crumb-sep">/</span>
            <strong className="apps-mkt-crumb-cur">{activeBreadcrumb}</strong>
          </div>
          <button type="button" className="btn btn-sm" onClick={onBackToInstalled}>
            {t("apps:marketplace.backToInstalled", { count: installedCount })}
          </button>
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
    </div>
  );
};
