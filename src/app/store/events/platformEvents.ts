import i18n, { applyLocale } from "@/i18n";
import type { StoreGet, StoreSet } from "@/app/store/types";
import { formatAppError, ipc } from "@/shared/api/ipcClient";
import type { DomainEventPayload } from "@/shared/types/domain";
import { formatFileSize } from "@/shared/utils/formatters";

export type PlatformDomainEvent = Extract<
  DomainEventPayload,
  {
    event:
      | "agents_changed"
      | "spaces_changed"
      | "workspaces_changed"
      | "project_docs_changed"
      | "project_doc_proposals_changed"
      | "room_docs_changed"
      | "settings_changed"
      | "memories_changed"
      | "skills_changed"
      | "local_runtime_progress"
      | "provider_install_progress"
      | "maintenance_progress"
      | "app_update_progress"
      | "remote_tunnel_status"
      | "remote_nodes_changed"
      | "remote_edge_status"
      | "cloud_auth_changed";
  }
>;

export async function handlePlatformDomainEvent(
  payload: PlatformDomainEvent,
  set: StoreSet,
  get: StoreGet
): Promise<void> {
  switch (payload.event) {
    case "agents_changed": {
      set({ agents: payload.data.agents });
      break;
    }
    case "spaces_changed": {
      set({
        spaces: payload.data.spaces,
        spaceSummaries: payload.data.space_summaries,
      });
      break;
    }
    case "workspaces_changed": {
      const workspaces = payload.data.workspaces;
      const activeSpaceId = get().activeSpaceId;
      if (
        workspaces.length > 0 &&
        activeSpaceId &&
        workspaces.every((w) => w.space_id && w.space_id !== activeSpaceId)
      ) {
        void get().refreshSpaceSummaries();
        break;
      }
      set({ workspaces });
      void get().refreshSpaceSummaries();
      break;
    }
    case "project_docs_changed": {
      set({ projectDocs: payload.data.docs });
      void get().refreshSpaceSummaries();
      break;
    }
    case "project_doc_proposals_changed": {
      set({ projectDocProposals: payload.data.proposals });
      break;
    }
    case "room_docs_changed": {
      get().setRoomDocs(payload.data.room_id, payload.data.docs);
      break;
    }
    case "settings_changed": {
      const nextSettings = payload.data.settings;
      applyLocale(nextSettings.locale || "zh-CN");
      set({
        settings: nextSettings,
        defaultWorkspace: nextSettings.default_workspace || get().defaultWorkspace,
      });
      const nextNick = (nextSettings.default_user_nickname || "").trim();
      if (nextNick !== (get().userProfile.defaultNickname || "").trim()) {
        get().updateUserProfile({ defaultNickname: nextNick });
      }
      get().syncDocumentTitle();
      break;
    }
    case "memories_changed": {
      const memories = await ipc.listMemories();
      set({ memories });
      break;
    }
    case "skills_changed": {
      const skills = await ipc.listSkills();
      set({ skills });
      break;
    }
    case "local_runtime_progress": {
      const dl = payload.data.download;
      set({ downloadState: dl });
      if (dl.stage === "ready" || dl.stage === "cancelled") {
        if (dl.stage === "ready") {
          void get().refreshLocalRuntime();
          void get().refreshProviders();
          if (dl.kind === "builtin_setup") {
            get().toast(i18n.t("onboarding:builtin.readyToast"));
            if (get().activeModal?.type === "adminOnboarding") {
              set({ activeModal: null });
            }
          }
        }
        window.setTimeout(() => {
          set((s) => (s.downloadState?.stage === dl.stage ? { downloadState: null } : s));
        }, 1200);
      }
      break;
    }
    case "provider_install_progress": {
      const st = payload.data.state;
      set((s) => {
        const nextStarted = { ...s.providerInstallStartedAt };
        if (st.status === "running") {
          if (!nextStarted[st.provider_id]) {
            nextStarted[st.provider_id] = Date.now();
          }
        } else {
          delete nextStarted[st.provider_id];
        }
        return {
          providerInstallStates: {
            ...s.providerInstallStates,
            [st.provider_id]: st,
          },
          providerInstallStartedAt: nextStarted,
        };
      });
      if (st.status === "done") {
        void get().refreshProviders();
        if (st.action === "uninstall") {
          const label =
            get().providers.find((p) => p.id === st.provider_id)?.label || st.provider_id;
          get().toast(i18n.t("settings:providerSetup.uninstalledToast", { name: label }));
        } else {
          get().toast(i18n.t("settings:providerSetup.installDoneToast"));
        }
      }
      break;
    }
    case "maintenance_progress": {
      const st = payload.data.state;
      const prevStatus = get().maintenanceState?.status;
      set((s) => ({
        maintenanceState: st,
        maintenanceStartedAt:
          st.status === "running" ? s.maintenanceStartedAt || Date.now() : 0,
      }));
      if (st.status === "done" && prevStatus !== "done") {
        const sizeLabel = formatFileSize(st.freed_bytes) || "0 B";
        if (st.trigger === "manual") {
          if (st.freed_bytes > 0 || st.removed_count > 0) {
            get().toast(
              i18n.t("settings:storage.cleanupDoneFreed", {
                size: sizeLabel,
                count: st.removed_count,
              })
            );
          } else {
            get().toast(i18n.t("settings:storage.cleanupDoneClean"));
          }
        } else if (st.freed_bytes > 0) {
          get().toast(i18n.t("settings:storage.autoCleanupToast", { size: sizeLabel }));
        }
      } else if (st.status === "error" && st.trigger === "manual" && prevStatus !== "error") {
        get().toast(
          i18n.t("settings:storage.cleanupFailedToast", { error: st.error || "Unknown error" })
        );
      }
      break;
    }
    case "app_update_progress": {
      const st = payload.data.state;
      const prevStatus = get().appUpdateState?.status;
      const isTransferring = st.status === "downloading" || st.status === "installing";
      set((s) => ({
        appUpdateState: st,
        appUpdateStartedAt: isTransferring ? s.appUpdateStartedAt || Date.now() : 0,
      }));
      if (st.trigger === "manual") {
        if (st.status === "up_to_date" && prevStatus === "checking") {
          get().toast(i18n.t("settings:updates.upToDateToast"));
        } else if (st.status === "error" && prevStatus !== "error") {
          const msg = formatAppError({
            code: st.error_code || "updater.check_failed",
            detail: st.error_detail,
          });
          get().toast(msg);
        }
      }
      break;
    }
    case "remote_tunnel_status": {
      set({ remoteTunnelStatus: payload.data.status });
      break;
    }
    case "remote_nodes_changed": {
      set({ remoteNodes: payload.data.nodes });
      break;
    }
    case "remote_edge_status": {
      set({ remoteEdgeStatus: payload.data.status });
      break;
    }
    case "cloud_auth_changed": {
      const prevMode = get().cloudAuth.mode;
      get().setCloudAuth(payload.data.auth);
      if (
        payload.data.auth.mode === "signed_in" &&
        (prevMode !== "signed_in" || !get().cloudTeamsSynced)
      ) {
        void get().refreshCloudTeams();
      }
      break;
    }
  }
}
