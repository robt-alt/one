import { useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ActivityPulseDrawer } from "@/features/chat/ActivityPulseDrawer";
import { ChatHeader } from "@/features/chat/ChatHeader";
import { ChiefHomeView } from "@/features/chat/ChiefHomeView";
import { Composer } from "@/features/chat/Composer";
import { MessageList } from "@/features/chat/MessageList";
import { RoomMemoryDrawer } from "@/features/chat/RoomMemoryDrawer";
import { RoomSettingsDrawer } from "@/features/chat/RoomSettingsDrawer";
import { ipc } from "@/shared/api/ipcClient";
import { useViewportMode } from "@/shared/hooks/useViewportMode";
import { RuntimeInteractionBanner } from "@/shared/ui/RuntimeInteractionBanner";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

interface ChatViewProps {
  renderFloatingWorkBar?: (roomId: string) => React.ReactNode;
  onMobileBack?: () => void;
}

export const ChatView: React.FC<ChatViewProps> = ({ renderFloatingWorkBar, onMobileBack }) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const settingsDrawerOpen = useAppStore((s) => s.settingsDrawerOpen);
  const setSettingsDrawerOpen = useAppStore((s) => s.setSettingsDrawerOpen);
  const memoryDrawerOpen = useAppStore((s) => s.memoryDrawerOpen);
  const closeMemoryDrawer = useAppStore((s) => s.closeMemoryDrawer);
  const pulseDrawerOpen = useAppStore((s) => s.pulseDrawerOpen);
  const setPulseDrawerOpen = useAppStore((s) => s.setPulseDrawerOpen);
  const selectRoom = useAppStore((s) => s.selectRoom);
  const openModal = useAppStore((s) => s.openModal);
  const setRoomDocs = useAppStore((s) => s.setRoomDocs);
  const toast = useAppStore((s) => s.toast);
  const [concludingHuddleId, setConcludingHuddleId] = useState<string | null>(null);
  const [terminatingHuddleId, setTerminatingHuddleId] = useState<string | null>(null);
  const { isMobile } = useViewportMode();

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

  const isHuddle = Boolean(room?.parent_room_id);
  const parentRoom =
    room && isHuddle ? rooms.find((r) => r.id === room.parent_room_id) || null : null;
  const huddleStatus = room
    ? room.huddle_status || (room.dissolved_at ? "concluded" : isHuddle ? "active" : "")
    : "";
  const isDissolved = Boolean(room?.dissolved_at);
  const useFloatingComposer = Boolean(room) && !isMobile && !isDissolved;
  const chatInteractions =
    room && !isDissolved && !pulseDrawerOpen
      ? pendingInteractions.filter((i) => i.room_id === room.id && !i.order_id)
      : [];

  return (
    <div className="chat-workbench-row">
      {!room ? (
        <ChiefHomeView />
      ) : (
        <div className="chat-view">
          <ChatHeader room={room} onMobileBack={onMobileBack} />

        <div className={`chat-stage-body ${useFloatingComposer ? "has-floating-composer" : ""}`}>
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

          {useFloatingComposer && (
            <div className="chat-composer-overlay">
              {chatInteractions.length > 0 && (
                <div className="chat-composer-overlay-banner">
                  <RuntimeInteractionBanner items={chatInteractions} variant="chat" />
                </div>
              )}
              <Composer room={room} />
            </div>
          )}
        </div>

        {!useFloatingComposer && chatInteractions.length > 0 && (
          <RuntimeInteractionBanner items={chatInteractions} variant="chat" />
        )}

        {isDissolved ? (
          <div className="chat-dissolved-bar">
            {isHuddle ? t("chat:huddle.archivedReadOnlyBar") : t("chat:composer.dissolvedReadOnlyBar")}
          </div>
        ) : (
          !useFloatingComposer && <Composer room={room} />
        )}

          {settingsDrawerOpen && (
            <RoomSettingsDrawer room={room} onClose={() => setSettingsDrawerOpen(false)} />
          )}
          {memoryDrawerOpen && (
            <RoomMemoryDrawer room={room} onClose={closeMemoryDrawer} />
          )}
        </div>
      )}

      <ActivityPulseDrawer
        open={pulseDrawerOpen}
        onClose={() => setPulseDrawerOpen(false)}
      />
    </div>
  );
};
