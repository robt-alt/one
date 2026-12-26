import type React from "react";
import { useTranslation } from "react-i18next";
import { ChevronLeftIcon } from "@/shared/ui/Icons";

export interface SettingsSubpageShellProps {
  title: string;
  subtitle?: string;
  summary?: React.ReactNode;
  actions?: React.ReactNode;
  dataTour?: string;
  /** When true, omits the outer detail-card wrapper so multi-card subpages avoid card-in-card nesting. */
  bare?: boolean;
  onBack: () => void;
  children: React.ReactNode;
}

/**
 * Shared Level-2 drill-down container for Platform Settings subpages.
 * Renders a crisp top back/breadcrumb bar with section-specific actions and either
 * a single detail card or bare stacked section cards.
 */
export const SettingsSubpageShell: React.FC<SettingsSubpageShellProps> = ({
  title,
  subtitle,
  summary,
  actions,
  dataTour,
  bare = false,
  onBack,
  children,
}) => {
  const { t } = useTranslation(["settings"]);

  return (
    <div className="settings-subpage" data-tour={dataTour}>
      <div className="settings-subpage-bar">
        <div className="settings-subpage-nav">
          <button
            type="button"
            className="settings-back-btn"
            onClick={onBack}
          >
            <ChevronLeftIcon size={15} />
            <span>{t("settings:backToOverview")}</span>
          </button>
          <span className="settings-crumb-sep" aria-hidden="true">/</span>
          <span className="settings-crumb-current">{title}</span>
        </div>
        {actions && <div className="settings-subpage-actions">{actions}</div>}
      </div>

      {bare ? (
        <div className="settings-subpage-stack">{children}</div>
      ) : (
        <section className="detail-card settings-subpage-card">
          <div className="settings-subpage-head">
            <div className="settings-subpage-title-row">
              <h2>{title}</h2>
              {summary && <div className="settings-sec-summary">{summary}</div>}
            </div>
            {subtitle && <p className="settings-subpage-subtitle">{subtitle}</p>}
          </div>
          <div className="settings-subpage-body">{children}</div>
        </section>
      )}
    </div>
  );
};
