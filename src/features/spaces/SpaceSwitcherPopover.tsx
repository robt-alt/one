import { useEffect, useMemo, useRef } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  getSpaceBadgeColor,
  getSpaceDisplayName,
  getSpaceMonogram,
} from "@/features/spaces/spaceUtils";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import type { Space, SpaceSummary } from "@/shared/types/domain";
import { CheckIcon, PlusIcon, SquarePenIcon } from "@/shared/ui/Icons";

interface SpaceSwitcherPopoverProps {
  open: boolean;
  triggerRef: React.RefObject<HTMLButtonElement | null>;
  onClose: () => void;
  variant?: "desktop" | "mobile";
}

/**
 * Floating Space Switcher anchored beside the top-left rail brand button (or mobile header).
 * Lets the user switch between strictly isolated top-level Spaces, inspect live unread/task
 * activity in background Spaces, edit space metadata, or create a new Space.
 */
export const SpaceSwitcherPopover: React.FC<SpaceSwitcherPopoverProps> = ({
  open,
  triggerRef,
  onClose,
  variant = "desktop",
}) => {
  const { t } = useTranslation("common");
  const spaces = useAppStore((s) => s.spaces);
  const spaceSummaries = useAppStore((s) => s.spaceSummaries);
  const activeSpaceId = useAppStore((s) => s.activeSpaceId);
  const switchingSpace = useAppStore((s) => s.switchingSpace);
  const switchSpace = useAppStore((s) => s.switchSpace);
  const refreshSpaceSummaries = useAppStore((s) => s.refreshSpaceSummaries);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const menuRef = useRef<HTMLDivElement>(null);

  useDismissibleLayer([menuRef, triggerRef], open, onClose);

  useEffect(() => {
    if (open) {
      void refreshSpaceSummaries();
    }
  }, [open, refreshSpaceSummaries]);

  const summaryById = useMemo(() => {
    const map = new Map<string, SpaceSummary>();
    for (const s of spaceSummaries) {
      map.set(s.space_id, s);
    }
    return map;
  }, [spaceSummaries]);

  if (!open) return null;

  const handleSelectSpace = async (space: Space) => {
    if (space.id === activeSpaceId || switchingSpace) {
      onClose();
      return;
    }
    onClose();
    try {
      await switchSpace(space.id);
      const displayName = getSpaceDisplayName(space, t("spaces.defaultName"));
      toast(t("spaces.switchedToast", { name: displayName }));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  const handleEditSpace = (e: React.MouseEvent, space: Space) => {
    e.stopPropagation();
    onClose();
    openModal({ type: "space", existing: space });
  };

  const handleCreateSpace = () => {
    onClose();
    openModal({ type: "space", existing: null });
  };

  return (
    <div
      ref={menuRef}
      className={`space-switcher-popover ${variant === "mobile" ? "is-mobile" : ""}`}
      role="menu"
      aria-label={t("spaces.switcherAriaLabel")}
    >
      <div className="space-switcher-head">
        <div className="space-switcher-title-row">
          <span className="space-switcher-title">{t("spaces.switcherTitle")}</span>
          <span className="space-switcher-count">{spaces.length}</span>
        </div>
        <p className="space-switcher-sub">{t("spaces.switcherSubtitle")}</p>
      </div>

      <div className="space-switcher-sep" />

      <div className="space-switcher-list">
        {spaces.map((sp) => {
          const isActive = sp.id === activeSpaceId;
          const summary = summaryById.get(sp.id);
          const displayName = getSpaceDisplayName(sp, t("spaces.defaultName"));
          const monogram = getSpaceMonogram(sp, displayName);
          const color = getSpaceBadgeColor(sp);
          const projectCount = summary?.project_count ?? 0;
          const orderCount = summary?.work_order_count ?? 0;
          const unreadCount = summary?.unread_count ?? 0;
          const activeWorkCount = summary?.active_work_count ?? 0;
          const hasBgAlert = !isActive && (unreadCount > 0 || activeWorkCount > 0);

          return (
            <div
              key={sp.id}
              className={`space-switcher-row ${isActive ? "is-active" : ""}`}
              role="menuitemradio"
              aria-checked={isActive}
              tabIndex={0}
              onClick={() => void handleSelectSpace(sp)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  void handleSelectSpace(sp);
                }
              }}
            >
              <span
                className="space-switcher-badge"
                style={{ backgroundColor: color }}
                aria-hidden="true"
              >
                {monogram}
              </span>

              <div className="space-switcher-copy">
                <div className="space-switcher-name-line">
                  <span className="space-switcher-name">{displayName}</span>
                  {hasBgAlert && (
                    <span
                      className="space-switcher-alert-dot"
                      title={t("spaces.bgActivityTip", {
                        unread: unreadCount,
                        tasks: activeWorkCount,
                      })}
                    />
                  )}
                </div>
                <span className="space-switcher-meta">
                  {t("spaces.metaSummary", {
                    projects: projectCount,
                    tasks: orderCount,
                  })}
                </span>
              </div>

              <div className="space-switcher-right">
                <button
                  type="button"
                  className="space-switcher-edit-btn"
                  title={t("spaces.editBtnTip")}
                  aria-label={t("spaces.editBtnTip")}
                  onClick={(e) => handleEditSpace(e, sp)}
                >
                  <SquarePenIcon size={13} />
                </button>
                {isActive && (
                  <span className="space-switcher-check" aria-hidden="true">
                    <CheckIcon size={14} />
                  </span>
                )}
              </div>
            </div>
          );
        })}
      </div>

      <div className="space-switcher-sep" />

      <div className="space-switcher-foot">
        <button
          type="button"
          className="space-switcher-create-btn"
          role="menuitem"
          onClick={handleCreateSpace}
        >
          <span className="space-switcher-create-ico" aria-hidden="true">
            <PlusIcon size={14} />
          </span>
          <span>{t("spaces.createAction")}</span>
        </button>
      </div>
    </div>
  );
};
