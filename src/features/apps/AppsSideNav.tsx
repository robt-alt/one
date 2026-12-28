import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { AppsMarketplaceType } from "@/app/store/types";
import { BUILTIN_INSTALLED_PLUGINS, MARKETPLACE_CATALOG } from "@/features/apps/catalog";
import { SearchIcon } from "@/shared/ui/Icons";

interface AppsSideNavProps {
  onItemActivated?: () => void;
}

/**
 * Shared secondary navigation for `07 · Apps` (Installed Hub + Marketplace categories & scenes).
 * Rendered inside both the rail hover flyout (`DesktopRailFlyout`) and the pinned sidebar (`AppsHubView`)
 * so both states stay 100% single-source and consistent with `SettingsSideNav`.
 */
export const AppsSideNav: React.FC<AppsSideNavProps> = ({ onItemActivated }) => {
  const { t } = useTranslation(["apps", "common"]);
  const tab = useAppStore((s) => s.tab);
  const skills = useAppStore((s) => s.skills);
  const appsMode = useAppStore((s) => s.appsMode);
  const typeFilter = useAppStore((s) => s.appsMarketplaceType);
  const query = useAppStore((s) => s.appsMarketplaceQuery);

  const setTab = useAppStore((s) => s.setTab);
  const setAppsMode = useAppStore((s) => s.setAppsMode);
  const setAppsMarketplaceType = useAppStore((s) => s.setAppsMarketplaceType);
  const setAppsMarketplaceQuery = useAppStore((s) => s.setAppsMarketplaceQuery);

  const totalInstalled = BUILTIN_INSTALLED_PLUGINS.length + skills.length;
  const pluginTotal = MARKETPLACE_CATALOG.filter((i) => i.kind === "plugin").length;
  const skillTotal = MARKETPLACE_CATALOG.filter((i) => i.kind === "skill").length;

  const isInstalledActive = tab === "apps" && appsMode === "installed";
  const isMarketplaceActive = tab === "apps" && appsMode === "marketplace";

  const typeRows: Array<{ id: AppsMarketplaceType; label: string; count: number }> = [
    { id: "featured", label: t("apps:marketplace.types.featured"), count: MARKETPLACE_CATALOG.length },
    { id: "plugins", label: t("apps:marketplace.types.plugins"), count: pluginTotal },
    { id: "skills", label: t("apps:marketplace.types.skills"), count: skillTotal },
  ];

  return (
    <div className="apps-sidenav-body">
      <div className="apps-mkt-search">
        <SearchIcon size={14} className="apps-search-ico" />
        <input
          type="text"
          value={query}
          onChange={(e) => {
            const val = e.target.value;
            setAppsMarketplaceQuery(val);
            if (val.trim() && (tab !== "apps" || appsMode !== "marketplace")) {
              setTab("apps");
              setAppsMode("marketplace");
            }
          }}
          placeholder={t("apps:marketplace.searchPlaceholder")}
        />
      </div>

      <div className="apps-mkt-scroll">
        <button
          type="button"
          className={`apps-mkt-nav-row ${isInstalledActive ? "active" : ""}`}
          onClick={() => {
            setTab("apps");
            setAppsMode("installed");
            onItemActivated?.();
          }}
        >
          <span>{t("common:shell.appsAllExtensions")}</span>
          <span className="apps-mkt-nav-count">{totalInstalled}</span>
        </button>

        <div className="apps-mkt-divider" />

        <div className="apps-mkt-group-label">{t("apps:marketplace.browseByType")}</div>
        {typeRows.map((row) => (
          <button
            key={row.id}
            type="button"
            className={`apps-mkt-nav-row ${isMarketplaceActive && typeFilter === row.id ? "active" : ""}`}
            onClick={() => {
              setAppsMarketplaceType(row.id);
              onItemActivated?.();
            }}
          >
            <span>{row.label}</span>
            <span className="apps-mkt-nav-count">{row.count}</span>
          </button>
        ))}
      </div>
    </div>
  );
};
