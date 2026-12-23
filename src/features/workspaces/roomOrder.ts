import type { Room } from "@/shared/types/domain";

const ROOM_ORDER_STORAGE_KEY = "one_room_custom_order_v1";

export type RoomOrderMap = Record<string, string[]>;

export function roomOrderBucketKey(wsId: string, pinned: boolean): string {
  return `${wsId}::${pinned ? "pinned" : "normal"}`;
}

export function loadRoomOrderMap(): RoomOrderMap {
  try {
    const raw = localStorage.getItem(ROOM_ORDER_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const clean: RoomOrderMap = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (Array.isArray(v)) {
        clean[k] = v.filter((id): id is string => typeof id === "string");
      }
    }
    return clean;
  } catch {
    return {};
  }
}

export function saveRoomOrderMap(map: RoomOrderMap): void {
  try {
    localStorage.setItem(ROOM_ORDER_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // ignore storage errors
  }
}

/**
 * Sort rooms inside a single workspace:
 * 1. Pinned chats ALWAYS stay strictly above unpinned chats.
 * 2. Within each `(wsId, pinned)` bucket, user's custom drag order takes precedence;
 *    brand-new rooms not yet in the custom list sit cleanly at the top by `updated_at DESC`.
 */
export function sortRoomsInWorkspace(
  wsId: string,
  list: Room[],
  orderMap: RoomOrderMap
): Room[] {
  const pinnedOrder = orderMap[roomOrderBucketKey(wsId, true)] || [];
  const normalOrder = orderMap[roomOrderBucketKey(wsId, false)] || [];
  const pinnedIdx = new Map(pinnedOrder.map((id, i) => [id, i]));
  const normalIdx = new Map(normalOrder.map((id, i) => [id, i]));

  return [...list].sort((a, b) => {
    const pinDiff = Number(b.pinned) - Number(a.pinned);
    if (pinDiff !== 0) return pinDiff;

    const idxMap = a.pinned ? pinnedIdx : normalIdx;
    const ia = idxMap.has(a.id) ? idxMap.get(a.id)! : -1;
    const ib = idxMap.has(b.id) ? idxMap.get(b.id)! : -1;

    if (ia !== -1 && ib !== -1) return ia - ib;
    if (ia === -1 && ib !== -1) return -1;
    if (ia !== -1 && ib === -1) return 1;
    return b.updated_at - a.updated_at;
  });
}

/**
 * Reorder `movingRoomId` to `insertIndex` within its exact `(wsId, pinned)` bucket.
 * Returns a fresh `RoomOrderMap` ready to persist.
 */
export function reorderRoomInBucket(
  orderMap: RoomOrderMap,
  wsId: string,
  pinned: boolean,
  currentBucketIds: string[],
  movingRoomId: string,
  insertIndex: number
): RoomOrderMap {
  const withoutMoving = currentBucketIds.filter((id) => id !== movingRoomId);
  const clampedIdx = Math.max(0, Math.min(insertIndex, withoutMoving.length));
  const nextBucket = [
    ...withoutMoving.slice(0, clampedIdx),
    movingRoomId,
    ...withoutMoving.slice(clampedIdx),
  ];

  const key = roomOrderBucketKey(wsId, pinned);
  return {
    ...orderMap,
    [key]: nextBucket,
  };
}
