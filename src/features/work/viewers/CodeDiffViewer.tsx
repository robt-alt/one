import { useMemo } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { ArtifactViewerProps } from "@/features/work/viewers/types";
import {
  escapeHtml,
  highlightSingleLineHtml,
  resolveGrammarFromPath,
} from "@/shared/utils/syntaxHighlight";

interface ParsedDiffLine {
  raw: string;
  kind: "meta" | "hunk" | "add" | "del" | "ctx";
  newLineNum: number | null;
}

function parseUnifiedDiff(diffText: string): ParsedDiffLine[] {
  const lines = diffText.split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  const out: ParsedDiffLine[] = [];
  let curNew: number | null = null;

  for (const raw of lines) {
    if (raw.startsWith("@@")) {
      const m = raw.match(/\+(\d+)/);
      curNew = m ? Number(m[1]) - 1 : null;
      out.push({ raw, kind: "hunk", newLineNum: null });
    } else if (
      raw.startsWith("diff --git") ||
      raw.startsWith("index ") ||
      raw.startsWith("--- ") ||
      raw.startsWith("+++ ") ||
      raw.startsWith("\\ ")
    ) {
      out.push({ raw, kind: "meta", newLineNum: null });
    } else if (raw.startsWith("+")) {
      if (curNew !== null) curNew += 1;
      out.push({ raw, kind: "add", newLineNum: curNew });
    } else if (raw.startsWith("-")) {
      out.push({ raw, kind: "del", newLineNum: null });
    } else {
      if (curNew !== null) curNew += 1;
      out.push({ raw, kind: "ctx", newLineNum: curNew });
    }
  }
  return out;
}

export const CodeDiffViewer: React.FC<ArtifactViewerProps> = ({ preview, onAnnotate }) => {
  const { t } = useTranslation("work");
  const grammar = useMemo(
    () => resolveGrammarFromPath(preview.relative_path),
    [preview.relative_path]
  );
  const lines = useMemo(() => parseUnifiedDiff(preview.diff_text || ""), [preview.diff_text]);

  return (
    <div className="wk-diff-wrap">
      {onAnnotate && (
        <div className="wk-viewer-hint">{t("detail.annotateLineTip")}</div>
      )}
      <div className="wk-diff-scroll hljs">
        {lines.map((line, idx) => {
          const clickable = Boolean(onAnnotate && line.kind !== "meta" && line.kind !== "hunk");
          const isCodeLine = line.kind === "add" || line.kind === "del" || line.kind === "ctx";
          const codeHtml = isCodeLine && line.raw.length > 0
            ? `${escapeHtml(line.raw[0])}${highlightSingleLineHtml(line.raw.slice(1), grammar)}`
            : escapeHtml(line.raw || " ");
          return (
            <div
              key={idx}
              className={`wk-diff-line is-${line.kind} ${clickable ? "is-clickable" : ""}`}
              onClick={
                clickable
                  ? () => {
                      const loc = line.newLineNum
                        ? `${preview.relative_path}:${line.newLineNum}`
                        : preview.relative_path;
                      const snippet = line.raw.slice(1).trim().slice(0, 90);
                      onAnnotate?.(`[${loc}] \`${snippet}\` -> `);
                    }
                  : undefined
              }
            >
              <span className="wk-diff-ln">{line.newLineNum ?? ""}</span>
              <span
                className="wk-diff-code"
                dangerouslySetInnerHTML={{ __html: codeHtml }}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
};
