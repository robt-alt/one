import { create } from "zustand";
import { dispatchDomainEvent } from "@/app/store/events/dispatchDomainEvent";
import { createAutomationSlice } from "@/app/store/slices/automationSlice";
import { createChatSlice } from "@/app/store/slices/chatSlice";
import { createPlatformSlice } from "@/app/store/slices/platformSlice";
import { createProjectSpaceSlice } from "@/app/store/slices/projectSpaceSlice";
import { createUiSlice } from "@/app/store/slices/uiSlice";
import { createWorkSlice } from "@/app/store/slices/workSlice";
import type { AppState } from "@/app/store/types";

export type {
  ActiveModal,
  AppState,
  BootstrapStage,
  ChiefChatPrefill,
  CreateWorkOrderPrefill,
  DocContextWeight,
  ToastItem,
} from "@/app/store/types";

export const useAppStore = create<AppState>((set, get, store) => ({
  ...createUiSlice(set, get, store),
  ...createChatSlice(set, get, store),
  ...createProjectSpaceSlice(set, get, store),
  ...createWorkSlice(set, get, store),
  ...createAutomationSlice(set, get, store),
  ...createPlatformSlice(set, get, store),
  handleDomainEvent: (payload) => dispatchDomainEvent(payload, set, get),
}));
