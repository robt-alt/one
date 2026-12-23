import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useStickyAutoScroll } from "@/shared/hooks/useStickyAutoScroll";
import type { Agent, ExecutionStep, LiveWorkUnitState, WorkUnit } from "@/shared/types/domain";
import { ExecutionTimeline } from "@/shared/ui/ExecutionTimeline";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { formatElapsedClock } from "@/shared/utils/formatters";

interface WorkLiveActivityPanelProps {
  unit: WorkUnit;
  agent: Agent | null;
  liveState: LiveWorkUnitState | undefined;
  isRunning: boolean;
  effectiveStatus: string;
  onSelectArtifactFile?: (filePath: string) => void;
}

function formatClock(ts: number): string {
  const d = new Date(ts);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}:${String(d.getSeconds()).padStart(2, "0")}`;
}

/**
 * Translate internal sandbox preparation markers into readable localized labels while leaving
 * concrete CLI tool/command activities untouched.
 */
function formatActivityLabel(
  raw: string,
  t: (key: string, opts?: Record<string, unknown>) => string
): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (trimmed === "preparing_sandbox" || trimmed === "preparing") {
    return t("work:detail.preparingSandbox");
  }
  if (trimmed === "preflight_inspect") {
    return t("work:detail.prepPreflight");
  }
  if (trimmed === "blank_sandbox_ready") {
    return t("work:detail.prepBlankReady");
  }
  if (trimmed === "lazy_inplace_ready") {
    return t("work:detail.prepLazyInPlaceReady");
  }
  if (trimmed === "indexing_baseline") {
    return t("work:detail.prepIndexingBaseline");
  }
  if (trimmed.startsWith("snapshot_baseline")) {
    const detail = trimmed.slice("snapshot_baseline".length).trim();
    return t("work:detail.prepSnapshotBaseline", { detail });
  }
  if (trimmed.startsWith("preparing_work_copy")) {
    const detail = trimmed.slice("preparing_work_copy".length).trim();
    return t("work:detail.prepWorkCopy", { detail });
  }
  if (trimmed === "running") {
    return t("work:status.running");
  }
  if (trimmed === "verifying") {
    return t("work:status.verifying");
  }
  return trimmed;
}

function mergeActivitySteps(
  persisted: ExecutionStep[] | undefined,
  live: ExecutionStep[] | undefined
): ExecutionStep[] {
  const base = Array.isArray(persisted) ? [...persisted] : [];
  if (!Array.isArray(live) || live.length === 0) return base;
  if (base.length === 0) return live;
  const idxById = new Map<string, number>();
  base.forEach((s, i) => idxById.set(s.id, i));
  for (const step of live) {
    const existingIdx = idxById.get(step.id);
    if (existingIdx !== undefined) {
      base[existingIdx] = step;
    } else {
      idxById.set(step.id, base.length);
      base.push(step);
    }
  }
  return base;
}

/**
 * Live & persisted execution timeline view for a WorkUnit.
 * Renders provider-agnostic `ExecutionStep[]` (via `ExecutionTimeline`), collapsible thinking,
 * and Markdown-rendered live output across sandbox setup, execution, and host verification.
 */
export const WorkLiveActivityPanel: React.FC<WorkLiveActivityPanelProps> = ({
  unit,
  agent,
  liveState,
  isRunning,
  effectiveStatus,
  onSelectArtifactFile,
}) => {
  const { t } = useTranslation(["work", "common"]);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [thinkingUserOpen, setThinkingUserOpen] = useState<boolean | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!isRunning) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [isRunning, unit.id]);

  const streamText = liveState?.stream_text || "";
  const thinkingText = liveState?.thinking_text || "";
  const activities = liveState?.activities || [];
  const mergedSteps = useMemo(() => {
    const persisted = Array.isArray(unit.activity_steps) ? unit.activity_steps : [];
    // Once settled, SQLite's persisted `activity_steps` is authoritative (reflects final error/done
    // states and host verification); only overlay live memory steps while actively running or when
    // no persisted snapshot exists yet.
    if (!isRunning && persisted.length > 0) {
      return persisted;
    }
    return mergeActivitySteps(persisted, liveState?.steps);
  }, [isRunning, unit.activity_steps, liveState?.steps]);

  useStickyAutoScroll({
    containerRef: bodyRef,
    enabled: isRunning && Boolean(streamText || thinkingText || mergedSteps.length > 0),
    contentKey: `${streamText.length}:${thinkingText.length}:${mergedSteps.length}`,
    resetKey: unit.id,
    fallbackToScrollParent: true,
  });

  const stepSpanMs = useMemo(() => {
    if (mergedSteps.length === 0) return null;
    let minStart = Number.POSITIVE_INFINITY;
    let maxEnd = 0;
    for (const s of mergedSteps) {
      if (s.started_at_ms > 0 && s.started_at_ms < minStart) {
        minStart = s.started_at_ms;
      }
      const endTs = s.finished_at_ms || s.started_at_ms;
      if (endTs > maxEnd) {
        maxEnd = endTs;
      }
    }
    return Number.isFinite(minStart) && maxEnd >= minStart ? maxEnd - minStart : null;
  }, [mergedSteps]);

  const startedAt =
    liveState?.started_at ||
    (mergedSteps[0]?.started_at_ms ? mergedSteps[0].started_at_ms : unit.updated_at ? unit.updated_at * 1000 : nowMs);
  const updatedAt = liveState?.updated_at || startedAt;
  const elapsedMs = isRunning
    ? Math.max(0, nowMs - startedAt)
    : liveState
      ? Math.max(0, updatedAt - startedAt)
      : stepSpanMs ?? 0;
  const idleSecs = Math.max(0, Math.floor((nowMs - updatedAt) / 1000));

  const latestStep = useMemo(() => {
    for (let i = mergedSteps.length - 1; i >= 0; i -= 1) {
      if (mergedSteps[i].status === "running") return mergedSteps[i];
    }
    return mergedSteps[mergedSteps.length - 1] || null;
  }, [mergedSteps]);

  const currentActivityLabel = formatActivityLabel(
    latestStep?.title || liveState?.activity || "",
    (k, opts) => String(t(k as never, opts as never))
  );

  const headline =
    effectiveStatus === "preparing"
      ? currentActivityLabel || t("work:detail.preparingSandbox")
      : effectiveStatus === "verifying"
        ? t("work:detail.verifyingCmd", { cmd: currentActivityLabel })
        : currentActivityLabel
          ? t("work:detail.liveActivity", { activity: currentActivityLabel })
          : t("work:status.running");

  const displayCwd = unit.sandbox_path?.trim() || unit.target_cwd?.trim() || "";
  const unitHasPendingInteraction = pendingInteractions.some(
    (i) => i.order_id === unit.order_id && (!i.unit_id || i.unit_id === unit.id)
  );
  const thinkingOpen =
    thinkingUserOpen !== null ? thinkingUserOpen : isRunning && streamText.trim().length === 0;

  return (
    <div className={`wk-activity-panel ${isRunning ? "is-live" : "is-settled"}`}>
      {/* Header status bar */}
      <div className="wk-activity-head">
        <div className="wk-activity-head-left">
          {isRunning ? (
            unitHasPendingInteraction ? (
              <span className="wk-activity-wait-dot" />
            ) : (
              <span className="tc-live-dot" />
            )
          ) : (
            <span className="wk-activity-settled-dot" />
          )}
          <span className="wk-activity-headline">
            {isRunning
              ? unitHasPendingInteraction
                ? t("common:interaction.waitingHeadline")
                : headline
              : String(t(`work:status.${unit.status}` as never, { defaultValue: unit.status } as never))}
          </span>
        </div>
        <div className="wk-activity-metrics">
          {(isRunning || elapsedMs >= 1000) && (
            <span className="wk-activity-chip">
              {t("work:detail.liveElapsed", { time: formatElapsedClock(elapsedMs) })}
            </span>
          )}
          {isRunning && (
            <span className="wk-activity-chip is-muted">
              {idleSecs < 3
                ? t("work:detail.liveHeartbeatJustNow")
                : t("work:detail.liveHeartbeatAgo", { secs: idleSecs })}
            </span>
          )}
        </div>
      </div>

      {/* Meta path strip */}
      {(displayCwd || agent) && (
        <div className="wk-activity-meta">
          {agent && (
            <span className="wk-activity-meta-item">
              {agent.avatar_emoji} {agent.name} ({agent.provider})
            </span>
          )}
          {displayCwd && (
            <span className="wk-activity-meta-path" title={displayCwd}>
              {displayCwd}
            </span>
          )}
        </div>
      )}

      {!isRunning && (
        <div className="wk-activity-settled-note">{t("work:detail.liveFinishedLogHint")}</div>
      )}

      {/* Body: structured provider-agnostic timeline + collapsible thinking + Markdown output */}
      <div className="wk-activity-body" ref={bodyRef}>
        {mergedSteps.length > 0 ? (
          <ExecutionTimeline
            steps={mergedSteps}
            isRunning={isRunning}
            elapsedMs={elapsedMs > 0 ? elapsedMs : stepSpanMs}
            compact={false}
            defaultExpanded
            onSelectFile={onSelectArtifactFile}
          />
        ) : (
          activities.length > 0 && (
            <div className="wk-activity-section">
              <div className="wk-activity-section-title">
                {t("work:detail.liveTimelineTitle", { count: activities.length })}
              </div>
              <div className="wk-activity-timeline">
                {activities.map((entry, idx) => (
                  <div key={`${entry.ts}-${idx}`} className="wk-activity-row">
                    <span className="wk-activity-time">{formatClock(entry.ts)}</span>
                    <span className={`wk-activity-phase is-${entry.status}`}>
                      {String(
                        t(`work:status.${entry.status}` as never, {
                          defaultValue: entry.status,
                        } as never)
                      )}
                    </span>
                    <span className="wk-activity-text">
                      {formatActivityLabel(entry.text, (k, opts) =>
                        String(t(k as never, opts as never))
                      )}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )
        )}

        {thinkingText.trim().length > 0 && (
          <div className="wk-activity-section">
            <button
              type="button"
              className="wk-activity-thinking-toggle"
              onClick={() => setThinkingUserOpen(!thinkingOpen)}
            >
              <span className={`thinking-chevron ${thinkingOpen ? "is-open" : ""}`}>
                <ChevronRightIcon size={12} />
              </span>
              <span>{t("work:detail.liveThinkingTitle")}</span>
            </button>
            {thinkingOpen && (
              <pre className="wk-activity-stream is-thinking">{thinkingText.slice(-6000)}</pre>
            )}
          </div>
        )}

        {streamText.trim().length > 0 && (
          <div className="wk-activity-section">
            <div className="wk-activity-section-title">{t("work:detail.liveOutputTitle")}</div>
            <div className="wk-activity-markdown">
              <MarkdownView content={streamText.slice(-16000)} baseCwd={displayCwd} />
            </div>
          </div>
        )}

        {isRunning &&
          mergedSteps.length === 0 &&
          activities.length === 0 &&
          !thinkingText.trim() &&
          !streamText.trim() && (
            <div className="wk-activity-waiting">
              <div className="wk-activity-waiting-title">
                {t("work:detail.liveWaitingHint", {
                  agent: agent?.name || unit.title,
                })}
              </div>
              <div className="wk-activity-waiting-sub">
                {t("work:detail.liveNoActivityYet")}
              </div>
            </div>
          )}

      </div>
    </div>
  );
};
