import type {
  ExecutionStep,
  SessionUsage,
  StepKind,
  TurnUsage,
  WorkOrder,
  WorkUnit,
} from "@/shared/types/domain";

export interface ObsToolSummary {
  key: string;
  kind: StepKind;
  /** Custom extracted name for MCP / named custom tools; empty for built-in kinds. */
  customName: string;
  count: number;
  errorCount: number;
  running: boolean;
}

export interface ObsUnitTelemetry {
  usage: TurnUsage | null;
  session: SessionUsage | null;
  model: string;
  calls: number;
  durationMs: number;
  ttftMs: number | null;
  /** Uncached new input tokens (excluding cache read & write) */
  uncachedInputTokens: number;
  cacheWriteTokens: number;
  cacheReadTokens: number;
  /** Total input tokens = uncached + cacheWrite + cacheRead */
  totalInputTokens: number;
  /** New input billed (uncached + cacheWrite) */
  newInputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  textOutputTokens: number;
  totalTokens: number;
  cacheHitPct: number | null;
  latestContextTokens: number;
  contextWindow: number | null;
  contextPct: number | null;
  costUsd: number;
  credits: number;
  tps: number | null;
  hasTokenCounts: boolean;
  hasAnyUsage: boolean;
  /** Captured prompt / brief sent into the unit */
  inputText: string;
  inputChars: number;
  inputIsFullPrompt: boolean;
  /** Captured agent output / summary / live stream */
  outputText: string;
  outputChars: number;
  /** Captured reasoning / thinking trace if present */
  thinkingText: string;
}

export interface ObsOrderTelemetryRollup {
  totalInputTokens: number;
  totalCacheReadTokens: number;
  totalOutputTokens: number;
  totalTokens: number;
  cacheHitPct: number | null;
  totalDurationMs: number;
  tps: number | null;
  totalCostUsd: number;
  totalCredits: number;
  totalCalls: number;
  maxContextPct: number | null;
  hasTokenCounts: boolean;
  hasAnyUsage: boolean;
}

export function parseUnitTurnUsage(raw: unknown): TurnUsage | null {
  if (!raw || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const num = (k: string) =>
    typeof o[k] === "number" && Number.isFinite(o[k] as number) ? (o[k] as number) : 0;
  const optNum = (k: string) =>
    typeof o[k] === "number" && Number.isFinite(o[k] as number) ? (o[k] as number) : null;

  const usage: TurnUsage = {
    provider: typeof o.provider === "string" ? o.provider : undefined,
    model: typeof o.model === "string" ? o.model : undefined,
    calls: num("calls"),
    latest_input_tokens: num("latest_input_tokens"),
    latest_cache_read_tokens: num("latest_cache_read_tokens"),
    latest_cache_write_tokens: num("latest_cache_write_tokens"),
    latest_output_tokens: num("latest_output_tokens"),
    latest_reasoning_tokens: num("latest_reasoning_tokens"),
    input_tokens: num("input_tokens"),
    cache_read_tokens: num("cache_read_tokens"),
    cache_write_tokens: num("cache_write_tokens"),
    output_tokens: num("output_tokens"),
    reasoning_tokens: num("reasoning_tokens"),
    context_window: optNum("context_window"),
    context_usage_ratio: optNum("context_usage_ratio"),
    duration_ms: num("duration_ms"),
    ttft_ms: optNum("ttft_ms"),
    cost_usd: optNum("cost_usd"),
    credits: optNum("credits"),
    session:
      o.session && typeof o.session === "object"
        ? (o.session as SessionUsage)
        : null,
  };

  const hasTokens =
    usage.input_tokens > 0 ||
    usage.cache_read_tokens > 0 ||
    usage.cache_write_tokens > 0 ||
    usage.output_tokens > 0 ||
    usage.latest_input_tokens > 0 ||
    usage.latest_cache_read_tokens > 0 ||
    (usage.session?.input_tokens ?? 0) > 0 ||
    (usage.session?.cache_read_tokens ?? 0) > 0 ||
    (usage.session?.output_tokens ?? 0) > 0;
  const hasOther =
    (usage.cost_usd ?? 0) > 0 ||
    (usage.credits ?? 0) > 0 ||
    (usage.session?.cost_usd ?? 0) > 0 ||
    (usage.session?.credits ?? 0) > 0 ||
    usage.context_usage_ratio !== null ||
    usage.duration_ms > 0;
  return hasTokens || hasOther ? usage : null;
}

export function formatCompactTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 100_000) return `${Math.round(n / 1_000)}k`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return Math.round(n).toLocaleString();
}

export function formatExactTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  return Math.round(n).toLocaleString();
}

export function formatWindowTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "";
  if (n >= 1_000_000) {
    const m = n / 1_000_000;
    return Number.isInteger(m) ? `${m}M` : `${m.toFixed(1)}M`;
  }
  return `${Math.round(n / 1_000)}k`;
}

export function formatCompactDuration(ms: number): string {
  if (!ms || !Number.isFinite(ms) || ms < 1000) {
    return ms >= 100 ? `${(ms / 1000).toFixed(1)}s` : "";
  }
  const totalSec = Math.floor(ms / 1000);
  if (totalSec < 60) return `${totalSec}s`;
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  if (mins < 60) return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hrs}h ${remMins}m` : `${hrs}h`;
}

export function formatLatencySec(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "—";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)}s`;
  return formatCompactDuration(ms);
}

export function formatPct(p: number | null): string {
  if (p === null || !Number.isFinite(p)) return "—";
  if (p <= 0) return "0%";
  if (p >= 99.95) return "100%";
  return `${p.toFixed(1)}%`;
}

export function formatTps(tps: number | null): string {
  if (tps === null || !Number.isFinite(tps) || tps <= 0) return "";
  if (tps >= 100) return `${Math.round(tps)} tok/s`;
  return `${tps.toFixed(1)} tok/s`;
}

export function formatCompactChars(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  if (n >= 10_000) return `${(n / 1_000).toFixed(1)}k`;
  return Math.round(n).toLocaleString();
}

/**
 * Strip raw Markdown markup (headings, table borders/pipes, code fences, inline ticks, links)
 * so 2-line canvas card previews read as clean prose instead of `## 1) | 项 | 结果 | --- |`.
 */
export function stripMarkdownToPlain(raw: string): string {
  if (!raw) return "";
  const lines = raw
    .replace(/```[\s\S]*?```/g, " ")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => {
      if (!line) return false;
      // Drop pure Markdown table separator lines (`| --- | --- |`)
      if (/^\|?[\s:-]+\|[\s|:-]*$/.test(line)) return false;
      return true;
    })
    .map((line) =>
      line
        .replace(/^#{1,6}\s+/, "")
        .replace(/^>\s*/, "")
        .replace(/^[-*+]\s+/, "")
        .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
        .replace(/`([^`]+)`/g, "$1")
        .replace(/\*\*([^*]+)\*\*/g, "$1")
        .replace(/__([^_]+)__/g, "$1")
        .replace(/\|/g, " · ")
        .replace(/\s*·\s*(·\s*)+/g, " · ")
        .replace(/^\s*·\s*|\s*·\s*$/g, "")
        .trim()
    )
    .filter(Boolean);

  return lines.join(" ").replace(/\s+/g, " ").trim();
}

/**
 * Resolve a crisp 1-line responsibility label for an L2 canvas node card.
 * - While running: shows live active step/activity if available.
 * - Otherwise: shows the unit's concrete responsibility (skipping raw workspace/folder basenames
 *   like `agent-chat-desktop` that legacy quick-launch orders stored in `unit.title`).
 */
export function resolveUnitResponsibility(
  unit: WorkUnit,
  stageTitle: string,
  agent: { name?: string; title?: string; role_prompt?: string } | null | undefined,
  workspaceName: string,
  liveActivity?: string,
  isActive?: boolean
): string {
  if (isActive && liveActivity?.trim()) {
    const cleanAct = stripMarkdownToPlain(liveActivity);
    if (cleanAct) return cleanAct;
  }

  const cwdBase = (unit.target_cwd || "")
    .replace(/\\/g, "/")
    .replace(/\/+$/, "")
    .split("/")
    .pop()
    ?.trim() || "";

  const isNonDescriptive = (s: string) => {
    const n = s.trim();
    if (!n) return true;
    const low = n.toLowerCase();
    return (
      n === stageTitle.trim() ||
      n === (agent?.name || "").trim() ||
      (workspaceName.trim() !== "" && low === workspaceName.trim().toLowerCase()) ||
      (cwdBase !== "" && low === cwdBase.toLowerCase())
    );
  };

  const unitTitle = (unit.title || "").trim();
  if (!isNonDescriptive(unitTitle)) {
    return unitTitle;
  }

  const firstBriefLine = (unit.brief_override || "")
    .split(/\r?\n/)
    .map((l) => stripMarkdownToPlain(l))
    .find(Boolean);
  if (firstBriefLine && !isNonDescriptive(firstBriefLine)) {
    return firstBriefLine.replace(/^(目标|任务|职责)[：:]\s*/, "");
  }

  const cleanStage = stageTitle.trim();
  const roleSentence = stripMarkdownToPlain(agent?.role_prompt || "")
    .split(/[。！？.!?\n]/)[0]
    ?.replace(/^你(主要)?/, "")
    .trim();

  if (cleanStage && roleSentence && !roleSentence.startsWith(cleanStage)) {
    return `${cleanStage} · ${roleSentence}`;
  }
  if (roleSentence) return roleSentence;
  if (cleanStage && cleanStage !== (agent?.name || "").trim()) return cleanStage;
  if (agent?.title?.trim()) return agent.title.trim();

  return unitTitle || cleanStage;
}

/**
 * Derive a deterministic tool bucket key + optional custom name for a single ExecutionStep.
 * Returns `null` for non-tool lifecycle steps (`phase`, `thinking`).
 */
export function resolveStepToolBucket(
  step: ExecutionStep
): { key: string; kind: StepKind; customName: string } | null {
  if (step.kind === "phase" || step.kind === "thinking") return null;

  if (step.kind === "mcp") {
    const raw = (step.title || "")
      .replace(/^MCP\s*(Tool|工具)?\s*[:·-]?\s*/i, "")
      .replace(/^mcp__/i, "")
      .split(/\s*[·(（]\s*/)[0]
      ?.trim() || "";
    const cleaned = raw.length > 22 ? `${raw.slice(0, 21)}…` : raw;
    if (cleaned) {
      return { key: `mcp:${cleaned.toLowerCase()}`, kind: "mcp", customName: cleaned };
    }
    return { key: "kind:mcp", kind: "mcp", customName: "" };
  }

  if (step.kind === "tool") {
    const raw = (step.title || "")
      .split(/\s*[·:：(（]\s*/)[0]
      ?.trim() || "";
    if (raw && raw.length <= 20 && !/^tool$/i.test(raw)) {
      return { key: `tool:${raw.toLowerCase()}`, kind: "tool", customName: raw };
    }
    return { key: "kind:tool", kind: "tool", customName: "" };
  }

  return { key: `kind:${step.kind}`, kind: step.kind, customName: "" };
}

/**
 * Aggregate all tool calls from a unit's ExecutionSteps into sorted, deduplicated badges.
 */
export function summarizeUnitTools(steps: ExecutionStep[]): ObsToolSummary[] {
  const map = new Map<string, ObsToolSummary>();
  for (const step of steps) {
    const bucket = resolveStepToolBucket(step);
    if (!bucket) continue;
    let cur = map.get(bucket.key);
    if (!cur) {
      cur = {
        key: bucket.key,
        kind: bucket.kind,
        customName: bucket.customName,
        count: 0,
        errorCount: 0,
        running: false,
      };
      map.set(bucket.key, cur);
    }
    cur.count += 1;
    if (step.status === "error") cur.errorCount += 1;
    if (step.status === "running") cur.running = true;
  }

  return Array.from(map.values()).sort((a, b) => {
    if (a.running !== b.running) return a.running ? -1 : 1;
    if (a.kind === "mcp" && b.kind !== "mcp") return -1;
    if (b.kind === "mcp" && a.kind !== "mcp") return 1;
    return b.count - a.count;
  });
}

export function stepMatchesToolFilter(step: ExecutionStep, filterKey: string | null): boolean {
  if (!filterKey) return true;
  const bucket = resolveStepToolBucket(step);
  return bucket?.key === filterKey;
}

export function computeUnitTelemetry(
  order: WorkOrder,
  unit: WorkUnit,
  steps: ExecutionStep[],
  live: { stream_text?: string; thinking_text?: string } | undefined,
  isActive: boolean
): ObsUnitTelemetry {
  const meta = (unit.sandbox_meta || {}) as Record<string, unknown>;
  const usage = parseUnitTurnUsage(meta.usage);
  const sess = usage?.session ?? null;

  // Prefer cumulative session totals when present (covers multi-round / multi-call runs cleanly)
  const useSessTokens =
    Boolean(sess) &&
    ((sess!.input_tokens ?? 0) > 0 ||
      (sess!.cache_read_tokens ?? 0) > 0 ||
      (sess!.cache_write_tokens ?? 0) > 0 ||
      (sess!.output_tokens ?? 0) > 0);

  const uncachedInputTokens = useSessTokens
    ? sess!.input_tokens
    : (usage?.input_tokens ?? 0);
  const cacheWriteTokens = useSessTokens
    ? sess!.cache_write_tokens
    : (usage?.cache_write_tokens ?? 0);
  const cacheReadTokens = useSessTokens
    ? sess!.cache_read_tokens
    : (usage?.cache_read_tokens ?? 0);
  const outputTokens = useSessTokens
    ? sess!.output_tokens
    : (usage?.output_tokens ?? 0);
  const reasoningTokens = useSessTokens
    ? sess!.reasoning_tokens
    : (usage?.reasoning_tokens ?? 0);

  const newInputTokens = uncachedInputTokens + cacheWriteTokens;
  const totalInputTokens = newInputTokens + cacheReadTokens;
  const textOutputTokens = Math.max(0, outputTokens - reasoningTokens);
  const totalTokens = totalInputTokens + outputTokens;

  const latestIn = usage?.latest_input_tokens || sess?.latest_input_tokens || 0;
  const latestCr = usage?.latest_cache_read_tokens || sess?.latest_cache_read_tokens || 0;
  const latestCw = usage?.latest_cache_write_tokens || sess?.latest_cache_write_tokens || 0;
  const latestContextTokens = latestIn + latestCr + latestCw;

  const contextWindow = usage?.context_window ?? sess?.context_window ?? null;
  const rawRatio =
    usage?.context_usage_ratio ??
    sess?.context_usage_ratio ??
    (contextWindow && contextWindow > 0 && latestContextTokens > 0
      ? Math.min(1, latestContextTokens / contextWindow)
      : null);
  const contextPct = rawRatio !== null ? Math.round(rawRatio * 100) : null;

  const cacheHitPct =
    totalInputTokens > 0
      ? Math.max(0, Math.min(100, (cacheReadTokens / totalInputTokens) * 100))
      : latestContextTokens > 0
        ? Math.max(0, Math.min(100, (latestCr / latestContextTokens) * 100))
        : null;

  // Compute wall-clock duration from usage -> step span -> unit timestamps
  let durationMs = usage?.duration_ms ?? 0;
  if (durationMs <= 0 && steps.length > 0) {
    const start = steps[0].started_at_ms;
    const last = steps[steps.length - 1];
    const end = last.finished_at_ms || (isActive ? Date.now() : last.started_at_ms);
    if (start && end && end > start) durationMs = end - start;
  }
  if (durationMs <= 0 && unit.created_at > 0 && unit.updated_at > unit.created_at) {
    durationMs = (unit.updated_at - unit.created_at) * 1000;
  }

  const ttftMs =
    usage?.ttft_ms && usage.ttft_ms > 0 && (durationMs <= 0 || usage.ttft_ms <= durationMs)
      ? usage.ttft_ms
      : null;

  const costUsd = Math.max(usage?.cost_usd ?? 0, sess?.cost_usd ?? 0);
  const credits = Math.max(usage?.credits ?? 0, sess?.credits ?? 0);
  const calls = Math.max(usage?.calls ?? 0, sess?.calls ?? 0);
  const model = usage?.model || sess?.model || "";

  const streamMs = ttftMs !== null && durationMs > ttftMs ? durationMs - ttftMs : durationMs;
  const tps =
    streamMs > 100 && outputTokens > 0 ? outputTokens / (streamMs / 1000) : null;

  const hasTokenCounts = totalTokens > 0 || latestContextTokens > 0;
  const hasAnyUsage =
    hasTokenCounts || costUsd > 0 || credits > 0 || contextPct !== null || calls > 0;

  const rawPromptPreview =
    typeof meta.io_input_preview === "string" ? meta.io_input_preview.trim() : "";
  const fallbackBrief = (unit.brief_override || order.brief || unit.title || "").trim();
  const inputText = rawPromptPreview || fallbackBrief;
  const inputIsFullPrompt = Boolean(rawPromptPreview);
  const inputChars =
    typeof meta.io_input_chars === "number" && meta.io_input_chars > 0
      ? meta.io_input_chars
      : inputText.length;

  const rawOutputPreview =
    typeof meta.io_output_preview === "string" ? meta.io_output_preview.trim() : "";
  const outputText =
    rawOutputPreview || unit.summary?.trim() || live?.stream_text?.trim() || "";
  const outputChars =
    typeof meta.io_output_chars === "number" && meta.io_output_chars > 0
      ? meta.io_output_chars
      : outputText.length;

  const rawThinking =
    typeof meta.io_thinking_preview === "string" ? meta.io_thinking_preview.trim() : "";
  const thinkingText = rawThinking || live?.thinking_text?.trim() || "";

  return {
    usage,
    session: sess,
    model,
    calls,
    durationMs,
    ttftMs,
    uncachedInputTokens,
    cacheWriteTokens,
    cacheReadTokens,
    totalInputTokens,
    newInputTokens,
    outputTokens,
    reasoningTokens,
    textOutputTokens,
    totalTokens,
    cacheHitPct,
    latestContextTokens,
    contextWindow,
    contextPct,
    costUsd,
    credits,
    tps,
    hasTokenCounts,
    hasAnyUsage,
    inputText,
    inputChars,
    inputIsFullPrompt,
    outputText,
    outputChars,
    thinkingText,
  };
}

export function aggregateOrderTelemetry(list: ObsUnitTelemetry[]): ObsOrderTelemetryRollup {
  let totalInputTokens = 0;
  let totalCacheReadTokens = 0;
  let totalOutputTokens = 0;
  let totalDurationMs = 0;
  let totalStreamMs = 0;
  let totalCostUsd = 0;
  let totalCredits = 0;
  let totalCalls = 0;
  let maxContextPct: number | null = null;

  for (const item of list) {
    totalInputTokens += item.totalInputTokens;
    totalCacheReadTokens += item.cacheReadTokens;
    totalOutputTokens += item.outputTokens;
    totalDurationMs += item.durationMs;
    const itemStreamMs =
      item.ttftMs !== null && item.durationMs > item.ttftMs
        ? item.durationMs - item.ttftMs
        : item.durationMs;
    totalStreamMs += itemStreamMs;
    totalCostUsd += item.costUsd;
    totalCredits += item.credits;
    totalCalls += item.calls;
    if (item.contextPct !== null) {
      maxContextPct =
        maxContextPct === null ? item.contextPct : Math.max(maxContextPct, item.contextPct);
    }
  }

  const totalTokens = totalInputTokens + totalOutputTokens;
  const cacheHitPct =
    totalInputTokens > 0
      ? Math.max(0, Math.min(100, (totalCacheReadTokens / totalInputTokens) * 100))
      : null;
  const tps =
    totalOutputTokens > 0 && totalStreamMs > 100
      ? totalOutputTokens / (totalStreamMs / 1000)
      : null;

  return {
    totalInputTokens,
    totalCacheReadTokens,
    totalOutputTokens,
    totalTokens,
    cacheHitPct,
    totalDurationMs,
    tps,
    totalCostUsd,
    totalCredits,
    totalCalls,
    maxContextPct,
    hasTokenCounts: totalTokens > 0,
    hasAnyUsage:
      totalTokens > 0 ||
      totalCostUsd > 0 ||
      totalCredits > 0 ||
      maxContextPct !== null ||
      totalCalls > 0,
  };
}
