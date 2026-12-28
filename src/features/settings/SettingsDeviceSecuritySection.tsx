import type React from "react";
import { useTranslation } from "react-i18next";
import { AppUpdateHeaderCard } from "@/features/settings/AppUpdateHeaderCard";
import { RemoteConnectionCard } from "@/features/settings/RemoteConnectionCard";
import { StorageMaintenanceCard } from "@/features/settings/StorageMaintenanceCard";
import { ShieldCheckIcon } from "@/shared/ui/Icons";

/**
 * 05-C · Settings: Device, Privacy Guardrails, Storage Maintenance & Updates (`features/settings/`).
 */
export const SettingsDeviceSecuritySection: React.FC = () => {
  const { t } = useTranslation("settings");

  return (
    <div className="set2-section-stack">
      <header className="set2-stage-header">
        <h1>{t("v2.navSecurity")}</h1>
        <p>{t("v2.securitySubtitle")}</p>
      </header>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("v2.privacySection")}</h2>
        </div>
        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-guard-left">
              <ShieldCheckIcon size={16} className="set2-guard-icon is-ok" />
              <div className="set2-row-copy">
                <strong>{t("v2.guardCredTitle")}</strong>
                <span>{t("v2.guardCredDesc")}</span>
              </div>
            </div>
            <span className="apps-pill-green">{t("v2.guardLockedBadge")}</span>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-guard-left">
              <ShieldCheckIcon size={16} className="set2-guard-icon" />
              <div className="set2-row-copy">
                <strong>{t("v2.guardReviewTitle")}</strong>
                <span>{t("v2.guardReviewDesc")}</span>
              </div>
            </div>
            <span className="apps-pill-green">{t("v2.guardLockedBadge")}</span>
          </div>
        </div>
      </section>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("v2.deviceSection")}</h2>
        </div>
        <RemoteConnectionCard collapsed={false} />
      </section>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("v2.maintenanceSection")}</h2>
        </div>
        <div className="set2-maintenance-stack">
          <StorageMaintenanceCard collapsed={false} />
          <AppUpdateHeaderCard title={t("updates.title")} subtitle={t("updates.subtitle")} />
        </div>
      </section>
    </div>
  );
};
