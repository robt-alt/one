import type React from "react";
import { useLayoutEffect, useRef, useState } from "react";
import {
  loadRoomOrderMap,
  reorderRoomInBucket,
  saveRoomOrderMap,
  type RoomOrderMap,
} from "@/features/workspaces/roomOrder";
import type { Room } from "@/shared/types/domain";

export interface ActiveWorkspaceRoomDrag {
  room: Room;
  wsId: string;
  targetRoomId: string;
  position: "before" | "after";
}

interface UseWorkspaceRoomDragOptions {
  searchQuery: string;
  roomsByWsRef: React.RefObject<Map<string, Room[]>>;
  onDragStart?: () => void;
}

/**
 * High-FPS pointer drag-to-reorder state machine strictly scoped to the same parent folder
 * (`wsId`) and pinned zone (pinned vs normal chats cannot cross each other).
 * Moves the drag ghost via a GPU `translate3d` ref (0 React re-renders per mouse move).
 */
export function useWorkspaceRoomDrag({
  searchQuery,
  roomsByWsRef,
  onDragStart,
}: UseWorkspaceRoomDragOptions) {
  const [roomOrderMap, setRoomOrderMap] = useState<RoomOrderMap>(() => loadRoomOrderMap());
  const [activeDrag, setActiveDrag] = useState<ActiveWorkspaceRoomDrag | null>(null);
  const ghostRef = useRef<HTMLDivElement | null>(null);
  const ghostCoordsRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
  const ghostRafRef = useRef<number | null>(null);
  const justDraggedRef = useRef(false);

  useLayoutEffect(() => {
    if (activeDrag && ghostRef.current) {
      const { x, y } = ghostCoordsRef.current;
      ghostRef.current.style.transform = `translate3d(${x + 14}px, ${y + 10}px, 0)`;
    }
  }, [activeDrag]);

  const startRoomDrag = (e: React.PointerEvent<HTMLDivElement>, room: Room, wsId: string) => {
    if (searchQuery || e.button !== 0 || room.dissolved_at) return;
    const bucketRooms = (roomsByWsRef.current.get(wsId) || []).filter(
      (r) => !r.dissolved_at && Boolean(r.pinned) === Boolean(room.pinned)
    );
    if (bucketRooms.length < 2) return;

    const startX = e.clientX;
    const startY = e.clientY;
    const pinnedFlag = room.pinned ? "1" : "0";
    let dragging = false;
    let latestTarget: { targetRoomId: string; position: "before" | "after" } | null = null;

    type CachedBucketGeo = {
      left: number;
      right: number;
      directTop: number;
      directBottom: number;
      rows: Array<{ id: string; top: number; bottom: number; mid: number }>;
    };
    let cachedGeo: CachedBucketGeo | null = null;

    const snapshotGeometry = () => {
      const container = document.querySelector<HTMLElement>(
        `[data-ws-rooms-container="${CSS.escape(wsId)}"]`
      );
      if (!container) {
        cachedGeo = null;
        return;
      }
      const containerRect = container.getBoundingClientRect();
      const allDirect = container.querySelectorAll<HTMLElement>(":scope > [data-ws-room-id]");
      if (allDirect.length < 2) {
        cachedGeo = null;
        return;
      }
      const directTop = allDirect[0].getBoundingClientRect().top;
      const directBottom = allDirect[allDirect.length - 1].getBoundingClientRect().bottom;

      const bucketEls = container.querySelectorAll<HTMLElement>(
        `:scope > [data-ws-room-id][data-ws-pinned="${pinnedFlag}"]`
      );
      if (bucketEls.length < 2) {
        cachedGeo = null;
        return;
      }
      const rows: CachedBucketGeo["rows"] = [];
      for (let i = 0; i < bucketEls.length; i++) {
        const el = bucketEls[i];
        const id = el.dataset.wsRoomId;
        if (!id) continue;
        const r = el.getBoundingClientRect();
        rows.push({ id, top: r.top, bottom: r.bottom, mid: r.top + r.height / 2 });
      }
      cachedGeo = {
        left: containerRect.left,
        right: containerRect.right,
        directTop,
        directBottom,
        rows,
      };
    };

    const computeTarget = (
      clientX: number,
      clientY: number
    ): { targetRoomId: string; position: "before" | "after" } | null => {
      const geo = cachedGeo;
      if (!geo || geo.rows.length < 2) return null;
      if (
        clientX < geo.left - 36 ||
        clientX > geo.right + 36 ||
        clientY < geo.directTop - 10 ||
        clientY > geo.directBottom + 10
      ) {
        return null;
      }

      const first = geo.rows[0];
      const last = geo.rows[geo.rows.length - 1];
      if (clientY <= first.mid) return { targetRoomId: first.id, position: "before" };
      if (clientY >= last.mid) return { targetRoomId: last.id, position: "after" };

      for (let i = 0; i < geo.rows.length; i++) {
        const r = geo.rows[i];
        if (clientY >= r.top && clientY <= r.bottom) {
          return { targetRoomId: r.id, position: clientY < r.mid ? "before" : "after" };
        }
      }
      for (let i = 0; i < geo.rows.length - 1; i++) {
        if (clientY > geo.rows[i].bottom && clientY < geo.rows[i + 1].top) {
          return { targetRoomId: geo.rows[i + 1].id, position: "before" };
        }
      }
      return null;
    };

    const scheduleGhostTransform = () => {
      if (ghostRafRef.current !== null) return;
      ghostRafRef.current = window.requestAnimationFrame(() => {
        ghostRafRef.current = null;
        if (ghostRef.current) {
          const { x, y } = ghostCoordsRef.current;
          ghostRef.current.style.transform = `translate3d(${x + 14}px, ${y + 10}px, 0)`;
        }
      });
    };

    const onScroll = () => {
      if (dragging) snapshotGeometry();
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", onScroll, true);
      if (ghostRafRef.current !== null) {
        window.cancelAnimationFrame(ghostRafRef.current);
        ghostRafRef.current = null;
      }
      document.body.classList.remove("is-ptree-dragging");
      setActiveDrag(null);
    };

    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") cleanup();
    };

    const onMove = (ev: PointerEvent) => {
      ghostCoordsRef.current = { x: ev.clientX, y: ev.clientY };

      if (!dragging) {
        if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < 8) return;
        dragging = true;
        justDraggedRef.current = true;
        onDragStart?.();
        window.getSelection()?.removeAllRanges();
        document.body.classList.add("is-ptree-dragging");
        window.addEventListener("scroll", onScroll, true);
        snapshotGeometry();
        latestTarget = computeTarget(ev.clientX, ev.clientY);
        setActiveDrag({
          room,
          wsId,
          targetRoomId: latestTarget?.targetRoomId || "",
          position: latestTarget?.position || "before",
        });
        return;
      }

      scheduleGhostTransform();

      const nextTarget = computeTarget(ev.clientX, ev.clientY);
      const changed =
        (latestTarget?.targetRoomId || "") !== (nextTarget?.targetRoomId || "") ||
        (latestTarget?.position || "before") !== (nextTarget?.position || "before");
      if (changed) {
        latestTarget = nextTarget;
        setActiveDrag({
          room,
          wsId,
          targetRoomId: nextTarget?.targetRoomId || "",
          position: nextTarget?.position || "before",
        });
      }
    };

    const onUp = () => {
      const wasDragging = dragging;
      const drop = latestTarget;
      cleanup();

      if (wasDragging) {
        window.setTimeout(() => {
          justDraggedRef.current = false;
        }, 0);
      }
      if (!wasDragging || !drop || !drop.targetRoomId) return;
      if (drop.targetRoomId === room.id) return;

      const currentBucketIds = bucketRooms.map((r) => r.id);
      const withoutMoving = currentBucketIds.filter((id) => id !== room.id);
      const targetIdx = withoutMoving.indexOf(drop.targetRoomId);
      if (targetIdx < 0) return;

      const insertIdx = drop.position === "before" ? targetIdx : targetIdx + 1;
      setRoomOrderMap((prev) => {
        const next = reorderRoomInBucket(
          prev,
          wsId,
          Boolean(room.pinned),
          currentBucketIds,
          room.id,
          insertIdx
        );
        saveRoomOrderMap(next);
        return next;
      });
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("keydown", onKey);
  };

  return {
    roomOrderMap,
    activeDrag,
    ghostRef,
    justDraggedRef,
    startRoomDrag,
  };
}
