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
import { formatDocContributors, resolveSelfNickname } from "@/shared/utils/formatters";
import { flattenDocParentOptions, isDocFolder } from "@/shared/utils/projectDocTree";

export interface ProjectDocCreateContext {
  workspaceId: string;
  rootName: string;
  initialParentId: number | null;
  sourceRoomId?: string;
  sourceRoomName?: string;
  draftNonce: number;
}

interface ProjectDocInlineEditorProps {
  doc?: ProjectDoc | null;
  createContext?: ProjectDocCreateContext | null;
  rootDocs: ProjectDoc[];
  presence?: DocPresenceSummary | null;
  compact?: boolean;
  breadcrumb?: React.ReactNode;
  showToc?: boolean;
  onToggleToc?: () => void;
  onDraftMetaChange?: (patch: { parentId: number | null; title: string }) => void;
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
  doc = null,
  createContext = null,
  rootDocs,
  presence,
  compact = false,
  breadcrumb,
  showToc = true,
  onToggleToc,
  onDraftMetaChange,
  onCancel,
  onSaved,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const toast = useAppStore((s) => s.toast);

  const isCreating = !doc;
  const isFolder = Boolean(doc && isDocFolder(doc));
  const initialParentId = doc ? doc.parent_id : createContext?.initialParentId ?? null;

  const [title, setTitle] = useState(doc?.title ?? "");
  const [category, setCategory] = useState<ProjectDocCategory>(
    ((doc?.category as ProjectDocCategory) || "design")
  );
  const [parentIdStr, setParentIdStr] = useState(
    initialParentId !== null && initialParentId > 0 ? String(initialParentId) : ""
  );
  const [summary, setSummary] = useState(doc?.summary ?? "");
  const [content, setContent] = useState(doc?.content ?? "");
  const [sourceMode, setSourceMode] = useState(false);
  const [saving, setSaving] = useState(false);

  const [editorInstance, setEditorInstance] = useState<Editor | null>(null);
  const [liveHeadings, setLiveHeadings] = useState<DocOutlineHeading[]>(() =>
    extractOutlineFromMarkdown(doc?.content ?? "")
  );
  const [activeHeadingIdx, setActiveHeadingIdx] = useState(0);

  const paperScrollRef = useRef<HTMLDivElement>(null);
  const paperSheetRef = useRef<HTMLDivElement>(null);
  const titleInputRef = useRef<HTMLInputElement>(null);
  const sourceTextareaRef = useRef<HTMLTextAreaElement>(null);

  const draftNonce = createContext?.draftNonce ?? 0;

  const initialParentIdRef = useRef(initialParentId);
  initialParentIdRef.current = initialParentId;

  useEffect(() => {
    if (doc) {
      setTitle(doc.title);
      setCategory((doc.category as ProjectDocCategory) || "design");
      setParentIdStr(doc.parent_id ? String(doc.parent_id) : "");
      setSummary(doc.summary);
      setContent(doc.content);
      setLiveHeadings(extractOutlineFromMarkdown(doc.content));
      setActiveHeadingIdx(0);
      return;
    }
    const nextPid = initialParentIdRef.current;
    setTitle("");
    setCategory("design");
    setParentIdStr(nextPid !== null && nextPid > 0 ? String(nextPid) : "");
    setSummary("");
    setContent("");
    setSourceMode(false);
    setLiveHeadings([]);
    setActiveHeadingIdx(0);
    window.setTimeout(() => titleInputRef.current?.focus(), 0);
  }, [
    doc?.id,
    doc?.updated_at,
    doc?.title,
    doc?.category,
    doc?.parent_id,
    doc?.summary,
    doc?.content,
    draftNonce,
  ]);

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
    const treeOpts = flattenDocParentOptions(rootDocs, doc?.id ?? null);
    return [
      { value: "", label: t("projectSpace:parentRoot") },
      ...treeOpts.map((o) => ({ value: String(o.id), label: o.label })),
    ];
  }, [rootDocs, doc?.id, t]);

  const parsedParentId = useMemo(() => {
    if (!parentIdStr) return null;
    const id = Number(parentIdStr);
    return Number.isFinite(id) && rootDocs.some((d) => d.id === id) ? id : null;
  }, [parentIdStr, rootDocs]);

  const isDirty = isCreating
    ? Boolean(title.trim() || summary.trim() || content.trim())
    : title.trim() !== doc.title ||
      summary.trim() !== doc.summary ||
      parsedParentId !== doc.parent_id ||
      (!isFolder && (category !== doc.category || content.trim() !== doc.content.trim()));

  const charCount = useMemo(() => content.replace(/\s+/g, "").length, [content]);

  const handleTitleChange = (nextTitle: string) => {
    setTitle(nextTitle);
    if (isCreating) {
      onDraftMetaChange?.({ parentId: parsedParentId, title: nextTitle });
    }
  };

  const handleParentChange = (nextParentStr: string) => {
    setParentIdStr(nextParentStr);
    if (isCreating) {
      onDraftMetaChange?.({
        parentId: nextParentStr ? Number(nextParentStr) : null,
        title,
      });
    }
  };

  const handleSave = useCallback(async () => {
    if (saving) return;
    const cleanTitle = title.trim();
    const cleanContent = content.trim();
    if (!cleanTitle) {
      toast(t("projectSpace:toast.titleRequired"));
      titleInputRef.current?.focus();
      return;
    }
    if (!isFolder && !cleanContent) {
      toast(t("projectSpace:toast.contentRequired"));
      if (sourceMode) {
        sourceTextareaRef.current?.focus();
      } else {
        editorInstance?.commands.focus("end");
      }
      return;
    }

    setSaving(true);
    try {
      if (isCreating) {
        const selfName = resolveSelfNickname(
          rooms,
          createContext?.sourceRoomId || activeRoomId,
          t("common:labels.meShort")
        );
        const authors = formatDocContributors(undefined, selfName, t("common:labels.meShort"));
        const created = await ipc.createProjectDoc({
          workspace_id: createContext?.workspaceId || "",
          parent_id: parsedParentId,
          node_type: "doc",
          title: cleanTitle,
          category,
          summary: summary.trim(),
          content: cleanContent,
          source_room_id: createContext?.sourceRoomId || "",
          source_room_name: createContext?.sourceRoomName || "",
          source_msg_id: null,
          author_name: authors,
        });
        toast(
          t("projectSpace:toast.created", {
            root: createContext?.rootName || t("common:labels.defaultWorkspace"),
          })
        );
        onSaved(created);
      } else {
        const updated = await ipc.updateProjectDoc(doc.id, {
          parent_id: parsedParentId,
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
      }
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
    isCreating,
    sourceMode,
    editorInstance,
    rooms,
    activeRoomId,
    createContext,
    doc,
    parsedParentId,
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
  const docKey = doc ? `${doc.id}:${doc.updated_at}` : `new:${draftNonce}`;

  return (
    <div className={`pdoc-editor-stage ${compact ? "is-compact" : ""}`}>
      <div className="pdoc-stage-topbar">
        <div className="pdoc-stage-topbar-left">
          {breadcrumb ? (
            <div className="pinline-topbar-crumb">{breadcrumb}</div>
          ) : (
            <span className="pdoc-stage-mini-title">
              {title || doc?.title || t("projectSpace:inline.untitledDoc")}
            </span>
          )}
          <span className={`pinline-status-pill ${isDirty ? "is-dirty" : ""}`}>
            <span className="pinline-status-dot" />
            {isCreating
              ? isDirty
                ? t("projectSpace:inline.unsaved")
                : t("projectSpace:inline.newDraft")
              : isDirty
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
            onParentChange={handleParentChange}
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
            {isCreating
              ? t("projectSpace:submitCreateInline")
              : isFolder
                ? t("projectSpace:submitUpdateFolder")
                : t("projectSpace:submitUpdate")}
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
            {!isFolder && doc && presence && (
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
                ref={titleInputRef}
                type="text"
                className="pdoc-paper-title-input"
                value={title}
                autoFocus={isFolder || isCreating}
                placeholder={
                  isFolder
                    ? t("projectSpace:fields.folderTitlePlaceholder")
                    : t("projectSpace:fields.titlePlaceholder")
                }
                onChange={(e) => handleTitleChange(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !isFolder && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    if (sourceMode) {
                      sourceTextareaRef.current?.focus();
                    } else {
                      editorInstance?.commands.focus("start");
                    }
                  }
                }}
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
