import type { TFunction } from "i18next";
import type { Room } from "@/shared/types/domain";
import {
  getAgentRoleLabel,
  getAgentRoleShortLabel,
  normalizeAgentRoleKey,
} from "@/shared/utils/agentRoles";

export const CROSS_ROLE_HUDDLE_KEY = "cross_role";

export type HuddleLifecycleStatus = "active" | "awaiting_human" | "concluded" | "terminated";

export interface HuddleRoleTag {
  key: string;
  shortLabel: string;
  fullLabel: string;
  isCrossRole: boolean;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyTFunction = TFunction<any, any>;

export function getHuddleRoleTag(
  rawRoleKey: string | null | undefined,
  t: AnyTFunction
): HuddleRoleTag | null {
  const clean = (rawRoleKey || "").trim().toLowerCase();
  if (!clean) return null;
  if (clean === CROSS_ROLE_HUDDLE_KEY) {
    return {
      key: CROSS_ROLE_HUDDLE_KEY,
      shortLabel: getAgentRoleShortLabel(CROSS_ROLE_HUDDLE_KEY, t),
      fullLabel: getAgentRoleLabel(CROSS_ROLE_HUDDLE_KEY, t),
      isCrossRole: true,
    };
  }
  const key = normalizeAgentRoleKey(clean);
  return {
    key,
    shortLabel: getAgentRoleShortLabel(key, t),
    fullLabel: getAgentRoleLabel(key, t),
    isCrossRole: false,
  };
}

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
