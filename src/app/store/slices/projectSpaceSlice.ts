import {
  loadDismissedDocCitations,
  saveDismissedDocCitations,
} from "@/app/store/persistence";
import type { AppSliceCreator, ProjectSpaceSlice } from "@/app/store/types";
import type { LocalFileDockTarget } from "@/shared/types/domain";

export const createProjectSpaceSlice: AppSliceCreator<ProjectSpaceSlice> = (set) => ({
  workspaces: [],
  projectDocs: [],
  activeProjectSpaceRootId: null,
  projectSpaceDrawerOpen: false,
  projectSpaceSelectedDocId: null,
  localFileDockTarget: null,
  localFileDockHistory: [],
  dismissedDocCitations: loadDismissedDocCitations(),
  remoteDocPresences: [],

  dismissDocCitation: (docId, roomId) =>
    set((s) => {
      const targetRoomId = roomId || s.activeRoomId || "__global__";
      const nowSecs = Date.now() / 1000;
      const nextDismissed = {
        ...s.dismissedDocCitations,
        [`${targetRoomId}:${docId}`]: nowSecs,
      };
      saveDismissedDocCitations(nextDismissed);

      // Also clear matching staged composer ref in the target room so clicking `×` always unpins immediately.
      const nextComposerRefs = { ...s.composerRefsByRoom };
      const roomRefs = nextComposerRefs[targetRoomId];
      if (roomRefs?.length) {
        const filtered = roomRefs.filter(
          (r) => !((r.kind === "doc" || r.kind === "doc_folder") && Number(r.id) === docId)
        );
        if (filtered.length === 0) delete nextComposerRefs[targetRoomId];
        else nextComposerRefs[targetRoomId] = filtered;
      }
      return {
        dismissedDocCitations: nextDismissed,
        composerRefsByRoom: nextComposerRefs,
      };
    }),

  setRemoteDocPresences: (presences) => set({ remoteDocPresences: presences }),

  openProjectSpace: (rootWorkspaceId, docId = null) =>
    set({
      tab: "projectSpace",
      activeProjectSpaceRootId: rootWorkspaceId,
      projectSpaceSelectedDocId: docId ?? null,
      settingsDrawerOpen: false,
      projectSpaceDrawerOpen: false,
    }),

  backToProjectSpaceHome: () =>
    set({
      tab: "projectSpace",
      activeProjectSpaceRootId: null,
      projectSpaceSelectedDocId: null,
    }),

  closeProjectSpace: () => set({ tab: "messages" }),

  openProjectSpaceDrawer: (docId = null) =>
    set((s) => ({
      projectSpaceDrawerOpen: true,
      localFileDockTarget: null,
      localFileDockHistory: [],
      settingsDrawerOpen: false,
      projectSpaceSelectedDocId: docId ?? s.projectSpaceSelectedDocId,
    })),

  closeProjectSpaceDrawer: () => set({ projectSpaceDrawerOpen: false }),
  selectProjectSpaceDoc: (docId) => set({ projectSpaceSelectedDocId: docId }),
  upsertProjectDoc: (doc) =>
    set((s) => {
      const idx = s.projectDocs.findIndex((d) => d.id === doc.id);
      if (idx >= 0) {
        const next = s.projectDocs.slice();
        next[idx] = doc;
        return { projectDocs: next };
      }
      return { projectDocs: [...s.projectDocs, doc] };
    }),

  openLocalFileDock: (href, baseCwd = "", pushHistory = false) =>
    set((s) => {
      const next: LocalFileDockTarget = {
        href,
        baseCwd,
        nonce: Date.now() + Math.random(),
      };
      const nextHistory =
        pushHistory && s.localFileDockTarget
          ? [...s.localFileDockHistory.slice(-19), s.localFileDockTarget]
          : [];
      return {
        projectSpaceDrawerOpen: false,
        localFileDockTarget: next,
        localFileDockHistory: nextHistory,
      };
    }),

  goBackLocalFileDock: () =>
    set((s) => {
      if (s.localFileDockHistory.length === 0) return s;
      const prev = s.localFileDockHistory[s.localFileDockHistory.length - 1];
      return {
        localFileDockTarget: { ...prev, nonce: Date.now() + Math.random() },
        localFileDockHistory: s.localFileDockHistory.slice(0, -1),
      };
    }),

  closeLocalFileDock: () => set({ localFileDockTarget: null, localFileDockHistory: [] }),
});
