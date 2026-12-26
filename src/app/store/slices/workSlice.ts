import type { AppSliceCreator, WorkSlice } from "@/app/store/types";
import { ipc } from "@/shared/api/ipcClient";

export const createWorkSlice: AppSliceCreator<WorkSlice> = (set, get) => ({
  workOrders: [],
  pendingInteractions: [],
  workDeliveryDrawerOpen: false,
  activeWorkOrderId: null,
  liveWorkProgress: {},
  workUnitLogs: {},
  workOrderStartedAt: {},

  openWorkDeliveryDock: (orderId = null) =>
    set((s) => ({
      workDeliveryDrawerOpen: true,
      settingsDrawerOpen: false,
      activeWorkOrderId: orderId ?? s.activeWorkOrderId,
    })),

  closeWorkDeliveryDock: () => set({ workDeliveryDrawerOpen: false }),
  selectWorkOrder: (orderId) => set({ activeWorkOrderId: orderId }),

  openWorkOrderInHub: (orderId) =>
    set({
      tab: "work",
      mobileView: "detail",
      activeWorkOrderId: orderId,
      workDeliveryDrawerOpen: false,
      settingsDrawerOpen: false,
    }),

  respondRuntimeInteraction: async (requestId, response) => {
    try {
      await ipc.respondRuntimeInteraction(requestId, response);
      set((s) => ({
        pendingInteractions: s.pendingInteractions.filter((i) => i.request_id !== requestId),
      }));
      return true;
    } catch (err) {
      get().toast((err as Error).message);
      // Reconcile with backend in case the request already timed out or was cancelled.
      void ipc
        .listPendingInteractions()
        .then((list) => set({ pendingInteractions: list }))
        .catch(() => {});
      return false;
    }
  },
});
