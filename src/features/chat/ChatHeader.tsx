import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { Room } from "@/shared/types/domain";
import {
  ChevronLeftIcon,
  FileTextIcon,
  MoreHorizontalIcon,
} from "@/shared/ui/Icons";
import { getHuddleStatus, isLiveHuddle } from "@/shared/utils/huddle";
import { buildWorkspacePathMap } from "@/shared/utils/workspaceTree";

interface ChatHeaderProps {
  room: Room;
  onMobileBack?: () => void;
}

/**
 * Minimalist de-engineered chat header (04-A / 04-E).
 * Keeps the primary stage calm (`Project / Title` breadcrumb + `Pulse N` + `Artifacts N` + conditional `Pause` + `...`)
 * while preserving every engineering toggle cleanly inside `RoomSettingsDrawer`.
 */
export const ChatHeader: React.FC<ChatHeaderProps> = ({ room, onMobileBack }) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const workspaces = useAppStore((s) => s.workspaces);
  const roomDocsByRoom = useAppStore((s) => s.roomDocsByRoom);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const memories = useAppStore((s) => s.memories);
  const workOrders = useAppStore((s) => s.workOrders);
  const thinkingByRoom = useAppStore((s) => s.thinkingByRoom);
  const adminRoutingByTrace = useAppStore((s) => s.adminRoutingByTrace);

  const settingsDrawerOpen = useAppStore((s) => s.settingsDrawerOpen);
  const memoryDrawerOpen = useAppStore((s) => s.memoryDrawerOpen);
  const pulseDrawerOpen = useAppStore((s) => s.pulseDrawerOpen);

  const setSettingsDrawerOpen = useAppStore((s) => s.setSettingsDrawerOpen);
  const setPulseDrawerOpen = useAppStore((s) => s.setPulseDrawerOpen);
  const openMemoryDrawer = useAppStore((s) => s.openMemoryDrawer);
  const closeMemoryDrawer = useAppStore((s) => s.closeMemoryDrawer);
  const toast = useAppStore((s) => s.toast);

  const isSelfMemo = room.kind === "self";
  const isChief = room.chat_mode === "chief" && !room.parent_room_id;
  const isHuddle = Boolean(room.parent_room_id);
  const isDissolved = Boolean(room.dissolved_at);

  const wsPath = useMemo(() => {
    if (isSelfMemo) return "";
    const ws = workspaces.find((w) => w.id === room.workspace_id);
    if (!ws) return "";
    return buildWorkspacePathMap(workspaces).get(ws.id) || ws.name;
  }, [isSelfMemo, workspaces, room.workspace_id]);

  const childHuddles = useMemo(
    () =>
      room.kind === "group" && !isHuddle
        ? rooms.filter((r) => (r.parent_room_id || "").trim() === room.id)
        : [],
    [rooms, room.id, room.kind, isHuddle]
  );

  const childHuddleLiveStatus = childHuddles.some(
    (h) => isLiveHuddle(h) && getHuddleStatus(h) === "awaiting_human"
  )
    ? "awaiting_human"
    : childHuddles.some(isLiveHuddle)
      ? "active"
      : "idle";

  const roomDocsCount = (roomDocsByRoom[room.id] || []).length;

  const isRoomActive = useMemo(() => {
    if ((thinkingByRoom[room.id]?.length || 0) > 0) return true;
    return Object.values(adminRoutingByTrace).some((entry) => entry.room_id === room.id);
  }, [thinkingByRoom, adminRoutingByTrace, room.id]);

  const pulseMetrics = useMemo(() => {
    const awaitingHuddles = rooms.filter(
      (r) => Boolean(r.parent_room_id) && isLiveHuddle(r) && getHuddleStatus(r) === "awaiting_human"
    ).length;
    const decisions = pendingInteractions.length + awaitingHuddles;
    const readyOrders = workOrders.filter(
      (o) =>
        o.status === "ready_to_deliver" ||
        o.status === "pending_approval" ||
        o.status === "awaiting_stage_gate" ||
        o.status === "awaiting_review" ||
        o.status === "awaiting_rework"
    ).length;
    const pendingLessons = memories.filter((m) => m.status === "pending").length;
    return {
      decisions,
      total: decisions + readyOrders + pendingLessons,
    };
  }, [rooms, pendingInteractions, workOrders, memories]);

  return (
    <header className="chat-header chat-header-v2" data-tauri-drag-region>
      <div className="chat-header-left">
        {onMobileBack && (
          <button
            type="button"
            className="mobile-header-back-btn"
            aria-label={t("common:actions.back")}
            onClick={onMobileBack}
          >
            <ChevronLeftIcon size={20} />
          </button>
        )}

        <div className="chat-header-meta">
          <div className="chat-header-title-row">
            {wsPath && (
              <>
                <span className="chat-header-crumb-ws">{wsPath}</span>
                <span className="chat-header-crumb-sep" aria-hidden="true">
                  /
                </span>
              </>
            )}
            <button
              type="button"
              className="chat-header-title-btn"
              title={t("chat:header.settingsTip")}
              onClick={() => setSettingsDrawerOpen(!settingsDrawerOpen)}
            >
              <h1>{room.name}</h1>
            </button>

            {isSelfMemo && <span className="badge primary">{t("chat:selfMemo.badge")}</span>}
            {isChief && !isDissolved && (
              <span className="chat-chief-pill">{t("chat:chief.name")}</span>
            )}
            {!isChief && !isSelfMemo && room.kind === "group" && (
              <span className="chat-header-subtle-count">
                {t("chat:header.membersCount", { count: room.members.length })}
              </span>
            )}
            {isDissolved && <span className="badge">{t("chat:header.dissolvedBadge")}</span>}
          </div>
        </div>
      </div>

      <div className="chat-header-right">
        <button
          type="button"
          className={`chat-v2-pill-btn ${pulseDrawerOpen ? "is-active" : ""}`}
          title={t("chat:header.pulseTip")}
          onClick={() => setPulseDrawerOpen(!pulseDrawerOpen)}
        >
          {pulseMetrics.total > 0 && (
            <span
              className={`chat-pulse-dot ${pulseMetrics.decisions > 0 ? "is-urgent" : ""}`}
              aria-hidden="true"
            />
          )}
          <span>{t("chat:header.pulseBtn")}</span>
          {pulseMetrics.total > 0 && (
            <span className="chat-v2-pill-count">{pulseMetrics.total}</span>
          )}
        </button>

        {room.kind === "group" && (
          <button
            type="button"
            className={`chat-v2-pill-btn ${memoryDrawerOpen ? "is-active" : ""}`}
            title={t("chat:header.artifactsTip")}
            onClick={() => {
              if (memoryDrawerOpen) closeMemoryDrawer();
              else openMemoryDrawer(roomDocsCount > 0 ? "docs" : "milestones");
            }}
          >
            {childHuddleLiveStatus !== "idle" ? (
              <span
                className={`huddle-status-dot is-${childHuddleLiveStatus}`}
                aria-hidden="true"
              />
            ) : (
              <FileTextIcon size={13} />
            )}
            <span>{t("chat:header.artifactsBtn")}</span>
            {(roomDocsCount > 0 || childHuddles.length > 0) && (
              <span className="chat-v2-pill-count">
                {roomDocsCount > 0 ? roomDocsCount : childHuddles.length}
              </span>
            )}
          </button>
        )}

        {!isDissolved && (isRoomActive || room.paused) && (!isSelfMemo || room.members.length > 0) && (
          <button
            type="button"
            className="chat-v2-pill-btn"
            onClick={async () => {
              try {
                const cancelled = await ipc.stopRoom(room.id);
                toast(t("chat:drawer.stopped", { count: cancelled }));
              } catch (err) {
                toast((err as Error).message);
              }
            }}
          >
            {room.paused ? t("chat:header.paused") : t("chat:header.pause")}
          </button>
        )}

        <button
          type="button"
          className={`chat-v2-icon-btn ${settingsDrawerOpen ? "is-active" : ""}`}
          title={t("chat:header.moreTip")}
          aria-label={t("chat:header.moreTip")}
          onClick={() => setSettingsDrawerOpen(!settingsDrawerOpen)}
        >
          <MoreHorizontalIcon size={16} />
        </button>
      </div>
    </header>
  );
};
