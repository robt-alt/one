import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type {
  DocDiffLine,
  DocRevisionSummary,
  DocStructuredDiff,
} from "@/shared/types/domain";
import { Select } from "@/shared/ui/Select";
import { formatFullDateTime } from "@/shared/utils/formatters";

export interface DocDiffPanelProps {
  docId: number;
  currentVersion: number;
  /** Optional baseline version to pre-select (e.g. `promoted_version` when pending sync). */
  defaultFromVersion?: number | null;
  /** Optional synced version highlighted in the version dropdown. */
  promotedVersion?: number | null;
  listRevisions: () => Promise<DocRevisionSummary[]>;
  loadDiff: (fromVersion: number, toVersion: number) => Promise<DocStructuredDiff>;
  onClose: () => void;
  compact?: boolean;
}

interface InlineSpanHighlight {
  prefix: string;
  changed: string;
  suffix: string;
}

/**
 * Compute lightweight common-prefix/suffix slices so paired single-line edits highlight the exact
 * modified phrase inside long prose paragraphs (similar to GitHub refined word diffs).
 */
function computeInlinePairDiff(
  oldText: string,
  newText: string
): { oldSpan: InlineSpanHighlight; newSpan: InlineSpanHighlight } | null {
  if (!oldText || !newText || oldText === newText) return null;
  const oldChars = Array.from(oldText);
  const newChars = Array.from(newText);

  let prefixLen = 0;
  const minLen = Math.min(oldChars.length, newChars.length);
  while (prefixLen < minLen && oldChars[prefixLen] === newChars[prefixLen]) {
    prefixLen += 1;
  }

  let suffixLen = 0;
  const maxSuffix = minLen - prefixLen;
  while (
    suffixLen < maxSuffix &&
    oldChars[oldChars.length - 1 - suffixLen] === newChars[newChars.length - 1 - suffixLen]
  ) {
    suffixLen += 1;
  }

  // Skip inline highlight when virtually nothing is shared (whole-line rewrite).
  if (prefixLen + suffixLen === 0) return null;
  const sharedRatio = (prefixLen + suffixLen) / Math.max(oldChars.length, newChars.length);
  if (sharedRatio < 0.18) return null;

  return {
    oldSpan: {
      prefix: oldChars.slice(0, prefixLen).join(""),
      changed: oldChars.slice(prefixLen, oldChars.length - suffixLen).join(""),
      suffix: suffixLen > 0 ? oldChars.slice(oldChars.length - suffixLen).join("") : "",
    },
    newSpan: {
      prefix: newChars.slice(0, prefixLen).join(""),
      changed: newChars.slice(prefixLen, newChars.length - suffixLen).join(""),
      suffix: suffixLen > 0 ? newChars.slice(newChars.length - suffixLen).join("") : "",
    },
  };
}

/**
 * Pair contiguous equal-length `del` + `add` line runs inside a hunk so each modified line gets
 * crisp intra-line phrase highlighting.
 */
function buildInlineHighlights(lines: DocDiffLine[]): Map<number, InlineSpanHighlight> {
  const map = new Map<number, InlineSpanHighlight>();
  let i = 0;
  while (i < lines.length) {
    if (lines[i].kind !== "del") {
      i += 1;
      continue;
    }
    const delStart = i;
    while (i < lines.length && lines[i].kind === "del") i += 1;
    const delCount = i - delStart;

    const addStart = i;
    while (i < lines.length && lines[i].kind === "add") i += 1;
    const addCount = i - addStart;

    if (delCount > 0 && delCount === addCount) {
      for (let k = 0; k < delCount; k += 1) {
        const pair = computeInlinePairDiff(lines[delStart + k].text, lines[addStart + k].text);
        if (pair) {
          map.set(delStart + k, pair.oldSpan);
          map.set(addStart + k, pair.newSpan);
        }
      }
    }
  }
  return map;
}

/**
 * Reusable document version diff inspector shared across Room Docs and Project Space Docs.
 */
export const DocDiffPanel: React.FC<DocDiffPanelProps> = ({
  docId,
  currentVersion,
  defaultFromVersion,
  promotedVersion,
  listRevisions,
  loadDiff,
  onClose,
  compact = false,
}) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const [revisions, setRevisions] = useState<DocRevisionSummary[]>([]);
  const [loadingRevs, setLoadingRevs] = useState(true);
  const [fromVer, setFromVer] = useState<number | null>(null);
  const [toVer, setToVer] = useState<number | null>(null);
  const [diff, setDiff] = useState<DocStructuredDiff | null>(null);
  const [loadingDiff, setLoadingDiff] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showFallbackText, setShowFallbackText] = useState(false);

  // Load version list whenever docId or currentVersion changes.
  useEffect(() => {
    let cancelled = false;
    setLoadingRevs(true);
    setError(null);
    setDiff(null);
    setShowFallbackText(false);

    void listRevisions()
      .then((list) => {
        if (cancelled) return;
        const sorted = [...list].sort((a, b) => b.version - a.version);
        setRevisions(sorted);
        if (sorted.length < 2) {
          setFromVer(null);
          setToVer(sorted[0]?.version ?? null);
          return;
        }
        const targetTo =
          sorted.find((r) => r.version === currentVersion)?.version ?? sorted[0].version;
        const preferredFrom =
          defaultFromVersion && defaultFromVersion < targetTo
            ? sorted.find((r) => r.version === defaultFromVersion)?.version
            : undefined;
        const fallbackFrom =
          sorted.find((r) => r.version < targetTo)?.version ?? sorted[sorted.length - 1].version;
        setToVer(targetTo);
        setFromVer(preferredFrom ?? fallbackFrom);
      })
      .catch((e: unknown) => {
        if (!cancelled) {
          setError((e as Error)?.message || t("chat:roomDocs.diff.loadFailed"));
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingRevs(false);
      });

    return () => {
      cancelled = true;
    };
  }, [docId, currentVersion, defaultFromVersion, listRevisions, t]);

  // Compute structured diff whenever selected pair changes.
  useEffect(() => {
    if (fromVer === null || toVer === null) return;
    let cancelled = false;
    setLoadingDiff(true);
    setError(null);
    setShowFallbackText(false);

    void loadDiff(fromVer, toVer)
      .then((res) => {
        if (!cancelled) setDiff(res);
      })
      .catch((e: unknown) => {
        if (!cancelled) {
          setError((e as Error)?.message || t("chat:roomDocs.diff.loadFailed"));
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingDiff(false);
      });

    return () => {
      cancelled = true;
    };
  }, [docId, fromVer, toVer, loadDiff, t]);

  const versionOptions = useMemo(
    () =>
      revisions.map((r) => {
        const tags: string[] = [];
        if (r.version === currentVersion) {
          tags.push(t("chat:roomDocs.diff.latestTag"));
        }
        if (promotedVersion && promotedVersion > 0 && r.version === promotedVersion) {
          tags.push(t("chat:roomDocs.diff.syncedTag"));
        }
        const tagPart = tags.length > 0 ? ` · ${tags.join("/")}` : "";
        const authorPart = r.author_name ? ` · ${r.author_name}` : "";
        return {
          value: String(r.version),
          label: `v${r.version}${tagPart}${authorPart}`,
        };
      }),
    [revisions, currentVersion, promotedVersion, t]
  );

  const metaFieldLabel = (field: string): string => {
    if (field === "title") return t("chat:roomDocs.diff.fieldTitle");
    if (field === "category") return t("chat:roomDocs.diff.fieldCategory");
    if (field === "summary") return t("chat:roomDocs.diff.fieldSummary");
    return field;
  };

  return (
    <div className={`doc-diff-panel ${compact ? "is-compact" : ""}`}>
      <div className="doc-diff-toolbar">
        <div className="doc-diff-selectors">
          {revisions.length >= 2 && fromVer !== null && toVer !== null ? (
            <>
              <div className="doc-diff-select-wrap">
                <Select
                  value={String(fromVer)}
                  onChange={(v) => setFromVer(Number(v))}
                  options={versionOptions}
                />
              </div>
              <span className="doc-diff-arrow" aria-hidden="true">
                →
              </span>
              <div className="doc-diff-select-wrap">
                <Select
                  value={String(toVer)}
                  onChange={(v) => setToVer(Number(v))}
                  options={versionOptions}
                />
              </div>
            </>
          ) : (
            <span className="doc-diff-single-label">
              {t("chat:roomDocs.diff.title")}
            </span>
          )}
        </div>

        <div className="doc-diff-toolbar-right">
          {diff && diff.status === "diff" && (
            <div className="doc-diff-stats">
              <span className="doc-diff-stat is-add">+{diff.added_lines}</span>
              <span className="doc-diff-stat is-del">-{diff.removed_lines}</span>
            </div>
          )}
          <button type="button" className="btn btn-sm" onClick={onClose}>
            {t("chat:roomDocs.diff.backToBody")}
          </button>
        </div>
      </div>

      {diff && (diff.from_created_at > 0 || diff.to_created_at > 0) && (
        <div className="doc-diff-submeta">
          <span>
            v{diff.from_version}
            {diff.from_author ? ` · ${diff.from_author}` : ""}
            {diff.from_created_at > 0 ? ` (${formatFullDateTime(diff.from_created_at)})` : ""}
          </span>
          <span aria-hidden="true">→</span>
          <span>
            v{diff.to_version}
            {diff.to_author ? ` · ${diff.to_author}` : ""}
            {diff.to_created_at > 0 ? ` (${formatFullDateTime(diff.to_created_at)})` : ""}
          </span>
        </div>
      )}

      {loadingRevs || loadingDiff ? (
        <div className="doc-diff-empty">{t("common:status.loading")}</div>
      ) : error ? (
        <div className="doc-diff-empty is-error">{error}</div>
      ) : revisions.length < 2 ? (
        <div className="doc-diff-empty">{t("chat:roomDocs.diff.noHistory")}</div>
      ) : !diff ? null : (
        <div className="doc-diff-body">
          {diff.meta_changes.length > 0 && (
            <div className="doc-diff-meta-box">
              <div className="doc-diff-meta-title">{t("chat:roomDocs.diff.metaChangesTitle")}</div>
              {diff.meta_changes.map((chg) => (
                <div key={chg.field} className="doc-diff-meta-row">
                  <span className="doc-diff-meta-field">{metaFieldLabel(chg.field)}</span>
                  <div className="doc-diff-meta-values">
                    {chg.old_value && (
                      <div className="doc-diff-meta-val is-del">- {chg.old_value}</div>
                    )}
                    {chg.new_value && (
                      <div className="doc-diff-meta-val is-add">+ {chg.new_value}</div>
                    )}
                  </div>
                </div>
              ))}
            </div>
          )}

          {diff.status === "unchanged" ? (
            <div className="doc-diff-empty">{t("chat:roomDocs.diff.noContentChange")}</div>
          ) : diff.status === "too_large" ? (
            <div className="doc-diff-too-large">
              <p>{t("chat:roomDocs.diff.tooLargeNotice")}</p>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setShowFallbackText((v) => !v)}
              >
                {showFallbackText
                  ? t("chat:roomDocs.diff.hideFallback")
                  : t("chat:roomDocs.diff.showFallback")}
              </button>
              {showFallbackText && (
                <div className="doc-diff-fallback-split">
                  <div className="doc-diff-fallback-pane">
                    <div className="doc-diff-fallback-head">v{diff.from_version}</div>
                    <pre>{diff.fallback_old_content || ""}</pre>
                  </div>
                  <div className="doc-diff-fallback-pane">
                    <div className="doc-diff-fallback-head">v{diff.to_version}</div>
                    <pre>{diff.fallback_new_content || ""}</pre>
                  </div>
                </div>
              )}
            </div>
          ) : (
            <div className="doc-diff-hunks">
              {diff.hunks.map((hunk, hIdx) => {
                const inlineMap = buildInlineHighlights(hunk.lines);
                return (
                  <div key={`${hunk.old_start}-${hunk.new_start}-${hIdx}`} className="doc-diff-hunk">
                    <div className="doc-diff-hunk-head">
                      <span className="doc-diff-hunk-range">
                        @@ -{hunk.old_start},{hunk.old_count} +{hunk.new_start},{hunk.new_count} @@
                      </span>
                      {hunk.heading && (
                        <span className="doc-diff-hunk-heading">{hunk.heading}</span>
                      )}
                    </div>
                    <div className="doc-diff-lines">
                      {hunk.lines.map((line, lIdx) => {
                        const kindCls =
                          line.kind === "add"
                            ? "is-add"
                            : line.kind === "del"
                              ? "is-del"
                              : "is-ctx";
                        const marker =
                          line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
                        const inline = inlineMap.get(lIdx);
                        return (
                          <div key={lIdx} className={`doc-diff-line ${kindCls}`}>
                            <span className="doc-diff-ln">{line.old_line ?? ""}</span>
                            <span className="doc-diff-ln">{line.new_line ?? ""}</span>
                            <span className="doc-diff-marker">{marker}</span>
                            <span className="doc-diff-text">
                              {inline ? (
                                <>
                                  {inline.prefix}
                                  {inline.changed && (
                                    <mark
                                      className={
                                        line.kind === "add"
                                          ? "doc-diff-mark-add"
                                          : "doc-diff-mark-del"
                                      }
                                    >
                                      {inline.changed}
                                    </mark>
                                  )}
                                  {inline.suffix}
                                </>
                              ) : (
                                line.text || "\u00a0"
                              )}
                            </span>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
};
