import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { SettingsNavId } from "@/app/store/types";
import { FEATURE_FLAGS } from "@/shared/config/features";
import {
  ArrowUpRightIcon,
  BoltIcon,
  GlobeIcon,
  SearchIcon,
  ShieldCheckIcon,
  TasksRailIcon,
} from "@/shared/ui/Icons";

interface SettingsSideNavProps {
  onItemActivated?: () => void;
}

/**
 * Shared Settings secondary navigation (search + 4 personal/system preference sections +
 * cross-module shortcuts). Rendered identically inside both the rail hover flyout and
 * the optionally pinned Settings sidebar.
 */
export const SettingsSideNav: React.FC<SettingsSideNavProps> = ({ onItemActivated }) => {
  const { t } = useTranslation(["settings", "common"]);
  const activeTab = useAppStore((s) => s.tab);
  const activeNav = useAppStore((s) => s.settingsNav);
  const setTab = useAppStore((s) => s.setTab);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);
  const openTeamCliAccess = useAppStore((s) => s.openTeamCliAccess);
  const openProjectVault = useAppStore((s) => s.openProjectVault);

  const [query, setQuery] = useState("");

  const navItems = useMemo<Array<{ id: SettingsNavId; label: string; icon: React.ReactNode }>>(
    () => [
      { id: "general", label: t("settings:v2.navGeneral"), icon: <GlobeIcon size={15} /> },
      { id: "secretary", label: t("settings:v2.navSecretary"), icon: <BoltIcon size={14} /> },
      {
        id: "notifications",
        label: t("settings:v2.navNotifications"),
        icon: <TasksRailIcon size={15} />,
      },
      {
        id: "security",
        label: t("settings:v2.navSecurity"),
        icon: <ShieldCheckIcon size={15} />,
      },
    ],
    [t]
  );

  const visibleNavItems = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return navItems;
    return navItems.filter((item) => item.label.toLowerCase().includes(q));
  }, [navItems, query]);

  return (
    <div className="set2-nav-body">
      <div className="set2-search">
        <SearchIcon size={14} className="apps-search-ico" />
        <input
          type="text"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("settings:v2.searchPlaceholder")}
        />
      </div>

      <div className="set2-sidebar-scroll">
        <div className="set2-nav-group-label">{t("settings:v2.navGroupPrefs")}</div>
        {visibleNavItems.map((item) => (
          <button
            key={item.id}
            type="button"
            className={`set2-nav-btn ${
              activeTab === "settings" && activeNav === item.id ? "active" : ""
            }`}
            onClick={() => {
              setSettingsNav(item.id);
              onItemActivated?.();
            }}
          >
            <span className="set2-nav-icon">{item.icon}</span>
            <span>{item.label}</span>
          </button>
        ))}

        <div className="set2-sidebar-divider" />
        <div className="set2-nav-group-label">{t("settings:v2.shortcutsLabel")}</div>

        <button
          type="button"
          className="set2-shortcut-btn"
          onClick={() => {
            openTeamCliAccess();
            onItemActivated?.();
          }}
        >
          <span>{t("settings:v2.shortcutCli")}</span>
          <span className="set2-shortcut-meta">
            <span>{t("settings:v2.shortcutCliTag")}</span>
            <ArrowUpRightIcon size={11} />
          </span>
        </button>

        <button
          type="button"
          className="set2-shortcut-btn"
          onClick={() => {
            setTab("apps");
            onItemActivated?.();
          }}
        >
          <span>{t("settings:v2.shortcutApps")}</span>
          <span className="set2-shortcut-meta">
            <span>{t("settings:v2.shortcutAppsTag")}</span>
            <ArrowUpRightIcon size={11} />
          </span>
        </button>

        {FEATURE_FLAGS.VAULT_ENABLED && (
          <button
            type="button"
            className="set2-shortcut-btn"
            onClick={() => {
              openProjectVault(null);
              onItemActivated?.();
            }}
          >
            <span>{t("settings:v2.shortcutKnowledge")}</span>
            <span className="set2-shortcut-meta">
              <span>{t("settings:v2.shortcutKnowledgeTag")}</span>
              <ArrowUpRightIcon size={11} />
            </span>
          </button>
        )}
      </div>
    </div>
  );
};
