import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import {
  formatCompactChars,
  formatCompactDuration,
  formatCompactTokens,
  formatExactTokens,
  formatLatencySec,
  formatPct,
  formatTps,
  formatWindowTokens,
  type ObsUnitTelemetry,
} from "@/features/work/obsTelemetry";

interface ObsTelemetryPanelProps {
  telemetry: ObsUnitTelemetry;
  stepsCount: number;
  onJumpToIO: () => void;
}

/**
 * Compact 4-KPI Observability Telemetry Strip + Expandable Token/Cache/Context Breakdown
 * inside the L2 Trace Inspector.
 */
export const ObsTelemetryPanel: React.FC<ObsTelemetryPanelProps> = ({
  telemetry,
  stepsCount,
  onJumpToIO,
}) => {
  const { t } = useTranslation("work");
  const [expanded, setExpanded] = useState(false);

  const cacheTone =
    telemetry.cacheHitPct === null
      ? ""
      : telemetry.cacheHitPct >= 70
        ? "is-good"
        : telemetry.cacheHitPct >= 35
          ? "is-warn"
          : "is-muted";

  const ctxTone =
    telemetry.contextPct === null
      ? ""
      : telemetry.contextPct >= 85
        ? "is-bad"
        : telemetry.contextPct >= 65
          ? "is-warn"
          : "is-primary";

  const durDisplay = formatCompactDuration(telemetry.durationMs) || "—";
  const tpsText = formatTps(telemetry.tps);
  const durSub = tpsText
    ? tpsText
    : telemetry.ttftMs
      ? `TTFT ${formatLatencySec(telemetry.ttftMs)}`
      : telemetry.calls > 0
        ? t("obs.telemetryCallsSub", { count: telemetry.calls })
        : stepsCount > 0
          ? t("obs.stepsTelemetry", { count: stepsCount })
          : t("obs.telemetryWallClock");

  const tokenVal = telemetry.hasTokenCounts
    ? formatCompactTokens(telemetry.totalTokens)
    : telemetry.credits > 0
      ? `${telemetry.credits.toFixed(2)} cr`
      : telemetry.costUsd > 0
        ? `$${telemetry.costUsd.toFixed(3)}`
        : "—";

  const tokenSub = telemetry.hasTokenCounts
    ? `${t("obs.ioInShort")} ${formatCompactTokens(telemetry.totalInputTokens)} · ${t("obs.ioOutShort")} ${formatCompactTokens(telemetry.outputTokens)}`
    : telemetry.contextPct !== null
      ? `${t("obs.telemetryContextShort")} ${telemetry.contextPct}%`
      : t("obs.telemetryNoTokenData");

  const cacheVal =
    telemetry.cacheHitPct !== null
      ? formatPct(telemetry.cacheHitPct)
      : telemetry.contextPct !== null
        ? `${telemetry.contextPct}%`
        : "—";

  const cacheLabel =
    telemetry.cacheHitPct !== null
      ? t("obs.kpiCacheHit")
      : telemetry.contextPct !== null
        ? t("obs.kpiContext")
        : t("obs.kpiCacheHit");

  const cacheSub =
    telemetry.cacheHitPct !== null
      ? `${t("obs.telemetryCacheReadShort")} ${formatCompactTokens(telemetry.cacheReadTokens)}`
      : telemetry.contextWindow
        ? `${t("obs.telemetryWindowShort")} ${formatWindowTokens(telemetry.contextWindow)}`
        : t("obs.telemetryNoCache");

  const ioVal = telemetry.hasTokenCounts
    ? `${formatCompactTokens(telemetry.totalInputTokens)} / ${formatCompactTokens(telemetry.outputTokens)}`
    : `${formatCompactChars(telemetry.inputChars)} / ${formatCompactChars(telemetry.outputChars)}`;

  const ioSub = telemetry.hasTokenCounts
    ? telemetry.costUsd > 0
      ? `$${telemetry.costUsd.toFixed(4)}`
      : telemetry.credits > 0
        ? `${telemetry.credits.toFixed(2)} cr`
        : telemetry.tps !== null
          ? `${telemetry.tps.toFixed(1)} t/s`
          : t("obs.telemetryInspectIoLink")
    : t("obs.telemetryCharsSub");

  const inDenom = Math.max(1, telemetry.totalInputTokens);
  const inCachePctBar = (telemetry.cacheReadTokens / inDenom) * 100;
  const inNewPctBar = (telemetry.newInputTokens / inDenom) * 100;

  const outDenom = Math.max(1, telemetry.outputTokens);
  const outThinkPctBar = (telemetry.reasoningTokens / outDenom) * 100;
  const outTextPctBar = (telemetry.textOutputTokens / outDenom) * 100;

  const canExpand =
    telemetry.hasAnyUsage ||
    telemetry.durationMs > 0 ||
    telemetry.model.length > 0;

  return (
    <div className="obs-telemetry-card">
      <div className="obs-telemetry-grid">
        <div className="obs-kpi-cell">
          <span className="obs-kpi-label">{t("obs.kpiDuration")}</span>
          <span className="obs-kpi-val">{durDisplay}</span>
          <span className="obs-kpi-sub" title={durSub}>
            {durSub}
          </span>
        </div>

        <div className="obs-kpi-cell">
          <span className="obs-kpi-label">
            {telemetry.hasTokenCounts ? t("obs.kpiTokens") : t("obs.kpiUsage")}
          </span>
          <span className="obs-kpi-val">{tokenVal}</span>
          <span className="obs-kpi-sub" title={tokenSub}>
            {tokenSub}
          </span>
        </div>

        <div className="obs-kpi-cell">
          <span className="obs-kpi-label">{cacheLabel}</span>
          <span
            className={`obs-kpi-val ${
              telemetry.cacheHitPct !== null ? cacheTone : ctxTone
            }`}
          >
            {cacheVal}
          </span>
          <span className="obs-kpi-sub" title={cacheSub}>
            {cacheSub}
          </span>
        </div>

        <button
          type="button"
          className="obs-kpi-cell is-clickable"
          onClick={onJumpToIO}
          title={t("obs.telemetryInspectIoTip")}
        >
          <span className="obs-kpi-label">{t("obs.kpiIO")}</span>
          <span className="obs-kpi-val is-io">{ioVal}</span>
          <span className="obs-kpi-sub is-link">{ioSub}</span>
        </button>
      </div>

      {/* Crisp inline mono telemetry line: In 1.30M · Out 6.1k · Cache 98.9% · 190 tok/s */}
      {telemetry.hasTokenCounts && (
        <div className="obs-telemetry-mono-line">
          <span>
            In <strong>{formatCompactTokens(telemetry.totalInputTokens)}</strong>
          </span>
          <span className="obs-mono-sep">·</span>
          <span>
            Out <strong>{formatCompactTokens(telemetry.outputTokens)}</strong>
          </span>
          {telemetry.cacheHitPct !== null && (
            <>
              <span className="obs-mono-sep">·</span>
              <span className={`obs-mono-cache ${cacheTone}`}>
                Cache <strong>{formatPct(telemetry.cacheHitPct)}</strong>
              </span>
            </>
          )}
          {tpsText && (
            <>
              <span className="obs-mono-sep">·</span>
              <span>
                <strong>{tpsText}</strong>
              </span>
            </>
          )}
        </div>
      )}

      {/* Thin 3px cache-hit visual ratio bar right under KPI row when token input exists */}
      {telemetry.totalInputTokens > 0 && (
        <div
          className="obs-telemetry-mini-bar"
          title={`${t("obs.telemetryCacheReadShort")} ${formatExactTokens(telemetry.cacheReadTokens)} / ${t("obs.telemetryNewInShort")} ${formatExactTokens(telemetry.newInputTokens)}`}
        >
          <span
            className="obs-tbar-seg is-new"
            style={{ width: `${Math.max(inNewPctBar, telemetry.newInputTokens > 0 ? 2 : 0)}%` }}
          />
          <span
            className="obs-tbar-seg is-cache"
            style={{ width: `${inCachePctBar}%` }}
          />
        </div>
      )}

      {canExpand && (
        <div className="obs-telemetry-foot">
          <div className="obs-telemetry-meta-pills">
            {telemetry.model && <span className="obs-cli-pill">{telemetry.model}</span>}
            {telemetry.contextPct !== null && (
              <span className={`obs-tmeta-tag ${ctxTone}`}>
                {t("obs.telemetryContextShort")} {telemetry.contextPct}%
                {telemetry.contextWindow
                  ? ` / ${formatWindowTokens(telemetry.contextWindow)}`
                  : ""}
              </span>
            )}
            {telemetry.costUsd > 0 && (
              <span className="obs-tmeta-tag">${telemetry.costUsd.toFixed(4)}</span>
            )}
            {telemetry.credits > 0 && (
              <span className="obs-tmeta-tag">{telemetry.credits.toFixed(2)} cr</span>
            )}
          </div>
          <button
            type="button"
            className="obs-switcher-link"
            onClick={() => setExpanded((v) => !v)}
          >
            {expanded ? t("obs.collapseBreakdownBtn") : t("obs.expandBreakdownBtn")}
          </button>
        </div>
      )}

      {expanded && (
        <div className="obs-telemetry-breakdown">
          {/* Input & Cache breakdown */}
          {telemetry.totalInputTokens > 0 && (
            <div className="obs-tbreak-block">
              <div className="obs-tbreak-head">
                <span>{t("obs.breakdownInputTitle")}</span>
                <strong>{formatExactTokens(telemetry.totalInputTokens)} tok</strong>
              </div>
              <div className="obs-tbreak-bar">
                <span
                  className="obs-tbar-seg is-new"
                  style={{ width: `${Math.max(inNewPctBar, telemetry.newInputTokens > 0 ? 2 : 0)}%` }}
                />
                <span
                  className="obs-tbar-seg is-cache"
                  style={{ width: `${inCachePctBar}%` }}
                />
              </div>
              <div className="obs-tbreak-legend">
                <span>
                  <i className="obs-tdot is-new" />
                  {t("obs.telemetryNewInShort")} {formatExactTokens(telemetry.uncachedInputTokens)}
                </span>
                {telemetry.cacheWriteTokens > 0 && (
                  <span>
                    <i className="obs-tdot is-cwrite" />
                    {t("obs.telemetryCacheWriteShort")}{" "}
                    {formatExactTokens(telemetry.cacheWriteTokens)}
                  </span>
                )}
                <span>
                  <i className="obs-tdot is-cache" />
                  {t("obs.telemetryCacheReadShort")} {formatExactTokens(telemetry.cacheReadTokens)}{" "}
                  ({formatPct(telemetry.cacheHitPct)})
                </span>
              </div>
            </div>
          )}

          {/* Output & Thinking breakdown */}
          {telemetry.outputTokens > 0 && (
            <div className="obs-tbreak-block">
              <div className="obs-tbreak-head">
                <span>{t("obs.breakdownOutputTitle")}</span>
                <strong>
                  {formatExactTokens(telemetry.outputTokens)} tok
                  {telemetry.tps !== null ? ` · ${telemetry.tps.toFixed(1)} t/s` : ""}
                </strong>
              </div>
              <div className="obs-tbreak-bar">
                {telemetry.reasoningTokens > 0 && (
                  <span
                    className="obs-tbar-seg is-think"
                    style={{ width: `${Math.max(2, outThinkPctBar)}%` }}
                  />
                )}
                <span
                  className="obs-tbar-seg is-out"
                  style={{ width: `${Math.max(2, outTextPctBar)}%` }}
                />
              </div>
              <div className="obs-tbreak-legend">
                {telemetry.reasoningTokens > 0 && (
                  <span>
                    <i className="obs-tdot is-think" />
                    {t("obs.telemetryThinkingShort")} {formatExactTokens(telemetry.reasoningTokens)}
                  </span>
                )}
                <span>
                  <i className="obs-tdot is-out" />
                  {t("obs.telemetryTextOutShort")} {formatExactTokens(telemetry.textOutputTokens)}
                </span>
              </div>
            </div>
          )}

          {/* Context window bar */}
          {(telemetry.contextPct !== null || telemetry.latestContextTokens > 0) && (
            <div className="obs-tbreak-block">
              <div className="obs-tbreak-head">
                <span>{t("obs.breakdownContextTitle")}</span>
                <strong>
                  {telemetry.latestContextTokens > 0
                    ? formatExactTokens(telemetry.latestContextTokens)
                    : `${telemetry.contextPct}%`}
                  {telemetry.contextWindow
                    ? ` / ${formatWindowTokens(telemetry.contextWindow)}`
                    : ""}
                </strong>
              </div>
              <div className="obs-tbreak-bar">
                <span
                  className="obs-tbar-seg is-ctx"
                  style={{ width: `${Math.min(100, Math.max(2, telemetry.contextPct ?? 0))}%` }}
                />
              </div>
            </div>
          )}

          {/* Provider masked tokens note (e.g. Qoder credits-only runs) */}
          {!telemetry.hasTokenCounts && telemetry.credits > 0 && (
            <div className="obs-tbreak-note">{t("obs.providerMaskedNote")}</div>
          )}
        </div>
      )}
    </div>
  );
};
