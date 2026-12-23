import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import type { Editor } from "@tiptap/core";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { DocPresenceBanner } from "@/features/projectSpace/DocPresenceBar";
import type { DocPresenceSummary } from "@/features/projectSpace/docPresence";
import { BlockHandleOverlay } from "@/features/projectSpace/editor/BlockHandleOverlay";
import { DocOutlineNav } from "@/features/projectSpace/editor/DocOutlineNav";
import { DocPropertiesPopover } from "@/features/projectSpace/editor/DocPropertiesPopover";
import { extractOutlineFromMarkdown } from "@/features/projectSpace/editor/docOutline";
import { EditorToolbarRibbon } from "@/features/projectSpace/editor/EditorToolbarRibbon";
import { RichDocEditor } from "@/features/projectSpace/editor/RichDocEditor";
import type { DocOutlineHeading } from "@/features/projectSpace/editor/types";
import { ipc } from "@/shared/api/ipcClient";
import type { ProjectDoc, ProjectDocCategory } from "@/shared/types/domain";
import { FolderIcon, OutlineIcon } from "@/shared/ui/Icons";
import { flattenDocParentOptions, isDocFolder } from "@/shared/utils/projectDocTree";

interface ProjectDocInlineEditorProps {
  doc: ProjectDoc;
  rootDocs: ProjectDoc[];
  presence?: DocPresenceSummary | null;
  compact?: boolean;
  breadcrumb?: React.ReactNode;
  showToc?: boolean;
  onToggleToc?: () => void;
  onCancel: () => void;
  onSaved: (updated: ProjectDoc) => void;
}

/**
 * Yuque-inspired extensible in-place WYSIWYG document & folder editor:
 * - Full-bleed sticky doc topbar (status, Properties popover, MD source toggle,
 *   Outline toggle, Cancel & Save New Version ⌘S)
 * - Slim full-width formatting ribbon powered by `EDITOR_BLOCK_PLUGINS`
 * - Pure white centered writing canvas (Title + Rich WYSIWYG Markdown prose)
 * - Collapsible right-hand live Outline (TOC) + subtle bottom-left word count
 */
export const ProjectDocInlineEditor: React.FC<ProjectDocInlineEditorProps> = ({
  doc,
  rootDocs,
  presence,
  compact = false,
  breadcrumb,
  showToc = true,
  onToggleToc,
  onCancel,
  onSaved,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const toast = useAppStore((s) => s.toast);

  const isFolder = isDocFolder(doc);
  const [title, setTitle] = useState(doc.title);
  const [category, setCategory] = useState<ProjectDocCategory>(
    (doc.category as ProjectDocCategory) || "design"
  );
  const [parentIdStr, setParentIdStr] = useState(doc.parent_id ? String(doc.parent_id) : "");
  const [summary, setSummary] = useState(doc.summary);
  const [content, setContent] = useState(doc.content);
  const [sourceMode, setSourceMode] = useState(false);
  const [saving, setSaving] = useState(false);

  const [editorInstance, setEditorInstance] = useState<Editor | null>(null);
  const [liveHeadings, setLiveHeadings] = useState<DocOutlineHeading[]>(() =>
    extractOutlineFromMarkdown(doc.content)
  );
  const [activeHeadingIdx, setActiveHeadingIdx] = useState(0);

  const paperScrollRef = useRef<HTMLDivElement>(null);
  const paperSheetRef = useRef<HTMLDivElement>(null);
  const sourceTextareaRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    setTitle(doc.title);
    setCategory((doc.category as ProjectDocCategory) || "design");
    setParentIdStr(doc.parent_id ? String(doc.parent_id) : "");
    setSummary(doc.summary);
    setContent(doc.content);
    setLiveHeadings(extractOutlineFromMarkdown(doc.content));
    setActiveHeadingIdx(0);
  }, [doc.id, doc.updated_at, doc.title, doc.category, doc.parent_id, doc.summary, doc.content]);

  // Auto-grow raw Markdown source textarea when user switches to MD source mode.
  useEffect(() => {
    if (!sourceMode) return;
    const ta = sourceTextareaRef.current;
    if (!ta) return;
    ta.style.height = "auto";
    ta.style.height = `${Math.max(ta.scrollHeight, compact ? 280 : 440)}px`;
  }, [content, sourceMode, compact]);

  // Update outline headings while editing in raw MD source mode.
  useEffect(() => {
    if (!sourceMode) return;
    setLiveHeadings(extractOutlineFromMarkdown(content));
  }, [content, sourceMode]);

  const parentSelectOptions = useMemo(() => {
    const treeOpts = flattenDocParentOptions(rootDocs, doc.id);
    return [
      { value: "", label: t("projectSpace:parentRoot") },
      ...treeOpts.map((o) => ({ value: String(o.id), label: o.label })),
    ];
  }, [rootDocs, doc.id, t]);

  const isDirty =
    title.trim() !== doc.title ||
    summary.trim() !== doc.summary ||
    (parentIdStr ? Number(parentIdStr) : null) !== doc.parent_id ||
    (!isFolder && (category !== doc.category || content.trim() !== doc.content.trim()));

  const charCount = useMemo(() => content.replace(/\s+/g, "").length, [content]);

  const handleSave = useCallback(async () => {
    if (saving) return;
    const cleanTitle = title.trim();
    const cleanContent = content.trim();
    if (!cleanTitle) {
      toast(t("projectSpace:toast.titleRequired"));
      return;
    }
    if (!isFolder && !cleanContent) {
      toast(t("projectSpace:toast.contentRequired"));
      return;
    }

    setSaving(true);
    try {
      const updated = await ipc.updateProjectDoc(doc.id, {
        parent_id: parentIdStr ? Number(parentIdStr) : null,
        title: cleanTitle,
        category: isFolder ? undefined : category,
        summary: summary.trim(),
        content: isFolder ? undefined : cleanContent,
      });
      toast(
        isFolder
          ? t("projectSpace:toast.folderUpdated", { title: updated.title })
          : t("projectSpace:toast.updated", {
              title: updated.title,
              version: updated.version,
            })
      );
      onSaved(updated);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSaving(false);
    }
  }, [
    saving,
    title,
    content,
    isFolder,
    doc.id,
    parentIdStr,
    category,
    summary,
    toast,
    t,
    onSaved,
  ]);

  // Global Cmd+S / Ctrl+S save shortcut while editing.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void handleSave();
      } else if (e.key === "Escape" && !isDirty) {
        onCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [handleSave, isDirty, onCancel]);

  const handleJumpHeading = useCallback((heading: DocOutlineHeading) => {
    setActiveHeadingIdx(heading.index);
    const root = paperScrollRef.current;
    if (!root) return;
    const nodes = root.querySelectorAll<HTMLElement>(".pdoc-prosemirror h1, .pdoc-prosemirror h2, .pdoc-prosemirror h3");
    const target = nodes[heading.index];
    if (target) {
      target.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  }, []);

  // Scroll spy for live outline while scrolling the paper sheet.
  useEffect(() => {
    if (isFolder || !showToc || sourceMode) return;
    const scroller = paperScrollRef.current;
    if (!scroller) return;

    const onScroll = () => {
      const nodes = scroller.querySelectorAll<HTMLElement>(
        ".pdoc-prosemirror h1, .pdoc-prosemirror h2, .pdoc-prosemirror h3"
      );
      if (nodes.length === 0) return;
      const topEdge = scroller.getBoundingClientRect().top + 80;
      let current = 0;
      nodes.forEach((el, idx) => {
        if (el.getBoundingClientRect().top <= topEdge) {
          current = idx;
        }
      });
      setActiveHeadingIdx(current);
    };

    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => scroller.removeEventListener("scroll", onScroll);
  }, [isFolder, showToc, sourceMode, liveHeadings.length]);

  const renderTocPane = !isFolder && Boolean(onToggleToc);
  const docKey = `${doc.id}:${doc.updated_at}`;

  return (
    <div className={`pdoc-editor-stage ${compact ? "is-compact" : ""}`}>
      <div className="pdoc-stage-topbar">
        <div className="pdoc-stage-topbar-left">
          {breadcrumb ? (
            <div className="pinline-topbar-crumb">{breadcrumb}</div>
          ) : (
            <span className="pdoc-stage-mini-title">{title || doc.title}</span>
          )}
          <span className={`pinline-status-pill ${isDirty ? "is-dirty" : ""}`}>
            <span className="pinline-status-dot" />
            {isDirty
              ? t("projectSpace:inline.unsaved")
              : !isFolder
                ? `${t("projectSpace:versionBadge", { version: doc.version })} · ${t("projectSpace:inline.saved")}`
                : t("projectSpace:editFolder")}
          </span>
        </div>

        <div className="pdoc-stage-topbar-right">
          <DocPropertiesPopover
            isFolder={isFolder}
            category={category}
            parentIdStr={parentIdStr}
            parentOptions={parentSelectOptions}
            summary={summary}
            onCategoryChange={setCategory}
            onParentChange={setParentIdStr}
            onSummaryChange={setSummary}
          />

          {!isFolder && (
            <button
              type="button"
              className={`pdoc-topbar-ghost-btn ${sourceMode ? "is-active" : ""}`}
              onClick={() => setSourceMode((v) => !v)}
              title={
                sourceMode
                  ? t("projectSpace:editor.visualMode")
                  : t("projectSpace:editor.sourceMode")
              }
            >
              {sourceMode ? t("projectSpace:editor.visualMode") : t("projectSpace:editor.sourceMode")}
            </button>
          )}

          {!isFolder && onToggleToc && (
            <button
              type="button"
              className={`pdoc-topbar-icon-btn ${showToc ? "is-active" : ""}`}
              title={
                showToc
                  ? t("projectSpace:editor.collapseToc")
                  : t("projectSpace:editor.expandToc")
              }
              onClick={onToggleToc}
            >
              <OutlineIcon size={15} />
            </button>
          )}

          <button type="button" className="btn btn-sm" disabled={saving} onClick={onCancel}>
            {t("common:actions.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={saving}
            onClick={() => void handleSave()}
          >
            {isFolder ? t("projectSpace:submitUpdateFolder") : t("projectSpace:submitUpdate")}
            <span className="pinline-kbd">⌘S</span>
          </button>
        </div>
      </div>

      {!isFolder && !sourceMode && (
        <EditorToolbarRibbon editor={editorInstance} compact={compact} />
      )}

      <div className="pdoc-stage-main">
        <div className="pdoc-paper-scroll" ref={paperScrollRef}>
          <div
            ref={paperSheetRef}
            className={`pdoc-paper-sheet ${compact ? "is-compact" : ""}`}
          >
            {!isFolder && !sourceMode && (
              <BlockHandleOverlay
                editor={editorInstance}
                containerRef={paperSheetRef}
                compact={compact}
              />
            )}
            {!isFolder && presence && (
              <DocPresenceBanner
                summary={presence}
                currentVersion={doc.version}
                mode="editWarning"
              />
            )}

            <div className="pinline-title-row">
              {isFolder && (
                <span className="pspace-folder-badge-icon">
                  <FolderIcon size={22} />
                </span>
              )}
              <input
                type="text"
                className="pdoc-paper-title-input"
                value={title}
                autoFocus={isFolder}
                placeholder={
                  isFolder
                    ? t("projectSpace:fields.folderTitlePlaceholder")
                    : t("projectSpace:fields.titlePlaceholder")
                }
                onChange={(e) => setTitle(e.target.value)}
              />
            </div>

            {isFolder ? (
              <div className="pinline-summary-callout" style={{ marginTop: 14 }}>
                <input
                  type="text"
                  className="pinline-summary-ghost"
                  value={summary}
                  placeholder={t("projectSpace:fields.folderDescPlaceholder")}
                  onChange={(e) => setSummary(e.target.value)}
                />
              </div>
            ) : sourceMode ? (
              <textarea
                ref={sourceTextareaRef}
                className="pdoc-source-textarea"
                value={content}
                placeholder={t("projectSpace:fields.contentPlaceholder")}
                onChange={(e) => setContent(e.target.value)}
              />
            ) : (
              <RichDocEditor
                docKey={docKey}
                markdown={content}
                placeholder={t("projectSpace:fields.contentPlaceholder")}
                onChangeMarkdown={setContent}
                onOutlineChange={setLiveHeadings}
                onEditorReady={setEditorInstance}
              />
            )}
          </div>

          {!isFolder && (
            <div className="pdoc-paper-wordcount">
              {t("projectSpace:inline.charCount", { count: charCount })}
            </div>
          )}
        </div>

        {renderTocPane && onToggleToc && (
          <DocOutlineNav
            headings={liveHeadings}
            activeIndex={activeHeadingIdx}
            collapsed={!showToc}
            onToggle={onToggleToc}
            onSelect={handleJumpHeading}
          />
        )}
      </div>
    </div>
  );
};
