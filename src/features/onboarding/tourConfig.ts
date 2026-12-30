import type { NavTab } from "@/shared/types/domain";

export type TourStepId = "cli" | "admin" | "friends" | "space" | "firstMessage";

export type ModalSubTourId = "agentTemplate";

export type ModalSubStepKey =
  | "tpl_picker"
  | "tpl_identity"
  | "tpl_engine"
  | "tpl_permissions"
  | "tpl_submit";

export type PopoverSide = "right" | "left" | "top" | "bottom" | "smart";

export interface TourStepConfig {
  id: TourStepId;
  tab: NavTab;
  target: string;
  expandSettingsSection?: "providers" | "localRuntime";
  padding: number;
  radius: string;
  preferSide: PopoverSide;
}

export interface ModalSubStepConfig {
  key: ModalSubStepKey;
  target: string;
  padding: number;
  radius: string;
  preferSide: PopoverSide;
  /** When true, requires an `<input>` inside the highlighted target to have non-empty value before advancing. */
  requireNonEmptyInput?: boolean;
  /** When true, this is the final submit action button (clicking it submits & closes the modal). */
  isSubmit?: boolean;
}

export interface BoxRect {
  top: number;
  left: number;
  width: number;
  height: number;
}

export const OUTER_TOUR_STEPS: readonly TourStepConfig[] = [
  {
    id: "cli",
    tab: "contacts",
    target: "settings-providers",
    expandSettingsSection: "providers",
    padding: 10,
    radius: "14px",
    preferSide: "smart",
  },
  {
    id: "admin",
    tab: "contacts",
    target: "settings-local-runtime",
    expandSettingsSection: "localRuntime",
    padding: 10,
    radius: "14px",
    preferSide: "smart",
  },
  {
    id: "friends",
    tab: "contacts",
    target: "add-friend-btn",
    padding: 6,
    radius: "10px",
    preferSide: "smart",
  },
  {
    id: "space",
    tab: "work",
    target: "space-switcher-btn",
    padding: 6,
    radius: "11px",
    preferSide: "right",
  },
  {
    id: "firstMessage",
    tab: "messages",
    target: "chief-home-composer",
    padding: 8,
    radius: "16px",
    preferSide: "smart",
  },
];

export const MODAL_SUB_TOURS: Record<ModalSubTourId, readonly ModalSubStepConfig[]> = {
  agentTemplate: [
    {
      key: "tpl_picker",
      target: "tpl-field-picker",
      padding: 6,
      radius: "12px",
      preferSide: "right",
    },
    {
      key: "tpl_identity",
      target: "tpl-field-identity",
      padding: 8,
      radius: "12px",
      preferSide: "left",
      requireNonEmptyInput: true,
    },
    {
      key: "tpl_engine",
      target: "tpl-field-engine",
      padding: 8,
      radius: "12px",
      preferSide: "left",
    },
    {
      key: "tpl_permissions",
      target: "tpl-field-permissions",
      padding: 8,
      radius: "12px",
      preferSide: "left",
    },
    {
      key: "tpl_submit",
      target: "tpl-submit-btn",
      padding: 5,
      radius: "10px",
      preferSide: "top",
      isSubmit: true,
    },
  ],
};

export const POPOVER_WIDTH = 312;
export const SUB_POPOVER_WIDTH = 292;
const VIEWPORT_MARGIN = 16;

export function computePopoverPosition(
  rect: BoxRect | null,
  preferSide: PopoverSide,
  popoverHeight: number,
  maxWidth: number = POPOVER_WIDTH
): { top: number; left: number } {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const popW = Math.min(maxWidth, vw - VIEWPORT_MARGIN * 2);
  const popH = Math.max(140, popoverHeight || 200);

  if (!rect) {
    return {
      top: Math.max(VIEWPORT_MARGIN, Math.round((vh - popH) / 2)),
      left: Math.max(VIEWPORT_MARGIN, Math.round((vw - popW) / 2)),
    };
  }

  const clampTop = (t: number) =>
    Math.max(VIEWPORT_MARGIN, Math.min(vh - popH - VIEWPORT_MARGIN, t));
  const clampLeft = (l: number) =>
    Math.max(VIEWPORT_MARGIN, Math.min(vw - popW - VIEWPORT_MARGIN, l));

  const rightSpace = vw - (rect.left + rect.width) - VIEWPORT_MARGIN;
  const leftSpace = rect.left - VIEWPORT_MARGIN;
  const spaceAbove = rect.top - VIEWPORT_MARGIN;
  const spaceBelow = vh - (rect.top + rect.height) - VIEWPORT_MARGIN;

  if (preferSide === "right") {
    if (rightSpace >= popW + 16) {
      return {
        left: rect.left + rect.width + 16,
        top: clampTop(rect.top + 8),
      };
    }
    if (leftSpace >= popW + 16) {
      return {
        left: rect.left - popW - 16,
        top: clampTop(rect.top + 8),
      };
    }
  }

  if (preferSide === "left") {
    if (leftSpace >= popW + 16) {
      return {
        left: rect.left - popW - 16,
        top: clampTop(rect.top),
      };
    }
    if (rightSpace >= popW + 16) {
      return {
        left: rect.left + rect.width + 16,
        top: clampTop(rect.top),
      };
    }
  }

  if (preferSide === "top") {
    if (spaceAbove >= popH + 14) {
      return {
        left: clampLeft(rect.left + rect.width - popW),
        top: rect.top - popH - 14,
      };
    }
    if (spaceBelow >= popH + 14) {
      return {
        left: clampLeft(rect.left + rect.width - popW),
        top: rect.top + rect.height + 14,
      };
    }
  }

  if (preferSide === "bottom") {
    if (spaceBelow >= popH + 14) {
      return {
        left: clampLeft(rect.left + rect.width - popW),
        top: rect.top + rect.height + 14,
      };
    }
    if (spaceAbove >= popH + 14) {
      return {
        left: clampLeft(rect.left + rect.width - popW),
        top: rect.top - popH - 14,
      };
    }
  }

  if (spaceBelow >= popH + 14) {
    return {
      left: clampLeft(rect.left + rect.width - popW),
      top: rect.top + rect.height + 14,
    };
  }
  if (spaceAbove >= popH + 14) {
    return {
      left: clampLeft(rect.left + rect.width - popW),
      top: rect.top - popH - 14,
    };
  }
  return {
    left: vw - popW - 22,
    top: vh - popH - 22,
  };
}
