import {
  getCachedRoomMessages,
  isSameMessageList,
  saveLastActiveRoomId,
  setCachedRoomMessages,
} from "@/app/store/persistence";
import type { AppSliceCreator, ChatSlice } from "@/app/store/types";
import { ipc } from "@/shared/api/ipcClient";
import { getAncestorWorkspaceIds } from "@/shared/utils/workspaceTree";

export const createChatSlice: AppSliceCreator<ChatSlice> = (set, get) => ({
  rooms: [],
  activeRoomId: null,
  messages: [],
  jumpTarget: null,
  composerDraft: "",
  composerRefsByRoom: {},
  thinkingByRoom: {},
  roomBusyStartedAt: {},
  liveTraces: {},
  adminRoutingByTrace: {},
  roomMemoryRevisionByRoom: {},

  setComposerDraft: (text) => set({ composerDraft: text }),

  appendToComposer: (text) =>
    set((s) => ({
      composerDraft: s.composerDraft
        ? `${s.composerDraft}${s.composerDraft.endsWith(" ") ? "" : " "}${text}`
        : text,
    })),

  setRoomComposerRefs: (roomId, refs) =>
    set((s) => {
      const next = { ...s.composerRefsByRoom };
      if (refs.length === 0) {
        delete next[roomId];
      } else {
        next[roomId] = refs;
      }
      return { composerRefsByRoom: next };
    }),

  selectRoom: async (roomId) => {
    saveLastActiveRoomId(roomId);
    const cached = getCachedRoomMessages(roomId);
    const room = get().rooms.find((r) => r.id === roomId);
    set({
      tab: "messages",
      mobileView: "detail",
      activeRoomId: roomId,
      messages: cached ?? [],
      jumpTarget: null,
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      milestonePrefill: null,
      projectSpaceDrawerOpen: false,
      localFileDockTarget: null,
      localFileDockHistory: [],
    });
    if (room?.workspace_id) {
      const toExpand = [
        room.workspace_id,
        ...getAncestorWorkspaceIds(get().workspaces, room.workspace_id),
      ];
      get().expandWorkspaces(toExpand);
    }
    const msgs = await ipc.listMessages(roomId);
    setCachedRoomMessages(roomId, msgs);
    if (get().activeRoomId !== roomId) return;
    if (!cached || !isSameMessageList(cached, msgs)) {
      set({ messages: msgs });
    }
    const latestId = msgs.length ? msgs[msgs.length - 1].id : 0;
    const latestRoom = get().rooms.find((r) => r.id === roomId);
    if (
      latestRoom &&
      (latestRoom.unread_count > 0 || latestId > (latestRoom.last_read_msg_id || 0))
    ) {
      void get().markRoomRead(roomId, latestId);
    }
  },

  jumpToMessage: async (roomId, msgId = null) => {
    const target =
      typeof msgId === "number" && msgId > 0
        ? { roomId, msgId, nonce: Date.now() }
        : null;
    saveLastActiveRoomId(roomId);
    const cached = getCachedRoomMessages(roomId);
    set({
      tab: "messages",
      mobileView: "detail",
      activeRoomId: roomId,
      messages: cached ?? [],
      jumpTarget: target,
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      milestonePrefill: null,
      projectSpaceDrawerOpen: false,
      localFileDockTarget: null,
      localFileDockHistory: [],
    });
    const room = get().rooms.find((r) => r.id === roomId);
    if (room?.workspace_id) {
      const toExpand = [
        room.workspace_id,
        ...getAncestorWorkspaceIds(get().workspaces, room.workspace_id),
      ];
      get().expandWorkspaces(toExpand);
    }
    let msgs = await ipc.listMessages(roomId, 0, 200);
    if (target && !msgs.some((m) => m.id === target.msgId)) {
      msgs = await ipc.listMessages(roomId, Math.max(0, target.msgId - 40), 300);
    }
    setCachedRoomMessages(roomId, msgs);
    if (get().activeRoomId !== roomId) return;
    set({ messages: msgs, jumpTarget: target });
    const latestId = msgs.length ? msgs[msgs.length - 1].id : 0;
    const latestRoom = get().rooms.find((r) => r.id === roomId);
    if (
      latestRoom &&
      (latestRoom.unread_count > 0 || latestId > (latestRoom.last_read_msg_id || 0))
    ) {
      void get().markRoomRead(roomId, latestId);
    }
  },

  clearJumpTarget: () => set({ jumpTarget: null }),

  clearActiveRoom: () =>
    set({
      activeRoomId: null,
      mobileView: "list",
      messages: [],
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      milestonePrefill: null,
      projectSpaceDrawerOpen: false,
      localFileDockTarget: null,
      localFileDockHistory: [],
      workDeliveryDrawerOpen: false,
    }),

  markRoomRead: async (roomId, upToMsgId = 0) => {
    set((s) => ({
      rooms: s.rooms.map((r) =>
        r.id === roomId
          ? {
              ...r,
              unread_count: 0,
              last_read_msg_id: Math.max(r.last_read_msg_id, upToMsgId),
            }
          : r
      ),
    }));
    get().syncDocumentTitle();
    try {
      await ipc.markRoomRead(roomId, upToMsgId);
    } catch {
      // ignore transient error
    }
  },

  openDmWithAgent: async (agentId, workspaceId) => {
    const dm = await ipc.openOrCreateDm(agentId, workspaceId);
    set((s) => ({
      tab: "messages",
      activeModal: null,
      settingsDrawerOpen: false,
      rooms: s.rooms.some((r) => r.id === dm.id) ? s.rooms : [dm, ...s.rooms],
    }));
    await get().selectRoom(dm.id);
  },

  openOrCreateSelfMemo: async () => {
    const memo = await ipc.openOrCreateSelfMemo();
    set((s) => ({
      tab: "messages",
      activeModal: null,
      settingsDrawerOpen: false,
      memoryDrawerOpen: false,
      milestonePrefill: null,
      projectSpaceDrawerOpen: false,
      rooms: s.rooms.some((r) => r.id === memo.id)
        ? s.rooms.map((r) => (r.id === memo.id ? memo : r))
        : [memo, ...s.rooms],
    }));
    await get().selectRoom(memo.id);
  },
});
