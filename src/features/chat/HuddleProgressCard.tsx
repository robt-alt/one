import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { Message } from "@/shared/types/domain";
import { getAgentRoleLabel } from "@/shared/utils/agentRoles";

interface HuddleParticipant {
  id?: string;
  name?: string;
  provider?: string;
  is_lead?: boolean;
}

interface HuddleProgressCardProps {
  message: Message;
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

  const title =
    liveRoom?.name ||
    (typeof meta.huddle_title === "string" ? meta.huddle_title : "") ||
    t("chat:huddle.badge");
  const roleKey =
    liveRoom?.huddle_role_key ||
    (typeof meta.huddle_role_key === "string" ? meta.huddle_role_key : "");
  const roleLabel = getAgentRoleLabel(roleKey, t);
  const leadName = typeof meta.huddle_lead_name === "string" ? meta.huddle_lead_name : "";
  const rawStatus =
    liveRoom?.huddle_status ||
    (liveRoom?.dissolved_at ? "concluded" : "") ||
    (typeof meta.huddle_status === "string" ? meta.huddle_status : "active");
  const status: "active" | "awaiting_human" | "concluded" =
    rawStatus === "awaiting_human"
      ? "awaiting_human"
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
  const briefPreview =
    typeof meta.huddle_brief_preview === "string" ? meta.huddle_brief_preview.trim() : "";

  const statusLabel =
    status === "awaiting_human"
      ? t("chat:huddle.statusAwaitingHuman")
      : status === "concluded"
        ? t("chat:huddle.statusConcluded")
        : t("chat:huddle.statusActive");

  const ctaLabel =
    status === "awaiting_human"
      ? t("chat:huddle.enterDecide")
      : status === "concluded"
        ? t("chat:huddle.viewArchive")
        : t("chat:huddle.enterWatch");

  const bodyText =
    status === "awaiting_human" && waitReason
      ? waitReason
      : status === "concluded" && conclusionPreview
        ? conclusionPreview
        : briefPreview;

  return (
    <div className={`huddle-card is-${status}`}>
      <div className="huddle-card-head">
        <div className="huddle-card-title-wrap">
          <span className={`huddle-status-dot is-${status}`} aria-hidden="true" />
          <span className="huddle-card-badge">{t("chat:huddle.badge")}</span>
          <strong className="huddle-card-title">{title}</strong>
          <span className={`badge ${status === "awaiting_human" ? "warn" : status === "active" ? "primary" : ""}`}>
            {statusLabel}
          </span>
        </div>
        {huddleRoomId && (
          <button
            type="button"
            className={`btn btn-sm ${status === "awaiting_human" ? "btn-primary" : ""}`}
            onClick={() => void selectRoom(huddleRoomId)}
          >
            {ctaLabel} →
          </button>
        )}
      </div>

      <div className="huddle-card-meta">
        {leadName && (
          <span>{t("chat:huddle.cardSubtitle", { lead: leadName, role: roleLabel })}</span>
        )}
        {participants.length > 0 && (
          <div className="huddle-card-peers">
            {participants.map((p, idx) => (
              <span
                key={p.id || `${p.name}-${idx}`}
                className={`huddle-peer-chip ${p.is_lead ? "is-lead" : ""}`}
              >
                {p.is_lead ? "★ " : ""}
                {p.name}
                {p.provider ? <span className="huddle-peer-prov">{p.provider}</span> : null}
              </span>
            ))}
          </div>
        )}
      </div>

      {bodyText && <div className="huddle-card-preview">{bodyText}</div>}
    </div>
  );
};
