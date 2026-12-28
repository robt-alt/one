import { useEffect, useRef } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { SettingsDeviceSecuritySection } from "@/features/settings/SettingsDeviceSecuritySection";
import { SettingsGeneralSection } from "@/features/settings/SettingsGeneralSection";
import { SettingsNotificationsSection } from "@/features/settings/SettingsNotificationsSection";
import { SettingsSecretarySection } from "@/features/settings/SettingsSecretarySection";
import { SettingsSideNav } from "@/features/settings/SettingsSideNav";
import { remoteApi } from "@/shared/api/ipcClient";
import { SidebarToggleIcon } from "@/shared/ui/Icons";

/**
 * 05 · Minimalist Settings Shell (pure centered `780px` editorial column by default;
 * secondary menu pops out on rail hover and docks on the left only when explicitly pinned).
 */
export const PlatformSettingsView: React.FC = () => {
  const { t } = useTranslation(["settings", "common"]);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const activeNav = useAppStore((s) => s.settingsNav);
  const pinnedFlyoutTabs = useAppStore((s) => s.pinnedFlyoutTabs);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);
  const toggleFlyoutPinned = useAppStore((s) => s.toggleFlyoutPinned);
  const openTeamCliAccess = useAppStore((s) => s.openTeamCliAccess);
  const setRemoteTunnelStatus = useAppStore((s) => s.setRemoteTunnelStatus);
  const setRemoteNodes = useAppStore((s) => s.setRemoteNodes);
  const refreshLocalRuntime = useAppStore((s) => s.refreshLocalRuntime);

  const stageRef = useRef<HTMLDivElement>(null);
  const isSidebarPinned = pinnedFlyoutTabs.includes("settings");

  useEffect(() => {
    void remoteApi.getGatewayStatus().then((st) => {
      if (!st) return;
      if (st.tunnel) setRemoteTunnelStatus(st.tunnel);
      if (st.nodes) setRemoteNodes(st.nodes);
    });
    void refreshLocalRuntime(false);
  }, [setRemoteTunnelStatus, setRemoteNodes, refreshLocalRuntime]);

  useEffect(() => {
    if (stageRef.current) {
      stageRef.current.scrollTop = 0;
    }
  }, [activeNav]);

  // Keep onboarding SpotlightTour compatibility (`localRuntime` -> Chief/Local AI tab).
  useEffect(() => {
    const onTourExpand = (ev: Event) => {
      const detail = (ev as CustomEvent<string>).detail;
      if (detail === "localRuntime") {
        setSettingsNav("secretary");
      } else if (detail === "providers") {
        openTeamCliAccess();
      }
    };
    window.addEventListener("one:tour-expand-settings", onTourExpand);
    return () => window.removeEventListener("one:tour-expand-settings", onTourExpand);
  }, [openTeamCliAccess, setSettingsNav]);

  const currentVersion = appUpdateState?.current_version || "0.1.4";

  return (
    <div className="set2-shell">
      {isSidebarPinned && (
        <aside className="set2-sidebar">
          <div className="set2-sidebar-head" data-tauri-drag-region>
            <h2>{t("settings:heading")}</h2>
            <button
              type="button"
              className="side-header-pin-btn"
              title={t("common:shell.collapseSidebar")}
              aria-label={t("common:shell.collapseSidebar")}
              onClick={() => toggleFlyoutPinned("settings")}
            >
              <SidebarToggleIcon size={14} />
            </button>
          </div>

          <SettingsSideNav />

          <footer className="set2-sidebar-foot">
            <span className="apps-status-dot is-ok" aria-hidden="true" />
            <span>{t("settings:v2.versionFooter", { version: currentVersion })}</span>
          </footer>
        </aside>
      )}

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
