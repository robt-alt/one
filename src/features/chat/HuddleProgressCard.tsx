import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { Message } from "@/shared/types/domain";
import {
  getAgentRoleLabel,
  getAgentRoleShortLabel,
  normalizeAgentRoleKey,
} from "@/shared/utils/agentRoles";

interface HuddleParticipant {
  id?: string;
  name?: string;
  provider?: string;
  is_lead?: boolean;
}

interface HuddleProgressCardProps {
  message: Message;
}

/** Strip raw Markdown syntax so card previews read as clean prose without leaked `**` or backticks. */
function cleanMarkdownPreview(raw: string): string {
  return raw
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/`/g, "")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/(\*\*|__)(.*?)\1/g, "$2")
    .replace(/(\*\*|__)/g, "")
    .replace(/^\s{0,3}#{1,6}\s+/gm, "")
    .replace(/^\s*>\s?/gm, "")
    .replace(/\s+/g, " ")
    .trim();
}

/**
 * Clickable main-room card reflecting a child Role Huddle's live lifecycle
 * (`active` -> `awaiting_human` -> `concluded`) with participating CLI engines
 * and a one-click jump into the huddle thread.
 */
export const HuddleProgressCard: React.FC<HuddleProgressCardProps> = ({ message }) => {
  const { t } = useTranslation(["chat", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const selectRoom = useAppStore((s) => s.selectRoom);

  const meta = message.meta || {};
  const huddleRoomId = typeof meta.huddle_room_id === "string" ? meta.huddle_room_id : "";
  const liveRoom = rooms.find((r) => r.id === huddleRoomId);
  const isDeleted = Boolean(huddleRoomId && !liveRoom && rooms.length > 0);
  const canOpen = Boolean(huddleRoomId && !isDeleted);

  const title =
    liveRoom?.name ||
    (typeof meta.huddle_title === "string" ? meta.huddle_title : "") ||
    t("chat:huddle.badge");
  const rawRoleKey =
    liveRoom?.huddle_role_key ||
    (typeof meta.huddle_role_key === "string" ? meta.huddle_role_key : "");
  const normalizedRole = rawRoleKey ? normalizeAgentRoleKey(rawRoleKey) : null;
  const roleShort = normalizedRole ? getAgentRoleShortLabel(normalizedRole, t) : "";
  const roleFull = normalizedRole ? getAgentRoleLabel(normalizedRole, t) : "";
  const rawStatus =
    liveRoom?.huddle_status ||
    (liveRoom?.dissolved_at ? "concluded" : "") ||
    (typeof meta.huddle_status === "string" ? meta.huddle_status : "active");
  const status: "active" | "awaiting_human" | "concluded" | "terminated" =
    rawStatus === "awaiting_human"
      ? "awaiting_human"
      : rawStatus === "terminated"
        ? "terminated"
        : rawStatus === "concluded"
          ? "concluded"
          : "active";

  const participants: HuddleParticipant[] = Array.isArray(meta.huddle_participants)
    ? (meta.huddle_participants as HuddleParticipant[])
    : [];
  const waitReason =
    typeof meta.huddle_wait_reason === "string" ? meta.huddle_wait_reason.trim() : "";
  const conclusionPreview =
    typeof meta.huddle_conclusion_preview === "string"
      ? meta.huddle_conclusion_preview.trim()
      : "";

  const statusLabel =
    status === "awaiting_human"
      ? t("chat:huddle.statusAwaitingHuman")
      : status === "terminated"
        ? t("chat:huddle.statusTerminated")
        : status === "concluded"
          ? t("chat:huddle.statusConcluded")
          : t("chat:huddle.statusActive");

  const ctaLabel =
    status === "awaiting_human"
      ? t("chat:huddle.enterDecide")
      : status === "concluded" || status === "terminated"
        ? t("chat:huddle.viewArchive")
        : t("chat:huddle.enterWatch");

  const rawBodyText =
    status === "awaiting_human" && waitReason
      ? waitReason
      : status === "concluded"
        ? conclusionPreview
        : status === "terminated"
          ? ""
          : t("chat:huddle.activeAgentFirstHint");
  const bodyText = rawBodyText ? cleanMarkdownPreview(rawBodyText) : "";

  const handleOpen = () => {
    if (canOpen) {
      void selectRoom(huddleRoomId);
    }
  };

  return (
    <div
      className={`huddle-card is-${status} ${canOpen ? "is-clickable" : ""}`}
      role={canOpen ? "button" : undefined}
      tabIndex={canOpen ? 0 : undefined}
      onClick={handleOpen}
      onKeyDown={(e) => {
        if (canOpen && (e.key === "Enter" || e.key === " ")) {
          e.preventDefault();
          handleOpen();
        }
      }}
    >
      <div className="huddle-card-head">
        <div className="huddle-card-title-wrap">
          {roleShort && normalizedRole ? (
            <span
              className={`ws-huddle-role is-role-${normalizedRole} huddle-card-role`}
              title={roleFull}
            >
              {roleShort}
            </span>
          ) : (
            <span className="huddle-card-badge">{t("chat:huddle.badge")}</span>
          )}
          <strong className="huddle-card-title" title={title}>
            {title}
          </strong>
          <span className={`huddle-card-status is-${status}`}>
            <span className={`huddle-status-dot is-${status}`} aria-hidden="true" />
            <span>{statusLabel}</span>
          </span>
        </div>
        {canOpen ? (
          <button
            type="button"
            className={`huddle-card-cta is-${status}`}
            onClick={(e) => {
              e.stopPropagation();
              handleOpen();
            }}
          >
            <span>{ctaLabel}</span>
            <span className="huddle-card-cta-arrow" aria-hidden="true">
              →
            </span>
          </button>
        ) : isDeleted ? (
          <span className="huddle-card-deleted-tag">{t("chat:huddle.archiveDeleted")}</span>
        ) : null}
      </div>

      {participants.length > 0 && (
        <div className="huddle-card-peers">
          {participants.map((p, idx) => (
            <span
              key={p.id || `${p.name}-${idx}`}
              className={`huddle-peer-chip ${p.is_lead ? "is-lead" : ""}`}
            >
              {p.is_lead ? <span className="huddle-peer-star" aria-hidden="true">★</span> : null}
              <span className="huddle-peer-name">{p.name}</span>
              {p.provider ? <span className="huddle-peer-prov">{p.provider}</span> : null}
            </span>
          ))}
        </div>
      )}

      {bodyText && <div className="huddle-card-preview">{bodyText}</div>}
    </div>
  );
};
