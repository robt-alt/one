import type React from "react";
import { useTranslation } from "react-i18next";
import type { Room } from "@/shared/types/domain";
import { ContactsRailIcon, PinIcon } from "@/shared/ui/Icons";
import { formatTimestamp, formatUnreadBadge } from "@/shared/utils/formatters";

export interface WorkspaceRoomRowProps {
  room: Room;
  isActive: boolean;
  busyCount: number;
  isActiveExec: boolean;
  pendingApprovalCount: number;
  isDragging: boolean;
  dropPos: "before" | "after" | null;
  onPointerDown?: (e: React.PointerEvent<HTMLDivElement>) => void;
  onClick: () => void;
  extraSubIcons?: React.ReactNode;
  children?: React.ReactNode;
}

/**
 * 04-D minimalist single-line conversation row inside the project-grouped Chat sidebar.
 * Keeps visual weight calm (crisp status dot or subtle group glyph + title + right status/time).
 */
export const WorkspaceRoomRow: React.FC<WorkspaceRoomRowProps> = ({
  room: r,
  isActive,
  busyCount,
  isActiveExec,
  pendingApprovalCount,
  isDragging,
  dropPos,
  onPointerDown,
  onClick,
  extraSubIcons,
  children,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const unread = Math.max(0, Number(r.unread_count || 0));
  const isDissolved = Boolean(r.dissolved_at);
  const isChief = r.chat_mode === "chief" && !r.parent_room_id;
  const effectiveUnread = isDissolved ? 0 : unread;
  const effectiveBusy = isDissolved ? 0 : busyCount;
  const effectiveActiveExec = isDissolved ? false : isActiveExec;
  const effectivePendingApproval = isDissolved ? 0 : pendingApprovalCount;
  const isRunning = effectiveBusy > 0 || effectiveActiveExec;

  const hasBranchChildren = Boolean(children);
  const row = (
    <div
      data-ws-room-id={!hasBranchChildren && !isDissolved ? r.id : undefined}
      data-ws-pinned={!hasBranchChildren ? (!isDissolved && r.pinned ? "1" : "0") : undefined}
      className={`ws-room-v2 ${isActive ? "active" : ""} ${
        isDissolved ? "is-dissolved" : ""
      } ${effectiveUnread > 0 ? "has-unread" : ""} ${
        isDragging ? "is-dragging" : ""
      } ${!hasBranchChildren && dropPos === "before" ? "is-drop-before" : ""} ${
        !hasBranchChildren && dropPos === "after" ? "is-drop-after" : ""
      }`}
      title={r.name}
      onPointerDown={isDissolved ? undefined : onPointerDown}
      onClick={onClick}
    >
      {!hasBranchChildren && dropPos === "before" && (
        <span className="ws-room-drop-line is-before" aria-hidden="true" />
      )}
      {!hasBranchChildren && dropPos === "after" && (
        <span className="ws-room-drop-line is-after" aria-hidden="true" />
      )}

      <span className="ws-room-v2-lead" aria-hidden="true">
        {effectivePendingApproval > 0 ? (
          <span className="ws-room-v2-dot is-warn" />
        ) : isRunning ? (
          <span className="ws-room-v2-dot is-running" />
        ) : isChief ? (
          <span className="ws-room-v2-dot is-chief" />
        ) : (
          <ContactsRailIcon size={13} />
        )}
      </span>

      <span className="ws-room-v2-name">
        <span className="ws-room-v2-title">{r.name}</span>
        {isDissolved && (
          <span className="room-dissolved-pill">{t("chat:list.dissolvedTag")}</span>
        )}
      </span>

      <span className="ws-room-v2-right">
        {extraSubIcons}
        {effectivePendingApproval > 0 ? (
          <span className="ws-room-v2-status is-warn">{t("chat:chiefHome.tagDecision")}</span>
        ) : isRunning ? (
          <span className="ws-room-v2-status is-running">{t("chat:chiefHome.tagTask")}</span>
        ) : effectiveUnread > 0 ? (
          <span
            className="ws-room-v2-unread"
            title={t("chat:list.unreadTitle", { count: effectiveUnread })}
          >
            {formatUnreadBadge(effectiveUnread)}
          </span>
        ) : (
          <span className="ws-room-v2-time">{formatTimestamp(r.updated_at)}</span>
        )}
        {!isDissolved && r.pinned && (
          <span className="room-pin-icon" aria-hidden="true">
            <PinIcon size={10} />
          </span>
        )}
      </span>
    </div>
  );

  if (!children) return row;
  return (
    <div
      className={`ws-room-cluster ${dropPos === "before" ? "is-drop-before" : ""} ${
        dropPos === "after" ? "is-drop-after" : ""
      }`}
      data-ws-room-id={isDissolved ? undefined : r.id}
      data-ws-pinned={!isDissolved && r.pinned ? "1" : "0"}
    >
      {dropPos === "before" && <span className="ws-room-drop-line is-before" aria-hidden="true" />}
      {dropPos === "after" && <span className="ws-room-drop-line is-after" aria-hidden="true" />}
      {row}
      {children}
    </div>
  );
};

export interface SelfMemoRoomRowProps {
  room: Room;
  isActive: boolean;
  isActiveExec: boolean;
  onClick: () => void;
}

export const SelfMemoRoomRow: React.FC<SelfMemoRoomRowProps> = ({
  room: r,
  isActive,
  isActiveExec,
  onClick,
}) => {
  const { t } = useTranslation(["chat"]);
  return (
    <div
      className={`ws-room-v2 is-self-memo-v2 ${isActive ? "active" : ""}`}
      title={r.name}
      onClick={onClick}
    >
      <span className="ws-room-v2-lead" aria-hidden="true">
        <span className="ws-room-v2-memo-mark">{t("chat:message.me")}</span>
      </span>
      <span className="ws-room-v2-name">
        <span className="ws-room-v2-title">{r.name}</span>
      </span>
      <span className="ws-room-v2-right">
        {isActiveExec ? (
          <span className="ws-room-v2-status is-running">{t("chat:chiefHome.tagTask")}</span>
        ) : (
          <span className="ws-room-v2-time">{formatTimestamp(r.updated_at)}</span>
        )}
      </span>
    </div>
  );
};
