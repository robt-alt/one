import type { NavTab } from "@/shared/types/domain";

export type TourStepId = "cli" | "admin" | "friends" | "project" | "group" | "firstMessage";

export type ModalSubTourId = "agent" | "workspace" | "createGroup";

export type ModalSubStepKey =
  | "agent_name"
  | "agent_role"
  | "agent_personality"
  | "agent_provider"
  | "agent_sandbox"
  | "agent_model"
  | "agent_prompt"
  | "agent_submit"
  | "ws_name"
  | "ws_folder"
  | "ws_submit"
  | "group_meta"
  | "group_members"
  | "group_submit";

export interface TourStepConfig {
  id: TourStepId;
  tab: NavTab;
  target: string;
  expandSettingsSection?: "providers" | "localRuntime";
  padding: number;
  radius: string;
  preferSide: "right" | "top" | "smart";
}

export interface ModalSubStepConfig {
  key: ModalSubStepKey;
  target: string;
  padding: number;
  radius: string;
  /** When true, requires an `<input>` inside the highlighted target to have non-empty value before advancing. */
  requireNonEmptyInput?: boolean;
  /** When true, this is the final submit action button (clicking it closes & submits the modal). */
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
    tab: "settings",
    target: "settings-providers",
    expandSettingsSection: "providers",
    padding: 0,
    radius: "14px",
    preferSide: "smart",
  },
  {
    id: "admin",
    tab: "settings",
    target: "settings-local-runtime",
    expandSettingsSection: "localRuntime",
    padding: 0,
    radius: "14px",
    preferSide: "smart",
  },
  {
    id: "friends",
    tab: "contacts",
    target: "add-friend-btn",
    padding: 4,
    radius: "12px",
    preferSide: "right",
  },
  {
    id: "project",
    tab: "messages",
    target: "new-project-btn",
    padding: 4,
    radius: "10px",
    preferSide: "right",
  },
  {
    id: "group",
    tab: "messages",
    target: "new-group-btn",
    padding: 4,
    radius: "12px",
    preferSide: "right",
  },
  {
    id: "firstMessage",
    tab: "messages",
    target: "chat-composer",
    padding: 0,
    radius: "0px",
    preferSide: "top",
  },
];

export const MODAL_SUB_TOURS: Record<ModalSubTourId, readonly ModalSubStepConfig[]> = {
  agent: [
    { key: "agent_name", target: "agent-field-name", padding: 8, radius: "12px", requireNonEmptyInput: true },
    { key: "agent_role", target: "agent-field-role", padding: 8, radius: "12px" },
    { key: "agent_personality", target: "agent-field-personality", padding: 8, radius: "12px" },
    { key: "agent_provider", target: "agent-field-provider", padding: 8, radius: "12px" },
    { key: "agent_sandbox", target: "agent-field-sandbox", padding: 8, radius: "12px" },
    { key: "agent_model", target: "agent-field-model", padding: 8, radius: "12px" },
    { key: "agent_prompt", target: "agent-field-prompt", padding: 8, radius: "12px" },
    { key: "agent_submit", target: "agent-submit-btn", padding: 4, radius: "12px", isSubmit: true },
  ],
  workspace: [
    { key: "ws_name", target: "ws-field-name", padding: 8, radius: "12px", requireNonEmptyInput: true },
    { key: "ws_folder", target: "ws-field-folder", padding: 8, radius: "12px" },
    { key: "ws_submit", target: "ws-submit-btn", padding: 4, radius: "12px", isSubmit: true },
  ],
  createGroup: [
    { key: "group_meta", target: "group-field-meta", padding: 0, radius: "10px" },
    { key: "group_members", target: "group-field-members", padding: 0, radius: "10px" },
    { key: "group_submit", target: "group-submit-btn", padding: 4, radius: "12px", isSubmit: true },
  ],
};

export const POPOVER_WIDTH = 308;
const VIEWPORT_MARGIN = 16;

export function computePopoverPosition(
  rect: BoxRect | null,
  preferSide: TourStepConfig["preferSide"],
  popoverHeight: number
): { top: number; left: number } {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const popW = Math.min(POPOVER_WIDTH, vw - VIEWPORT_MARGIN * 2);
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

  if (preferSide === "right") {
    const rightSpace = vw - (rect.left + rect.width);
    if (rightSpace >= popW + 24) {
      return {
        left: rect.left + rect.width + 16,
        top: clampTop(rect.top - 8),
      };
    }
    return {
      left: clampLeft(rect.left),
      top: clampTop(rect.top + rect.height + 14),
    };
  }

  if (preferSide === "top") {
    return {
      left: clampLeft(rect.left + rect.width / 2 - popW / 2),
      top: clampTop(rect.top - popH - 16),
    };
  }

  const spaceAbove = rect.top - VIEWPORT_MARGIN;
  const spaceBelow = vh - (rect.top + rect.height) - VIEWPORT_MARGIN;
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

/**
 * Position the field-by-field bubble cleanly alongside `.modal-card` (aligned vertically with the
 * currently highlighted field), falling back to above/below the field on narrow viewports.
 */
export function computeModalSubPopoverPosition(
  fieldRect: BoxRect | null,
  modalRect: BoxRect | null,
  popoverHeight: number
): { top: number; left: number } {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const popW = Math.min(284, vw - VIEWPORT_MARGIN * 2);
  const popH = Math.max(120, popoverHeight || 160);

  const clampTop = (t: number) =>
    Math.max(VIEWPORT_MARGIN, Math.min(vh - popH - VIEWPORT_MARGIN, t));
  const clampLeft = (l: number) =>
    Math.max(VIEWPORT_MARGIN, Math.min(vw - popW - VIEWPORT_MARGIN, l));

  if (modalRect) {
    const rightSpace = vw - (modalRect.left + modalRect.width);
    if (rightSpace >= popW + 24) {
      const anchorTop = fieldRect ? fieldRect.top - 6 : modalRect.top;
      return {
        left: modalRect.left + modalRect.width + 16,
        top: clampTop(anchorTop),
      };
    }
    const leftSpace = modalRect.left;
    if (leftSpace >= popW + 24) {
      const anchorTop = fieldRect ? fieldRect.top - 6 : modalRect.top;
      return {
        left: modalRect.left - popW - 16,
        top: clampTop(anchorTop),
      };
    }
  }

  if (fieldRect) {
    const spaceBelow = vh - (fieldRect.top + fieldRect.height) - VIEWPORT_MARGIN;
    if (spaceBelow >= popH + 12) {
      return {
        left: clampLeft(fieldRect.left),
        top: fieldRect.top + fieldRect.height + 12,
      };
    }
    return {
      left: clampLeft(fieldRect.left),
      top: clampTop(fieldRect.top - popH - 12),
    };
  }

  return {
    left: clampLeft(vw - popW - 20),
    top: clampTop(64),
  };
}
