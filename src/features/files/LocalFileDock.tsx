import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import type { LocalFileDockTarget, LocalFilePreview } from "@/shared/types/domain";
import { ChevronRightIcon, FileTextIcon, FolderIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { formatFileSize } from "@/shared/utils/formatters";
import { resolveMediaSrc } from "@/shared/utils/media";
import { highlightCodeLinesHtml, resolveGrammarFromPath } from "@/shared/utils/syntaxHighlight";

interface LocalFileDockProps {
  target: LocalFileDockTarget;
  canGoBack: boolean;
  onGoBack: () => void;
  onCollapse: () => void;
}

function formatDisplayPath(fullPath: string, baseCwd: string): string {
  const normFull = fullPath.trim().replace(/^\\\\\?\\/, "");
  const slashFull = normFull.replace(/\\/g, "/");
  const slashBase = baseCwd
    .trim()
    .replace(/^\\\\\?\\/, "")
    .replace(/\\/g, "/")
    .replace(/\/+$/, "");
  if (slashBase) {
    const isWindowsPath = /^[a-zA-Z]:\//.test(slashFull);
    const matchesBase = isWindowsPath
      ? slashFull.toLowerCase().startsWith(`${slashBase.toLowerCase()}/`)
      : slashFull.startsWith(`${slashBase}/`);
    if (matchesBase) {
      return slashFull.slice(slashBase.length + 1);
    }
  }
  return normFull.replace(/^\/Users\/[^/]+/, "~");
}

function parseMarkdownFrontmatter(raw: string): {
  title: string;
  description: string;
  body: string;
} {
  const match = raw.match(/^\uFEFF?---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/);
  if (!match) {
    return { title: "", description: "", body: raw };
  }
  const block = match[1];
  const body = raw.slice(match[0].length);
  const extractField = (key: string) => {
    const m = block.match(new RegExp(`^${key}\\s*:\\s*(.+)$`, "mi"));
    if (!m) return "";
    return m[1].trim().replace(/^["']|["']$/g, "");
  };
  return {
    title: extractField("title"),
    description: extractField("description") || extractField("summary"),
    body,
  };
}

/**
 * Side-by-side local file/folder preview docked in the left panel alongside chat,
 * reusing ProjectSpaceDock's document layout and Yuque-style `.pdoc-paper-body` typography.
 */
export const LocalFileDock: React.FC<LocalFileDockProps> = ({
  target,
  canGoBack,
  onGoBack,
  onCollapse,
}) => {
  const { t } = useTranslation("common");
  const openLocalFileDock = useAppStore((s) => s.openLocalFileDock);
  const openLightbox = useAppStore((s) => s.openLightbox);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const toast = useAppStore((s) => s.toast);

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<LocalFilePreview | null>(null);
  const [mdMode, setMdMode] = useState<"preview" | "source">("preview");
  const bodyRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setMdMode("preview");

    void ipc
      .readLocalFilePreview(target.href, target.baseCwd)
      .then((res) => {
        if (cancelled) return;
        if (res.kind === "external_url") {
          void ipc.openLink(res.resolved_path).catch((err) => {
            toast((err as Error).message || String(err));
          });
          onCollapse();
          return;
        }
        setPreview(res);
        setLoading(false);
      })
      .catch((err) => {
        if (cancelled) return;
        setPreview(null);
        setError((err as Error).message || String(err));
        setLoading(false);
      });

    return () => {
      cancelled = true;
    };
  }, [target.href, target.baseCwd, target.nonce, onCollapse, toast]);

  const parsedMd = useMemo(() => {
    if (!preview || preview.kind !== "markdown") {
      return { title: "", description: "", body: "" };
    }
    return parseMarkdownFrontmatter(preview.text_content);
  }, [preview]);

  const highlightedLines = useMemo(() => {
    if (!preview) return [];
    if (preview.kind === "markdown" && mdMode !== "source") return [];
    if (preview.kind !== "code" && preview.kind !== "text" && preview.kind !== "markdown") {
      return [];
    }
    const langHint = preview.extension || resolveGrammarFromPath(preview.file_name);
    return highlightCodeLinesHtml(preview.text_content, langHint);
  }, [preview, mdMode]);

  useEffect(() => {
    if (!preview?.line_start || !bodyRef.current) return;
    if (preview.kind === "markdown" && mdMode !== "source") return;
    const row = bodyRef.current.querySelector<HTMLElement>(
      `[data-file-line="${preview.line_start}"]`
    );
    if (row) {
      row.scrollIntoView({ behavior: "smooth", block: "center" });
    }
  }, [preview, mdMode]);

  const handleOpenExternal = (appTarget: "default" | "reveal") => {
    const pathToOpen = preview?.resolved_path || target.href;
    void ipc.openLink(pathToOpen, target.baseCwd, appTarget).catch((err) => {
      toast((err as Error).message || String(err));
    });
  };

  const handleCopyPath = () => {
    const p = preview?.resolved_path;
    if (!p) return;
    void copyTextToClipboard(p).then((ok) => {
      if (ok) toast(t("fileDock.pathCopied"));
    });
  };

  const badgeText =
    preview?.kind === "directory"
      ? t("fileDock.dirBadge")
      : preview?.extension
        ? preview.extension.toUpperCase()
        : "";

  const displayTitle =
    preview?.file_name ||
    target.href.split("#")[0].split(/[\\/]/).filter(Boolean).pop() ||
    target.href;

  const lineBadge =
    preview?.line_start && preview.line_end
      ? preview.line_start === preview.line_end
        ? `L${preview.line_start}`
        : `L${preview.line_start}–L${preview.line_end}`
      : null;

  return (
    <div className="pspace-dock file-dock">
      <div className="pspace-dock-header">
        <div className="pspace-drawer-title file-dock-title" title={preview?.resolved_path || target.href}>
          {canGoBack && (
            <button
              type="button"
              className="file-dock-back-btn"
              title={t("fileDock.back")}
              aria-label={t("fileDock.back")}
              onClick={onGoBack}
            >
              <ChevronRightIcon size={13} className="pspace-flip-left" />
            </button>
          )}
          {preview?.kind === "directory" ? <FolderIcon size={15} /> : <FileTextIcon size={15} />}
          <h3>{displayTitle}</h3>
          {badgeText && <span className="pspace-meta-chip">{badgeText}</span>}
        </div>

        <div className="pspace-dock-head-acts">
          {preview?.kind === "markdown" && (
            <button
              type="button"
              className="icon-btn"
              onClick={() => setMdMode((m) => (m === "preview" ? "source" : "preview"))}
            >
              {mdMode === "preview" ? t("fileDock.modeSource") : t("fileDock.modePreview")}
            </button>
          )}
          {preview && (
            <button
              type="button"
              className="icon-btn"
              title={t("fileDock.revealTip")}
              onClick={() => handleOpenExternal("reveal")}
            >
              {t("fileDock.reveal")}
            </button>
          )}
          <button
            type="button"
            className="icon-btn pspace-dock-collapse-btn"
            onClick={onCollapse}
          >
            <ChevronRightIcon size={12} className="pspace-flip-left" />
            <span>{t("fileDock.collapse")}</span>
          </button>
        </div>
      </div>

      <div className="pspace-dock-body" ref={bodyRef}>
        {loading && <div className="file-dock-state">{t("fileDock.loading")}</div>}

        {!loading && error && (
          <div className="file-dock-state is-error">
            <div>{error}</div>
          </div>
        )}

        {!loading && !error && preview && (
          <div className="pspace-drawer-detail">
            {parsedMd.title && preview.kind === "markdown" && mdMode === "preview" && (
              <h4 className="pspace-drawer-doc-title">{parsedMd.title}</h4>
            )}

            <div className="pspace-reader-meta file-dock-meta-row">
              <button
                type="button"
                className="pspace-meta-chip file-dock-path-chip"
                title={`${preview.resolved_path}\n${t("fileDock.copyPathTip")}`}
                onClick={handleCopyPath}
              >
                {formatDisplayPath(preview.resolved_path, target.baseCwd)}
              </button>
              {lineBadge && (
                <button
                  type="button"
                  className="file-dock-line-chip"
                  title={preview.kind === "markdown" ? t("fileDock.modeSource") : undefined}
                  onClick={() => {
                    if (preview.kind === "markdown") setMdMode("source");
                  }}
                >
                  {lineBadge}
                </button>
              )}
              {preview.kind !== "directory" && (
                <span className="pspace-meta-text">{formatFileSize(preview.size_bytes)}</span>
              )}
              <button
                type="button"
                className="file-dock-ext-link"
                title={t("fileDock.openExternalTip")}
                onClick={() => handleOpenExternal("default")}
              >
                {t("fileDock.openExternal")}
              </button>
            </div>

            {preview.truncated && (
              <div className="file-dock-banner">
                {preview.kind === "directory"
                  ? t("fileDock.dirTruncated")
                  : t("fileDock.truncatedHint")}
              </div>
            )}

            {preview.kind === "markdown" && mdMode === "preview" && (
              <>
                {parsedMd.description && (
                  <div className="pspace-reader-summary">{parsedMd.description}</div>
                )}
                <div className="pdoc-paper-body is-dock-file">
                  <MarkdownView
                    content={parsedMd.body}
                    baseCwd={preview.parent_dir}
                    inFileDock
                  />
                </div>
              </>
            )}

            {(preview.kind === "code" ||
              preview.kind === "text" ||
              (preview.kind === "markdown" && mdMode === "source")) && (
              <div className="file-dock-code hljs" role="region" aria-label={preview.file_name}>
                {highlightedLines.map((lineHtml, idx) => {
                  const lineNo = idx + 1;
                  const isHighlighted =
                    preview.line_start !== null &&
                    lineNo >= preview.line_start &&
                    lineNo <= (preview.line_end ?? preview.line_start);
                  return (
                    <div
                      key={lineNo}
                      data-file-line={lineNo}
                      className={`file-dock-code-row ${isHighlighted ? "is-highlight" : ""}`}
                    >
                      <span className="file-dock-lineno">{lineNo}</span>
                      <span
                        className="file-dock-linetext"
                        dangerouslySetInnerHTML={{ __html: lineHtml || " " }}
                      />
                    </div>
                  );
                })}
              </div>
            )}

            {preview.kind === "image" && (
              <div className="file-dock-image-wrap">
                {(() => {
                  const imgSrc =
                    preview.image_data_url?.trim() ||
                    resolveMediaSrc(preview.resolved_path, uploadsDir);
                  return (
                    <img
                      src={imgSrc}
                      alt={preview.file_name}
                      onClick={() => openLightbox(imgSrc)}
                    />
                  );
                })()}
              </div>
            )}

            {preview.kind === "directory" && (
              <div className="file-dock-dir-list">
                {preview.entries.length === 0 ? (
                  <div className="file-dock-state">{t("fileDock.emptyDir")}</div>
                ) : (
                  preview.entries.map((entry) => (
                    <button
                      key={entry.path}
                      type="button"
                      className="file-dock-dir-row"
                      onClick={() => openLocalFileDock(entry.path, preview.resolved_path, true)}
                    >
                      <span className="file-dock-dir-icon">
                        {entry.is_dir ? <FolderIcon size={14} /> : <FileTextIcon size={14} />}
                      </span>
                      <span className="file-dock-dir-name">{entry.name}</span>
                      {!entry.is_dir && (
                        <span className="file-dock-dir-size">
                          {formatFileSize(entry.size_bytes)}
                        </span>
                      )}
                    </button>
                  ))
                )}
              </div>
            )}

            {preview.kind === "binary" && (
              <div className="file-dock-binary">
                <FileTextIcon size={28} />
                <div className="file-dock-binary-title">{t("fileDock.binaryTitle")}</div>
                <div className="file-dock-binary-sub">
                  {preview.file_name} · {formatFileSize(preview.size_bytes)}
                </div>
                <div className="file-dock-binary-acts">
                  <button
                    type="button"
                    className="btn"
                    onClick={() => handleOpenExternal("reveal")}
                  >
                    {t("fileDock.revealTip")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => handleOpenExternal("default")}
                  >
                    {t("fileDock.openExternal")}
                  </button>
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
