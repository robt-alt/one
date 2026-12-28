import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { Composer } from "@/features/chat/Composer";
import { MessageList } from "@/features/chat/MessageList";
import { RoomMemoryDrawer } from "@/features/chat/RoomMemoryDrawer";
import { RoomSettingsDrawer } from "@/features/chat/RoomSettingsDrawer";
import { RoomAvatar } from "@/shared/ui/Avatar";
import {
  BrandWatermarkIcon,
  ChevronLeftIcon,
  FolderIcon,
  MemoryLayersIcon,
  TargetIcon,
} from "@/shared/ui/Icons";
import { RuntimeInteractionBanner } from "@/shared/ui/RuntimeInteractionBanner";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";
import { getHuddleStatus, isLiveHuddle } from "@/shared/utils/huddle";
import { folderBaseName, normalizePath } from "@/shared/utils/media";
import { buildWorkspacePathMap } from "@/shared/utils/workspaceTree";

interface ChatViewProps {
  renderFloatingWorkBar?: (roomId: string) => React.ReactNode;
  onMobileBack?: () => void;
}

export const ChatView: React.FC<ChatViewProps> = ({ renderFloatingWorkBar, onMobileBack }) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const workspaces = useAppStore((s) => s.workspaces);
  const defaultWorkspace = useAppStore((s) => s.settings.default_workspace || s.defaultWorkspace);
  const settingsDrawerOpen = useAppStore((s) => s.settingsDrawerOpen);
  const setSettingsDrawerOpen = useAppStore((s) => s.setSettingsDrawerOpen);
  const memoryDrawerOpen = useAppStore((s) => s.memoryDrawerOpen);
  const memoryDrawerTab = useAppStore((s) => s.memoryDrawerTab);
  const openMemoryDrawer = useAppStore((s) => s.openMemoryDrawer);
  const closeMemoryDrawer = useAppStore((s) => s.closeMemoryDrawer);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openModal = useAppStore((s) => s.openModal);
  const setRoomDocs = useAppStore((s) => s.setRoomDocs);
  const toast = useAppStore((s) => s.toast);
  const [concludingHuddleId, setConcludingHuddleId] = useState<string | null>(null);
  const [terminatingHuddleId, setTerminatingHuddleId] = useState<string | null>(null);

  const room = rooms.find((r) => r.id === activeRoomId) || null;

  useEffect(() => {
    if (!room || room.kind !== "group") return;
    let cancelled = false;
    void ipc
      .listRoomDocs(room.id)
      .then((docs) => {
        if (!cancelled) setRoomDocs(room.id, docs);
      })
      .catch(() => {
        // Non-fatal; drawer or next event will retry cleanly.
      });
    return () => {
      cancelled = true;
    };
  }, [room?.id, room?.kind, setRoomDocs]);
  if (!room) {
    return (
      <div className="chat-empty-view">
        <div className="chat-empty-mark">
          <BrandWatermarkIcon />
        </div>
        <div className="chat-empty-hint">{t("chat:empty.hint")}</div>
      </div>
    );
  }

  const isSelfMemo = room.kind === "self";
  const isHuddle = Boolean(room.parent_room_id);
  const parentRoom = isHuddle ? rooms.find((r) => r.id === room.parent_room_id) || null : null;
  const childHuddles =
    room.kind === "group" && !isHuddle
      ? rooms.filter((r) => (r.parent_room_id || "").trim() === room.id)
      : [];
  const childHuddleLiveStatus = childHuddles.some(
    (h) => isLiveHuddle(h) && getHuddleStatus(h) === "awaiting_human"
  )
    ? "awaiting_human"
    : childHuddles.some(isLiveHuddle)
      ? "active"
      : "idle";
  const huddleStatus =
    room.huddle_status || (room.dissolved_at ? "concluded" : isHuddle ? "active" : "");
  const isDissolved = Boolean(room.dissolved_at);
  const ws = !isSelfMemo ? workspaces.find((w) => w.id === room.workspace_id) : undefined;
  const wsPath = ws ? buildWorkspacePathMap(workspaces).get(ws.id) || ws.name : "";
  const normRoomCwd = normalizePath(room.cwd);
  const normDefaultCwd = normalizePath(defaultWorkspace);
  const showRoomCwdBadge =
    !isSelfMemo &&
    Boolean(normRoomCwd) &&
    !(ws?.is_default && normRoomCwd === normDefaultCwd);

  return (
    <div className="chat-view">
      <header className="chat-header" data-tauri-drag-region>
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
          <button
            type="button"
            className="chat-header-avatar-btn"
            title={t("chat:header.settingsTip")}
            onClick={() => setSettingsDrawerOpen(true)}
          >
            <RoomAvatar room={room} />
          </button>
          <div className="chat-header-meta">
            <div className="chat-header-title-row">
              <h1>{room.name}</h1>
              {isSelfMemo ? (
                <>
                  <span className="badge primary">{t("chat:selfMemo.badge")}</span>
                  {room.members.length > 0 && (
                    <span className="badge">
                      {t("chat:selfMemo.assistantsCount", { count: room.members.length })}
                    </span>
                  )}
                  <span className="badge">
                    {room.members.length > 0
                      ? t("chat:selfMemo.mentionOnlyBadge")
                      : t("chat:selfMemo.standaloneHint")}
                  </span>
                </>
              ) : (
                <>
                  {room.kind === "group" && (
                    <span className="badge">
                      {t("chat:header.membersCount", { count: room.members.length })}
                    </span>
                  )}
                  {room.source_kind && (
                    <span className="badge primary">
                      {t("chat:header.dmBranchBadge", { source: room.source_kind })}
                    </span>
                  )}
                  {wsPath && <span className="badge">{wsPath}</span>}
                  {showRoomCwdBadge && (
                    <button
                      type="button"
                      className="badge room-cwd-badge"
                      title={t("chat:header.cwdTip", { path: normRoomCwd })}
                      onClick={() => {
                        if (ws) openModal({ type: "workspace", existing: ws });
                      }}
                    >
                      <FolderIcon size={12} />
                      <span>{folderBaseName(normRoomCwd)}</span>
                    </button>
                  )}
                  {isDissolved ? (
                    <span className="badge">{t("chat:header.dissolvedBadge")}</span>
                  ) : (
                    <span className="badge ok">{t("chat:header.isolatedBadge")}</span>
                  )}
                </>
              )}
            </div>
            {room.kind === "group" && room.active_goal?.trim() && (
              <div className="chat-header-goal-row">
                <button
                  type="button"
                  className="chat-goal-pill"
                  title={t("chat:header.activeGoalTip", { goal: room.active_goal.trim() })}
                  onClick={() => openMemoryDrawer("milestones")}
                >
                  <TargetIcon size={12} className="chat-goal-icon" />
                  <span className="chat-goal-label">{t("chat:header.activeGoalLabel")}</span>
                  <span className="chat-goal-sep" aria-hidden="true">·</span>
                  <span className="chat-goal-text">{room.active_goal.trim()}</span>
                </button>
              </div>
            )}
          </div>
        </div>

        <div className="chat-header-right">
          {room.kind === "group" && !isHuddle && childHuddles.length > 0 && (
            <button
              type="button"
              className={`btn btn-sm chat-huddle-history-btn ${
                memoryDrawerOpen && memoryDrawerTab === "huddles" ? "is-active" : ""
              } ${childHuddleLiveStatus !== "idle" ? `has-${childHuddleLiveStatus}` : ""}`}
              title={t("chat:huddle.headerHistoryTip", { count: childHuddles.length })}
              onClick={() => {
                if (memoryDrawerOpen && memoryDrawerTab === "huddles") closeMemoryDrawer();
                else openMemoryDrawer("huddles");
              }}
            >
              {childHuddleLiveStatus !== "idle" && (
                <span
                  className={`huddle-status-dot is-${childHuddleLiveStatus}`}
                  aria-hidden="true"
                />
              )}
              <span>{t("chat:huddle.headerHistoryBtn")}</span>
              <span className="chat-huddle-history-count">{childHuddles.length}</span>
            </button>
          )}
          {room.kind === "group" && (
            <button
              type="button"
              className={`btn btn-sm chat-memory-btn ${
                memoryDrawerOpen && memoryDrawerTab !== "huddles" ? "is-active" : ""
              }`}
              title={t("chat:header.memoryTip")}
              onClick={() => {
                if (memoryDrawerOpen && memoryDrawerTab !== "huddles") closeMemoryDrawer();
                else openMemoryDrawer("milestones");
              }}
            >
              <MemoryLayersIcon size={13.5} />
              <span>{t("chat:header.memory")}</span>
            </button>
          )}
          {!isDissolved && room.kind === "group" && (
            <label className="inline-check">
              <input
                type="checkbox"
                checked={room.auto_relay}
                onChange={async (e) => {
                  try {
                    await ipc.updateRoom(room.id, { auto_relay: e.target.checked });
                  } catch (err) {
                    toast((err as Error).message);
                  }
                }}
              />
              <span>{t("chat:header.autoRelay")}</span>
            </label>
          )}
          {!isDissolved && (!isSelfMemo || room.members.length > 0) && (
            <button
              type="button"
              className="btn btn-sm"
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
        </div>
      </header>

      <div className="chat-stage-body">
        {isHuddle && (
          <div className={`huddle-top-banner is-${huddleStatus || "active"}`}>
            <div className="huddle-top-banner-left">
              <button
                type="button"
                className="huddle-back-btn"
                onClick={() => {
                  if (room.parent_room_id) void selectRoom(room.parent_room_id);
                }}
              >
                ←{" "}
                {parentRoom
                  ? t("chat:huddle.backToParent", { name: parentRoom.name })
                  : t("chat:huddle.backToParentFallback")}
              </button>
              <span className="huddle-banner-sep" aria-hidden="true">
                ·
              </span>
              <span className="badge primary">
                {t("chat:huddle.badge")} · {getAgentRoleLabel(room.huddle_role_key, t)}
              </span>
              <span
                className={`badge ${
                  huddleStatus === "awaiting_human"
                    ? "warn"
                    : huddleStatus === "active"
                      ? "ok"
                      : ""
                }`}
              >
                {huddleStatus === "awaiting_human"
                  ? t("chat:huddle.statusAwaitingHuman")
                  : huddleStatus === "terminated"
                    ? t("chat:huddle.statusTerminated")
                    : huddleStatus === "concluded"
                      ? t("chat:huddle.statusConcluded")
                      : t("chat:huddle.statusActive")}
              </span>
              <span
                className="huddle-agent-first-chip"
                title={t("chat:huddle.agentFirstTip")}
              >
                ⚡ {t("chat:huddle.agentFirstBadge")}
              </span>
            </div>
            {!isDissolved && huddleStatus !== "concluded" && huddleStatus !== "terminated" && (
              <div className="huddle-top-banner-actions">
                <button
                  type="button"
                  className="btn btn-sm btn-danger-ghost"
                  disabled={concludingHuddleId === room.id || terminatingHuddleId === room.id}
                  onClick={() => {
                    const targetId = room.id;
                    const parentId = room.parent_room_id;
                    openModal({
                      type: "confirm",
                      title: t("chat:huddle.terminateConfirmTitle"),
                      message: t("chat:huddle.terminateConfirmMsg", { name: room.name }),
                      danger: true,
                      confirmLabel: t("chat:huddle.terminateConfirmBtn"),
                      onConfirm: async () => {
                        setTerminatingHuddleId(targetId);
                        try {
                          await ipc.dissolveRoom(targetId);
                          toast(t("chat:huddle.terminatedToast"));
                          if (parentId) {
                            void selectRoom(parentId);
                          }
                        } catch (err) {
                          toast((err as Error).message);
                        } finally {
                          setTerminatingHuddleId((cur) => (cur === targetId ? null : cur));
                        }
                      },
                    });
                  }}
                >
                  {terminatingHuddleId === room.id
                    ? t("chat:huddle.terminating")
                    : t("chat:huddle.terminateBtn")}
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={concludingHuddleId === room.id || terminatingHuddleId === room.id}
                  onClick={async () => {
                    const targetId = room.id;
                    setConcludingHuddleId(targetId);
                    try {
                      await ipc.concludeRoleHuddle(targetId);
                      toast(t("chat:huddle.concludedToast"));
                      if (room.parent_room_id) {
                        void selectRoom(room.parent_room_id);
                      }
                    } catch (err) {
                      toast((err as Error).message);
                    } finally {
                      setConcludingHuddleId((cur) => (cur === targetId ? null : cur));
                    }
                  }}
                >
                  {concludingHuddleId === room.id
                    ? t("chat:huddle.concluding")
                    : t("chat:huddle.concludeBtn")}
                </button>
              </div>
            )}
          </div>
        )}
        {renderFloatingWorkBar?.(room.id)}
        <MessageList room={room} />
      </div>
      {!isDissolved && (
        <RuntimeInteractionBanner
          items={pendingInteractions.filter((i) => i.room_id === room.id && !i.order_id)}
          variant="chat"
        />
      )}
      {isDissolved ? (
        <div className="chat-dissolved-bar">
          {isHuddle ? t("chat:huddle.archivedReadOnlyBar") : t("chat:composer.dissolvedReadOnlyBar")}
        </div>
      ) : (
        <Composer room={room} />
      )}

      {settingsDrawerOpen && (
        <RoomSettingsDrawer room={room} onClose={() => setSettingsDrawerOpen(false)} />
      )}
      {memoryDrawerOpen && (
        <RoomMemoryDrawer room={room} onClose={closeMemoryDrawer} />
      )}
    </div>
  );
};
