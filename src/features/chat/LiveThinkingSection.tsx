import { memo, useEffect, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ThinkingBlock } from "@/features/chat/ThinkingBlock";
import type {
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
  RoomMember,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { ExecutionTimeline } from "@/shared/ui/ExecutionTimeline";
import { MarkdownView } from "@/shared/ui/MarkdownView";

export interface LiveThinkingItem extends LiveThinkingEntry {
  traceId: number;
}

export interface LiveThinkingRowProps {
  roomId: string;
  th: LiveThinkingItem;
  member: RoomMember | undefined;
  effectiveRoomCwd: string;
  onSelectFile: (fp: string) => void;
  dataMsgId?: number;
}

/**
 * Single live-streaming / thinking agent row with an isolated 1s elapsed-clock timer.
 * Reused both in the bottom live footer and inline when regenerating a failed message in place.
 */
export const LiveThinkingRow: React.FC<LiveThinkingRowProps> = memo(
  ({ roomId, th, member, effectiveRoomCwd, onSelectFile, dataMsgId }) => {
    const { t } = useTranslation(["chat", "common", "work"]);
    const openModal = useAppStore((s) => s.openModal);
    const liveSteps = th.steps || [];
    const hasLiveSteps = liveSteps.length > 0;
    const [liveNowMs, setLiveNowMs] = useState(() => Date.now());

    useEffect(() => {
      if (!hasLiveSteps) return;
      setLiveNowMs(Date.now());
      const id = window.setInterval(() => setLiveNowMs(Date.now()), 1000);
      return () => window.clearInterval(id);
    }, [hasLiveSteps]);

    const statusLabel =
      th.status_code === "chat.status.fetching_docs"
        ? t("chat:thinking.fetchingDocs", {
            docs: String(th.status_params?.docs || ""),
          })
        : th.status_code === "chat.status.fetching_topics"
          ? t("chat:thinking.fetchingTopics", {
              topics: String(th.status_params?.topics || ""),
            })
          : th.activity === "thinking"
            ? t("chat:thinking.deepThinking")
            : th.activity
              ? t("chat:thinking.runningTool", { tool: th.activity })
              : t("chat:thinking.working");
    const hasStreamText = Boolean(th.stream_text && th.stream_text.trim().length > 0);
    const hasThinkingText = Boolean(th.thinking_text && th.thinking_text.trim().length > 0);
    const liveElapsedMs =
      typeof th.started_at === "number" && th.started_at > 0
        ? Math.max(0, liveNowMs - th.started_at)
        : null;

    return (
      <div className="msg-row" data-msg-id={dataMsgId}>
        <button
          type="button"
          className="msg-avatar-btn"
          onClick={() => {
            const targetAgentId = member?.id || th.agent_id;
            if (targetAgentId) {
              openModal({ type: "memberDetail", roomId, agentId: targetAgentId });
            }
          }}
        >
          <AgentAvatar emoji={th.avatar_emoji} color={th.avatar_color} size="sm" />
        </button>
        <div className="msg-col">
          <div className="msg-meta">
            <span className="msg-sender">{th.agent_name}</span>
            {member?.provider && <span className="badge provider">{member.provider}</span>}
            {th.triggered_by_name && (
              <span>{t("chat:message.fromTrigger", { who: th.triggered_by_name })}</span>
            )}
          </div>
          {hasStreamText || hasThinkingText || hasLiveSteps ? (
            <div className="msg-bubble is-streaming">
              {hasLiveSteps && (
                <ExecutionTimeline
                  steps={liveSteps}
                  isRunning
                  elapsedMs={liveElapsedMs}
                  compact
                  hasAnswer={hasStreamText}
                  onSelectFile={onSelectFile}
                />
              )}
              {hasThinkingText && (
                <ThinkingBlock
                  content={th.thinking_text!}
                  streaming
                  hasAnswer={hasStreamText}
                />
              )}
              {hasStreamText && (
                <MarkdownView content={th.stream_text!} baseCwd={effectiveRoomCwd} />
              )}
              {(hasStreamText ||
                (!hasLiveSteps &&
                  Boolean(
                    th.activity &&
                      !(hasThinkingText && !hasStreamText && th.activity === "thinking")
                  )) ||
                (hasLiveSteps &&
                  !hasStreamText &&
                  !hasThinkingText &&
                  th.activity === "thinking")) && (
                <div className="stream-footer">
                  <span className="typing-dots is-compact" aria-hidden="true">
                    <span />
                    <span />
                    <span />
                  </span>
                  <span className="stream-status-text">
                    {th.activity === "thinking"
                      ? t("chat:thinking.deepThinking")
                      : th.activity
                        ? t("chat:thinking.runningTool", { tool: th.activity })
                        : t("chat:thinking.streamingContinue")}
                  </span>
                </div>
              )}
            </div>
          ) : (
            <div className="msg-bubble is-thinking">
              <span className="typing-dots">
                <span />
                <span />
                <span />
              </span>
              <span>{statusLabel}</span>
            </div>
          )}
        </div>
      </div>
    );
  }
);
LiveThinkingRow.displayName = "LiveThinkingRow";

export interface LiveThinkingSectionProps {
  roomId: string;
  adminAgentId?: string;
  activeAdminRouting: LiveAdminRoutingEntry[];
  thinkingForRoom: LiveThinkingItem[];
  memberById: Map<string, RoomMember>;
  effectiveRoomCwd: string;
  onSelectFile: (fp: string) => void;
}

/**
 * Live-streaming footer rendering active Group Admin routing indicators and new agent turns.
 */
export const LiveThinkingSection: React.FC<LiveThinkingSectionProps> = memo(
  ({
    roomId,
    adminAgentId,
    activeAdminRouting,
    thinkingForRoom,
    memberById,
    effectiveRoomCwd,
    onSelectFile,
  }) => {
    const { t } = useTranslation(["chat", "common", "work"]);
    const openModal = useAppStore((s) => s.openModal);

    return (
      <>
        {activeAdminRouting.map((ar) => {
          const adminMember = adminAgentId ? memberById.get(adminAgentId) : undefined;
          const targetAdminId = adminMember?.id || adminAgentId;
          return (
            <div key={`admin-${ar.trace_id}-${ar.hop}`} className="msg-row">
              <button
                type="button"
                className="msg-avatar-btn"
                onClick={() => {
                  if (targetAdminId) {
                    openModal({ type: "memberDetail", roomId, agentId: targetAdminId });
                  }
                }}
              >
                <AgentAvatar emoji={ar.avatar_emoji} color={ar.avatar_color} size="sm" />
              </button>
              <div className="msg-col">
                <div className="msg-meta">
                  <span className="msg-sender">{ar.agent_name}</span>
                </div>
                <div className="msg-bubble is-thinking">
                  <span className="typing-dots">
                    <span />
                    <span />
                    <span />
                  </span>
                  <span>{t("chat:trace.adminRouting")}</span>
                </div>
              </div>
            </div>
          );
        })}

        {thinkingForRoom.map((th) => (
          <LiveThinkingRow
            key={`think-${th.traceId}-${th.agent_id}`}
            roomId={roomId}
            th={th}
            member={memberById.get(th.agent_id)}
            effectiveRoomCwd={effectiveRoomCwd}
            onSelectFile={onSelectFile}
          />
        ))}
      </>
    );
  }
);
LiveThinkingSection.displayName = "LiveThinkingSection";
