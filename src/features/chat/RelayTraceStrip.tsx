import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type {
  LiveAdminRoutingEntry,
  LiveThinkingEntry,
  Message,
} from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { formatCompactTokens, parseTurnUsage } from "@/features/chat/UsageTelemetryPopover";

interface RelayTraceStripProps {
  traceSteps: Message[];
  liveAgents: LiveThinkingEntry[];
  liveAdmin: LiveAdminRoutingEntry | null;
  onLocateMessage?: (msgId: number) => void;
}

function formatTraceDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  const secs = ms / 1000;
  if (secs < 59.95) return `${secs.toFixed(1)}s`;
  const totalSecs = Math.round(secs);
  const mins = Math.floor(totalSecs / 60);
  const rem = totalSecs % 60;
  return rem > 0 ? `${mins}m ${rem}s` : `${mins}m`;
}

/**
 * Collapsible relay trace indicator displayed beneath a user prompt when one or more
 * agents (or the Group Admin) respond in a relay chain.
 *
 * Defaults to a crisp single-line summary capsule (stacked avatars + step count + total duration,
 * or live active actor status while running) and expands on click into a compact vertical timeline
 * where any completed hop can be clicked to scroll directly to that reply.
 */
export const RelayTraceStrip: React.FC<RelayTraceStripProps> = ({
  traceSteps,
  liveAgents,
  liveAdmin,
  onLocateMessage,
}) => {
  const { t } = useTranslation(["chat", "common"]);
  const [expanded, setExpanded] = useState(false);

  const totalCount = traceSteps.length + liveAgents.length + (liveAdmin ? 1 : 0);
  const isLive = liveAgents.length > 0 || Boolean(liveAdmin);

  const { uniqueEmojis, totalDurationMs, totalNewTokens, totalCredits } = useMemo(() => {
    const emojis: string[] = [];
    const seen = new Set<string>();
    let durationSum = 0;
    let newTokSum = 0;
    let creditsSum = 0;

    for (const step of traceSteps) {
      const emoji =
        typeof step.meta?.avatar_emoji === "string" && step.meta.avatar_emoji.trim()
          ? step.meta.avatar_emoji.trim()
          : "🤖";
      if (!seen.has(step.sender_id)) {
        seen.add(step.sender_id);
        if (emojis.length < 4) emojis.push(emoji);
      }
      if (typeof step.meta?.duration_ms === "number" && step.meta.duration_ms > 0) {
        durationSum += step.meta.duration_ms;
      }
      const u = parseTurnUsage(step.meta?.usage);
      if (u) {
        newTokSum += u.input_tokens + u.cache_write_tokens + u.output_tokens;
        if (u.credits && u.credits > 0) creditsSum += u.credits;
      }
    }
    for (const live of liveAgents) {
      if (!seen.has(live.agent_id)) {
        seen.add(live.agent_id);
        if (emojis.length < 4) emojis.push(live.avatar_emoji || "🤖");
      }
    }
    if (liveAdmin && !seen.has("__admin__")) {
      seen.add("__admin__");
      if (emojis.length < 4) emojis.push(liveAdmin.avatar_emoji || "👑");
    }

    return {
      uniqueEmojis: emojis,
      totalDurationMs: durationSum,
      totalNewTokens: newTokSum,
      totalCredits: creditsSum,
    };
  }, [traceSteps, liveAgents, liveAdmin]);

  if (totalCount === 0) return null;

  const durationLabel = formatTraceDuration(totalDurationMs);
  const activeSummary = liveAgents.length > 0
    ? `${liveAgents[0].avatar_emoji || "🤖"} ${liveAgents[0].agent_name}${
        liveAgents.length > 1 ? ` +${liveAgents.length - 1}` : ""
      }`
    : liveAdmin
      ? `${liveAdmin.avatar_emoji || "👑"} ${liveAdmin.agent_name}`
      : "";

  return (
    <div className={`trace-box ${expanded ? "is-expanded" : ""} ${isLive ? "is-live" : ""}`}>
      <button
        type="button"
        className="trace-toggle"
        aria-expanded={expanded}
        title={expanded ? t("chat:trace.collapseTip") : t("chat:trace.expandTip")}
        onClick={() => setExpanded((v) => !v)}
      >
        {isLive ? (
          <span className="trace-live-dot" />
        ) : (
          <span className="trace-avatar-stack" aria-hidden="true">
            {uniqueEmojis.map((em, idx) => (
              <span key={`${em}-${idx}`} className="trace-mini-avatar">
                {em}
              </span>
            ))}
          </span>
        )}

        <span className="trace-toggle-label">
          {t("chat:trace.label", { count: totalCount })}
        </span>

        {isLive && activeSummary && (
          <>
            <span className="trace-sep">·</span>
            <span className="trace-live-actor">
              {activeSummary} ·{" "}
              {liveAgents.length > 0
                ? t("common:status.thinking")
                : t("chat:trace.routing")}
            </span>
          </>
        )}

        {!isLive && durationLabel && (
          <>
            <span className="trace-sep">·</span>
            <span className="trace-total-dur">{durationLabel}</span>
          </>
        )}

        {!isLive && (totalNewTokens > 0 || totalCredits > 0) && (
          <>
            <span className="trace-sep">·</span>
            <span className="trace-total-dur">
              {totalNewTokens > 0
                ? `+${formatCompactTokens(totalNewTokens)}`
                : `${totalCredits.toFixed(2)} cr`}
            </span>
          </>
        )}

        <span className={`trace-chevron ${expanded ? "is-open" : ""}`} aria-hidden="true">
          <ChevronRightIcon size={11} />
        </span>
      </button>

      {expanded && (
        <div className="trace-timeline">
          {traceSteps.map((step, idx) => {
            const emoji =
              typeof step.meta?.avatar_emoji === "string" && step.meta.avatar_emoji.trim()
                ? step.meta.avatar_emoji.trim()
                : "🤖";
            const stepDur =
              typeof step.meta?.duration_ms === "number"
                ? formatTraceDuration(step.meta.duration_ms)
                : "";
            const isReroute = Boolean(step.meta?.is_reroute);
            return (
              <button
                key={step.id}
                type="button"
                className={`trace-step-row ${isReroute ? "is-reroute" : ""}`}
                title={t("chat:trace.locateStepTip")}
                onClick={() => onLocateMessage?.(step.id)}
              >
                <span className="trace-step-idx">{idx + 1}</span>
                <span className="trace-step-emoji" aria-hidden="true">
                  {emoji}
                </span>
                <span className="trace-step-name">{step.sender_name}</span>
                {isReroute && (
                  <span className="trace-step-tag">{t("chat:trace.rerouted")}</span>
                )}
                {stepDur && <span className="trace-step-dur">{stepDur}</span>}
              </button>
            );
          })}

          {liveAgents.map((entry, idx) => (
            <div key={`live-${entry.agent_id}`} className="trace-step-row is-live">
              <span className="trace-step-idx is-live">
                <span className="trace-live-dot" />
              </span>
              <span className="trace-step-emoji" aria-hidden="true">
                {entry.avatar_emoji || "🤖"}
              </span>
              <span className="trace-step-name">{entry.agent_name}</span>
              <span className="trace-step-live-tag">
                {t("common:status.thinking")}
              </span>
              {idx > 0 && (
                <span className="trace-step-tag">{t("chat:trace.parallel")}</span>
              )}
            </div>
          ))}

          {liveAdmin && (
            <div className="trace-step-row is-live">
              <span className="trace-step-idx is-live">
                <span className="trace-live-dot" />
              </span>
              <span className="trace-step-emoji" aria-hidden="true">
                {liveAdmin.avatar_emoji || "👑"}
              </span>
              <span className="trace-step-name">{liveAdmin.agent_name}</span>
              <span className="trace-step-live-tag">{t("chat:trace.routing")}</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
};
