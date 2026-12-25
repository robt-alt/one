import type React from "react";
import { useTranslation } from "react-i18next";
import type { Room } from "@/shared/types/domain";
import {
  getAgentRoleLabel,
  getAgentRoleShortLabel,
  normalizeAgentRoleKey,
} from "@/shared/utils/agentRoles";
import { formatUnreadBadge } from "@/shared/utils/formatters";
import { getHuddleStatus } from "@/shared/utils/huddle";

export interface WorkspaceHuddleTogglePillProps {
  totalCount: number;
  awaitingCount: number;
  activeCount: number;
  expanded: boolean;
  onToggle: () => void;
}

export const WorkspaceHuddleTogglePill: React.FC<WorkspaceHuddleTogglePillProps> = ({
  totalCount,
  awaitingCount,
  activeCount,
  expanded,
  onToggle,
}) => {
  const { t } = useTranslation(["chat"]);
  return (
    <button
      type="button"
      className={`huddle-tree-toggle-pill ${
        awaitingCount > 0 ? "is-awaiting" : activeCount > 0 ? "is-active" : ""
      }`}
      title={t("chat:huddle.parentToggleTip", { count: totalCount })}
      onPointerDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        onToggle();
      }}
    >
      <span className={`huddle-tree-caret ${expanded ? "is-open" : ""}`}>▸</span>
      <span>
        {awaitingCount > 0
          ? t("chat:huddle.parentAwaitingPill", { count: awaitingCount })
          : activeCount > 0
            ? t("chat:huddle.parentActivePill", { count: activeCount })
            : totalCount}
      </span>
    </button>
  );
};

export interface WorkspaceHuddleChildrenProps {
  huddles: Room[];
  activeRoomId: string | null;
  activeRoomIds: Set<string>;
  onSelectRoom: (roomId: string) => void;
}

export const WorkspaceHuddleChildren: React.FC<WorkspaceHuddleChildrenProps> = ({
  huddles,
  activeRoomId,
  activeRoomIds,
  onSelectRoom,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  return (
    <div className="ws-huddle-children">
      {huddles.map((h) => {
        const hStatus = getHuddleStatus(h);
        const hBusy = !h.dissolved_at && activeRoomIds.has(h.id);
        const hUnread = h.dissolved_at ? 0 : Math.max(0, Number(h.unread_count || 0));
        const hasRoleKey = Boolean(h.huddle_role_key && h.huddle_role_key.trim());
        const roleKey = hasRoleKey ? normalizeAgentRoleKey(h.huddle_role_key) : null;
        const roleShort = roleKey ? getAgentRoleShortLabel(roleKey, t) : "";
        const roleFull = roleKey ? getAgentRoleLabel(roleKey, t) : "";
        return (
          <button
            key={h.id}
            type="button"
            className={`ws-huddle-row is-${hStatus} ${h.id === activeRoomId ? "active" : ""}`}
            title={roleFull ? `[${roleFull}] ${h.name}` : h.name}
            onClick={() => onSelectRoom(h.id)}
          >
            <svg
              className="ws-huddle-elbow"
              viewBox="0 0 14 18"
              width="14"
              height="18"
              fill="none"
              aria-hidden="true"
            >
              <path
                d="M3 1V9.5C3 11.433 4.567 13 6.5 13H13"
                stroke="currentColor"
                strokeWidth="1.35"
                strokeLinecap="round"
              />
            </svg>
            <span className={`huddle-status-dot is-${hStatus}`} aria-hidden="true" />
            {roleShort && roleKey && (
              <span className={`ws-huddle-role is-role-${roleKey}`}>{roleShort}</span>
            )}
            <span className="ws-huddle-name">{h.name}</span>
            {hStatus === "awaiting_human" ? (
              <span className="ws-huddle-pill is-awaiting">
                {t("chat:huddle.statusAwaitingHuman")}
              </span>
            ) : hStatus === "active" ? (
              <span className="ws-huddle-pill is-active">
                {hBusy ? "⏳ " : ""}
                {t("chat:huddle.statusActive")}
              </span>
            ) : hStatus === "terminated" ? (
              <span className="ws-huddle-pill is-terminated">
                {t("chat:huddle.statusTerminated")}
              </span>
            ) : (
              <span className="ws-huddle-pill is-concluded">
                {t("chat:huddle.statusConcluded")}
              </span>
            )}
            {hUnread > 0 && <span className="ws-huddle-unread">{formatUnreadBadge(hUnread)}</span>}
          </button>
        );
      })}
    </div>
  );
};
