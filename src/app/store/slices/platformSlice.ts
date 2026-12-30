import { applyLocale } from "@/i18n";
import {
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
import { ipc, remoteApi } from "@/shared/api/ipcClient";
import type { Message } from "@/shared/types/domain";
import { getAncestorWorkspaceIds } from "@/shared/utils/workspaceTree";

let bootstrapInFlight: Promise<void> | null = null;
let localRuntimeInFlight: Promise<void> | null = null;
let localRuntimeLastFetchedAt = 0;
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

  setCloudAuth: (auth) => {
    set((s) => ({
      cloudAuth: auth,
      ...(auth.mode !== "signed_in"
        ? {
            humanTeams: [],
            humanMembers: [],
            borrowedLeases: [],
            activeHumanTeamId: null,
          }
        : {}),
      userProfile:
        auth.mode === "signed_in" && auth.user && !s.userProfile.defaultNickname.trim()
          ? { ...s.userProfile, defaultNickname: auth.user.display_name }
          : s.userProfile,
    }));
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
