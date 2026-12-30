import { useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { applyLocale } from "@/i18n";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { UserAvatar } from "@/shared/ui/Avatar";
import {
  ArrowUpRightIcon,
  CheckIcon,
  ChevronRightIcon,
  GlobeIcon,
  MonitorIcon,
  SettingsRailIcon,
} from "@/shared/ui/Icons";

interface AccountMenuPopoverProps {
  open: boolean;
  triggerRef: React.RefObject<HTMLButtonElement | null>;
  onClose: () => void;
}

const UserOutlineIcon: React.FC = () => (
  <svg
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <circle cx="12" cy="8" r="4" />
    <path d="M4.5 20.5a7.5 7.5 0 0 1 15 0" />
  </svg>
);

const PaletteOutlineIcon: React.FC = () => (
  <svg
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <circle cx="13.5" cy="6.5" r="0.8" fill="currentColor" />
    <circle cx="17.5" cy="10.5" r="0.8" fill="currentColor" />
    <circle cx="8.5" cy="7.5" r="0.8" fill="currentColor" />
    <circle cx="6.5" cy="12.5" r="0.8" fill="currentColor" />
    <path d="M12 2.5a9.5 9.5 0 0 0 0 19h1.4a2.2 2.2 0 0 0 1.6-3.7 2.1 2.1 0 0 1 1.5-3.6h2.1A3.4 3.4 0 0 0 22 10.8C22 6.1 17.5 2.5 12 2.5Z" />
  </svg>
);

const KeyboardOutlineIcon: React.FC = () => (
  <svg
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <rect x="2.5" y="5" width="19" height="14" rx="2.5" />
    <path d="M6.5 9.5h.01M10 9.5h.01M14 9.5h.01M17.5 9.5h.01M6.5 13h.01M17.5 13h.01M9.5 15.5h5" />
  </svg>
);

const HistoryOutlineIcon: React.FC = () => (
  <svg
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
    <path d="M3 3v5h5" />
    <path d="M12 7v5l3 2" />
  </svg>
);

const LogOutOutlineIcon: React.FC = () => (
  <svg
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.85"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" />
    <polyline points="16 17 21 12 16 7" />
    <line x1="21" y1="12" x2="9" y2="12" />
  </svg>
);

const LogInOutlineIcon: React.FC = () => (
  <svg
    viewBox="0 0 24 24"
    width="16"
    height="16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.85"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M15 3h4a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-4" />
    <polyline points="10 17 15 12 10 7" />
    <line x1="15" y1="12" x2="3" y2="12" />
  </svg>
);

type SubmenuKind = "theme" | "language" | null;

/**
 * Floating bottom-left account & quick-preferences menu anchored beside the rail avatar.
 * Supports inline language switching, theme preview, shortcuts, settings/updates navigation,
 * and Sign In (Local Mode) / Sign Out (Signed-In Mode).
 */
export const AccountMenuPopover: React.FC<AccountMenuPopoverProps> = ({
  open,
  triggerRef,
  onClose,
}) => {
  const { t, i18n } = useTranslation(["common", "settings"]);
  const cloudAuth = useAppStore((s) => s.cloudAuth);
  const settings = useAppStore((s) => s.settings);
  const userProfile = useAppStore((s) => s.userProfile);
  const appUpdateState = useAppStore((s) => s.appUpdateState);
  const openModal = useAppStore((s) => s.openModal);
  const openCloudLogin = useAppStore((s) => s.openCloudLogin);
  const setTab = useAppStore((s) => s.setTab);
  const setSettingsNav = useAppStore((s) => s.setSettingsNav);
  const cloudLogout = useAppStore((s) => s.cloudLogout);
  const toast = useAppStore((s) => s.toast);

  const menuRef = useRef<HTMLDivElement>(null);
  const [openSub, setOpenSub] = useState<SubmenuKind>(null);

  const handleClose = () => {
    setOpenSub(null);
    onClose();
  };

  useDismissibleLayer([menuRef, triggerRef], open, handleClose);

  if (!open) return null;

  const isSignedIn = cloudAuth.mode === "signed_in" && Boolean(cloudAuth.user);
  const displayName =
    (isSignedIn ? cloudAuth.user?.display_name?.trim() : "") ||
    settings.default_user_nickname?.trim() ||
    userProfile.defaultNickname?.trim() ||
    t("common:labels.meShort");
  const subLabel =
    isSignedIn && cloudAuth.user?.email
      ? cloudAuth.user.email
      : t("common:accountMenu.localSubLabel");

  const activeLocale = (settings.locale || i18n.language || "zh-CN").startsWith("en")
    ? "en-US"
    : "zh-CN";
  const currentVersion = appUpdateState?.current_version || "0.1.4";

  const handleSwitchLocale = async (nextLocale: "zh-CN" | "en-US") => {
    if (nextLocale === activeLocale) {
      setOpenSub(null);
      return;
    }
    applyLocale(nextLocale);
    setOpenSub(null);
    try {
      await ipc.updateSettings({ locale: nextLocale });
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleOpenSettings = () => {
    handleClose();
    setSettingsNav("general");
    setTab("settings");
  };

  const handleCheckUpdate = () => {
    handleClose();
    setSettingsNav("security");
    setTab("settings");
    void ipc.checkAppUpdate().catch(() => {});
  };

  const handleSignOut = () => {
    handleClose();
    openModal({
      type: "confirm",
      title: t("common:cloudAuth.signOutConfirmTitle"),
      message: t("common:cloudAuth.signOutConfirmDesc"),
      confirmLabel: t("common:cloudAuth.signOutBtn"),
      danger: true,
      onConfirm: async () => {
        await cloudLogout();
        toast(t("common:cloudAuth.signedOutToast"));
      },
    });
  };

  return (
    <div
      ref={menuRef}
      className="acct-menu-popover one-view-enter"
      role="menu"
      aria-label={t("common:accountMenu.ariaLabel")}
    >
      {/* Header: Avatar + Name + Email / Local Mode */}
      <div className="acct-menu-head">
        <div className="acct-menu-avatar-wrap">
          <UserAvatar size="md" />
          {isSignedIn && <span className="acct-menu-online-dot" aria-hidden="true" />}
        </div>
        <div className="acct-menu-identity">
          <div className="acct-menu-name">{displayName}</div>
          <div className="acct-menu-sub">{subLabel}</div>
        </div>
      </div>

      <div className="acct-menu-sep" />

      {/* Section 1: Profile, Theme, Language, Shortcuts */}
      <div className="acct-menu-group">
        <button
          type="button"
          className="acct-menu-item"
          role="menuitem"
          onMouseEnter={() => setOpenSub(null)}
          onClick={() => {
            handleClose();
            openModal({ type: "userProfile" });
          }}
        >
          <span className="acct-menu-item-left">
            <span className="acct-menu-ico">
              <UserOutlineIcon />
            </span>
            <span>{t("common:accountMenu.profile")}</span>
          </span>
        </button>

        <div
          className={`acct-menu-sub-anchor ${openSub === "theme" ? "is-open" : ""}`}
          onMouseEnter={() => setOpenSub("theme")}
          onMouseLeave={() => setOpenSub((cur) => (cur === "theme" ? null : cur))}
        >
          <button
            type="button"
            className="acct-menu-item"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={openSub === "theme"}
            onClick={() => setOpenSub((cur) => (cur === "theme" ? null : "theme"))}
          >
            <span className="acct-menu-item-left">
              <span className="acct-menu-ico">
                <PaletteOutlineIcon />
              </span>
              <span>{t("common:accountMenu.theme")}</span>
            </span>
            <span className="acct-menu-item-right">
              <span className="acct-menu-val">{t("settings:v2.themeLight")}</span>
              <ChevronRightIcon size={12} className="acct-menu-chev" />
            </span>
          </button>

          {openSub === "theme" && (
            <div className="acct-menu-submenu" role="menu">
              <button
                type="button"
                className="acct-menu-subitem is-active"
                role="menuitemradio"
                aria-checked="true"
                onClick={() => setOpenSub(null)}
              >
                <span>{t("settings:v2.themeLight")}</span>
                <CheckIcon size={13} />
              </button>
              <button
                type="button"
                className="acct-menu-subitem is-disabled"
                role="menuitemradio"
                aria-checked="false"
                disabled
              >
                <span>{t("settings:v2.themeDark")}</span>
                <span className="acct-menu-soon">{t("common:accountMenu.comingSoon")}</span>
              </button>
              <button
                type="button"
                className="acct-menu-subitem is-disabled"
                role="menuitemradio"
                aria-checked="false"
                disabled
              >
                <span>{t("settings:v2.themeSystem")}</span>
                <span className="acct-menu-soon">{t("common:accountMenu.comingSoon")}</span>
              </button>
            </div>
          )}
        </div>

        <div
          className={`acct-menu-sub-anchor ${openSub === "language" ? "is-open" : ""}`}
          onMouseEnter={() => setOpenSub("language")}
          onMouseLeave={() => setOpenSub((cur) => (cur === "language" ? null : cur))}
        >
          <button
            type="button"
            className="acct-menu-item"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={openSub === "language"}
            onClick={() => setOpenSub((cur) => (cur === "language" ? null : "language"))}
          >
            <span className="acct-menu-item-left">
              <span className="acct-menu-ico">
                <GlobeIcon size={16} />
              </span>
              <span>{t("common:accountMenu.language")}</span>
            </span>
            <span className="acct-menu-item-right">
              <span className="acct-menu-val">
                {activeLocale === "en-US" ? "English" : "简体中文"}
              </span>
              <ChevronRightIcon size={12} className="acct-menu-chev" />
            </span>
          </button>

          {openSub === "language" && (
            <div className="acct-menu-submenu" role="menu">
              <button
                type="button"
                className={`acct-menu-subitem ${activeLocale === "zh-CN" ? "is-active" : ""}`}
                role="menuitemradio"
                aria-checked={activeLocale === "zh-CN"}
                onClick={() => void handleSwitchLocale("zh-CN")}
              >
                <span>简体中文</span>
                {activeLocale === "zh-CN" && <CheckIcon size={13} />}
              </button>
              <button
                type="button"
                className={`acct-menu-subitem ${activeLocale === "en-US" ? "is-active" : ""}`}
                role="menuitemradio"
                aria-checked={activeLocale === "en-US"}
                onClick={() => void handleSwitchLocale("en-US")}
              >
                <span>English</span>
                {activeLocale === "en-US" && <CheckIcon size={13} />}
              </button>
            </div>
          )}
        </div>

        <button
          type="button"
          className="acct-menu-item"
          role="menuitem"
          onMouseEnter={() => setOpenSub(null)}
          onClick={() => {
            handleClose();
            openModal({ type: "shortcuts" });
          }}
        >
          <span className="acct-menu-item-left">
            <span className="acct-menu-ico">
              <KeyboardOutlineIcon />
            </span>
            <span>{t("common:accountMenu.shortcuts")}</span>
          </span>
        </button>
      </div>

      <div className="acct-menu-sep" />

      {/* Section 2: Devices (signed-in), System Settings, Updates */}
      <div className="acct-menu-group" onMouseEnter={() => setOpenSub(null)}>
        {isSignedIn && (
          <button
            type="button"
            className="acct-menu-item"
            role="menuitem"
            onClick={() => {
              handleClose();
              openModal({ type: "userProfile", openDevices: true });
            }}
          >
            <span className="acct-menu-item-left">
              <span className="acct-menu-ico">
                <MonitorIcon size={16} />
              </span>
              <span>{t("common:cloudAuth.devicesBtn")}</span>
            </span>
          </button>
        )}

        <button
          type="button"
          className="acct-menu-item"
          role="menuitem"
          onClick={handleOpenSettings}
        >
          <span className="acct-menu-item-left">
            <span className="acct-menu-ico">
              <SettingsRailIcon size={16} />
            </span>
            <span>{t("common:accountMenu.settings")}</span>
          </span>
          <span className="acct-menu-item-right">
            <ArrowUpRightIcon size={12} className="acct-menu-ext" />
          </span>
        </button>

        <button
          type="button"
          className="acct-menu-item"
          role="menuitem"
          onClick={handleCheckUpdate}
        >
          <span className="acct-menu-item-left">
            <span className="acct-menu-ico">
              <HistoryOutlineIcon />
            </span>
            <span>{t("common:accountMenu.checkUpdate")}</span>
          </span>
          <span className="acct-menu-item-right">
            <span className="acct-menu-val">v{currentVersion}</span>
            <ArrowUpRightIcon size={12} className="acct-menu-ext" />
          </span>
        </button>
      </div>

      <div className="acct-menu-sep" />

      {/* Section 3: Sign Out (signed-in, red) OR Sign In (local-only) */}
      <div className="acct-menu-group" onMouseEnter={() => setOpenSub(null)}>
        {isSignedIn ? (
          <button
            type="button"
            className="acct-menu-item is-danger"
            role="menuitem"
            onClick={handleSignOut}
          >
            <span className="acct-menu-item-left">
              <span className="acct-menu-ico">
                <LogOutOutlineIcon />
              </span>
              <span>{t("common:cloudAuth.signOutBtn")}</span>
            </span>
          </button>
        ) : (
          <button
            type="button"
            className="acct-menu-item is-primary-act"
            role="menuitem"
            onClick={() => {
              handleClose();
              openCloudLogin();
            }}
          >
            <span className="acct-menu-item-left">
              <span className="acct-menu-ico">
                <LogInOutlineIcon />
              </span>
              <span>{t("common:cloudAuth.signInBtn")}</span>
            </span>
          </button>
        )}
      </div>
    </div>
  );
};
