import i18n from "@/i18n";
import {
  loadAgentShareConfigs,
  loadAgentSquads,
  loadCollapsedWorkspaces,
  loadExternalNotifChannels,
  loadLocalModeChosen,
  loadPinnedFlyoutTabs,
  loadTaskDrafts,
  saveAgentShareConfigs,
  saveAgentSquads,
  saveCollapsedWorkspaces,
  saveExternalNotifChannels,
  saveLocalModeChosen,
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
  tab: "work",
  mobileView: "list",
  transportMode: initialConn.mode,
  connectionStatus: initialConn.status,
  remoteServerUrl: initialConn.serverUrl,
  remoteConnectionError: initialConn.lastError,
  remoteSetupOpen: false,
  cloudLoginOpen: false,
  cloudLoginOptions: null,
  localModeChosen: loadLocalModeChosen(),
  remoteTunnelStatus: null,
  remoteNodes: [],
  remoteEdgeStatus: null,
  vaultSubTab: "memories",
  vaultSelection: { kind: "global" },
  searchQuery: "",
  userProfile: loadUserProfile(),
  activeAgentId: null,
  teamSubView: "squads",
  activeHumanTeamId: null,
  agentSquads: loadAgentSquads(),
  agentShareConfigs: loadAgentShareConfigs(),
  borrowedLeases: [],
  humanTeams: [],
  humanMembers: [],
  externalNotifChannels: loadExternalNotifChannels(),
  knowledgeSubView: "docs",
  knowledgeExpRootFilter: null,
  settingsNav: "general",
  appsMode: "installed",
  appsMarketplaceType: "featured",
  appsMarketplaceScene: "all",
  appsMarketplaceQuery: "",
  tasksViewMode: "board",
  tasksColumnFilter: "all",
  tasksColumnFocusSeq: 0,
  tasksWorkspaceFilter: null,
  tasksSearchQuery: "",
  taskDrafts: loadTaskDrafts(),
  settingsDrawerOpen: false,
  memoryDrawerOpen: false,
  pulseDrawerOpen: false,
  pulseDrawerTab: "approvals",
  newChatWorkspaceId: null,
  newChatPrefill: null,
  memoryDrawerTab: "milestones",
  milestonePrefill: null,
  pinnedFlyoutTabs: loadPinnedFlyoutTabs(),
  leftSidebarOverrideOpen: false,
  collapsedWorkspaces: loadCollapsedWorkspaces(),
  activeModal: null,
  setupProviderId: null,
  localModelsModalTab: null,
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
      if (tab === "work") {
        patch.activeWorkOrderId = null;
        patch.activeWorkOrderLayer = "l1";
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
      const alreadyAtWorkRoot =
        tab === "work" && s.activeWorkOrderId === null && s.activeWorkOrderLayer === "l1";
      const alreadyAtSpaceRoot =
        tab === "projectSpace" &&
        s.activeProjectSpaceRootId === null &&
        s.projectSpaceSelectedDocId === null &&
        s.knowledgeSubView === "docs";
      return s.tab === tab &&
        s.mobileView === "list" &&
        (tab !== "work" || alreadyAtWorkRoot) &&
        (tab !== "projectSpace" || alreadyAtSpaceRoot)
        ? {}
        : patch;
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
  openCloudLogin: (options) =>
    set({
      cloudLoginOpen: true,
      cloudLoginOptions: options ?? null,
      activeModal: null,
    }),
  closeCloudLogin: () => set({ cloudLoginOpen: false, cloudLoginOptions: null }),
  chooseLocalMode: () => {
    saveLocalModeChosen(true);
    set({
      localModeChosen: true,
      cloudLoginOpen: false,
      cloudLoginOptions: null,
    });
  },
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
  startNewChiefChat: (workspaceId = null, prefill = null) =>
    set({
      tab: "messages",
      activeRoomId: null,
      messages: [],
      newChatWorkspaceId: workspaceId,
      newChatPrefill: prefill
        ? {
            workspaceId,
            prompt: prefill.prompt,
            docIds: prefill.docIds,
          }
        : null,
      mobileView: "detail",
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      pulseDrawerOpen: false,
      roomDocDockTarget: null,
      projectSpaceDrawerOpen: false,
      workDeliveryDrawerOpen: false,
      leftSidebarOverrideOpen: false,
    }),
  clearNewChatPrefill: () => set({ newChatPrefill: null }),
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
      tab: "contacts",
      activeAgentId: agentId,
      teamSubView: "allAgents",
      mobileView: agentId ? "detail" : "list",
    }),
  setTeamSubView: (teamSubView) =>
    set({
      tab: "contacts",
      teamSubView,
      activeAgentId: null,
      mobileView: teamSubView === "cli" ? "detail" : "list",
    }),
  setActiveHumanTeamId: (activeHumanTeamId) =>
    set({
      tab: "contacts",
      teamSubView: "humanTeams",
      activeHumanTeamId,
      activeAgentId: null,
    }),
  openTeamCliAccess: () =>
    set({
      tab: "contacts",
      teamSubView: "cli",
      activeAgentId: null,
      mobileView: "detail",
      leftSidebarOverrideOpen: false,
    }),
  openTeamLocalModels: (tab = "gguf") =>
    set({
      tab: "contacts",
      teamSubView: "cli",
      activeAgentId: null,
      mobileView: "detail",
      leftSidebarOverrideOpen: false,
      localModelsModalTab: tab,
    }),
  closeTeamLocalModels: () => set({ localModelsModalTab: null }),
  saveAgentSquad: (squad) => {
    const cur = get().agentSquads;
    const exists = cur.some((s) => s.id === squad.id);
    const next = exists ? cur.map((s) => (s.id === squad.id ? squad : s)) : [squad, ...cur];
    saveAgentSquads(next);
    set({ agentSquads: next });
  },
  deleteAgentSquad: (squadId) => {
    const next = get().agentSquads.filter((s) => s.id !== squadId);
    saveAgentSquads(next);
    set({ agentSquads: next });
  },
  setAgentShareConfig: (cfg) => {
    const next = { ...get().agentShareConfigs, [cfg.agentId]: cfg };
    saveAgentShareConfigs(next);
    set({ agentShareConfigs: next });
  },
  addBorrowedLease: (lease) => {
    if (get().cloudAuth.mode !== "signed_in") return;
    const cur = get().borrowedLeases.filter((l) => l.id !== lease.id);
    set({ borrowedLeases: [lease, ...cur] });
  },
  removeBorrowedLease: (leaseId) => {
    const next = get().borrowedLeases.filter((l) => l.id !== leaseId);
    set({ borrowedLeases: next });
  },
  saveHumanTeam: (team) => {
    if (get().cloudAuth.mode !== "signed_in") return;
    const cur = get().humanTeams;
    const exists = cur.some((t) => t.id === team.id);
    const next = exists ? cur.map((t) => (t.id === team.id ? team : t)) : [...cur, team];
    set({ humanTeams: next });
  },
  deleteHumanTeam: (teamId) => {
    const nextTeams = get().humanTeams.filter((t) => t.id !== teamId);
    const nextMembers = get().humanMembers.filter((m) => m.teamId !== teamId);
    set((s) => ({
      humanTeams: nextTeams,
      humanMembers: nextMembers,
      activeHumanTeamId: s.activeHumanTeamId === teamId ? null : s.activeHumanTeamId,
    }));
  },
  saveHumanMember: (member) => {
    if (get().cloudAuth.mode !== "signed_in") return;
    const cur = get().humanMembers;
    const exists = cur.some((m) => m.id === member.id);
    const next = exists ? cur.map((m) => (m.id === member.id ? member : m)) : [...cur, member];
    set({ humanMembers: next });
  },
  deleteHumanMember: (memberId) => {
    const next = get().humanMembers.filter((m) => m.id !== memberId);
    set({ humanMembers: next });
  },
  saveExternalNotifChannel: (channel) => {
    const cur = get().externalNotifChannels;
    const exists = cur.some((c) => c.id === channel.id);
    const next = exists ? cur.map((c) => (c.id === channel.id ? channel : c)) : [...cur, channel];
    saveExternalNotifChannels(next);
    set({ externalNotifChannels: next });
  },
  deleteExternalNotifChannel: (channelId) => {
    const next = get().externalNotifChannels.filter((c) => c.id !== channelId);
    saveExternalNotifChannels(next);
    set({ externalNotifChannels: next });
  },
  setAppsMode: (appsMode) => set({ appsMode }),
  setAppsMarketplaceType: (appsMarketplaceType) =>
    set({ tab: "apps", appsMode: "marketplace", appsMarketplaceType }),
  setAppsMarketplaceScene: (appsMarketplaceScene) =>
    set({ tab: "apps", appsMode: "marketplace", appsMarketplaceScene }),
  setAppsMarketplaceQuery: (appsMarketplaceQuery) => set({ appsMarketplaceQuery }),
  setTasksViewMode: (tasksViewMode) => set({ tasksViewMode, activeWorkOrderId: null }),
  setTasksColumnFilter: (tasksColumnFilter) =>
    set((s) => ({
      tab: "work",
      activeWorkOrderId: null,
      tasksColumnFilter,
      tasksColumnFocusSeq: s.tasksColumnFocusSeq + 1,
    })),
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
  saveTaskOrderMeta: (orderId, patch) => {
    const { parentOrderId, dependsOnOrderIds, rawInput, orderId: _omit, ...rest } = patch;
    const taskMetaPatch: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(rest)) {
      taskMetaPatch[k] = v === undefined ? null : v;
    }
    const rpcPatch: Record<string, unknown> = {};
    if (parentOrderId !== undefined) rpcPatch.parent_order_id = parentOrderId || "";
    if (dependsOnOrderIds !== undefined) rpcPatch.depends_on_order_ids = dependsOnOrderIds;
    if (rawInput !== undefined) rpcPatch.raw_input = rawInput;
    if (Object.keys(taskMetaPatch).length > 0) rpcPatch.task_meta_patch = taskMetaPatch;

    if (Object.keys(rpcPatch).length === 0) return Promise.resolve();

    // Optimistic update directly on SQLite-backed `workOrders` state (single source of truth).
    set((s) => ({
      workOrders: s.workOrders.map((w) => {
        if (w.id !== orderId) return w;
        const nextMeta: Record<string, unknown> = { ...(w.task_meta || {}) };
        for (const [k, v] of Object.entries(taskMetaPatch)) {
          if (v === null) {
            delete nextMeta[k];
          } else {
            nextMeta[k] = v;
          }
        }
        return {
          ...w,
          parent_order_id:
            parentOrderId !== undefined ? parentOrderId || "" : w.parent_order_id,
          depends_on_order_ids:
            dependsOnOrderIds !== undefined ? dependsOnOrderIds : w.depends_on_order_ids,
          raw_input: rawInput !== undefined ? rawInput : w.raw_input,
          task_meta: nextMeta,
        };
      }),
    }));

    return ipc
      .updateWorkOrderMeta(orderId, rpcPatch)
      .then((fresh) => {
        if (!fresh) return;
        set((s) => ({
          workOrders: s.workOrders.map((w) => (w.id === fresh.id ? fresh : w)),
        }));
      })
      .catch(() => {});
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
