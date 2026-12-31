import {
  appendCachedRoomMessage,
  isViewingRoom,
  markMessageEventSeen,
  pruneRoomMessagesCache,
  saveLastActiveRoomId,
  updateCachedRoomMessage,
  upsertExecutionStep,
} from "@/app/store/persistence";
import type { StoreGet, StoreSet } from "@/app/store/types";
import type {
  DomainEventPayload,
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
} from "@/shared/types/domain";

export type ChatDomainEvent = Extract<
  DomainEventPayload,
  {
    event:
      | "rooms_changed"
      | "room_updated"
      | "room_read"
      | "room_memory_changed"
      | "message_created"
      | "message_updated"
      | "agent_status"
      | "agent_stream"
      | "admin_status";
  }
>;

export function handleChatDomainEvent(
  payload: ChatDomainEvent,
  set: StoreSet,
  get: StoreGet
): void {
  switch (payload.event) {
    case "rooms_changed": {
      const rooms = payload.data.rooms;
      const activeSpaceId = get().activeSpaceId;
      if (
        rooms.length > 0 &&
        activeSpaceId &&
        rooms.every((r) => r.space_id && r.space_id !== activeSpaceId)
      ) {
        void get().refreshSpaceSummaries();
        break;
      }
      pruneRoomMessagesCache(new Set(rooms.map((r) => r.id)));
      const curId = get().activeRoomId;
      if (curId && !rooms.some((r) => r.id === curId)) {
        saveLastActiveRoomId(null);
        set({ rooms, activeRoomId: null, messages: [], settingsDrawerOpen: false });
      } else {
        set({ rooms });
      }
      get().syncDocumentTitle();
      break;
    }
    case "room_updated": {
      const updated = payload.data.room;
      const activeSpaceId = get().activeSpaceId;
      if (updated.space_id && activeSpaceId && updated.space_id !== activeSpaceId) {
        void get().refreshSpaceSummaries();
        break;
      }
      set((s) => {
        const exists = s.rooms.some((r) => r.id === updated.id);
        const nextRooms = exists
          ? s.rooms.map((r) => (r.id === updated.id ? updated : r))
          : [updated, ...s.rooms];

        if (!updated.paused) {
          return { rooms: nextRooms };
        }

        // When a room is paused/stopped, sweep all live bubbles & busy trackers for this room
        // so stopped agent turns or admin routing can never remain stuck in chat or Task Center.
        const nextThinking = { ...s.thinkingByRoom };
        delete nextThinking[updated.id];
        const nextBusyStarted = { ...s.roomBusyStartedAt };
        delete nextBusyStarted[updated.id];

        const nextLiveTraces: Record<number, Record<string, LiveThinkingEntry>> = {};
        for (const [traceKeyStr, bucket] of Object.entries(s.liveTraces)) {
          const filtered: Record<string, LiveThinkingEntry> = {};
          for (const [aid, entry] of Object.entries(bucket)) {
            if (entry.room_id !== updated.id) {
              filtered[aid] = entry;
            }
          }
          if (Object.keys(filtered).length > 0) {
            nextLiveTraces[Number(traceKeyStr)] = filtered;
          }
        }

        const nextAdminRouting: Record<number, LiveAdminRoutingEntry> = {};
        for (const [traceKeyStr, entry] of Object.entries(s.adminRoutingByTrace)) {
          if (entry.room_id !== updated.id) {
            nextAdminRouting[Number(traceKeyStr)] = entry;
          }
        }

        return {
          rooms: nextRooms,
          thinkingByRoom: nextThinking,
          roomBusyStartedAt: nextBusyStarted,
          liveTraces: nextLiveTraces,
          adminRoutingByTrace: nextAdminRouting,
        };
      });
      get().syncDocumentTitle();
      break;
    }
    case "room_read": {
      const { room_id, last_read_msg_id, unread_count } = payload.data;
      const curRoom = get().rooms.find((r) => r.id === room_id);
      if (
        curRoom &&
        curRoom.last_read_msg_id === last_read_msg_id &&
        curRoom.unread_count === unread_count
      ) {
        break;
      }
      set((s) => ({
        rooms: s.rooms.map((r) =>
          r.id === room_id ? { ...r, last_read_msg_id, unread_count } : r
        ),
      }));
      get().syncDocumentTitle();
      break;
    }
    case "room_memory_changed": {
      const { room_id } = payload.data;
      set((s) => ({
        roomMemoryRevisionByRoom: {
          ...s.roomMemoryRevisionByRoom,
          [room_id]: (s.roomMemoryRevisionByRoom[room_id] || 0) + 1,
        },
      }));
      break;
    }
    case "message_created": {
      const msg = payload.data.message;
      const belongsToActiveSpace = get().rooms.some((r) => r.id === msg.room_id);
      if (!belongsToActiveSpace) {
        if (msg.sender_type === "agent") {
          void get().refreshSpaceSummaries();
        }
        break;
      }
      appendCachedRoomMessage(msg.room_id, msg);
      const isFirstDelivery = markMessageEventSeen(msg.id);
      const isInternalRouting =
        msg.sender_type === "system" && Boolean(msg.meta?.is_admin_routing);
      const viewing = isViewingRoom(get(), msg.room_id);

      set((s) => ({
        rooms: s.rooms.map((r) => {
          if (r.id !== msg.room_id) return r;
          let nextUnread = r.unread_count;
          if (msg.sender_type === "agent") {
            if (viewing) {
              nextUnread = 0;
            } else if (isFirstDelivery) {
              nextUnread = r.unread_count + 1;
            }
          } else if (msg.sender_type === "user" && !msg.meta?.imported) {
            nextUnread = 0;
          }
          return {
            ...r,
            last_message: isInternalRouting ? r.last_message : msg,
            updated_at: isInternalRouting ? r.updated_at : msg.created_at,
            unread_count: nextUnread,
          };
        }),
        messages:
          msg.room_id === s.activeRoomId && !s.messages.some((m) => m.id === msg.id)
            ? [...s.messages, msg]
            : s.messages,
      }));

      if (msg.sender_type === "agent" && viewing && isFirstDelivery) {
        void get().markRoomRead(msg.room_id, msg.id);
      }
      get().syncDocumentTitle();
      break;
    }
    case "message_updated": {
      const msg = payload.data.message;
      updateCachedRoomMessage(msg.room_id, msg);
      set((s) => ({
        rooms: s.rooms.map((r) => {
          if (r.id !== msg.room_id) return r;
          if (r.last_message?.id !== msg.id) return r;
          return {
            ...r,
            last_message: msg,
            updated_at: Math.max(r.updated_at, msg.created_at),
          };
        }),
        messages:
          msg.room_id === s.activeRoomId
            ? s.messages.map((m) => (m.id === msg.id ? msg : m))
            : s.messages,
      }));
      break;
    }
    case "agent_status": {
      const d = payload.data;
      if (!get().rooms.some((r) => r.id === d.room_id)) {
        break;
      }
      set((s) => {
        const curBusy = s.thinkingByRoom[d.room_id] || [];
        const nextBusy =
          d.status === "thinking"
            ? curBusy.includes(d.agent_id)
              ? curBusy
              : [...curBusy, d.agent_id]
            : curBusy.filter((id) => id !== d.agent_id);

        const nextThinking = { ...s.thinkingByRoom };
        const nextBusyStarted = { ...s.roomBusyStartedAt };
        if (nextBusy.length) {
          nextThinking[d.room_id] = nextBusy;
          if (!nextBusyStarted[d.room_id]) {
            nextBusyStarted[d.room_id] = Date.now();
          }
        } else {
          delete nextThinking[d.room_id];
          delete nextBusyStarted[d.room_id];
        }

        const nextLiveTraces = { ...s.liveTraces };
        const hasExplicitTrace = typeof d.trace_id === "number";
        const traceKey = hasExplicitTrace ? (d.trace_id as number) : 0;
        if (d.status === "thinking") {
          const bucket = { ...(nextLiveTraces[traceKey] || {}) };
          const prevEntry = bucket[d.agent_id];
          const resetStream = Boolean(d.status_code && d.status_code !== prevEntry?.status_code);
          bucket[d.agent_id] = {
            room_id: d.room_id,
            agent_id: d.agent_id,
            agent_name: d.agent_name,
            avatar_emoji: d.avatar_emoji,
            avatar_color: d.avatar_color,
            hop: d.hop || 1,
            parent_msg_id: d.parent_msg_id,
            replace_msg_id:
              typeof d.replace_msg_id === "number"
                ? d.replace_msg_id
                : prevEntry?.replace_msg_id,
            triggered_by_name: d.triggered_by_name || "",
            status_code: d.status_code,
            status_params: d.status_params,
            stream_text: resetStream ? "" : prevEntry?.stream_text || "",
            thinking_text: resetStream ? "" : prevEntry?.thinking_text || "",
            activity: resetStream ? "" : prevEntry?.activity || "",
            started_at: prevEntry?.started_at || Date.now(),
            steps: prevEntry?.steps || [],
          };
          nextLiveTraces[traceKey] = bucket;
        } else {
          // Sweep across all trace buckets matching `(room_id, agent_id)` so `stop_room`
          // (which emits `status: "idle"` with `trace_id: null`) always clears active bubbles.
          for (const [kStr, rawBucket] of Object.entries(nextLiveTraces)) {
            const k = Number(kStr);
            const existing = rawBucket[d.agent_id];
            if (!existing) continue;
            if (existing.room_id === d.room_id || (hasExplicitTrace && k === traceKey)) {
              const updatedBucket = { ...rawBucket };
              delete updatedBucket[d.agent_id];
              if (Object.keys(updatedBucket).length) nextLiveTraces[k] = updatedBucket;
              else delete nextLiveTraces[k];
            }
          }
        }

        const nextRooms = s.rooms.map((r) => {
          if (r.id !== d.room_id) return r;
          return {
            ...r,
            members: r.members.map((m) =>
              m.id === d.agent_id
                ? {
                    ...m,
                    session: {
                      ...m.session,
                      status: d.status,
                      provider_session_id: d.session_id || m.session.provider_session_id,
                    },
                  }
                : m
            ),
          };
        });

        return {
          thinkingByRoom: nextThinking,
          roomBusyStartedAt: nextBusyStarted,
          liveTraces: nextLiveTraces,
          rooms: nextRooms,
        };
      });
      break;
    }
    case "agent_stream": {
      const d = payload.data;
      set((s) => {
        const traceKey = typeof d.trace_id === "number" ? d.trace_id : 0;
        const bucket = s.liveTraces[traceKey];
        const existing = bucket?.[d.agent_id];
        if (!existing) return {};
        return {
          liveTraces: {
            ...s.liveTraces,
            [traceKey]: {
              ...bucket,
              [d.agent_id]: {
                ...existing,
                stream_text: d.text,
                thinking_text: d.thinking || "",
                activity: d.activity || "",
                steps: d.step_update
                  ? upsertExecutionStep(existing.steps, d.step_update)
                  : existing.steps || [],
              },
            },
          },
        };
      });
      break;
    }
    case "admin_status": {
      const d = payload.data;
      if (!get().rooms.some((r) => r.id === d.room_id)) {
        break;
      }
      set((s) => {
        const next = { ...s.adminRoutingByTrace };
        if (d.status === "routing") {
          next[d.trace_id] = {
            room_id: d.room_id,
            trace_id: d.trace_id,
            hop: d.hop || 1,
            agent_name: d.agent_name,
            avatar_emoji: d.avatar_emoji,
            avatar_color: d.avatar_color,
          };
        } else if (d.trace_id > 0) {
          delete next[d.trace_id];
        } else {
          for (const [kStr, entry] of Object.entries(next)) {
            if (entry.room_id === d.room_id) {
              delete next[Number(kStr)];
            }
          }
        }
        return { adminRoutingByTrace: next };
      });
      break;
    }
  }
}
