import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { SettingsDeviceSecuritySection } from "@/features/settings/SettingsDeviceSecuritySection";
import { SettingsGeneralSection } from "@/features/settings/SettingsGeneralSection";
import { SettingsNotificationsSection } from "@/features/settings/SettingsNotificationsSection";
import { SettingsSecretarySection } from "@/features/settings/SettingsSecretarySection";
import { remoteApi } from "@/shared/api/ipcClient";
import { FEATURE_FLAGS } from "@/shared/config/features";
import {
  ArrowUpRightIcon,
  BoltIcon,
  GlobeIcon,
  SearchIcon,
  ShieldCheckIcon,
  TasksRailIcon,
} from "@/shared/ui/Icons";

type SettingsNavId = "general" | "secretary" | "notifications" | "security";

/**
 * 05 · Minimalist Settings Shell (`248px` left sidebar + centered `780px` right editorial column).
 * Strictly pure personal & system preferences (CLI access lives in Team, Plugins/Skills live in Apps).
 */
export const PlatformSettingsView: React.FC = () => {
  const { t } = useTranslation(["settings", "common"]);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const setTab = useAppStore((s) => s.setTab);
  const openTeamCliAccess = useAppStore((s) => s.openTeamCliAccess);
  const openProjectVault = useAppStore((s) => s.openProjectVault);
  const setRemoteTunnelStatus = useAppStore((s) => s.setRemoteTunnelStatus);
  const setRemoteNodes = useAppStore((s) => s.setRemoteNodes);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);

  const [activeNav, setActiveNav] = useState<SettingsNavId>("general");
  const [query, setQuery] = useState("");
  const stageRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    void remoteApi.getGatewayStatus().then((st) => {
      if (!st) return;
      if (st.tunnel) setRemoteTunnelStatus(st.tunnel);
      if (st.nodes) setRemoteNodes(st.nodes);
    });
    void refreshLocalRuntime(false);
  }, [setRemoteTunnelStatus, setRemoteNodes, refreshLocalRuntime]);

  // Keep onboarding SpotlightTour compatibility (`localRuntime` -> secretary tab).
  useEffect(() => {
    const onTourExpand = (ev: Event) => {
      const detail = (ev as CustomEvent<string>).detail;
      if (detail === "localRuntime") {
        setActiveNav("secretary");
      } else if (detail === "providers") {
        openTeamCliAccess();
      }
    };
    window.addEventListener("one:tour-expand-settings", onTourExpand);
    return () => window.removeEventListener("one:tour-expand-settings", onTourExpand);
  }, [openTeamCliAccess]);

  const handleSelectNav = (id: SettingsNavId) => {
    setActiveNav(id);
    if (stageRef.current) {
      stageRef.current.scrollTop = 0;
    }
  };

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

  const currentVersion = appUpdateState?.current_version || "0.1.4";

  return (
    <div className="set2-shell">
      <aside className="set2-sidebar">
        <div className="set2-sidebar-head" data-tauri-drag-region>
          <h2>{t("settings:heading")}</h2>
        </div>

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
              className={`set2-nav-btn ${activeNav === item.id ? "active" : ""}`}
              onClick={() => handleSelectNav(item.id)}
            >
              <span className="set2-nav-icon">{item.icon}</span>
              <span>{item.label}</span>
            </button>
          ))}

          <div className="set2-sidebar-divider" />
          <div className="set2-nav-group-label">{t("settings:v2.shortcutsLabel")}</div>

          <button type="button" className="set2-shortcut-btn" onClick={openTeamCliAccess}>
            <span>{t("settings:v2.shortcutCli")}</span>
            <span className="set2-shortcut-meta">
              <span>{t("settings:v2.shortcutCliTag")}</span>
              <ArrowUpRightIcon size={11} />
            </span>
          </button>

          <button type="button" className="set2-shortcut-btn" onClick={() => setTab("apps")}>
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
              onClick={() => openProjectVault(null)}
            >
              <span>{t("settings:v2.shortcutKnowledge")}</span>
              <span className="set2-shortcut-meta">
                <span>{t("settings:v2.shortcutKnowledgeTag")}</span>
                <ArrowUpRightIcon size={11} />
              </span>
            </button>
          )}
        </div>

        <footer className="set2-sidebar-foot">
          <span className="apps-status-dot is-ok" aria-hidden="true" />
          <span>{t("settings:v2.versionFooter", { version: currentVersion })}</span>
        </footer>
      </aside>

      <div ref={stageRef} className="set2-stage">
        <div className="set2-stage-inner">
          {activeNav === "general" && <SettingsGeneralSection />}
          {activeNav === "secretary" && <SettingsSecretarySection />}
          {activeNav === "notifications" && <SettingsNotificationsSection />}
          {activeNav === "security" && <SettingsDeviceSecuritySection />}
        </div>
      </div>
    </div>
  );
};
