import i18n from "@/i18n";
import type { BackgroundTaskItem, TaskSource } from "@/features/tasks/types";

/**
 * Collects all currently active group/DM/memo agent turns & Group Admin routing runs.
 */
export const chatTurnsTaskSource: TaskSource = {
  id: "chat_turns",
  category: "chat",
  collect(snapshot, actions) {
    const items: BackgroundTaskItem[] = [];
    const roomById = new Map(snapshot.rooms.map((r) => [r.id, r]));
    const agentById = new Map(snapshot.agents.map((a) => [a.id, a]));

    // Map roomId -> latest live trace entries & admin routing entry
    const activeRoomIds = new Set<string>(Object.keys(snapshot.thinkingByRoom));
    const adminByRoom = new Map<string, string>();
    for (const entry of Object.values(snapshot.adminRoutingByTrace)) {
      activeRoomIds.add(entry.room_id);
      adminByRoom.set(entry.room_id, entry.agent_name);
    }

    const tracesByRoom = new Map<string, Array<{ name: string; activity: string; streaming: boolean }>>();
    for (const bucket of Object.values(snapshot.liveTraces)) {
      for (const entry of Object.values(bucket)) {
        activeRoomIds.add(entry.room_id);
        const list = tracesByRoom.get(entry.room_id) || [];
        list.push({
          name: entry.agent_name,
          activity: entry.activity || "",
          streaming: Boolean(entry.stream_text && entry.stream_text.trim().length > 0),
        });
        tracesByRoom.set(entry.room_id, list);
      }
    }

    for (const roomId of activeRoomIds) {
      const room = roomById.get(roomId);
      const roomName = room?.name || roomId;
      const busyIds = snapshot.thinkingByRoom[roomId] || [];
      const liveEntries = tracesByRoom.get(roomId) || [];
      const adminName = adminByRoom.get(roomId);

      if (busyIds.length === 0 && liveEntries.length === 0 && !adminName) {
        continue;
      }

      let subtitle = "";
      if (liveEntries.length > 0) {
        const parts = liveEntries.slice(0, 2).map((e) => {
          if (e.activity && e.activity !== "thinking") {
            return `${e.name} · ${e.activity}`;
          }
          if (e.streaming) {
            return i18n.t("common:tasks.agentStreaming", { name: e.name });
          }
          return i18n.t("common:tasks.agentThinking", { name: e.name });
        });
        if (liveEntries.length > 2) {
          parts.push(`+${liveEntries.length - 2}`);
        }
        subtitle = parts.join(" / ");
      } else if (adminName) {
        subtitle = i18n.t("common:tasks.adminRouting", { name: adminName });
      } else {
        const names = busyIds
          .map((id) => agentById.get(id)?.name || id)
          .slice(0, 3)
          .join("、");
        subtitle = i18n.t("common:tasks.agentThinking", { name: names });
      }

      items.push({
        id: `chat:${roomId}`,
        sourceId: "chat_turns",
        category: "chat",
        title: roomName,
        subtitle,
        status: "running",
        startedAt: snapshot.roomBusyStartedAt[roomId],
        icon: room?.kind === "self" ? "📝" : "💬",
        onLocate: () => actions.openRoom(roomId),
        locateLabel: i18n.t("common:tasks.openChat"),
        onCancel: () => actions.stopRoom(roomId),
        cancelLabel: i18n.t("common:tasks.stopChat"),
      });
    }

    return items;
  },
};
