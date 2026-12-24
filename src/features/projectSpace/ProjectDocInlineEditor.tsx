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

const AUTO_SAVE_DEBOUNCE_MS = 600;

interface DocSnapshot {
  title: string;
  category: ProjectDocCategory;
  parentId: number | null;
  summary: string;
  content: string;
}

type SaveMode = "auto" | "manual" | "finish";
type SaveStatus = "idle" | "saving" | "saved" | "error";

function formatClockHHMMSS(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function snapshotsEqual(a: DocSnapshot, b: DocSnapshot, isFolder: boolean): boolean {
  if (a.title !== b.title || a.parentId !== b.parentId || a.summary !== b.summary) {
    return false;
  }
  if (!isFolder && (a.category !== b.category || a.content !== b.content)) {
    return false;
  }
  return true;
}

function hasSubstantiveDocChange(a: DocSnapshot, b: DocSnapshot): boolean {
  return (
    a.title !== b.title ||
    a.category !== b.category ||
    a.summary !== b.summary ||
    a.content !== b.content
  );
}

interface ProjectDocInlineEditorProps {
  doc: ProjectDoc;
  isNewlyCreated?: boolean;
  rootDocs: ProjectDoc[];
  presence?: DocPresenceSummary | null;
  compact?: boolean;
  breadcrumb?: React.ReactNode;
  showToc?: boolean;
  onToggleToc?: () => void;
  onDone: (latest: ProjectDoc) => void;
}

/**
 * Yuque/Feishu-style in-place WYSIWYG document & folder editor with continuous auto-save:
 * - Single-flight debounced auto-save (600ms) + trailing-edit queue + unmount/hide flush
 * - Never recreates TipTap on own auto-save (`docKey = String(doc.id)`), preserving cursor & undo stack
 * - Silent auto-saves keep `version` stable (`bump_version: false`); clicking Done bumps once for edited existing docs
 * - `⌘S` immediately flushes save in place without leaving the editor
 */
export const ProjectDocInlineEditor: React.FC<ProjectDocInlineEditorProps> = ({
  doc,
  isNewlyCreated = false,
  rootDocs,
  presence,
  compact = false,
  breadcrumb,
  showToc = true,
  onToggleToc,
  onDone,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const toast = useAppStore((s) => s.toast);
  const upsertProjectDoc = useAppStore((s) => s.upsertProjectDoc);

  const isFolder = isDocFolder(doc);
  const untitledFallback = t("projectSpace:inline.untitledDoc");

  const initialSnap = useMemo<DocSnapshot>(
    () => ({
      title: doc.title,
      category: (doc.category as ProjectDocCategory) || "design",
      parentId: doc.parent_id ?? null,
      summary: doc.summary,
      content: doc.content.trim(),
    }),
    // Capture once per mounted doc id (parent mounts with `key={doc.id}`).
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [doc.id]
  );

  // Start with a blank title input when a brand-new untitled doc opens so users can type directly.
  const [title, setTitle] = useState(() =>
    isNewlyCreated && !isFolder && doc.title === untitledFallback ? "" : doc.title
  );
  const [category, setCategory] = useState<ProjectDocCategory>(initialSnap.category);
  const [parentIdStr, setParentIdStr] = useState(
    initialSnap.parentId !== null && initialSnap.parentId > 0 ? String(initialSnap.parentId) : ""
  );
  const [summary, setSummary] = useState(initialSnap.summary);
  const [content, setContent] = useState(doc.content);
  const [sourceMode, setSourceMode] = useState(false);

  const [savedSnap, setSavedSnap] = useState<DocSnapshot>(initialSnap);
  const [saveStatus, setSaveStatus] = useState<SaveStatus>("idle");
  const [savedTimeText, setSavedTimeText] = useState<string>("");
  const [lastSaveMode, setLastSaveMode] = useState<SaveMode>("auto");
  const [finishing, setFinishing] = useState(false);

  const [editorInstance, setEditorInstance] = useState<Editor | null>(null);
  const [liveHeadings, setLiveHeadings] = useState<DocOutlineHeading[]>(() =>
    extractOutlineFromMarkdown(doc.content)
  );
  const [activeHeadingIdx, setActiveHeadingIdx] = useState(0);

  const paperScrollRef = useRef<HTMLDivElement>(null);
  const paperSheetRef = useRef<HTMLDivElement>(null);
  const titleInputRef = useRef<HTMLInputElement>(null);
  const sourceTextareaRef = useRef<HTMLTextAreaElement>(null);

  const initialSnapRef = useRef<DocSnapshot>(initialSnap);
  const savedSnapRef = useRef<DocSnapshot>(initialSnap);
  const latestDocRef = useRef<ProjectDoc>(doc);
  latestDocRef.current = doc;

  const composingRef = useRef(false);
  const unmountedRef = useRef(false);
  const debounceTimerRef = useRef<number | null>(null);
  const inFlightRef = useRef<Promise<ProjectDoc | null> | null>(null);
  const queuedAutoSaveRef = useRef(false);

  // Focus title input right away when opening a newly created document or editing a folder.
  useEffect(() => {
    if (isNewlyCreated || isFolder) {
      window.setTimeout(() => titleInputRef.current?.focus(), 0);
    }
  }, [doc.id, isNewlyCreated, isFolder]);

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

  const parsedParentId = useMemo(() => {
    if (!parentIdStr) return null;
    const id = Number(parentIdStr);
    return Number.isFinite(id) && rootDocs.some((d) => d.id === id) ? id : null;
  }, [parentIdStr, rootDocs]);

  const currentSnap = useMemo<DocSnapshot>(
    () => ({
      title: title.trim() || (isFolder ? latestDocRef.current.title : untitledFallback),
      category,
      parentId: parsedParentId,
      summary: summary.trim(),
      content: content.trim(),
    }),
    [title, isFolder, untitledFallback, category, parsedParentId, summary, content]
  );

  const latestRef = useRef({
    docId: doc.id,
    isFolder,
    isNewlyCreated,
    snap: currentSnap,
  });
  latestRef.current = {
    docId: doc.id,
    isFolder,
    isNewlyCreated,
    snap: currentSnap,
  };

  const isDirty = !snapshotsEqual(currentSnap, savedSnap, isFolder);
  const charCount = useMemo(() => content.replace(/\s+/g, "").length, [content]);

  const clearDebounceTimer = useCallback(() => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
  }, []);

  const performSave = useCallback(
    async (opts: { bumpVersion: boolean; mode: SaveMode }): Promise<ProjectDoc | null> => {
      clearDebounceTimer();

      if (inFlightRef.current) {
        if (opts.mode === "auto") {
          queuedAutoSaveRef.current = true;
          return null;
        }
        await inFlightRef.current;
      }

      const { docId, isFolder: folderMode, snap } = latestRef.current;
      const dirtyNow = !snapshotsEqual(snap, savedSnapRef.current, folderMode);
      const needsBump = opts.bumpVersion && !folderMode;

      if (!dirtyNow && !needsBump) {
        return latestDocRef.current;
      }

      if (!unmountedRef.current) {
        setSaveStatus("saving");
      }

      const task = (async (): Promise<ProjectDoc | null> => {
        try {
          const updated = await ipc.updateProjectDoc(docId, {
            parent_id: snap.parentId,
            title: snap.title,
            category: folderMode ? undefined : snap.category,
            summary: snap.summary,
            content: folderMode ? undefined : snap.content,
            bump_version: opts.bumpVersion,
          });
          savedSnapRef.current = snap;
          latestDocRef.current = updated;
          upsertProjectDoc(updated);
          if (!unmountedRef.current) {
            setSavedSnap(snap);
            setSaveStatus("saved");
            setSavedTimeText(formatClockHHMMSS(new Date()));
            setLastSaveMode(opts.mode);
          }
          return updated;
        } catch (e) {
          if (!unmountedRef.current) {
            setSaveStatus("error");
            if (opts.mode !== "auto") {
              toast((e as Error).message);
            }
          }
          return null;
        } finally {
          inFlightRef.current = null;
          if (queuedAutoSaveRef.current && !unmountedRef.current) {
            queuedAutoSaveRef.current = false;
            const stillDirty = !snapshotsEqual(
              latestRef.current.snap,
              savedSnapRef.current,
              latestRef.current.isFolder
            );
            if (stillDirty) {
              void performSave({ bumpVersion: false, mode: "auto" });
            }
          }
        }
      })();

      inFlightRef.current = task;
      return task;
    },
    [clearDebounceTimer, toast, upsertProjectDoc]
  );

  // Debounced continuous auto-save whenever local fields differ from the last persisted snapshot.
  useEffect(() => {
    if (!isDirty) return;
    setSaveStatus((prev) => (prev === "error" ? "idle" : prev));
    clearDebounceTimer();
    const schedule = (delayMs: number) => {
      debounceTimerRef.current = window.setTimeout(() => {
        debounceTimerRef.current = null;
        if (composingRef.current) {
          schedule(350);
          return;
        }
        void performSave({ bumpVersion: false, mode: "auto" });
      }, delayMs);
    };
    schedule(AUTO_SAVE_DEBOUNCE_MS);
    return clearDebounceTimer;
  }, [currentSnap, isDirty, clearDebounceTimer, performSave]);

  // Flush any pending unsaved edits when switching tabs/windows or closing the app.
  useEffect(() => {
    const flushNow = () => {
      const { isFolder: folderMode, snap } = latestRef.current;
      if (!snapshotsEqual(snap, savedSnapRef.current, folderMode)) {
        void performSave({ bumpVersion: false, mode: "auto" });
      }
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "hidden") flushNow();
    };
    window.addEventListener("pagehide", flushNow);
    window.addEventListener("beforeunload", flushNow);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("pagehide", flushNow);
      window.removeEventListener("beforeunload", flushNow);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [performSave]);

  // Safety-net flush on unmount (e.g., user clicks another doc in the tree without waiting 600ms).
  useEffect(() => {
    unmountedRef.current = false;
    return () => {
      unmountedRef.current = true;
      clearDebounceTimer();
      const { docId, isFolder: folderMode, snap } = latestRef.current;
      if (!snapshotsEqual(snap, savedSnapRef.current, folderMode)) {
        void ipc
          .updateProjectDoc(docId, {
            parent_id: snap.parentId,
            title: snap.title,
            category: folderMode ? undefined : snap.category,
            summary: snap.summary,
            content: folderMode ? undefined : snap.content,
            bump_version: false,
          })
          .then((updated) => upsertProjectDoc(updated))
          .catch(() => {
            // ignore unmount background flush failure
          });
      }
    };
  }, [clearDebounceTimer, upsertProjectDoc]);

  const handleDone = useCallback(async () => {
    if (finishing) return;
    setFinishing(true);
    try {
      const { isFolder: folderMode, isNewlyCreated: newDoc, snap } = latestRef.current;
      const shouldBumpVersion =
        !newDoc && !folderMode && hasSubstantiveDocChange(snap, initialSnapRef.current);
      const saved = await performSave({ bumpVersion: shouldBumpVersion, mode: "finish" });
      if (saved === null && !snapshotsEqual(snap, savedSnapRef.current, folderMode)) {
        return;
      }
      onDone(saved ?? latestDocRef.current);
    } finally {
      if (!unmountedRef.current) {
        setFinishing(false);
      }
    }
  }, [finishing, performSave, onDone]);

  // Global Cmd+S / Ctrl+S flushes save immediately in place without leaving the editor.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void performSave({ bumpVersion: false, mode: "manual" });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [performSave]);

  const handleJumpHeading = useCallback((heading: DocOutlineHeading) => {
    setActiveHeadingIdx(heading.index);
    const root = paperScrollRef.current;
    if (!root) return;
    const nodes = root.querySelectorAll<HTMLElement>(
      ".pdoc-prosemirror h1, .pdoc-prosemirror h2, .pdoc-prosemirror h3"
    );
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
  // Key TipTap strictly by `doc.id` so own auto-saves never reset cursor position or undo stack.
  const docKey = String(doc.id);

  const renderStatusPill = () => {
    if (saveStatus === "error") {
      return (
        <button
          type="button"
          className="pinline-status-pill is-error"
          onClick={() => void performSave({ bumpVersion: false, mode: "manual" })}
        >
          <span className="pinline-status-dot" />
          {t("projectSpace:inline.saveFailed")}
        </button>
      );
    }
    if (saveStatus === "saving") {
      return (
        <span className="pinline-status-pill is-saving">
          <span className="pinline-status-dot" />
          {t("projectSpace:inline.saving")}
        </span>
      );
    }
    if (isDirty) {
      return (
        <span className="pinline-status-pill is-dirty">
          <span className="pinline-status-dot" />
          {t("projectSpace:inline.unsaved")}
        </span>
      );
    }
    if (savedTimeText) {
      return (
        <span className="pinline-status-pill">
          <span className="pinline-status-dot" />
          {lastSaveMode === "manual"
            ? t("projectSpace:inline.savedAt", { time: savedTimeText })
            : t("projectSpace:inline.autoSavedAt", { time: savedTimeText })}
        </span>
      );
    }
    return (
      <span className="pinline-status-pill">
        <span className="pinline-status-dot" />
        {!isFolder
          ? `${t("projectSpace:versionBadge", { version: doc.version })} · ${t("projectSpace:inline.saved")}`
          : t("projectSpace:editFolder")}
      </span>
    );
  };

  return (
    <div
      className={`pdoc-editor-stage ${compact ? "is-compact" : ""}`}
      onCompositionStart={() => {
        composingRef.current = true;
      }}
      onCompositionEnd={() => {
        composingRef.current = false;
      }}
    >
      <div className="pdoc-stage-topbar">
        <div className="pdoc-stage-topbar-left">
          {breadcrumb ? (
            <div className="pinline-topbar-crumb">{breadcrumb}</div>
          ) : (
            <span className="pdoc-stage-mini-title">
              {title.trim() || doc.title || untitledFallback}
            </span>
          )}
          {renderStatusPill()}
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
              {sourceMode
                ? t("projectSpace:editor.visualMode")
                : t("projectSpace:editor.sourceMode")}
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

          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={finishing}
            onClick={() => void handleDone()}
          >
            {t("projectSpace:inline.doneBtn")}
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
                ref={titleInputRef}
                type="text"
                className="pdoc-paper-title-input"
                value={title}
                autoFocus={isFolder || isNewlyCreated}
                placeholder={
                  isFolder
                    ? t("projectSpace:fields.folderTitlePlaceholder")
                    : t("projectSpace:fields.titlePlaceholder")
                }
                onChange={(e) => setTitle(e.target.value)}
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
