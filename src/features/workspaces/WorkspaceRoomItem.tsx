import type React from "react";
import { useTranslation } from "react-i18next";
import type { Room } from "@/shared/types/domain";
import { RoomAvatar } from "@/shared/ui/Avatar";
import { BoltIcon, PinIcon } from "@/shared/ui/Icons";
import { formatTimestamp, formatUnreadBadge } from "@/shared/utils/formatters";
import { formatMessageText } from "@/shared/utils/messageText";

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
  const last = r.last_message;
  const lastText = last ? formatMessageText(last, t) : "";
  const preview = last
    ? `${
        last.sender_type === "user"
          ? t("chat:list.mePrefix")
          : last.sender_type === "agent"
            ? `${last.sender_name}: `
            : ""
      }${lastText.replace(/\s+/g, " ").slice(0, 42)}`
    : t("chat:list.noMessages");

  const isDissolved = Boolean(r.dissolved_at);
  const effectiveUnread = isDissolved ? 0 : unread;
  const effectiveBusy = isDissolved ? 0 : busyCount;
  const effectiveActiveExec = isDissolved ? false : isActiveExec;
  const effectivePendingApproval = isDissolved ? 0 : pendingApprovalCount;
  const showIcons =
    effectivePendingApproval > 0 ||
    effectiveActiveExec ||
    (!isDissolved && r.pinned) ||
    Boolean(extraSubIcons);

  const hasBranchChildren = Boolean(children);
  const row = (
    <div
      data-ws-room-id={!hasBranchChildren && !isDissolved ? r.id : undefined}
      data-ws-pinned={!hasBranchChildren ? (!isDissolved && r.pinned ? "1" : "0") : undefined}
      className={`list-item ${isActive ? "active" : ""} ${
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
      <div className="list-avatar-wrap">
        <RoomAvatar room={r} />
        {effectiveUnread > 0 && (
          <span
            className="unread-badge"
            title={t("chat:list.unreadTitle", { count: effectiveUnread })}
          >
            {formatUnreadBadge(effectiveUnread)}
          </span>
        )}
      </div>
      <div className="list-item-body">
        <div className="list-item-top">
          <span className="list-item-name">
            {r.name}
            {isDissolved && (
              <span className="room-dissolved-pill">{t("chat:list.dissolvedTag")}</span>
            )}
          </span>
          <span className="list-item-time">{formatTimestamp(r.updated_at)}</span>
        </div>
        <div className="list-item-sub-row">
          <div className="list-item-sub">
            {effectivePendingApproval > 0
              ? t("common:interaction.waitingHeadline")
              : effectiveBusy > 0
                ? `⏳ ${t("chat:list.busySub", { count: effectiveBusy })}`
                : preview}
          </div>
          {showIcons && (
            <span className="list-item-sub-icons">
              {effectivePendingApproval > 0 && (
                <span className="badge warn rti-attention-badge rti-room-pill">
                  {effectivePendingApproval > 1
                    ? t("common:interaction.floatingBadgeCount", {
                        count: effectivePendingApproval,
                      })
                    : t("common:interaction.floatingBadge")}
                </span>
              )}
              {extraSubIcons}
              {effectiveActiveExec && (
                <span className="room-active-bolt" title={t("chat:list.activeExecutingTip")}>
                  <BoltIcon size={12} />
                </span>
              )}
              {!isDissolved && r.pinned && (
                <span className="room-pin-icon" aria-hidden="true">
                  <PinIcon size={11} />
                </span>
              )}
            </span>
          )}
        </div>
      </div>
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
  const last = r.last_message;
  const lastText = last ? formatMessageText(last, t) : "";
  const preview = last
    ? lastText.replace(/\s+/g, " ").slice(0, 42)
    : t("chat:selfMemo.emptyPreview");

  return (
    <div
      className={`list-item is-self-memo ${isActive ? "active" : ""}`}
      title={r.name}
      onClick={onClick}
    >
      <div className="list-avatar-wrap">
        <RoomAvatar room={r} />
      </div>
      <div className="list-item-body">
        <div className="list-item-top">
          <span className="list-item-name">
            {r.name}
            <span className="self-memo-pill">{t("chat:selfMemo.shortTag")}</span>
          </span>
          <span className="list-item-time">{formatTimestamp(r.updated_at)}</span>
        </div>
        <div className="list-item-sub-row">
          <div className="list-item-sub">{preview}</div>
          {(isActiveExec || r.pinned) && (
            <span className="list-item-sub-icons">
              {isActiveExec && (
                <span className="room-active-bolt" title={t("chat:list.activeExecutingTip")}>
                  <BoltIcon size={12} />
                </span>
              )}
              {r.pinned && (
                <span className="room-pin-icon" aria-hidden="true">
                  <PinIcon size={11} />
                </span>
              )}
            </span>
          )}
        </div>
      </div>
    </div>
  );
};
