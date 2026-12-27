import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import type { SessionUsage, TurnUsage } from "@/shared/types/domain";

export function parseTurnUsage(raw: unknown): TurnUsage | null {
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
    usage.latest_cache_read_tokens > 0;
  const hasOther =
    (usage.cost_usd ?? 0) > 0 ||
    (usage.credits ?? 0) > 0 ||
    usage.context_usage_ratio !== null;
  return hasTokens || hasOther ? usage : null;
}

export function formatCompactTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 100_000) return `${Math.round(n / 1_000)}k`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return Math.round(n).toLocaleString();
}

function formatExactTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  return Math.round(n).toLocaleString();
}

function formatWindowTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "";
  if (n >= 1_000_000) {
    const m = n / 1_000_000;
    return Number.isInteger(m) ? `${m}M` : `${m.toFixed(1)}M`;
  }
  return `${Math.round(n / 1_000)}k`;
}

function formatSec(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0.00s";
  const s = ms / 1000;
  return s >= 100 ? `${s.toFixed(1)}s` : `${s.toFixed(2)}s`;
}

function pct(part: number, total: number): number {
  if (!Number.isFinite(part) || !Number.isFinite(total) || total <= 0) return 0;
  return Math.max(0, Math.min(100, (part / total) * 100));
}

function formatPct(p: number): string {
  if (!Number.isFinite(p) || p <= 0) return "0%";
  if (p >= 99.95) return "100%";
  return `${p.toFixed(1)}%`;
}

interface UsageTelemetryCardProps {
  usage?: TurnUsage | null;
  sessionUsage?: SessionUsage | null;
  compact?: boolean;
}

/**
 * Rich, multi-section token / cache / context / latency telemetry card modeled after
 * modern LLM inspector panels. Supports both full turn+session breakdown (popover on a message)
 * and session-only overview (embedded in MemberDetailModal).
 */
export const UsageTelemetryCard: React.FC<UsageTelemetryCardProps> = ({
  usage,
  sessionUsage,
  compact = false,
}) => {
  const { t } = useTranslation("chat");
  const sess = usage?.session ?? sessionUsage ?? null;
  const isSessionOnly = !usage && Boolean(sess);

  const model = usage?.model || sess?.model || "";
  const latestIn = usage
    ? usage.latest_input_tokens
    : (sess?.latest_input_tokens ?? 0);
  const latestCr = usage
    ? usage.latest_cache_read_tokens
    : (sess?.latest_cache_read_tokens ?? 0);
  const latestCw = usage
    ? usage.latest_cache_write_tokens
    : (sess?.latest_cache_write_tokens ?? 0);
  const latestOut = usage
    ? usage.latest_output_tokens
    : (sess?.latest_output_tokens ?? 0);
  const latestReason = usage
    ? usage.latest_reasoning_tokens
    : (sess?.latest_reasoning_tokens ?? 0);

  const latestCtx = latestIn + latestCr + latestCw;
  const ctxWindow = usage?.context_window ?? sess?.context_window ?? null;
  const ctxRatio =
    usage?.context_usage_ratio ??
    sess?.context_usage_ratio ??
    (ctxWindow && ctxWindow > 0 && latestCtx > 0 ? Math.min(1, latestCtx / ctxWindow) : null);
  const ctxPct = ctxRatio !== null ? Math.round(ctxRatio * 100) : null;
  const remainingCtx =
    ctxWindow && ctxWindow > 0 && latestCtx > 0 ? Math.max(0, ctxWindow - latestCtx) : null;

  const turnIn = usage?.input_tokens ?? 0;
  const turnCr = usage?.cache_read_tokens ?? 0;
  const turnCw = usage?.cache_write_tokens ?? 0;
  const turnTotalIn = turnIn + turnCr + turnCw;
  const turnOut = usage?.output_tokens ?? 0;
  const turnReason = usage?.reasoning_tokens ?? 0;
  const turnTextOut = Math.max(0, turnOut - turnReason);
  const latestTextOut = Math.max(0, latestOut - latestReason);

  const sessIn = sess?.input_tokens ?? 0;
  const sessCr = sess?.cache_read_tokens ?? 0;
  const sessCw = sess?.cache_write_tokens ?? 0;
  const sessTotalIn = sessIn + sessCr + sessCw;
  const sessOut = sess?.output_tokens ?? 0;
  const sessReason = sess?.reasoning_tokens ?? 0;
  const sessTextOut = Math.max(0, sessOut - sessReason);

  const latestCachePct = latestCtx > 0 ? pct(latestCr, latestCtx) : null;
  const turnCachePct = turnTotalIn > 0 ? pct(turnCr, turnTotalIn) : null;
  const sessCachePct = sessTotalIn > 0 ? pct(sessCr, sessTotalIn) : null;
  const primaryCachePct = sessCachePct ?? turnCachePct ?? latestCachePct;

  // Throughput calculations (stream t/s and end-to-end t/s)
  const durMs = usage?.duration_ms ?? 0;
  const ttftMs =
    usage?.ttft_ms && usage.ttft_ms > 0 && durMs > 0
      ? Math.min(usage.ttft_ms, durMs)
      : null;
  const streamMs = ttftMs !== null && durMs > ttftMs ? durMs - ttftMs : null;
  const e2eTps = durMs > 0 && turnOut > 0 ? turnOut / (durMs / 1000) : null;
  const streamTps =
    streamMs && streamMs > 50 && turnOut > 0 ? turnOut / (streamMs / 1000) : e2eTps;

  const cacheTone =
    primaryCachePct === null
      ? ""
      : primaryCachePct >= 75
        ? "is-good"
        : primaryCachePct >= 35
          ? "is-warn"
          : "is-bad";

  const ctxTone =
    ctxPct === null
      ? ""
      : ctxPct >= 85
        ? "is-bad"
        : ctxPct >= 65
          ? "is-warn"
          : "is-primary";

  const hasTokenCounts = latestCtx > 0 || turnTotalIn > 0 || sessTotalIn > 0 || turnOut > 0 || sessOut > 0;
  const turnCost = usage?.cost_usd ?? 0;
  const sessCost = sess?.cost_usd ?? 0;
  const turnCredits = usage?.credits ?? 0;
  const sessCredits = sess?.credits ?? 0;

  // Progress bar widths for current context
  const ctxDenom = ctxWindow && ctxWindow > latestCtx ? ctxWindow : Math.max(1, latestCtx);
  const ctxNewW = pct(latestIn + latestCw, ctxDenom);
  const ctxCacheW = pct(latestCr, ctxDenom);

  return (
    <div className={`usage-card ${compact ? "is-compact" : ""}`}>
      {/* Header */}
      <div className="usage-card-head">
        <span className="usage-card-title">
          {isSessionOnly ? t("usage.sessionOverview") : t("usage.latestCall")}
        </span>
        <div className="usage-card-badges">
          {model && <span className="usage-tag">{model}</span>}
          {!isSessionOnly && usage && usage.calls > 0 && (
            <span className="usage-tag is-subtle">
              {t("usage.stepsCount", { count: usage.calls })}
            </span>
          )}
        </div>
      </div>

      {/* 3-Column KPI Grid */}
      <div className="usage-kpi-grid">
        <div className="usage-kpi-cell">
          <div className="usage-kpi-label">
            {streamTps !== null
              ? t("usage.genSpeed")
              : isSessionOnly
                ? t("usage.sessionTurnsLabel")
                : t("usage.responseTime")}
          </div>
          <div className="usage-kpi-val">
            {streamTps !== null ? (
              <>
                {streamTps.toFixed(1)}
                <span className="usage-kpi-unit"> t/s</span>
              </>
            ) : isSessionOnly ? (
              <>
                {sess?.turns ?? 0}
                <span className="usage-kpi-unit"> {t("usage.turnsUnit")}</span>
              </>
            ) : (
              formatSec(durMs)
            )}
          </div>
          <div className="usage-kpi-sub">
            {e2eTps !== null
              ? t("usage.e2eSpeed", { val: e2eTps.toFixed(1) })
              : isSessionOnly
                ? t("usage.callsSub", { count: sess?.calls ?? 0 })
                : turnCredits > 0
                  ? `${turnCredits.toFixed(2)} cr`
                  : "\u00A0"}
          </div>
        </div>

        <div className="usage-kpi-cell">
          <div className="usage-kpi-label">{t("usage.contextWindow")}</div>
          <div className={`usage-kpi-val ${ctxTone}`}>
            {ctxPct !== null
              ? `${ctxPct}%`
              : latestCtx > 0
                ? formatCompactTokens(latestCtx)
                : "—"}
          </div>
          <div className="usage-kpi-sub">
            {remainingCtx !== null && ctxWindow
              ? t("usage.ctxRemaining", {
                  rem: formatCompactTokens(remainingCtx),
                  win: formatWindowTokens(ctxWindow),
                })
              : latestCtx > 0
                ? t("usage.ctxCurrentOnly", { used: formatCompactTokens(latestCtx) })
                : "\u00A0"}
          </div>
        </div>

        <div className="usage-kpi-cell">
          <div className="usage-kpi-label">
            {sessCachePct !== null ? t("usage.cumCacheHit") : t("usage.cacheHit")}
          </div>
          <div className={`usage-kpi-val ${cacheTone}`}>
            {primaryCachePct !== null ? formatPct(primaryCachePct) : "—"}
          </div>
          <div className="usage-kpi-sub">
            {latestCachePct !== null
              ? t("usage.stepCacheSub", { pct: formatPct(latestCachePct) })
              : turnCredits > 0
                ? t("usage.creditsSub", { val: turnCredits.toFixed(2) })
                : "\u00A0"}
          </div>
        </div>
      </div>

      {/* Current Context Stacked Bar */}
      {(latestCtx > 0 || ctxRatio !== null) && (
        <div className="usage-block">
          <div className="usage-row-head">
            <span className="usage-row-label">{t("usage.currentContext")}</span>
            <span className="usage-row-val">
              {latestCtx > 0 ? (
                <>
                  <strong>{formatExactTokens(latestCtx)}</strong>
                  {ctxWindow ? (
                    <span className="usage-muted"> / {formatWindowTokens(ctxWindow)}</span>
                  ) : null}
                </>
              ) : (
                <strong>{ctxPct !== null ? `${ctxPct}%` : "—"}</strong>
              )}
            </span>
          </div>
          <div className="usage-bar">
            {latestCtx > 0 ? (
              <>
                <span
                  className="usage-bar-seg is-new"
                  style={{ width: `${Math.max(ctxNewW, latestIn + latestCw > 0 ? 1.5 : 0)}%` }}
                />
                <span className="usage-bar-seg is-cache" style={{ width: `${ctxCacheW}%` }} />
              </>
            ) : (
              <span
                className="usage-bar-seg is-cache"
                style={{ width: `${Math.min(100, Math.max(2, (ctxRatio ?? 0) * 100))}%` }}
              />
            )}
          </div>
          {latestCtx > 0 && (
            <div className="usage-legend-row">
              <div className="usage-legend-left">
                <span className="usage-legend-item">
                  <i className="usage-dot is-new" />
                  {t("usage.newInput")} {formatExactTokens(latestIn + latestCw)}
                </span>
                <span className="usage-legend-item">
                  <i className="usage-dot is-cache" />
                  {t("usage.cached")} {formatExactTokens(latestCr)} (
                  {formatPct(latestCachePct ?? 0)})
                </span>
              </div>
              {remainingCtx !== null && (
                <span className="usage-legend-item usage-muted">
                  <i className="usage-dot is-rem" />
                  {t("usage.remShort")} {formatCompactTokens(remainingCtx)}
                </span>
              )}
            </div>
          )}
        </div>
      )}

      {/* Latency & Latest Step Output (2-Column) */}
      {!isSessionOnly && usage && (
        <div className="usage-two-col">
          <div className="usage-block">
            <div className="usage-row-head">
              <span className="usage-row-label">{t("usage.responseTime")}</span>
              <span className="usage-row-val">
                <strong>{formatSec(durMs)}</strong>
              </span>
            </div>
            <div className="usage-bar">
              {ttftMs !== null && streamMs !== null ? (
                <>
                  <span
                    className="usage-bar-seg is-ttft"
                    style={{ width: `${pct(ttftMs, durMs)}%` }}
                  />
                  <span
                    className="usage-bar-seg is-stream"
                    style={{ width: `${pct(streamMs, durMs)}%` }}
                  />
                </>
              ) : (
                <span className="usage-bar-seg is-stream" style={{ width: "100%" }} />
              )}
            </div>
            <div className="usage-legend-row">
              <div className="usage-legend-left">
                {ttftMs !== null && streamMs !== null ? (
                  <>
                    <span className="usage-legend-item">
                      <i className="usage-dot is-ttft" />
                      TTFT {formatSec(ttftMs)}
                    </span>
                    <span className="usage-legend-item">
                      <i className="usage-dot is-stream" />
                      {t("usage.streaming")} {formatSec(streamMs)}
                    </span>
                  </>
                ) : (
                  <span className="usage-legend-item usage-muted">
                    {t("usage.wallClockOnly")}
                  </span>
                )}
              </div>
            </div>
          </div>

          <div className="usage-block">
            <div className="usage-row-head">
              <span className="usage-row-label">
                {hasTokenCounts ? t("usage.stepOutput") : t("usage.turnCredits")}
              </span>
              <span className="usage-row-val">
                <strong>
                  {hasTokenCounts
                    ? formatExactTokens(latestOut)
                    : `${turnCredits.toFixed(3)} cr`}
                </strong>
              </span>
            </div>
            <div className="usage-bar">
              {hasTokenCounts && latestOut > 0 ? (
                latestReason > 0 ? (
                  <>
                    <span
                      className="usage-bar-seg is-think"
                      style={{ width: `${Math.max(2, pct(latestReason, latestOut))}%` }}
                    />
                    <span
                      className="usage-bar-seg is-text"
                      style={{ width: `${pct(latestTextOut, latestOut)}%` }}
                    />
                  </>
                ) : (
                  <span className="usage-bar-seg is-text" style={{ width: "100%" }} />
                )
              ) : (
                <span className="usage-bar-seg is-think" style={{ width: "100%" }} />
              )}
            </div>
            <div className="usage-legend-row">
              <div className="usage-legend-left">
                {hasTokenCounts ? (
                  latestReason > 0 ? (
                    <>
                      <span className="usage-legend-item">
                        <i className="usage-dot is-think" />
                        {t("usage.thinking")} {formatExactTokens(latestReason)}
                      </span>
                      <span className="usage-legend-item">
                        <i className="usage-dot is-text" />
                        {t("usage.content")} {formatExactTokens(latestTextOut)}
                      </span>
                    </>
                  ) : (
                    <span className="usage-legend-item">
                      <i className="usage-dot is-text" />
                      {t("usage.outputTokens")} {formatExactTokens(latestOut)}
                    </span>
                  )
                ) : (
                  <span className="usage-legend-item usage-muted">
                    {t("usage.providerMaskedTokens")}
                  </span>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Turn Total Summary */}
      {!isSessionOnly && usage && hasTokenCounts && (
        <div className="usage-block">
          <div className="usage-row-head">
            <span className="usage-row-label">
              {t("usage.turnTotal", {
                steps: usage.calls,
                sec: (durMs / 1000).toFixed(1),
              })}
            </span>
            <span className="usage-row-val">
              {t("usage.outputShort")} <strong>{formatExactTokens(turnOut)}</strong>
              {turnCost > 0 ? (
                <span className="usage-muted"> · ${turnCost.toFixed(4)}</span>
              ) : null}
            </span>
          </div>
          <div className="usage-bar">
            {turnTotalIn > 0 ? (
              <>
                <span
                  className="usage-bar-seg is-new"
                  style={{
                    width: `${Math.max(pct(turnIn + turnCw, turnTotalIn), turnIn + turnCw > 0 ? 2 : 0)}%`,
                  }}
                />
                <span
                  className="usage-bar-seg is-cache-green"
                  style={{ width: `${pct(turnCr, turnTotalIn)}%` }}
                />
              </>
            ) : (
              <span className="usage-bar-seg is-text" style={{ width: "100%" }} />
            )}
          </div>
          <div className="usage-legend-row">
            <div className="usage-legend-left">
              <span className="usage-legend-item">
                <i className="usage-dot is-new" />
                {t("usage.newInput")} {formatCompactTokens(turnIn + turnCw)}
              </span>
              <span className="usage-legend-item">
                <i className="usage-dot is-cache-green" />
                {t("usage.cacheRead")} {formatCompactTokens(turnCr)}
                {turnCachePct !== null ? ` (${formatPct(turnCachePct)})` : ""}
              </span>
              {turnReason > 0 && (
                <span className="usage-legend-item">
                  <i className="usage-dot is-think" />
                  {t("usage.thinking")} {formatCompactTokens(turnReason)} / {t("usage.response")}{" "}
                  {formatCompactTokens(turnTextOut)}
                </span>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Session Cumulative Section */}
      {sess && (sessTotalIn > 0 || sessOut > 0 || sessCredits > 0 || sessCost > 0) && (
        <div className="usage-session-section">
          <div className="usage-session-head">
            <span className="usage-session-title">{t("usage.sessionCumulative")}</span>
            <span className="usage-tag is-subtle">
              {t("usage.sessionTurnsCalls", { turns: sess.turns, calls: sess.calls })}
            </span>
          </div>

          {sessTotalIn > 0 && (
            <div className="usage-block">
              <div className="usage-row-head">
                <span className="usage-row-label">{t("usage.cumInput")}</span>
                <span className="usage-row-val">
                  {t("usage.totalPrefix")} <strong>{formatCompactTokens(sessTotalIn)}</strong>
                  {sessCachePct !== null ? (
                    <span className="usage-muted">
                      {" "}
                      · {t("usage.hitRate")} {formatPct(sessCachePct)}
                    </span>
                  ) : null}
                </span>
              </div>
              <div className="usage-bar">
                <span
                  className="usage-bar-seg is-new-muted"
                  style={{
                    width: `${Math.max(pct(sessIn + sessCw, sessTotalIn), sessIn + sessCw > 0 ? 1.5 : 0)}%`,
                  }}
                />
                <span
                  className="usage-bar-seg is-cache-green"
                  style={{ width: `${pct(sessCr, sessTotalIn)}%` }}
                />
              </div>
              <div className="usage-legend-row">
                <div className="usage-legend-left">
                  <span className="usage-legend-item">
                    <i className="usage-dot is-new-muted" />
                    {t("usage.newInput")} {formatCompactTokens(sessIn + sessCw)}
                  </span>
                  <span className="usage-legend-item">
                    <i className="usage-dot is-cache-green" />
                    {t("usage.cacheRead")} {formatCompactTokens(sessCr)}
                  </span>
                </div>
              </div>
            </div>
          )}

          {sessOut > 0 && (
            <div className="usage-block">
              <div className="usage-row-head">
                <span className="usage-row-label">{t("usage.cumOutput")}</span>
                <span className="usage-row-val">
                  {t("usage.totalShort")} <strong>{formatCompactTokens(sessOut)}</strong>
                  {sessCost > 0 ? (
                    <span className="usage-muted"> · ${sessCost.toFixed(3)}</span>
                  ) : null}
                </span>
              </div>
              <div className="usage-bar">
                {sessReason > 0 ? (
                  <>
                    <span
                      className="usage-bar-seg is-think"
                      style={{ width: `${Math.max(2, pct(sessReason, sessOut))}%` }}
                    />
                    <span
                      className="usage-bar-seg is-text"
                      style={{ width: `${pct(sessTextOut, sessOut)}%` }}
                    />
                  </>
                ) : (
                  <span className="usage-bar-seg is-text" style={{ width: "100%" }} />
                )}
              </div>
              <div className="usage-legend-row">
                <div className="usage-legend-left">
                  {sessReason > 0 ? (
                    <>
                      <span className="usage-legend-item">
                        <i className="usage-dot is-think" />
                        {t("usage.thinkingChain")} {formatCompactTokens(sessReason)}
                      </span>
                      <span className="usage-legend-item">
                        <i className="usage-dot is-text" />
                        {t("usage.contentAndTools")} {formatCompactTokens(sessTextOut)}
                      </span>
                    </>
                  ) : (
                    <span className="usage-legend-item">
                      <i className="usage-dot is-text" />
                      {t("usage.outputTokens")} {formatCompactTokens(sessOut)}
                    </span>
                  )}
                </div>
              </div>
            </div>
          )}

          {sessTotalIn === 0 && sessCredits > 0 && (
            <div className="usage-row-head" style={{ marginTop: 4 }}>
              <span className="usage-row-label">{t("usage.cumCredits")}</span>
              <span className="usage-row-val">
                <strong>{sessCredits.toFixed(3)} cr</strong>
              </span>
            </div>
          )}
        </div>
      )}
    </div>
  );
};

interface UsageMetaPillProps {
  usage: TurnUsage;
}

/**
 * Compact clickable badge placed right next to an agent message's duration in `.msg-meta`.
 * Clicking opens a viewport-clamped floating Telemetry Popover (`UsageTelemetryCard`).
 */
export const UsageMetaPill: React.FC<UsageMetaPillProps> = ({ usage }) => {
  const { t } = useTranslation("chat");
  const [open, setOpen] = useState(false);
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{ top: number; left: number; ready: boolean }>({
    top: 0,
    left: 0,
    ready: false,
  });

  const latestCtx =
    usage.latest_input_tokens + usage.latest_cache_read_tokens + usage.latest_cache_write_tokens;
  const turnNew = usage.input_tokens + usage.cache_write_tokens;
  const turnTotalIn = turnNew + usage.cache_read_tokens;
  const turnCachePct = turnTotalIn > 0 ? pct(usage.cache_read_tokens, turnTotalIn) : null;
  const isColdHeavy = turnNew >= 40_000 && (turnCachePct === null || turnCachePct < 45);

  const label =
    turnTotalIn > 0
      ? t("usage.pillTokens", {
          ctx: formatCompactTokens(latestCtx || turnTotalIn),
          cache: Math.round(turnCachePct ?? 0),
        })
      : usage.credits && usage.credits > 0
        ? t("usage.pillCredits", {
            pct:
              usage.context_usage_ratio != null
                ? `${Math.round(usage.context_usage_ratio * 100)}%`
                : "—",
            credits: usage.credits.toFixed(2),
          })
        : usage.context_usage_ratio != null
          ? `${Math.round(usage.context_usage_ratio * 100)}%`
          : null;

  useLayoutEffect(() => {
    if (!open || !btnRef.current) return;
    const updatePosition = () => {
      if (!btnRef.current) return;
      const rect = btnRef.current.getBoundingClientRect();
      const popW = popRef.current?.offsetWidth || 416;
      const popH = popRef.current?.offsetHeight || 360;
      const margin = 10;
      let left = rect.left;
      if (left + popW > window.innerWidth - margin) {
        left = Math.max(margin, window.innerWidth - popW - margin);
      }
      let top = rect.bottom + 6;
      if (top + popH > window.innerHeight - margin) {
        top = Math.max(margin, rect.top - popH - 6);
      }
      setPos({ top, left, ready: true });
    };
    updatePosition();
    const raf = requestAnimationFrame(updatePosition);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node | null;
      if (
        target &&
        !btnRef.current?.contains(target) &&
        !popRef.current?.contains(target)
      ) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  if (!label) return null;

  return (
    <>
      <button
        ref={btnRef}
        type="button"
        className={`usage-meta-pill ${isColdHeavy ? "is-warn" : ""} ${open ? "is-open" : ""}`}
        title={t("usage.pillTip")}
        aria-expanded={open}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
      >
        <span className="usage-pill-bolt" aria-hidden="true">
          ⚡
        </span>
        <span>{label}</span>
      </button>
      {open &&
        createPortal(
          <div
            ref={popRef}
            className={`usage-popover ${pos.ready ? "is-ready" : ""}`}
            style={{ top: pos.top, left: pos.left }}
            onClick={(e) => e.stopPropagation()}
          >
            <UsageTelemetryCard usage={usage} />
          </div>,
          document.body,
        )}
    </>
  );
};
