import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";

const NOTIF_PREFS_KEY = "one_notification_prefs_v1";

interface NotificationPrefs {
  urgentAlerts: boolean;
  commitmentReminders: boolean;
  silentHandoffs: boolean;
}

const DEFAULT_PREFS: NotificationPrefs = {
  urgentAlerts: true,
  commitmentReminders: true,
  silentHandoffs: true,
};

function loadNotificationPrefs(): NotificationPrefs {
  try {
    const raw = localStorage.getItem(NOTIF_PREFS_KEY);
    if (!raw) return DEFAULT_PREFS;
    const parsed = JSON.parse(raw) as Partial<NotificationPrefs>;
    return {
      urgentAlerts: parsed.urgentAlerts ?? true,
      commitmentReminders: parsed.commitmentReminders ?? true,
      silentHandoffs: parsed.silentHandoffs ?? true,
    };
  } catch {
    return DEFAULT_PREFS;
  }
}

function saveNotificationPrefs(next: NotificationPrefs): void {
  try {
    localStorage.setItem(NOTIF_PREFS_KEY, JSON.stringify(next));
  } catch {
    // ignore storage errors
  }
}

/**
 * Settings: Notifications & Quiet-First Response Cadence (`features/settings/`).
 */
export const SettingsNotificationsSection: React.FC = () => {
  const { t } = useTranslation("settings");
  const [prefs, setPrefs] = useState<NotificationPrefs>(() => loadNotificationPrefs());

  const update = <K extends keyof NotificationPrefs>(key: K, value: NotificationPrefs[K]) => {
    const next = { ...prefs, [key]: value };
    setPrefs(next);
    saveNotificationPrefs(next);
  };

  return (
    <div className="set2-section-stack">
      <header className="set2-stage-header">
        <h1>{t("v2.navNotifications")}</h1>
        <p>{t("v2.notificationsSubtitle")}</p>
      </header>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("v2.notifSection")}</h2>
        </div>
        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("v2.notifUrgentTitle")}</strong>
              <span>{t("v2.notifUrgentDesc")}</span>
            </div>
            <ToggleSwitch
              checked={prefs.urgentAlerts}
              ariaLabel={t("v2.notifUrgentTitle")}
              onChange={(v) => update("urgentAlerts", v)}
            />
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("v2.notifCommitTitle")}</strong>
              <span>{t("v2.notifCommitDesc")}</span>
            </div>
            <ToggleSwitch
              checked={prefs.commitmentReminders}
              ariaLabel={t("v2.notifCommitTitle")}
              onChange={(v) => update("commitmentReminders", v)}
            />
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("v2.notifSilentTitle")}</strong>
              <span>{t("v2.notifSilentDesc")}</span>
            </div>
            <ToggleSwitch
              checked={prefs.silentHandoffs}
              ariaLabel={t("v2.notifSilentTitle")}
              onChange={(v) => update("silentHandoffs", v)}
            />
          </div>
        </div>
      </section>

      <p className="set2-footnote">{t("v2.notifFootnote")}</p>
    </div>
  );
};
