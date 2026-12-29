import i18n from "@/i18n";
import {
  loadCollapsedWorkspaces,
  loadPinnedFlyoutTabs,
  loadTaskDrafts,
  saveCollapsedWorkspaces,
  savePinnedFlyoutTabs,
  saveTaskDrafts,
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
  teamSubView: "agents",
  knowledgeSubView: "docs",
  knowledgeExpRootFilter: null,
  settingsNav: "general",
  appsMode: "installed",
  appsMarketplaceType: "featured",
  appsMarketplaceScene: "all",
  appsMarketplaceQuery: "",
  tasksViewMode: "board",
  tasksColumnFilter: "all",
  tasksWorkspaceFilter: null,
  tasksSearchQuery: "",
  taskDrafts: loadTaskDrafts(),
  settingsDrawerOpen: false,
  memoryDrawerOpen: false,
  pulseDrawerOpen: false,
  pulseDrawerTab: "approvals",
  newChatWorkspaceId: null,
  memoryDrawerTab: "milestones",
  milestonePrefill: null,
  pinnedFlyoutTabs: loadPinnedFlyoutTabs(),
  leftSidebarOverrideOpen: false,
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
      const patch: Partial<AppState> = {
        tab,
        mobileView: "list",
        leftSidebarOverrideOpen: false,
      };
      if (tab !== prevTab) {
        patch.localFileDockTarget = null;
        patch.localFileDockHistory = [];
      }
      if (tab !== "messages") {
        patch.settingsDrawerOpen = false;
        patch.memoryDrawerOpen = false;
        patch.pulseDrawerOpen = false;
        patch.milestonePrefill = null;
        patch.projectSpaceDrawerOpen = false;
        patch.workDeliveryDrawerOpen = false;
      }
      if (tab === "projectSpace") {
        patch.activeProjectSpaceRootId = null;
        patch.projectSpaceSelectedDocId = null;
        patch.knowledgeSubView = "docs";
      }
      if (tab === "apps" && FEATURE_FLAGS.VAULT_ENABLED) {
        patch.vaultSubTab = "skills";
        patch.vaultSelection = { kind: "skills" };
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
      tab: "projectSpace",
      knowledgeSubView: "experiences",
      knowledgeExpRootFilter: cleanRoot || null,
      activeProjectSpaceRootId: null,
      projectSpaceSelectedDocId: null,
      mobileView: "list",
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      pulseDrawerOpen: false,
      milestonePrefill: null,
      projectSpaceDrawerOpen: false,
      workDeliveryDrawerOpen: false,
      localFileDockTarget: null,
      localFileDockHistory: [],
      leftSidebarOverrideOpen: false,
    });
  },
  setKnowledgeSubView: (knowledgeSubView, rootWorkspaceId = null) =>
    set((s) => ({
      tab: "projectSpace",
      knowledgeSubView,
      knowledgeExpRootFilter: rootWorkspaceId,
      activeProjectSpaceRootId:
        knowledgeSubView === "experiences" ? null : s.activeProjectSpaceRootId,
    })),
  setSettingsNav: (settingsNav) => set({ tab: "settings", settingsNav }),
  setSearchQuery: (q) => set({ searchQuery: q }),
  setSettingsDrawerOpen: (open) =>
    set((s) => ({
      settingsDrawerOpen: open,
      memoryDrawerOpen: open ? false : s.memoryDrawerOpen,
      pulseDrawerOpen: open ? false : s.pulseDrawerOpen,
      leftSidebarOverrideOpen: false,
    })),
  setPulseDrawerOpen: (open) =>
    set((s) => ({
      pulseDrawerOpen: open,
      settingsDrawerOpen: open ? false : s.settingsDrawerOpen,
      memoryDrawerOpen: open ? false : s.memoryDrawerOpen,
      leftSidebarOverrideOpen: false,
    })),
  openPulseDrawer: (tab) =>
    set((s) => ({
      pulseDrawerOpen: true,
      pulseDrawerTab: tab ?? s.pulseDrawerTab,
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      leftSidebarOverrideOpen: false,
    })),
  startNewChiefChat: (workspaceId = null) =>
    set({
      tab: "messages",
      activeRoomId: null,
      messages: [],
      newChatWorkspaceId: workspaceId,
      mobileView: "detail",
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      pulseDrawerOpen: false,
      roomDocDockTarget: null,
      projectSpaceDrawerOpen: false,
      workDeliveryDrawerOpen: false,
      leftSidebarOverrideOpen: false,
    }),
  openMemoryDrawer: (tab, prefill = null) =>
    set((s) => ({
      settingsDrawerOpen: false,
      pulseDrawerOpen: false,
      memoryDrawerOpen: true,
      memoryDrawerTab: tab ?? s.memoryDrawerTab,
      milestonePrefill: prefill,
      leftSidebarOverrideOpen: false,
    })),
  closeMemoryDrawer: () =>
    set({ memoryDrawerOpen: false, milestonePrefill: null, leftSidebarOverrideOpen: false }),
  clearMilestonePrefill: () => set({ milestonePrefill: null }),

  toggleFlyoutPinned: (targetTab) => {
    const cur = get().pinnedFlyoutTabs;
    const exists = cur.includes(targetTab);
    const next = exists ? cur.filter((t) => t !== targetTab) : [...cur, targetTab];
    savePinnedFlyoutTabs(next);
    set({ pinnedFlyoutTabs: next, leftSidebarOverrideOpen: false });
  },

  setLeftSidebarOverrideOpen: (leftSidebarOverrideOpen) => set({ leftSidebarOverrideOpen }),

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
    set({
      activeAgentId: agentId,
      teamSubView: "agents",
      mobileView: agentId ? "detail" : "list",
    }),
  setTeamSubView: (teamSubView) =>
    set({
      teamSubView,
      mobileView: teamSubView === "cli" ? "detail" : "list",
    }),
  openTeamCliAccess: () =>
    set({
      tab: "contacts",
      teamSubView: "cli",
      mobileView: "detail",
      leftSidebarOverrideOpen: false,
    }),
  setAppsMode: (appsMode) => set({ appsMode }),
  setAppsMarketplaceType: (appsMarketplaceType) =>
    set({ tab: "apps", appsMode: "marketplace", appsMarketplaceType }),
  setAppsMarketplaceScene: (appsMarketplaceScene) =>
    set({ tab: "apps", appsMode: "marketplace", appsMarketplaceScene }),
  setAppsMarketplaceQuery: (appsMarketplaceQuery) => set({ appsMarketplaceQuery }),
  setTasksViewMode: (tasksViewMode) => set({ tasksViewMode, activeWorkOrderId: null }),
  setTasksColumnFilter: (tasksColumnFilter) =>
    set({
      tab: "work",
      activeWorkOrderId: null,
      tasksColumnFilter,
    }),
  setTasksWorkspaceFilter: (tasksWorkspaceFilter) =>
    set({
      tab: "work",
      activeWorkOrderId: null,
      tasksWorkspaceFilter,
    }),
  setTasksSearchQuery: (tasksSearchQuery) => set({ tasksSearchQuery }),
  saveTaskDraft: (draft) => {
    const cur = get().taskDrafts;
    const exists = cur.some((d) => d.id === draft.id);
    const next = exists
      ? cur.map((d) => (d.id === draft.id ? draft : d))
      : [draft, ...cur];
    saveTaskDrafts(next);
    set({ taskDrafts: next });
  },
  deleteTaskDraft: (draftId) => {
    const next = get().taskDrafts.filter((d) => d.id !== draftId);
    saveTaskDrafts(next);
    set({ taskDrafts: next });
  },
  openProviderSetup: (providerId) =>
    set({
      tab: "contacts",
      teamSubView: "cli",
      mobileView: "detail",
      setupProviderId: providerId,
    }),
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
