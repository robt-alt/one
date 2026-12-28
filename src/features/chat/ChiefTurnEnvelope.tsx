import { memo, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { RoomDocCards } from "@/features/chat/RoomDocCards";
import { FEATURE_FLAGS } from "@/shared/config/features";
import type {
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
  Message,
  MessageRoomDocRef,
  RoomMember,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { CopyButton } from "@/shared/ui/CopyButton";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import {
  extractMarkdownTitle,
  fileBadgeInfo,
  formatFileSize,
  formatTimestamp,
} from "@/shared/utils/formatters";
import { resolveMediaSrc } from "@/shared/utils/media";
import { formatMessageText } from "@/shared/utils/messageText";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

export interface ChiefTurnEnvelopeProps {
  finalMessage: Message;
  steps: Message[];
  roomId: string;
  roomName: string;
  roomWorkspaceId: string;
  isRoomDissolved: boolean;
  isHighlighted: boolean;
  uploadsDir: string;
  effectiveRoomCwd: string;
  memberById: Map<string, RoomMember>;
}

function formatDurationCompact(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  const secs = ms / 1000;
  if (secs < 59.95) return `${secs.toFixed(1)}s`;
  const mins = Math.floor(secs / 60);
  const rem = Math.round(secs % 60);
  return rem > 0 ? `${mins}m ${rem}s` : `${mins}m`;
}

/**
 * Single-entry "My Chief" response envelope for `chat_mode === "chief"` rooms (04-A / 04-E).
 * Presents the final consolidated answer under the unified "My Chief" persona while tucking
 * behind-the-scenes specialist routing/hops behind a 1-line collapsible `Details` strip.
 */
export const ChiefTurnEnvelope: React.FC<ChiefTurnEnvelopeProps> = memo(
  ({
    finalMessage,
    steps,
    roomId,
    roomName,
    roomWorkspaceId,
    isRoomDissolved,
    isHighlighted,
    uploadsDir,
    effectiveRoomCwd,
    memberById,
  }) => {
    const { t } = useTranslation(["chat", "common"]);
    const workspaces = useAppStore((s) => s.workspaces);
    const openModal = useAppStore((s) => s.openModal);
    const openLightbox = useAppStore((s) => s.openLightbox);
    const [detailsOpen, setDetailsOpen] = useState(false);

    const renderedText = useMemo(
      () => formatMessageText(finalMessage, t),
      [finalMessage, t]
    );
    const isError = Boolean(finalMessage.meta?.is_error);

    const mergedRoomDocs = useMemo<MessageRoomDocRef[]>(() => {
      const seen = new Set<number>();
      const out: MessageRoomDocRef[] = [];
      for (const step of steps) {
        const docs = Array.isArray(step.meta?.room_docs)
          ? (step.meta.room_docs as MessageRoomDocRef[])
          : [];
        for (const d of docs) {
          if (d?.id && !seen.has(d.id)) {
            seen.add(d.id);
            out.push(d);
          }
        }
      }
      return out;
    }, [steps]);

    const totalDurationMs = useMemo(() => {
      let sum = 0;
      for (const step of steps) {
        if (typeof step.meta?.duration_ms === "number" && step.meta.duration_ms > 0) {
          sum += step.meta.duration_ms;
        }
      }
      return sum;
    }, [steps]);

    const durationLabel = formatDurationCompact(totalDurationMs);
    const hasDetails = steps.length > 1 || Boolean(finalMessage.meta?.thinking);
    const rootWsId = useMemo(
      () => resolveRootWorkspace(workspaces, roomWorkspaceId)?.id || roomWorkspaceId,
      [workspaces, roomWorkspaceId]
    );

    return (
      <div
        className={`msg-row is-chief-row ${isHighlighted ? "is-highlighted" : ""}`}
        data-msg-id={finalMessage.id}
      >
        <div className="chief-msg-avatar" aria-hidden="true">
          {t("chat:chief.shortMark")}
        </div>

        <div className="msg-col">
          <div className="msg-meta">
            <span className="msg-sender">{t("chat:chief.name")}</span>
            <span>{formatTimestamp(finalMessage.created_at)}</span>
          </div>

          <div className={`chief-status-bar ${isError ? "is-error" : ""}`}>
            <div className="chief-status-left">
              <span className={`chief-status-dot ${isError ? "is-error" : "is-ok"}`} aria-hidden="true" />
              <span className="chief-status-text">
                {isError
                  ? t("chat:message.errorBadge")
                  : steps.length > 1
                    ? t("chat:chief.statusDoneSteps", { count: steps.length })
                    : t("chat:chief.statusDoneSingle")}
                {mergedRoomDocs.length > 0 &&
                  ` · ${t("chat:chief.statusDocsSuffix", { count: mergedRoomDocs.length })}`}
              </span>
            </div>

            <div className="chief-status-right">
              {durationLabel && <span className="chief-status-dur">{durationLabel}</span>}
              {hasDetails && (
                <button
                  type="button"
                  className="chief-details-toggle"
                  aria-expanded={detailsOpen}
                  onClick={() => setDetailsOpen((v) => !v)}
                >
                  <span>
                    {detailsOpen ? t("chat:chief.detailsHide") : t("chat:chief.detailsToggle")}
                  </span>
                  <ChevronRightIcon
                    size={11}
                    className={`chief-details-chevron ${detailsOpen ? "is-open" : ""}`}
                  />
                </button>
              )}
            </div>
          </div>

          {detailsOpen && (
            <div className="chief-details-panel">
              {steps.map((step, idx) => {
                const mem = memberById.get(step.sender_id);
                const emoji =
                  (typeof step.meta?.avatar_emoji === "string" && step.meta.avatar_emoji) ||
                  mem?.avatar_emoji ||
                  "🤖";
                const color =
                  (typeof step.meta?.avatar_color === "string" && step.meta.avatar_color) ||
                  mem?.avatar_color ||
                  "#64748b";
                const stepDur =
                  typeof step.meta?.duration_ms === "number"
                    ? formatDurationCompact(step.meta.duration_ms)
                    : "";
                const stepText = formatMessageText(step, t);
                return (
                  <div key={step.id} className="chief-detail-step">
                    <div className="chief-detail-step-head">
                      <span className="chief-detail-step-idx">{idx + 1}</span>
                      <AgentAvatar emoji={emoji} color={color} size="sm" />
                      <span className="chief-detail-step-name">{step.sender_name}</span>
                      {stepDur && <span className="chief-detail-step-dur">{stepDur}</span>}
                    </div>
                    {stepText && (
                      <div className="chief-detail-step-body">
                        <MarkdownView content={stepText} baseCwd={effectiveRoomCwd} />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          <div className={`msg-bubble is-chief-bubble ${isError ? "is-error" : ""}`}>
            {renderedText && <MarkdownView content={renderedText} baseCwd={effectiveRoomCwd} />}

            {finalMessage.attachments.length > 0 && (
              <div className="msg-attachments">
                {finalMessage.attachments.map((att, idx) => {
                  const isImg = att.mime.startsWith("image/");
                  const src = resolveMediaSrc(att.url, uploadsDir, att.path);
                  if (isImg && src) {
                    return (
                      <img
                        key={idx}
                        className="msg-att-img"
                        src={src}
                        alt={att.name}
                        onClick={() => openLightbox(src)}
                      />
                    );
                  }
                  const badge = fileBadgeInfo(att.name, att.mime);
                  return (
                    <div key={idx} className="msg-att-file">
                      <span
                        className="att-ext-pill"
                        style={{ backgroundColor: badge.bg, color: badge.color }}
                      >
                        {badge.label}
                      </span>
                      <span>{att.name}</span>
                      {att.size > 0 && (
                        <span style={{ color: "var(--text-muted)", fontSize: 11 }}>
                          {formatFileSize(att.size)}
                        </span>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {mergedRoomDocs.length > 0 && (
            <RoomDocCards
              roomId={roomId}
              refs={mergedRoomDocs}
              isRoomDissolved={isRoomDissolved}
            />
          )}

          {renderedText && (
            <div className="chief-action-row">
              <CopyButton text={renderedText} className="chief-action-link" iconSize={12} />
              <button
                type="button"
                className="chief-action-link"
                onClick={() =>
                  openModal({
                    type: "projectDoc",
                    existing: null,
                    workspaceId: rootWsId,
                    prefill: {
                      title: extractMarkdownTitle(renderedText),
                      content: renderedText,
                      source_room_id: roomId,
                      source_room_name: roomName,
                      source_msg_id: finalMessage.id,
                      author_name: t("chat:chief.name"),
                    },
                  })
                }
              >
                {t("chat:message.saveToProjectSpace")}
              </button>
              {FEATURE_FLAGS.VAULT_ENABLED && (
                <button
                  type="button"
                  className="chief-action-link"
                  onClick={() =>
                    openModal({
                      type: "memory",
                      existing: null,
                      prefill: {
                        title: extractMarkdownTitle(renderedText),
                        content: renderedText,
                        scope: "project",
                        root_workspace_id: rootWsId,
                        source_room_id: roomId,
                        source_msg_id: finalMessage.id,
                      },
                    })
                  }
                >
                  {t("chat:message.saveMemory")}
                </button>
              )}
            </div>
          )}
        </div>
      </div>
    );
  }
);
ChiefTurnEnvelope.displayName = "ChiefTurnEnvelope";

interface ChiefLiveBubbleProps {
  thinkingEntries: LiveThinkingEntry[];
  adminRouting: LiveAdminRoutingEntry[];
  effectiveRoomCwd: string;
}

/** Calm single-entry streaming status shown while My Chief is working behind the scenes. */
export const ChiefLiveBubble: React.FC<ChiefLiveBubbleProps> = ({
  thinkingEntries,
  adminRouting,
  effectiveRoomCwd,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  if (thinkingEntries.length === 0 && adminRouting.length === 0) return null;

  const latestStream = [...thinkingEntries]
    .reverse()
    .find((entry) => Boolean(entry.stream_text?.trim()));

  return (
    <div className="msg-row is-chief-row">
      <div className="chief-msg-avatar" aria-hidden="true">
        {t("chat:chief.shortMark")}
      </div>
      <div className="msg-col">
        <div className="msg-meta">
          <span className="msg-sender">{t("chat:chief.name")}</span>
        </div>
        <div className="chief-status-bar is-live">
          <div className="chief-status-left">
            <span className="chief-status-dot is-live" aria-hidden="true" />
            <span className="chief-status-text">{t("chat:chief.statusWorking")}</span>
          </div>
        </div>
        {latestStream?.stream_text && (
          <div className="msg-bubble is-chief-bubble">
            <MarkdownView
              content={latestStream.stream_text}
              baseCwd={effectiveRoomCwd}
            />
          </div>
        )}
      </div>
    </div>
  );
};

/** Minimalist empty-room welcome card for fresh "My Chief" conversations. */
export const ChiefEmptyState: React.FC = () => {
  const { t } = useTranslation("chat");
  return (
    <div className="chief-empty-card">
      <div className="chief-avatar-badge" aria-hidden="true">
        {t("chief.shortMark")}
      </div>
      <h3>{t("chief.emptyTitle")}</h3>
      <p>{t("chief.emptyDesc")}</p>
    </div>
  );
};
