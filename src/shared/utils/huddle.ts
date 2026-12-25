import type { Room } from "@/shared/types/domain";

export type HuddleLifecycleStatus = "active" | "awaiting_human" | "concluded" | "terminated";

export function getHuddleStatus(room: Room): HuddleLifecycleStatus {
  const raw = (room.huddle_status || "").trim();
  if (raw === "awaiting_human") return "awaiting_human";
  if (raw === "terminated") return "terminated";
  if (raw === "concluded") return "concluded";
  if (room.dissolved_at) return "concluded";
  return "active";
}

export function isLiveHuddle(room: Room): boolean {
  if (!(room.parent_room_id || "").trim()) return false;
  if (room.dissolved_at) return false;
  const st = getHuddleStatus(room);
  return st === "active" || st === "awaiting_human";
}

export function sortHuddles(huddles: Room[]): Room[] {
  const rank = (r: Room) => {
    const st = getHuddleStatus(r);
    if (st === "awaiting_human") return 0;
    if (st === "active") return 1;
    return 2;
  };
  return [...huddles].sort(
    (a, b) => rank(a) - rank(b) || (b.updated_at || b.created_at) - (a.updated_at || a.created_at)
  );
}
