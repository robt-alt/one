import i18n from "@/i18n";
import {
  loadCollapsedWorkspaces,
  saveCollapsedWorkspaces,
} from "@/app/store/persistence";
import type { AppSliceCreator, AppState, UiSlice } from "@/app/store/types";
import { ipc } from "@/shared/api/ipcClient";
import { getConnectionSnapshot } from "@/shared/api/runtimeEnv";
import { FEATURE_FLAGS } from "@/shared/config/features";
import { loadUserProfile, saveUserProfile } from "@/shared/utils/userProfile";

let toastSeq = 1;

const initialConn = getConnectionSnapshot();

export const createUiSlice: AppSliceCreator<UiSlice> = (set, get) => ({
  tab: "messages",
  mobileView: "list",
  transportMode: initialConn.mode,
  connectionStatus: initialConn.status,
  remoteServerUrl: initialConn.serverUrl,
  remoteConnectionError: initialConn.lastError,
  remoteSetupOpen: false,
  remoteTunnelStatus: null,
  remoteNodes: [],
  remoteEdgeStatus: null,
  vaultSubTab: "memories",
  vaultSelection: { kind: "global" },
  searchQuery: "",
  userProfile: loadUserProfile(),
  activeAgentId: null,
  settingsDrawerOpen: false,
  memoryDrawerOpen: false,
  memoryDrawerTab: "milestones",
  milestonePrefill: null,
  collapsedWorkspaces: loadCollapsedWorkspaces(),
  activeModal: null,
  setupProviderId: null,
  lightboxUrl: null,
  toasts: [],

  syncDocumentTitle: () => {
    const total = get().rooms.reduce(
      (sum, r) => sum + Math.max(0, Number(r.unread_count || 0)),
      0
    );
    const base = i18n.t("common:appName");
    document.title = total > 0 ? `(${total > 99 ? "99+" : total}) ${base}` : base;
  },

  updateUserProfile: (patch) => {
    const next = { ...get().userProfile, ...patch };
    saveUserProfile(next);
    set({ userProfile: next });
    if (patch.avatarUrl !== undefined) {
      void ipc.updateSettings({ user_avatar_url: next.avatarUrl }).catch(() => {});
    }
  },

  setTab: (tab) => {
    if (!FEATURE_FLAGS.VAULT_ENABLED && tab === "vault") {
      return;
    }
    const prevTab = get().tab;
    set((s) => {
      const patch: Partial<AppState> = { tab, mobileView: "list" };
      if (tab !== prevTab) {
        patch.localFileDockTarget = null;
        patch.localFileDockHistory = [];
      }
      if (tab !== "messages") {
        patch.settingsDrawerOpen = false;
        patch.memoryDrawerOpen = false;
        patch.milestonePrefill = null;
        patch.projectSpaceDrawerOpen = false;
        patch.workDeliveryDrawerOpen = false;
      }
      if (tab === "projectSpace") {
        patch.activeProjectSpaceRootId = null;
        patch.projectSpaceSelectedDocId = null;
      }
      return s.tab === tab && s.mobileView === "list" && tab !== "projectSpace" ? {} : patch;
    });
    if (tab === "messages") {
      const activeId = get().activeRoomId;
      if (activeId) {
        const room = get().rooms.find((r) => r.id === activeId);
        if (room && room.unread_count > 0) {
          void get().markRoomRead(activeId);
        }
      }
    }
  },

  setMobileView: (mobileView) => set({ mobileView }),

  syncConnectionState: (patch) =>
    set((s) => {
      if (
        s.transportMode === patch.transportMode &&
        s.connectionStatus === patch.connectionStatus &&
        s.remoteServerUrl === patch.remoteServerUrl &&
        s.remoteConnectionError === patch.remoteConnectionError
      ) {
        return {};
      }
      return patch;
    }),

  openRemoteSetup: () => set({ remoteSetupOpen: true }),
  closeRemoteSetup: () => set({ remoteSetupOpen: false }),
  setRemoteTunnelStatus: (remoteTunnelStatus) => set({ remoteTunnelStatus }),
  setRemoteNodes: (remoteNodes) => set({ remoteNodes }),
  setRemoteEdgeStatus: (remoteEdgeStatus) => set({ remoteEdgeStatus }),

  setVaultSubTab: (sub) =>
    set((s) => ({
      vaultSubTab: sub,
      vaultSelection:
        sub === "skills"
          ? { kind: "skills" }
          : s.vaultSelection.kind === "skills"
            ? { kind: "global" }
            : s.vaultSelection,
    })),
  setVaultSelection: (sel) =>
    set({
      vaultSelection: sel,
      vaultSubTab: sel.kind === "skills" ? "skills" : "memories",
      mobileView: "detail",
    }),
  openProjectVault: (rootWorkspaceId) => {
    if (!FEATURE_FLAGS.VAULT_ENABLED) return;
    const cleanRoot = (rootWorkspaceId || "").trim();
    set({
      tab: "vault",
      mobileView: "detail",
      vaultSubTab: "memories",
      vaultSelection: cleanRoot
        ? { kind: "project", rootWorkspaceId: cleanRoot }
        : { kind: "global" },
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      milestonePrefill: null,
      projectSpaceDrawerOpen: false,
      workDeliveryDrawerOpen: false,
      localFileDockTarget: null,
      localFileDockHistory: [],
    });
  },
  setSearchQuery: (q) => set({ searchQuery: q }),
  setSettingsDrawerOpen: (open) =>
    set((s) => ({
      settingsDrawerOpen: open,
      memoryDrawerOpen: open ? false : s.memoryDrawerOpen,
    })),
  openMemoryDrawer: (tab, prefill = null) =>
    set((s) => ({
      settingsDrawerOpen: false,
      memoryDrawerOpen: true,
      memoryDrawerTab: tab ?? s.memoryDrawerTab,
      milestonePrefill: prefill,
    })),
  closeMemoryDrawer: () => set({ memoryDrawerOpen: false, milestonePrefill: null }),
  clearMilestonePrefill: () => set({ milestonePrefill: null }),

  toggleWorkspaceCollapsed: (wsId) => {
    const cur = get().collapsedWorkspaces;
    const next = cur.includes(wsId) ? cur.filter((id) => id !== wsId) : [...cur, wsId];
    saveCollapsedWorkspaces(next);
    set({ collapsedWorkspaces: next });
  },

  expandWorkspaces: (wsIds) => {
    if (!wsIds.length) return;
    const cur = get().collapsedWorkspaces;
    const removeSet = new Set(wsIds);
    const next = cur.filter((id) => !removeSet.has(id));
    if (next.length !== cur.length) {
      saveCollapsedWorkspaces(next);
      set({ collapsedWorkspaces: next });
    }
  },

  selectAgent: (agentId) =>
    set({ activeAgentId: agentId, mobileView: agentId ? "detail" : "list" }),
  openProviderSetup: (providerId) => set({ tab: "settings", setupProviderId: providerId }),
  closeProviderSetup: () => set({ setupProviderId: null }),
  openModal: (modal) => {
    if (
      !FEATURE_FLAGS.VAULT_ENABLED &&
      modal &&
      (modal.type === "memory" || modal.type === "skill")
    ) {
      return;
    }
    set({ activeModal: modal });
  },
  closeModal: () => set({ activeModal: null }),
  openLightbox: (url) => set({ lightboxUrl: url }),

  toast: (text) => {
    const id = toastSeq++;
    set((s) => ({ toasts: [...s.toasts, { id, text }] }));
    window.setTimeout(() => {
      set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
    }, 2800);
  },
});
