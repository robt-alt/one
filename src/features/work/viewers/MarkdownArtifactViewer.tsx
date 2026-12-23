import { useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { CodeDiffViewer } from "@/features/work/viewers/CodeDiffViewer";
import type { ArtifactViewerProps } from "@/features/work/viewers/types";
import { MarkdownView } from "@/shared/ui/MarkdownView";

export const MarkdownArtifactViewer: React.FC<ArtifactViewerProps> = ({
  preview,
  baseCwd,
  onAnnotate,
}) => {
  const { t } = useTranslation("work");
  const [mode, setMode] = useState<"rendered" | "diff">(
    preview.text_content ? "rendered" : "diff"
  );

  return (
    <div className="wk-md-viewer">
      <div className="wk-viewer-bar">
        <div className="pdoc-mode-switch">
          <button
            type="button"
            className={`pdoc-mode-btn ${mode === "rendered" ? "active" : ""}`}
            onClick={() => setMode("rendered")}
          >
            {t("detail.markdownRendered")}
          </button>
          <button
            type="button"
            className={`pdoc-mode-btn ${mode === "diff" ? "active" : ""}`}
            onClick={() => setMode("diff")}
          >
            {t("detail.markdownDiff")}
          </button>
        </div>
        <span className="wk-viewer-filepath" title={preview.relative_path}>
          {preview.relative_path}
        </span>
      </div>

      {mode === "rendered" && preview.text_content ? (
        <div className="wk-md-body">
          <MarkdownView content={preview.text_content} baseCwd={baseCwd} />
        </div>
      ) : (
        <CodeDiffViewer preview={preview} onAnnotate={onAnnotate} />
      )}
    </div>
  );
};
