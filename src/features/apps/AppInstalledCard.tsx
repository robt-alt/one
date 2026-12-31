import type React from "react";
import { useTranslation } from "react-i18next";
import { AppBrandIcon, type AppBrandGlyphKind } from "@/shared/ui/AppBrandIcon";
import { ToggleSwitch } from "@/shared/ui/ToggleSwitch";

export interface AppInstalledCardProps {
  glyph: AppBrandGlyphKind;
  name: string;
  kindLabel: string;
  protoLabel?: string;
  description: string;
  enabled: boolean;
  statusTone?: "ok" | "muted" | "warn";
  footerText: string;
  toggleDisabled?: boolean;
  onToggle?: (next: boolean) => void;
  secondaryActionLabel?: string;
  secondaryActionDisabled?: boolean;
  onSecondaryAction?: () => void;
  onManage?: () => void;
  onDelete?: () => void;
}

/**
 * Tactile Apple/Raycast installed App or Skill card (07-A grid item).
 * Borderless interior, calm monochrome type pill, optional subtle MCP protocol badge.
 */
export const AppInstalledCard: React.FC<AppInstalledCardProps> = ({
  glyph,
  name,
  kindLabel,
  protoLabel,
  description,
  enabled,
  statusTone = "ok",
  footerText,
  toggleDisabled = false,
  onToggle,
  secondaryActionLabel,
  secondaryActionDisabled = false,
  onSecondaryAction,
  onManage,
  onDelete,
}) => {
  const { t } = useTranslation("apps");

  return (
    <article className={`apps-card ${!enabled ? "is-disabled" : ""} ${statusTone === "warn" ? "is-warn" : ""}`}>
      <div className="apps-card-top">
        <AppBrandIcon kind={glyph} size={40} />
        <div className="apps-card-head">
          <h3 className="apps-card-title" title={name}>
            {name}
          </h3>
          <div className="apps-card-pills">
            <span className="apps-pill-neutral">{kindLabel}</span>
            {protoLabel && <span className="apps-pill-proto">{protoLabel}</span>}
          </div>
        </div>
        {onToggle && (
          <ToggleSwitch
            checked={enabled}
            disabled={toggleDisabled}
            ariaLabel={t("card.toggleLabel", { name })}
            onChange={onToggle}
          />
        )}
      </div>

      <p className="apps-card-desc">{description}</p>

      <div className="apps-card-foot">
        <div className="apps-card-meta">
          <span className={`apps-status-dot is-${statusTone}`} aria-hidden="true" />
          <span className="apps-card-meta-text" title={footerText}>
            {footerText}
          </span>
        </div>
        <div className="apps-card-actions">
          {onSecondaryAction && secondaryActionLabel && (
            <button
              type="button"
              className="apps-link-btn"
              disabled={secondaryActionDisabled}
              onClick={onSecondaryAction}
            >
              {secondaryActionLabel}
            </button>
          )}
          {onDelete && (
            <button type="button" className="apps-link-btn is-danger" onClick={onDelete}>
              {t("card.deleteSkill")}
            </button>
          )}
          {onManage && (
            <button type="button" className="apps-link-btn" onClick={onManage}>
              {t("card.manage")}
            </button>
          )}
        </div>
      </div>
    </article>
  );
};
