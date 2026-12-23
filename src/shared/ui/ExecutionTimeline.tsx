import { memo, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { ExecutionStep, StepKind } from "@/shared/types/domain";
import { ChevronRightIcon } from "@/shared/ui/Icons";
import { fileBadgeInfo } from "@/shared/utils/formatters";

export interface ExecutionTimelineProps {
  steps: ExecutionStep[];
  isRunning?: boolean;
  elapsedMs?: number | null;
  /** Compact density for Group Chat bubbles (defaults to collapsed once settled). */
  compact?: boolean;
  /** Override initial expanded state; if omitted, defaults to `true` in Workbench and `isRunning && !hasAnswer` in Chat. */
  defaultExpanded?: boolean;
  /** In live chat streaming, collapses automatically once answer prose begins unless the user toggled manually. */
  hasAnswer?: boolean;
  /** Optional click callback when user clicks a file name (e.g. jump to Artifact Diff or LocalFileDock). */
  onSelectFile?: (filePath: string) => void;
}

const CODE_EXT_BADGES: Record<string, { label: string; bg: string; color: string }> = {
  rs: { label: "RS", bg: "#fff1e6", color: "#c2410c" },
  ts: { label: "TS", bg: "#e8f1ff", color: "#1d4ed8" },
  tsx: { label: "TSX", bg: "#e8f1ff", color: "#1d4ed8" },
  js: { label: "JS", bg: "#fef9c3", color: "#a16207" },
  jsx: { label: "JSX", bg: "#fef9c3", color: "#a16207" },
  mjs: { label: "JS", bg: "#fef9c3", color: "#a16207" },
  cjs: { label: "JS", bg: "#fef9c3", color: "#a16207" },
  py: { label: "PY", bg: "#ecfdf5", color: "#047857" },
  go: { label: "GO", bg: "#e0f2fe", color: "#0369a1" },
  json: { label: "{}", bg: "#f1f5f9", color: "#475569" },
  toml: { label: "TML", bg: "#f1f5f9", color: "#475569" },
  yaml: { label: "YML", bg: "#f3e8ff", color: "#7e22ce" },
  yml: { label: "YML", bg: "#f3e8ff", color: "#7e22ce" },
  md: { label: "MD", bg: "#eef2ff", color: "#4338ca" },
  css: { label: "CSS", bg: "#e0f2fe", color: "#0284c7" },
  html: { label: "HTM", bg: "#ffedd5", color: "#c2410c" },
  sh: { label: "SH", bg: "#ecfdf5", color: "#0f766e" },
  sql: { label: "SQL", bg: "#fef3c7", color: "#b45309" },
};

function resolveFileBadge(name: string): { label: string; bg: string; color: string } {
  const clean = name.trim();
  const dot = clean.lastIndexOf(".");
  if (dot > 0 && dot < clean.length - 1) {
    const ext = clean.slice(dot + 1).toLowerCase();
    if (CODE_EXT_BADGES[ext]) {
      return CODE_EXT_BADGES[ext];
    }
  }
  return fileBadgeInfo(clean);
}

function formatDurationHuman(ms: number): string {
  const totalSecs = Math.max(0, Math.round(ms / 1000));
  if (totalSecs < 60) {
    return `${totalSecs}s`;
  }
  const mins = Math.floor(totalSecs / 60);
  const secs = totalSecs % 60;
  if (mins < 60) {
    return secs === 0 ? `${mins}m` : `${mins}m ${secs}s`;
  }
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins === 0 ? `${hours}h` : `${hours}h ${remMins}m`;
}

function formatLiveClock(ms: number): string {
  const totalSecs = Math.max(0, Math.floor(ms / 1000));
  const mins = Math.floor(totalSecs / 60);
  const secs = totalSecs % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

function formatPhaseTitle(
  raw: string,
  t: (key: string, opts?: Record<string, unknown>) => string
): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (trimmed === "preparing_sandbox" || trimmed === "preparing") {
    return t("common:timeline.phasePreparingSandbox");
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
  return trimmed;
}

function formatMcpTitle(
  raw: string,
  t: (key: string, opts?: Record<string, unknown>) => string
): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const sepIdx = trimmed.indexOf(" · ");
  const toolKey = sepIdx >= 0 ? trimmed.slice(0, sepIdx).trim() : trimmed;
  const subtitle = sepIdx >= 0 ? trimmed.slice(sepIdx + 3).trim() : "";
  // Third-party MCP tools use `server.tool` dot notation; skip i18next nested lookup for those.
  let translated = toolKey;
  if (toolKey && !toolKey.includes(".")) {
    const label = t(`common:timeline.mcpTools.${toolKey}`, { defaultValue: "" });
    if (label) {
      translated = label;
    }
  }
  return subtitle ? `${translated} · ${subtitle}` : translated;
}

function resolveVerb(
  kind: StepKind,
  running: boolean,
  t: (key: string) => string
): string {
  switch (kind) {
    case "phase":
      return running ? t("common:timeline.verbPhaseRunning") : t("common:timeline.verbPhaseDone");
    case "read":
      return running ? t("common:timeline.verbReadRunning") : t("common:timeline.verbReadDone");
    case "search":
      return running ? t("common:timeline.verbSearchRunning") : t("common:timeline.verbSearchDone");
    case "edit":
      return running ? t("common:timeline.verbEditRunning") : t("common:timeline.verbEditDone");
    case "command":
      return running ? t("common:timeline.verbCommandRunning") : t("common:timeline.verbCommandDone");
    case "mcp":
      return running ? t("common:timeline.verbMcpRunning") : t("common:timeline.verbMcpDone");
    case "web":
      return running ? t("common:timeline.verbWebRunning") : t("common:timeline.verbWebDone");
    default:
      return running ? t("common:timeline.verbToolRunning") : t("common:timeline.verbToolDone");
  }
}

function deriveCategorySummary(
  steps: ExecutionStep[],
  t: (key: string) => string,
  locale: string
): string {
  const order: string[] = [];
  const push = (label: string) => {
    if (label && !order.includes(label)) {
      order.push(label);
    }
  };
  for (const s of steps) {
    switch (s.kind) {
      case "read":
        push(t("common:timeline.catExplored"));
        break;
      case "search":
        push(t("common:timeline.catSearched"));
        break;
      case "command":
        push(t("common:timeline.catCommands"));
        break;
      case "edit":
        push(t("common:timeline.catEdited"));
        break;
      case "mcp":
        push(t("common:timeline.catMcp"));
        break;
      case "web":
        push(t("common:timeline.catWeb"));
        break;
      case "tool":
        push(t("common:timeline.catTools"));
        break;
      default:
        break;
    }
  }
  const sep = locale.toLowerCase().startsWith("zh") ? "、" : ", ";
  return order.join(sep);
}

/**
 * Provider-agnostic structured execution timeline shared across One's Workbench and Group Chat.
 * Renders normalized `ExecutionStep[]` produced by any lower-layer CLI/ACP `StreamEventDecoder`.
 */
export const ExecutionTimeline: React.FC<ExecutionTimelineProps> = memo(({
  steps,
  isRunning = false,
  elapsedMs = null,
  compact = false,
  defaultExpanded,
  hasAnswer = false,
  onSelectFile,
}) => {
  const { t, i18n } = useTranslation(["common", "work"]);
  const [userExpanded, setUserExpanded] = useState<boolean | null>(null);
  const [expandedStepIds, setExpandedStepIds] = useState<Record<string, boolean>>({});

  const visibleSteps = useMemo(
    () => steps.filter((s) => s.kind !== "thinking" && Boolean(s.title?.trim())),
    [steps]
  );

  const computedElapsedMs = useMemo(() => {
    if (typeof elapsedMs === "number" && Number.isFinite(elapsedMs) && elapsedMs >= 0) {
      return elapsedMs;
    }
    if (visibleSteps.length === 0) return null;
    let minStart = Number.POSITIVE_INFINITY;
    let maxEnd = 0;
    for (const s of visibleSteps) {
      if (s.started_at_ms > 0 && s.started_at_ms < minStart) {
        minStart = s.started_at_ms;
      }
      const endTs = s.finished_at_ms || s.started_at_ms;
      if (endTs > maxEnd) {
        maxEnd = endTs;
      }
    }
    if (Number.isFinite(minStart) && maxEnd >= minStart) {
      return maxEnd - minStart;
    }
    return null;
  }, [elapsedMs, visibleSteps]);

  const categorySummary = useMemo(
    () =>
      deriveCategorySummary(
        visibleSteps,
        (key) => String(t(key as never)),
        i18n.language || "zh-CN"
      ),
    [visibleSteps, t, i18n.language]
  );

  if (visibleSteps.length === 0) {
    return null;
  }

  const autoOpen =
    defaultExpanded !== undefined
      ? defaultExpanded
      : compact
        ? isRunning && !hasAnswer
        : true;
  const isOpen = userExpanded !== null ? userExpanded : autoOpen;

  const hasAnyError = visibleSteps.some((s) => s.status === "error");
  const headerDurationLabel =
    isRunning && computedElapsedMs !== null
      ? t("common:timeline.workingFor", { time: formatLiveClock(computedElapsedMs) })
      : computedElapsedMs !== null && computedElapsedMs >= 1000
        ? t("common:timeline.workedFor", { time: formatDurationHuman(computedElapsedMs) })
        : t("common:timeline.stepsCount", { count: visibleSteps.length });

  const toggleStepDetail = (id: string) => {
    setExpandedStepIds((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  return (
    <div
      className={`exec-timeline ${compact ? "is-compact" : "is-full"} ${
        isRunning ? "is-live" : "is-settled"
      } ${isOpen ? "is-open" : ""}`}
    >
      <button
        type="button"
        className="exec-tl-header"
        onClick={() => setUserExpanded(!isOpen)}
      >
        <span className="exec-tl-head-left">
          <span
            className={`exec-tl-dot ${
              isRunning ? "is-live" : hasAnyError ? "is-error" : "is-done"
            }`}
          />
          <span className="exec-tl-duration">{headerDurationLabel}</span>
          {categorySummary && (
            <>
              <span className="exec-tl-sep">·</span>
              <span className="exec-tl-cats">{categorySummary}</span>
            </>
          )}
          <span className="exec-tl-count">({visibleSteps.length})</span>
        </span>
        <span className={`exec-tl-chevron ${isOpen ? "is-open" : ""}`}>
          <ChevronRightIcon size={12} />
        </span>
      </button>

      {isOpen && (
        <div className="exec-tl-list">
          {visibleSteps.map((step) => {
            const stepRunning = step.status === "running";
            const stepError = step.status === "error";
            const isFileStep = step.kind === "read" || step.kind === "edit";
            const verb = resolveVerb(step.kind, stepRunning, (k) => String(t(k as never)));
            const displayTitle =
              step.kind === "phase"
                ? formatPhaseTitle(step.title, (k, opts) =>
                    String(t(k as never, opts as never))
                  )
                : step.kind === "mcp"
                  ? formatMcpTitle(step.title, (k, opts) =>
                      String(t(k as never, opts as never))
                    )
                  : step.title;

            const hasExpandableDetail = Boolean(
              step.detail?.trim() ||
                (step.command?.trim() && step.command.trim() !== step.title.trim())
            );
            const detailOpen = Boolean(expandedStepIds[step.id]);
            const fileBadge = isFileStep ? resolveFileBadge(displayTitle) : null;
            const clickableFile = Boolean(isFileStep && step.file_path?.trim() && onSelectFile);
            const showDiffStats =
              step.kind === "edit" &&
              (typeof step.added_lines === "number" || typeof step.removed_lines === "number") &&
              ((step.added_lines || 0) > 0 || (step.removed_lines || 0) > 0);
            const showNonZeroExit =
              step.kind === "command" &&
              typeof step.exit_code === "number" &&
              step.exit_code !== 0;

            return (
              <div
                key={step.id}
                className={`exec-tl-item ${stepRunning ? "is-running" : ""} ${
                  stepError ? "is-error" : ""
                }`}
              >
                <div
                  className={`exec-tl-row ${hasExpandableDetail ? "is-expandable" : ""}`}
                  onClick={hasExpandableDetail ? () => toggleStepDetail(step.id) : undefined}
                >
                  <span className="exec-tl-status" aria-hidden="true">
                    {stepRunning ? (
                      <span className="exec-tl-spinner" />
                    ) : stepError ? (
                      <span className="exec-tl-mark is-err">✕</span>
                    ) : (
                      <span className="exec-tl-mark is-ok">•</span>
                    )}
                  </span>

                  <span className="exec-tl-verb">{verb}</span>

                  {fileBadge && (
                    <span
                      className="exec-tl-file-badge"
                      style={{ backgroundColor: fileBadge.bg, color: fileBadge.color }}
                    >
                      {fileBadge.label}
                    </span>
                  )}

                  {clickableFile ? (
                    <button
                      type="button"
                      className="exec-tl-file-link"
                      title={step.file_path}
                      onClick={(e) => {
                        e.stopPropagation();
                        onSelectFile?.(step.file_path!);
                      }}
                    >
                      {displayTitle}
                    </button>
                  ) : (
                    <span
                      className={`exec-tl-title ${
                        step.kind === "command" ? "is-mono" : ""
                      }`}
                      title={step.file_path || step.command || displayTitle}
                    >
                      {displayTitle}
                    </span>
                  )}

                  {step.line_range && (
                    <span className="exec-tl-line-range">{step.line_range}</span>
                  )}

                  {showDiffStats && (
                    <span className="exec-tl-diff-stats">
                      <span className="is-add">+{step.added_lines ?? 0}</span>
                      <span className="is-del">-{step.removed_lines ?? 0}</span>
                    </span>
                  )}

                  {showNonZeroExit && (
                    <span className="exec-tl-exit-err">
                      · {t("common:timeline.exitCode", { code: step.exit_code })}
                    </span>
                  )}

                  {hasExpandableDetail && (
                    <span
                      className={`exec-tl-row-chevron ${detailOpen ? "is-open" : ""}`}
                      aria-hidden="true"
                    >
                      <ChevronRightIcon size={11} />
                    </span>
                  )}
                </div>

                {hasExpandableDetail && detailOpen && (
                  <div className="exec-tl-detail">
                    {step.command?.trim() && (
                      <div className="exec-tl-detail-block">
                        <div className="exec-tl-detail-label">
                          {t("common:timeline.commandLabel")}
                        </div>
                        <pre className="exec-tl-detail-pre">$ {step.command.trim()}</pre>
                      </div>
                    )}
                    {step.detail?.trim() && (
                      <div className="exec-tl-detail-block">
                        <div className="exec-tl-detail-label">
                          {step.kind === "command"
                            ? t("common:timeline.outputLabel")
                            : t("common:timeline.detailLabel")}
                        </div>
                        <pre className="exec-tl-detail-pre">{step.detail.trim()}</pre>
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
});
ExecutionTimeline.displayName = "ExecutionTimeline";
