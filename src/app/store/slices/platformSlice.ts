import { applyLocale } from "@/i18n";
import {
  pruneRoomMessagesCache,
  saveCollapsedWorkspaces,
  saveLastActiveRoomId,
  saveLocalModeChosen,
  setCachedRoomMessages,
} from "@/app/store/persistence";
import {
  INITIAL_CLOUD_AUTH,
  INITIAL_SETTINGS,
  type AppSliceCreator,
  type PlatformSlice,
} from "@/app/store/types";
import { clearSpaceAutomationState } from "@/features/automation/automationStorage";
import { notifyWsSpaceChanged } from "@/shared/api/eventBridge";
import { ipc, remoteApi, setClientActiveSpaceId } from "@/shared/api/ipcClient";
import type {
  CloudTeam,
  CloudTeamMember,
  CreateSpaceInput,
  HumanMember,
  HumanTeam,
  Message,
  Space,
  SpaceSnapshot,
  TeamWorkspaceSnapshot,
  UpdateSpaceInput,
} from "@/shared/types/domain";
import { DEFAULT_SPACE_ID } from "@/shared/types/domain";
import { getAncestorWorkspaceIds } from "@/shared/utils/workspaceTree";

function mapCloudTeamToHumanTeam(ct: CloudTeam): HumanTeam {
  return {
    id: ct.id,
    name: ct.name,
    description: ct.description || "",
    workspaceIds: [],
    relation: ct.my_role === "owner" ? "created" : "joined",
    myRole: ct.my_role,
    ownerUserId: ct.owner_user_id,
    ownerName: ct.owner_name || undefined,
    memberCount: ct.member_count,
    inviteCode: ct.active_invite_code || undefined,
    createdAt: ct.created_at,
    updatedAt: ct.updated_at,
  };
}

function mapCloudMemberToHumanMember(cm: CloudTeamMember): HumanMember {
  const displayName = cm.display_name?.trim() || cm.email;
  return {
    id: `${cm.team_id}:${cm.user_id}`,
    userId: cm.user_id,
    teamId: cm.team_id,
    email: cm.email,
    name: displayName,
    roleTitle: cm.role_title || "",
    teamRole: cm.team_role,
    avatarText: displayName.slice(0, 1).toUpperCase(),
    avatarUrl: cm.avatar_url || undefined,
    isSelf: cm.is_self,
    online: Boolean(cm.online),
    sharedAgents: (cm.shared_agents || []).map((o) => ({
      id: o.id,
      name: o.name,
      roleKey: o.role_key,
      description: o.description || "",
      avatarEmoji: o.avatar_emoji || o.name.slice(0, 1),
      avatarColor: o.avatar_color || "#2563eb",
      allowClone: o.allow_clone,
      allowFull: o.allow_full,
      remoteNodeId: o.remote_node_id || undefined,
    })),
    createdAt: cm.joined_at,
  };
}

let bootstrapInFlight: Promise<void> | null = null;
let localRuntimeInFlight: Promise<void> | null = null;
let localRuntimeLastFetchedAt = 0;
let spaceSummariesTimer: number | null = null;
const LOCAL_RUNTIME_CACHE_TTL_MS = 30_000;

export const createPlatformSlice: AppSliceCreator<PlatformSlice> = (set, get) => ({
  ready: false,
  bootstrapping: false,
  bootstrapStage: "connecting",
  bootstrapError: null,
  providers: [],
  defaultWorkspace: "",
  uploadsDir: "",
  settings: INITIAL_SETTINGS,
  activeSpaceId: DEFAULT_SPACE_ID,
  spaces: [],
  spaceSummaries: [],
  switchingSpace: false,
  agents: [],
  memories: [],
  skills: [],
  localRuntime: null,
  downloadState: null,
  providerInstallStates: {},
  providerInstallStartedAt: {},
  maintenanceState: null,
  maintenanceStartedAt: 0,
  appUpdateState: null,
  appUpdateStartedAt: 0,
  cloudAuth: INITIAL_CLOUD_AUTH,
  cloudTeamsLoading: false,
  cloudTeamsSynced: false,
  cloudTeamsError: null,

  applySpaceSnapshot: (snapshot: SpaceSnapshot) => {
    const thinkingByRoom: Record<string, string[]> = {};
    for (const r of snapshot.rooms) {
      const busy = r.members
        .filter((m) => m.session?.status === "thinking")
        .map((m) => m.id);
      if (busy.length) thinkingByRoom[r.id] = busy;
    }
    pruneRoomMessagesCache(new Set(snapshot.rooms.map((r) => r.id)));
    saveLastActiveRoomId(null);

    set((s) => ({
      activeSpaceId: snapshot.active_space_id || DEFAULT_SPACE_ID,
      spaces: snapshot.spaces || [],
      spaceSummaries: snapshot.space_summaries || [],
      switchingSpace: false,
      settings: {
        ...s.settings,
        active_space_id: snapshot.active_space_id || DEFAULT_SPACE_ID,
      },
      workspaces: snapshot.workspaces || [],
      rooms: snapshot.rooms || [],
      projectDocs: snapshot.project_docs || [],
      projectDocProposals: snapshot.project_doc_proposals || [],
      memories: snapshot.memories || [],
      workOrders: snapshot.work_orders || [],
      pendingInteractions: snapshot.pending_interactions || [],
      // Reset all space-bound transient selection & drawers so zero stale state crosses spaces.
      activeRoomId: null,
      messages: [],
      jumpTarget: null,
      composerDraft: "",
      composerRefsByRoom: {},
      thinkingByRoom,
      roomBusyStartedAt: {},
      liveTraces: {},
      adminRoutingByTrace: {},
      roomMemoryRevisionByRoom: {},
      roomDocsByRoom: {},
      roomDocDockTarget: null,
      activeProjectSpaceRootId: null,
      projectSpaceDrawerOpen: false,
      projectSpaceSelectedDocId: null,
      localFileDockTarget: null,
      localFileDockHistory: [],
      workDeliveryDrawerOpen: false,
      activeWorkOrderId: null,
      liveWorkProgress: {},
      workUnitLogs: {},
      workOrderStartedAt: {},
      tasksWorkspaceFilter: null,
      knowledgeExpRootFilter: null,
      newChatWorkspaceId: null,
      newChatPrefill: null,
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      pulseDrawerOpen: false,
    }));
    const resolvedSpaceId = snapshot.active_space_id || DEFAULT_SPACE_ID;
    setClientActiveSpaceId(resolvedSpaceId);
    notifyWsSpaceChanged(resolvedSpaceId);
    get().syncAutomationForSpace(resolvedSpaceId);
    get().syncDocumentTitle();
  },

  switchSpace: async (spaceId: string) => {
    const clean = spaceId.trim();
    if (!clean || clean === get().activeSpaceId || get().switchingSpace) return;
    set({ switchingSpace: true });
    try {
      const snap = await ipc.switchSpace(clean);
      get().applySpaceSnapshot(snap);
    } catch (e) {
      set({ switchingSpace: false });
      throw e;
    }
  },

  createSpace: async (input: CreateSpaceInput, switchAfter = true): Promise<Space> => {
    const created = await ipc.createSpace(input);
    if (switchAfter) {
      const snap = await ipc.switchSpace(created.id);
      get().applySpaceSnapshot(snap);
    } else {
      await get().refreshSpaceSummaries();
    }
    return created;
  },

  updateSpace: async (spaceId: string, patch: UpdateSpaceInput): Promise<Space> => {
    const updated = await ipc.updateSpace(spaceId, patch);
    set((s) => ({
      spaces: s.spaces.map((sp) => (sp.id === updated.id ? updated : sp)),
    }));
    return updated;
  },

  deleteSpace: async (spaceId: string): Promise<void> => {
    const snap = await ipc.deleteSpace(spaceId);
    clearSpaceAutomationState(spaceId);
    get().applySpaceSnapshot(snap);
  },

  refreshSpaceSummaries: async (): Promise<void> => {
    if (spaceSummariesTimer !== null) {
      window.clearTimeout(spaceSummariesTimer);
      spaceSummariesTimer = null;
    }
    spaceSummariesTimer = window.setTimeout(() => {
      spaceSummariesTimer = null;
      void ipc
        .listSpaceSummaries()
        .then((spaceSummaries) => set({ spaceSummaries }))
        .catch(() => {});
    }, 180);
  },

  setCloudAuth: (auth) => {
    set((s) => ({
      cloudAuth: auth,
      ...(auth.mode !== "signed_in"
        ? {
            humanTeams: [],
            humanMembers: [],
            borrowedLeases: [],
            activeHumanTeamId: null,
            cloudTeamsLoading: false,
            cloudTeamsSynced: false,
            cloudTeamsError: null,
            teamOnboardingOpen: false,
          }
        : {}),
      userProfile:
        auth.mode === "signed_in" && auth.user && !s.userProfile.defaultNickname.trim()
          ? { ...s.userProfile, defaultNickname: auth.user.display_name }
          : s.userProfile,
    }));
  },

  refreshCloudTeams: async (): Promise<TeamWorkspaceSnapshot | null> => {
    if (get().cloudAuth.mode !== "signed_in") {
      set({
        humanTeams: [],
        humanMembers: [],
        borrowedLeases: [],
        activeHumanTeamId: null,
        cloudTeamsLoading: false,
        cloudTeamsSynced: false,
        cloudTeamsError: null,
      });
      return null;
    }
    set({ cloudTeamsLoading: true, cloudTeamsError: null });
    try {
      const snap = await ipc.cloudGetTeamSnapshot();
      const nextTeams = (snap.teams || []).map(mapCloudTeamToHumanTeam);
      const nextMembers = (snap.members || [])
        .filter((m) => !m.is_self)
        .map(mapCloudMemberToHumanMember);
      set((s) => {
        const activeStillValid =
          s.activeHumanTeamId && nextTeams.some((tm) => tm.id === s.activeHumanTeamId);
        return {
          humanTeams: nextTeams,
          humanMembers: nextMembers,
          activeHumanTeamId: activeStillValid ? s.activeHumanTeamId : null,
          cloudTeamsLoading: false,
          cloudTeamsSynced: true,
          cloudTeamsError: null,
        };
      });
      return snap;
    } catch (e) {
      set({
        cloudTeamsLoading: false,
        cloudTeamsError: (e as Error).message,
      });
      return null;
    }
  },

  cloudLogout: async () => {
    const nextAuth = await ipc.cloudLogout();
    saveLocalModeChosen(true);
    set({ localModeChosen: true });
    get().setCloudAuth(nextAuth);
  },

  bootstrap: async () => {
    if (bootstrapInFlight) {
      return bootstrapInFlight;
    }
    set({ bootstrapping: true, bootstrapError: null, bootstrapStage: "loading_data" });
    bootstrapInFlight = (async () => {
      try {
        const data = await ipc.bootstrap();
        applyLocale(data.settings.locale || "zh-CN");
        const thinkingByRoom: Record<string, string[]> = {};
        for (const r of data.rooms) {
          const busy = r.members
            .filter((m) => m.session?.status === "thinking")
            .map((m) => m.id);
          if (busy.length) thinkingByRoom[r.id] = busy;
        }

        // On fresh launch, keep activeRoomId null so entering Chat opens 04-D Chief Home
        // while the app itself lands on the primary Tasks board (`tab: "work"`).
        const curRoomId = get().activeRoomId;
        const initialRoom =
          curRoomId ? data.rooms.find((r) => r.id === curRoomId) || null : null;
        const initialRoomId = initialRoom?.id || null;
        saveLastActiveRoomId(initialRoomId);
        const curAgentId = get().activeAgentId;
        const initialAgentId =
          curAgentId && data.agents.some((a) => a.id === curAgentId)
            ? curAgentId
            : data.agents[0]?.id || null;

        // Ensure the restored room's workspace branch is expanded on the very first frame.
        let nextCollapsedWorkspaces = get().collapsedWorkspaces;
        if (initialRoom?.workspace_id) {
          const expandSet = new Set([
            initialRoom.workspace_id,
            ...getAncestorWorkspaceIds(data.workspaces, initialRoom.workspace_id),
          ]);
          const filtered = nextCollapsedWorkspaces.filter((id) => !expandSet.has(id));
          if (filtered.length !== nextCollapsedWorkspaces.length) {
            saveCollapsedWorkspaces(filtered);
            nextCollapsedWorkspaces = filtered;
          }
        }

        let initialMessages: Message[] = [];
        if (initialRoomId) {
          set({ bootstrapStage: "loading_room" });
          try {
            initialMessages = await ipc.listMessages(initialRoomId);
            setCachedRoomMessages(initialRoomId, initialMessages);
          } catch {
            initialMessages = [];
          }
        }

        const hasLegacyExistingWorkspace =
          !data.settings.admin_onboarding_completed &&
          data.rooms.some((r) => r.kind === "group") &&
          data.agents.some((a) => a.id !== data.settings.default_admin_agent_id);
        const effectiveSettings = hasLegacyExistingWorkspace
          ? { ...data.settings, admin_onboarding_completed: true }
          : data.settings;

        // Commit all hydrated collections + active room & messages in one atomic update so the
        // workspace reveals completely populated on the very first frame (zero empty-screen flash).
        set((s) => ({
          ready: true,
          bootstrapping: false,
          bootstrapError: null,
          providers: data.providers,
          defaultWorkspace: data.default_workspace,
          uploadsDir: data.uploads_dir,
          settings: effectiveSettings,
          activeSpaceId:
            data.active_space_id || effectiveSettings.active_space_id || DEFAULT_SPACE_ID,
          spaces: data.spaces || [],
          spaceSummaries: data.space_summaries || [],
          workspaces: data.workspaces,
          projectDocs: data.project_docs || [],
          projectDocProposals: data.project_doc_proposals || [],
          agents: data.agents,
          rooms: data.rooms,
          memories: data.memories,
          skills: data.skills,
          workOrders: data.work_orders || [],
          pendingInteractions: data.pending_interactions || [],
          cloudAuth: data.cloud_auth || INITIAL_CLOUD_AUTH,
          ...(data.cloud_auth?.mode !== "signed_in"
            ? {
                humanTeams: [],
                humanMembers: [],
                borrowedLeases: [],
                activeHumanTeamId: null,
              }
            : {}),
          collapsedWorkspaces: nextCollapsedWorkspaces,
          thinkingByRoom,
          activeRoomId: initialRoomId,
          messages: initialMessages,
          activeAgentId: initialAgentId,
          activeModal: s.activeModal,
        }));

        const resolvedSpaceId =
          data.active_space_id || effectiveSettings.active_space_id || DEFAULT_SPACE_ID;
        setClientActiveSpaceId(resolvedSpaceId);
        notifyWsSpaceChanged(resolvedSpaceId);
        get().syncAutomationForSpace(resolvedSpaceId);

        if (hasLegacyExistingWorkspace) {
          void ipc.completeAdminOnboarding().catch(() => {});
        }

        if (initialRoomId && initialMessages.length > 0) {
          const latestId = initialMessages[initialMessages.length - 1].id;
          if (
            (initialRoom?.unread_count || 0) > 0 ||
            latestId > (initialRoom?.last_read_msg_id || 0)
          ) {
            void get().markRoomRead(initialRoomId, latestId);
          }
        }
        if (data.cloud_auth?.mode === "signed_in") {
          void get().refreshCloudTeams();
        }
        // Defer background local runtime probe slightly so first frame & initial clicks stay snappy.
        window.setTimeout(() => {
          void get().refreshLocalRuntime(false);
        }, 1200);
        // Sync user's uploaded profile avatar into SQLite settings so OrphanUploadsRule protects it.
        const localAvatar = get().userProfile.avatarUrl?.trim() || "";
        if (localAvatar && localAvatar !== (data.settings.user_avatar_url || "")) {
          void ipc.updateSettings({ user_avatar_url: localAvatar }).catch(() => {});
        }
        // Keep global default nickname aligned between SQLite settings and local profile cache.
        const remoteNick = (data.settings.default_user_nickname || "").trim();
        const localNick = (get().userProfile.defaultNickname || "").trim();
        if (remoteNick && remoteNick !== localNick) {
          get().updateUserProfile({ defaultNickname: remoteNick });
        } else if (!remoteNick && localNick) {
          void ipc.updateSettings({ default_user_nickname: localNick }).catch(() => {});
        }
        // Hydrate any in-flight maintenance run if the page reloaded mid-sweep.
        void ipc
          .getMaintenanceState()
          .then((st) => {
            if (st && st.status === "running") {
              set({ maintenanceState: st, maintenanceStartedAt: Date.now() });
            }
          })
          .catch(() => {});
        // Hydrate desktop app version & cached update status without blocking first paint.
        void ipc
          .getAppUpdateState()
          .then((st) => {
            if (st) {
              set({
                appUpdateState: st,
                appUpdateStartedAt:
                  st.status === "downloading" || st.status === "installing" ? Date.now() : 0,
              });
            }
          })
          .catch(() => {});
        // Hydrate joined multi-machine cluster nodes in background without blocking first paint.
        void remoteApi
          .listNodes()
          .then((nodes) => {
            if (nodes.length > 0) {
              set({ remoteNodes: nodes });
            }
          })
          .catch(() => {});
        get().syncDocumentTitle();
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        set({ bootstrapping: false, bootstrapError: msg });
        get().toast(msg);
        throw err;
      } finally {
        bootstrapInFlight = null;
      }
    })();
    return bootstrapInFlight;
  },

  refreshLocalRuntime: async (force = true) => {
    if (
      !force &&
      get().localRuntime &&
      Date.now() - localRuntimeLastFetchedAt < LOCAL_RUNTIME_CACHE_TTL_MS
    ) {
      return;
    }
    if (localRuntimeInFlight) {
      return localRuntimeInFlight;
    }
    localRuntimeInFlight = (async () => {
      try {
        const status = await ipc.getLocalRuntimeStatus();
        localRuntimeLastFetchedAt = Date.now();
        const stage = status.download?.stage || "idle";
        const keepDownload = [
          "preparing",
          "downloading_engine",
          "extracting_engine",
          "downloading_model",
          "pulling",
          "error",
        ].includes(stage);
        set((s) => ({
          localRuntime: status,
          downloadState: keepDownload
            ? status.download
            : s.downloadState?.stage === "ready" || s.downloadState?.stage === "cancelled"
              ? null
              : s.downloadState,
        }));
      } catch {
        // ignore background probe failure
      } finally {
        localRuntimeInFlight = null;
      }
    })();
    return localRuntimeInFlight;
  },

  clearDownloadState: () => set({ downloadState: null }),

  dismissProviderInstall: (providerId) =>
    set((s) => {
      const next = { ...s.providerInstallStates };
      delete next[providerId];
      const nextStarted = { ...s.providerInstallStartedAt };
      delete nextStarted[providerId];
      return {
        providerInstallStates: next,
        providerInstallStartedAt: nextStarted,
      };
    }),

  dismissMaintenanceState: () =>
    set({ maintenanceState: null, maintenanceStartedAt: 0 }),

  refreshAppUpdateState: async () => {
    try {
      const st = await ipc.getAppUpdateState();
      set((s) => ({
        appUpdateState: st,
        appUpdateStartedAt:
          st.status === "downloading" || st.status === "installing"
            ? s.appUpdateStartedAt || Date.now()
            : 0,
      }));
    } catch {
      // ignore passive status probe failures
    }
  },

  dismissAppUpdateError: () =>
    set((s) => {
      if (!s.appUpdateState || s.appUpdateState.status !== "error") return {};
      const nextStatus = s.appUpdateState.latest_version
        ? "available"
        : s.appUpdateState.configured
          ? "idle"
          : "unconfigured";
      return {
        appUpdateState: {
          ...s.appUpdateState,
          status: nextStatus,
          error_code: "",
          error_detail: "",
        },
        appUpdateStartedAt: 0,
      };
    }),

  refreshProviders: async () => {
    const providers = await ipc.listProviders();
    set({ providers });
  },
});
