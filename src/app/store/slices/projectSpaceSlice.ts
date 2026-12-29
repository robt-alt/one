import {
  loadDismissedDocCitations,
  saveDismissedDocCitations,
} from "@/app/store/persistence";
import type { AppSliceCreator, ProjectSpaceSlice } from "@/app/store/types";
import type { LocalFileDockTarget } from "@/shared/types/domain";

export const createProjectSpaceSlice: AppSliceCreator<ProjectSpaceSlice> = (set) => ({
  workspaces: [],
  projectDocs: [],
  roomDocsByRoom: {},
  roomDocDockTarget: null,
  activeProjectSpaceRootId: null,
  projectSpaceDrawerOpen: false,
  projectSpaceSelectedDocId: null,
  localFileDockTarget: null,
  localFileDockHistory: [],
  dismissedDocCitations: loadDismissedDocCitations(),
  remoteDocPresences: [],
  docContextWeights: {},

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

  setDocContextWeight: (docId, weight) =>
    set((s) => ({
      docContextWeights: {
        ...s.docContextWeights,
        [docId]: weight,
      },
    })),

  openProjectSpace: (rootWorkspaceId, docId = null) =>
    set({
      tab: "projectSpace",
      knowledgeSubView: "docs",
      knowledgeExpRootFilter: null,
      activeProjectSpaceRootId: rootWorkspaceId,
      projectSpaceSelectedDocId: docId ?? null,
      settingsDrawerOpen: false,
      projectSpaceDrawerOpen: false,
      roomDocDockTarget: null,
    }),

  backToProjectSpaceHome: () =>
    set({
      tab: "projectSpace",
      knowledgeSubView: "docs",
      knowledgeExpRootFilter: null,
      activeProjectSpaceRootId: null,
      projectSpaceSelectedDocId: null,
    }),

  closeProjectSpace: () => set({ tab: "work" }),

  openProjectSpaceDrawer: (docId = null) =>
    set((s) => ({
      projectSpaceDrawerOpen: true,
      roomDocDockTarget: null,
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

  setRoomDocs: (roomId, docs) =>
    set((s) => {
      const target = s.roomDocDockTarget;
      const nextTarget =
        target && target.roomId === roomId && !docs.some((d) => d.id === target.docId)
          ? null
          : target;
      return {
        roomDocsByRoom: {
          ...s.roomDocsByRoom,
          [roomId]: docs,
        },
        roomDocDockTarget: nextTarget,
      };
    }),

  upsertRoomDoc: (doc) =>
    set((s) => {
      const list = s.roomDocsByRoom[doc.room_id] || [];
      const idx = list.findIndex((d) => d.id === doc.id);
      const nextList =
        idx >= 0
          ? [doc, ...list.filter((d) => d.id !== doc.id)]
          : [doc, ...list];
      return {
        roomDocsByRoom: {
          ...s.roomDocsByRoom,
          [doc.room_id]: nextList,
        },
      };
    }),

  removeRoomDoc: (roomId, docId) =>
    set((s) => {
      const list = s.roomDocsByRoom[roomId] || [];
      const nextList = list.filter((d) => d.id !== docId);
      const nextTarget =
        s.roomDocDockTarget &&
        s.roomDocDockTarget.roomId === roomId &&
        s.roomDocDockTarget.docId === docId
          ? null
          : s.roomDocDockTarget;
      return {
        roomDocsByRoom: {
          ...s.roomDocsByRoom,
          [roomId]: nextList,
        },
        roomDocDockTarget: nextTarget,
      };
    }),

  openRoomDocDock: (roomId, docId) =>
    set({
      tab: "messages",
      roomDocDockTarget: { roomId, docId },
      projectSpaceDrawerOpen: false,
      localFileDockTarget: null,
      localFileDockHistory: [],
      settingsDrawerOpen: false,
    }),

  closeRoomDocDock: () => set({ roomDocDockTarget: null }),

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
        roomDocDockTarget: null,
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
