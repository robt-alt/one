import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { applyLocale } from "@/i18n";
import { ipc } from "@/shared/api/ipcClient";
import { useFolderPicker } from "@/shared/hooks/useFolderPicker";
import { UserAvatar } from "@/shared/ui/Avatar";
import { CheckIcon, FolderIcon } from "@/shared/ui/Icons";
import { Select } from "@/shared/ui/Select";

/**
 * 05-A · Settings: General & Appearance (`features/settings/`).
 * Profile row, visual theme preview cards, display language, default workspace path, and legacy migration.
 */
export const SettingsGeneralSection: React.FC = () => {
  const { t } = useTranslation(["settings", "common"]);
  const settings = useAppStore((s) => s.settings);
  const defaultWorkspace = useAppStore((s) => s.defaultWorkspace);
  const userProfile = useAppStore((s) => s.userProfile);
  const openModal = useAppStore((s) => s.openModal);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const toast = useAppStore((s) => s.toast);

  const [locale, setLocale] = useState(settings.locale || "zh-CN");
  const [migrating, setMigrating] = useState(false);
  const { pick } = useFolderPicker();

  useEffect(() => {
    setLocale(settings.locale || "zh-CN");
  }, [settings.locale]);

  const handleLocaleChange = async (nextLocale: string) => {
    setLocale(nextLocale);
    applyLocale(nextLocale);
    try {
      await ipc.updateSettings({ locale: nextLocale });
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handlePickDefaultDir = async () => {
    const picked = await pick(
      settings.default_workspace || defaultWorkspace,
      t("settings:defaults.defaultDirLabel")
    );
    if (!picked) return;
    try {
      await ipc.updateSettings({ default_workspace: picked });
      toast(t("settings:saved"));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleImportLegacy = async () => {
    const picked = await pick(
      settings.default_workspace || defaultWorkspace,
      t("settings:migration.importBtn")
    );
    if (!picked) return;
    setMigrating(true);
    try {
      const report = await ipc.importLegacyData(picked);
      toast(t("settings:migration.success", { count: report.copied_files }));
      await bootstrap();
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setMigrating(false);
    }
  };

  const displayName =
    settings.default_user_nickname?.trim() ||
    userProfile.defaultNickname?.trim() ||
    t("common:labels.meShort");

  return (
    <div className="set2-section-stack">
      <header className="set2-stage-header">
        <h1>{t("settings:v2.navGeneral")}</h1>
        <p>{t("settings:v2.generalSubtitle")}</p>
      </header>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("settings:v2.profileSection")}</h2>
        </div>
        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-profile-left">
              <UserAvatar />
              <div className="set2-row-copy">
                <strong>{displayName}</strong>
                <span>{t("settings:v2.profileDesc")}</span>
              </div>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => openModal({ type: "userProfile" })}
            >
              {t("settings:v2.profileEditBtn")}
            </button>
          </div>
        </div>
      </section>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("settings:v2.appearanceSection")}</h2>
        </div>
        <div className="set2-card">
          <div className="set2-theme-block">
            <div className="set2-row-copy">
              <strong>{t("settings:v2.themeTitle")}</strong>
              <span>{t("settings:v2.themeDesc")}</span>
            </div>
            <div className="set2-theme-grid">
              <div className="set2-theme-card is-selected">
                <div className="set2-theme-preview is-light" aria-hidden="true">
                  <span className="set2-tp-rail" />
                  <span className="set2-tp-body">
                    <span className="set2-tp-bar" />
                    <span className="set2-tp-cards">
                      <span />
                      <span />
                    </span>
                  </span>
                </div>
                <div className="set2-theme-foot">
                  <span>{t("settings:v2.themeLight")}</span>
                  <span className="set2-theme-check">
                    <CheckIcon size={10} />
                  </span>
                </div>
              </div>

              <div className="set2-theme-card is-disabled" aria-disabled="true">
                <div className="set2-theme-preview is-dark" aria-hidden="true">
                  <span className="set2-tp-rail" />
                  <span className="set2-tp-body">
                    <span className="set2-tp-bar" />
                    <span className="set2-tp-cards">
                      <span />
                      <span />
                    </span>
                  </span>
                </div>
                <div className="set2-theme-foot">
                  <span>{t("settings:v2.themeDark")}</span>
                  <span className="set2-theme-radio" />
                </div>
              </div>

              <div className="set2-theme-card is-disabled" aria-disabled="true">
                <div className="set2-theme-preview is-system" aria-hidden="true">
                  <span className="set2-tp-half-light" />
                  <span className="set2-tp-half-dark" />
                </div>
                <div className="set2-theme-foot">
                  <span>{t("settings:v2.themeSystem")}</span>
                  <span className="set2-theme-radio" />
                </div>
              </div>
            </div>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:appearance.localeLabel")}</strong>
              <span>{t("settings:appearance.desc")}</span>
            </div>
            <div style={{ width: 152 }}>
              <Select
                value={locale}
                onChange={(v) => void handleLocaleChange(v)}
                options={[
                  { value: "zh-CN", label: t("settings:appearance.localeZh") },
                  { value: "en-US", label: t("settings:appearance.localeEn") },
                ]}
              />
            </div>
          </div>
        </div>
      </section>

      <section className="set2-block">
        <div className="set2-block-head">
          <h2>{t("settings:v2.workspaceSection")}</h2>
        </div>
        <div className="set2-card">
          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:defaults.defaultDirLabel")}</strong>
              <span>{t("settings:defaults.defaultDirHint")}</span>
            </div>
            <div className="set2-path-actions">
              <span className="set2-path-pill" title={settings.default_workspace || defaultWorkspace}>
                {settings.default_workspace || defaultWorkspace || "—"}
              </span>
              <button type="button" className="btn btn-sm" onClick={() => void handlePickDefaultDir()}>
                {t("common:actions.choose")}
              </button>
            </div>
          </div>

          <div className="set2-divider" />

          <div className="set2-row">
            <div className="set2-row-copy">
              <strong>{t("settings:migration.title")}</strong>
              <span>{t("settings:migration.desc")}</span>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              disabled={migrating}
              onClick={() => void handleImportLegacy()}
            >
              <FolderIcon size={14} />
              <span>
                {migrating ? t("settings:migration.importing") : t("settings:migration.summaryTag")}
              </span>
            </button>
          </div>
        </div>
      </section>

      <p className="set2-footnote">{t("settings:v2.generalFootnote")}</p>
    </div>
  );
};
