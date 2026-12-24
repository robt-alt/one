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
import {
  flattenDocParentOptions,
  getDocDisplayTitle,
  isDocDraftOnly,
  isDocFolder,
} from "@/shared/utils/projectDocTree";

const AUTO_SAVE_DEBOUNCE_MS = 600;

interface DocSnapshot {
  title: string;
  category: ProjectDocCategory;
  parentId: number | null;
  summary: string;
  content: string;
}

type SaveMode = "auto" | "manual";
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

interface ProjectDocInlineEditorProps {
  doc: ProjectDoc;
  isNewlyCreated?: boolean;
  rootDocs: ProjectDoc[];
  presence?: DocPresenceSummary | null;
  compact?: boolean;
  breadcrumb?: React.ReactNode;
  showToc?: boolean;
  onToggleToc?: () => void;
  /** Called after explicit publish, folder done, or exiting back to formal reader view. */
  onDone: (latest: ProjectDoc) => void;
  /** Called when an unpublished draft doc (`status === "draft"`) is deleted. */
  onDraftDeleted?: (deleted: ProjectDoc) => void;
}

/**
 * Yuque/Feishu-style in-place WYSIWYG document & folder editor with strict Draft/Published isolation:
 * - Non-folder edits continuously auto-save (600ms debounce + IME safe + unmount/hide flush)
 *   into SQLite `draft_*` shadow columns ONLY (`saveProjectDocDraft`), never mutating the
 *   formal published version until the user explicitly clicks Confirm & Publish.
 * - `⌘S` immediately saves the draft in place without publishing or leaving the editor.
 * - Confirm & Publish (`publishProjectDoc`) promotes the draft into the formal published version.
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
  onDraftDeleted,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const toast = useAppStore((s) => s.toast);
  const openModal = useAppStore((s) => s.openModal);
  const upsertProjectDoc = useAppStore((s) => s.upsertProjectDoc);

  const isFolder = isDocFolder(doc);
  const draftOnly = isDocDraftOnly(doc);
  const untitledFallback = t("projectSpace:inline.untitledDoc");

  const initialSnap = useMemo<DocSnapshot>(() => {
    const useDraft = !isFolder && (draftOnly || Boolean(doc.has_draft));
    const initTitle = (useDraft && doc.draft_title ? doc.draft_title : doc.title) || "";
    const initCat =
      ((useDraft && doc.draft_category ? doc.draft_category : doc.category) as ProjectDocCategory) ||
      "design";
    const initParent = useDraft && doc.draft_parent_set ? doc.draft_parent_id : doc.parent_id;
    const initSummary = (useDraft ? doc.draft_summary : doc.summary) ?? "";
    const initContent = (useDraft ? doc.draft_content : doc.content) ?? "";
    return {
      title: initTitle.trim(),
      category: initCat,
      parentId: initParent ?? null,
      summary: initSummary.trim(),
      content: initContent.trim(),
    };
    // Capture once per mounted doc id (parent mounts with `key={doc.id}`).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [doc.id]);

  const initialContentRaw = useMemo(() => {
    const useDraft = !isFolder && (draftOnly || Boolean(doc.has_draft));
    return (useDraft ? doc.draft_content : doc.content) ?? "";
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [doc.id]);

  // Blank out the default placeholder title on a fresh untouched draft so typing starts immediately.
  const [title, setTitle] = useState(() =>
    !isFolder &&
    draftOnly &&
    initialSnap.title === untitledFallback &&
    !initialSnap.content &&
    (isNewlyCreated || !doc.draft_content.trim())
      ? ""
      : initialSnap.title
  );
  const [category, setCategory] = useState<ProjectDocCategory>(initialSnap.category);
  const [parentIdStr, setParentIdStr] = useState(
    initialSnap.parentId !== null && initialSnap.parentId > 0 ? String(initialSnap.parentId) : ""
  );
  const [summary, setSummary] = useState(initialSnap.summary);
  const [content, setContent] = useState(initialContentRaw);
  const [sourceMode, setSourceMode] = useState(false);

  const [savedSnap, setSavedSnap] = useState<DocSnapshot>(initialSnap);
  const [hasPersistedDraft, setHasPersistedDraft] = useState<boolean>(
    !isFolder && (draftOnly || Boolean(doc.has_draft))
  );
  const [saveStatus, setSaveStatus] = useState<SaveStatus>("idle");
  const [savedTimeText, setSavedTimeText] = useState<string>(() =>
    !isFolder && (draftOnly || doc.has_draft) && doc.draft_updated_at > 0
      ? formatClockHHMMSS(new Date(doc.draft_updated_at * 1000))
      : ""
  );
  const [lastSaveMode, setLastSaveMode] = useState<SaveMode>("auto");
  const [publishing, setPublishing] = useState(false);

  const [editorInstance, setEditorInstance] = useState<Editor | null>(null);
  const [liveHeadings, setLiveHeadings] = useState<DocOutlineHeading[]>(() =>
    extractOutlineFromMarkdown(initialContentRaw)
  );
  const [activeHeadingIdx, setActiveHeadingIdx] = useState(0);

  const paperScrollRef = useRef<HTMLDivElement>(null);
  const paperSheetRef = useRef<HTMLDivElement>(null);
  const titleInputRef = useRef<HTMLInputElement>(null);
  const sourceTextareaRef = useRef<HTMLTextAreaElement>(null);

  const savedSnapRef = useRef<DocSnapshot>(initialSnap);
  const latestDocRef = useRef<ProjectDoc>(doc);
  latestDocRef.current = doc;

  const composingRef = useRef(false);
  const unmountedRef = useRef(false);
  const skipUnmountFlushRef = useRef(false);
  const debounceTimerRef = useRef<number | null>(null);
  const inFlightRef = useRef<Promise<ProjectDoc | null> | null>(null);
  const queuedAutoSaveRef = useRef(false);

  useEffect(() => {
    if (isNewlyCreated || (draftOnly && !title.trim()) || isFolder) {
      window.setTimeout(() => titleInputRef.current?.focus(), 0);
    }
    // Only focus when switching to a newly mounted doc id.
    // eslint-disable-next-line react-hooks/exhaustive-deps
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
      title:
        title.trim() ||
        (isFolder || !draftOnly ? latestDocRef.current.title || untitledFallback : untitledFallback),
      category,
      parentId: parsedParentId,
      summary: summary.trim(),
      content: content.trim(),
    }),
    [title, isFolder, draftOnly, untitledFallback, category, parsedParentId, summary, content]
  );

  const latestRef = useRef({
    docId: doc.id,
    isFolder,
    rawTitle: title,
    snap: currentSnap,
  });
  latestRef.current = {
    docId: doc.id,
    isFolder,
    rawTitle: title,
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

  /** Save changes strictly into draft shadow columns for docs (or directly for folders). */
  const performDraftSave = useCallback(
    async (mode: SaveMode): Promise<ProjectDoc | null> => {
      clearDebounceTimer();
      if (skipUnmountFlushRef.current) return null;

      if (inFlightRef.current) {
        if (mode === "auto") {
          queuedAutoSaveRef.current = true;
          return null;
        }
        await inFlightRef.current;
        if (skipUnmountFlushRef.current) return null;
      }

      const { docId, isFolder: folderMode, snap } = latestRef.current;
      const dirtyNow = !snapshotsEqual(snap, savedSnapRef.current, folderMode);
      if (!dirtyNow) {
        return latestDocRef.current;
      }

      if (!unmountedRef.current) {
        setSaveStatus("saving");
      }

      const task = (async (): Promise<ProjectDoc | null> => {
        try {
          const updated = folderMode
            ? await ipc.updateProjectDoc(docId, {
                parent_id: snap.parentId,
                title: snap.title,
                summary: snap.summary,
              })
            : await ipc.saveProjectDocDraft(docId, {
                parent_id: snap.parentId,
                title: snap.title,
                category: snap.category,
                summary: snap.summary,
                content: snap.content,
              });
          savedSnapRef.current = snap;
          latestDocRef.current = updated;
          upsertProjectDoc(updated);
          if (!unmountedRef.current) {
            setSavedSnap(snap);
            if (!folderMode) setHasPersistedDraft(draftOnly || Boolean(updated.has_draft));
            setSaveStatus("saved");
            setSavedTimeText(formatClockHHMMSS(new Date()));
            setLastSaveMode(mode);
          }
          return updated;
        } catch (e) {
          if (!unmountedRef.current) {
            setSaveStatus("error");
            if (mode !== "auto") {
              toast((e as Error).message);
            }
          }
          return null;
        } finally {
          inFlightRef.current = null;
          if (queuedAutoSaveRef.current && !unmountedRef.current && !skipUnmountFlushRef.current) {
            queuedAutoSaveRef.current = false;
            const stillDirty = !snapshotsEqual(
              latestRef.current.snap,
              savedSnapRef.current,
              latestRef.current.isFolder
            );
            if (stillDirty) {
              void performDraftSave("auto");
            }
          }
        }
      })();

      inFlightRef.current = task;
      return task;
    },
    [clearDebounceTimer, toast, upsertProjectDoc]
  );

  // Debounced continuous draft auto-save whenever local fields differ from last saved draft snapshot.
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
        void performDraftSave("auto");
      }, delayMs);
    };
    schedule(AUTO_SAVE_DEBOUNCE_MS);
    return clearDebounceTimer;
  }, [currentSnap, isDirty, clearDebounceTimer, performDraftSave]);

  // Flush pending draft edits when window hides or closes.
  useEffect(() => {
    const flushNow = () => {
      if (skipUnmountFlushRef.current) return;
      const { isFolder: folderMode, snap } = latestRef.current;
      if (!snapshotsEqual(snap, savedSnapRef.current, folderMode)) {
        void performDraftSave("auto");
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
  }, [performDraftSave]);

  // Flush pending draft edits on unmount (switching docs or tabs) unless explicitly published/discarded.
  useEffect(() => {
    unmountedRef.current = false;
    return () => {
      unmountedRef.current = true;
      clearDebounceTimer();
      if (skipUnmountFlushRef.current) return;
      const { docId, isFolder: folderMode, snap } = latestRef.current;
      if (!snapshotsEqual(snap, savedSnapRef.current, folderMode)) {
        const req = folderMode
          ? ipc.updateProjectDoc(docId, {
              parent_id: snap.parentId,
              title: snap.title,
              summary: snap.summary,
            })
          : ipc.saveProjectDocDraft(docId, {
              parent_id: snap.parentId,
              title: snap.title,
              category: snap.category,
              summary: snap.summary,
              content: snap.content,
            });
        void req.then((updated) => upsertProjectDoc(updated)).catch(() => {
          // ignore unmount background flush failure
        });
      }
    };
  }, [clearDebounceTimer, upsertProjectDoc]);

  /** Confirm & publish draft into formal published version visible to readers & Agents. */
  const handlePublish = useCallback(async () => {
    if (publishing) return;
    const { docId, isFolder: folderMode, rawTitle, snap } = latestRef.current;

    if (folderMode) {
      setPublishing(true);
      try {
        const saved = await performDraftSave("manual");
        skipUnmountFlushRef.current = true;
        onDone(saved ?? latestDocRef.current);
      } finally {
        if (!unmountedRef.current) setPublishing(false);
      }
      return;
    }

    const cleanTitle = rawTitle.trim();
    if (!cleanTitle) {
      toast(t("projectSpace:toast.titleRequired"));
      titleInputRef.current?.focus();
      return;
    }

    setPublishing(true);
    clearDebounceTimer();
    try {
      if (inFlightRef.current) {
        await inFlightRef.current;
      }
      const published = await ipc.publishProjectDoc(docId, {
        parent_id: snap.parentId,
        title: cleanTitle,
        category: snap.category,
        summary: snap.summary,
        content: snap.content,
      });
      skipUnmountFlushRef.current = true;
      savedSnapRef.current = {
        title: published.title,
        category: (published.category as ProjectDocCategory) || "design",
        parentId: published.parent_id ?? null,
        summary: published.summary,
        content: published.content.trim(),
      };
      latestDocRef.current = published;
      upsertProjectDoc(published);
      toast(
        t("projectSpace:toast.published", {
          title: published.title,
          version: published.version,
        })
      );
      onDone(published);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      if (!unmountedRef.current) {
        setPublishing(false);
      }
    }
  }, [publishing, clearDebounceTimer, performDraftSave, toast, t, upsertProjectDoc, onDone]);

  /** Keep draft safely auto-saved and exit back to the untouched formal published view. */
  const handleExitToFormal = useCallback(async () => {
    if (publishing) return;
    setPublishing(true);
    try {
      const saved = await performDraftSave("auto");
      skipUnmountFlushRef.current = true;
      onDone(saved ?? latestDocRef.current);
    } finally {
      if (!unmountedRef.current) {
        setPublishing(false);
      }
    }
  }, [publishing, performDraftSave, onDone]);

  /** Discard pending draft edits (or delete unpublished draft doc) with confirmation. */
  const handleRequestDiscardDraft = useCallback(() => {
    const targetDoc = latestDocRef.current;
    const isUnpublished = isDocDraftOnly(targetDoc);
    const displayTitle =
      latestRef.current.rawTitle.trim() || getDocDisplayTitle(targetDoc) || untitledFallback;
    openModal({
      type: "confirm",
      title: isUnpublished
        ? t("projectSpace:inline.deleteDraftTitle")
        : t("projectSpace:inline.discardDraftTitle"),
      message: isUnpublished
        ? t("projectSpace:inline.deleteDraftConfirm", { title: displayTitle })
        : t("projectSpace:inline.discardDraftConfirm", { title: targetDoc.title }),
      danger: true,
      confirmLabel: isUnpublished
        ? t("projectSpace:inline.deleteDraftBtn")
        : t("projectSpace:inline.discardDraftBtn"),
      onConfirm: async () => {
        skipUnmountFlushRef.current = true;
        queuedAutoSaveRef.current = false;
        clearDebounceTimer();
        if (inFlightRef.current) {
          await inFlightRef.current;
        }
        const remaining = await ipc.discardProjectDocDraft(targetDoc.id);
        if (remaining) {
          upsertProjectDoc(remaining);
          toast(t("projectSpace:toast.draftDiscarded"));
          onDone(remaining);
        } else {
          toast(t("projectSpace:toast.draftDeleted", { title: displayTitle }));
          onDraftDeleted?.(targetDoc);
        }
      },
    });
  }, [
    openModal,
    t,
    untitledFallback,
    clearDebounceTimer,
    upsertProjectDoc,
    toast,
    onDone,
    onDraftDeleted,
  ]);

  // Global Cmd+S / Ctrl+S flushes draft save immediately without publishing or leaving editor.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void performDraftSave("manual");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [performDraftSave]);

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
  const docKey = String(doc.id);
  const showDraftState = !isFolder && (draftOnly || hasPersistedDraft || isDirty);

  const renderStatusPill = () => {
    if (saveStatus === "error") {
      return (
        <button
          type="button"
          className="pinline-status-pill is-error"
          onClick={() => void performDraftSave("manual")}
        >
          <span className="pinline-status-dot" />
          {isFolder ? t("projectSpace:inline.saveFailed") : t("projectSpace:inline.draftSaveFailed")}
        </button>
      );
    }
    if (saveStatus === "saving") {
      return (
        <span className="pinline-status-pill is-saving">
          <span className="pinline-status-dot" />
          {isFolder ? t("projectSpace:inline.saving") : t("projectSpace:inline.draftSaving")}
        </span>
      );
    }
    if (isDirty) {
      return (
        <span className="pinline-status-pill is-dirty">
          <span className="pinline-status-dot" />
          {isFolder ? t("projectSpace:inline.unsaved") : t("projectSpace:inline.draftEditing")}
        </span>
      );
    }
    if (showDraftState) {
      const label = savedTimeText
        ? compact
          ? t("projectSpace:inline.draftAutoSavedShort", { time: savedTimeText })
          : lastSaveMode === "manual"
            ? t("projectSpace:inline.draftSavedAt", { time: savedTimeText })
            : t("projectSpace:inline.draftAutoSavedAt", { time: savedTimeText })
        : t("projectSpace:inline.draftUnpublished");
      return (
        <span className="pinline-status-pill is-dirty">
          <span className="pinline-status-dot" />
          {label}
        </span>
      );
    }
    return (
      <span className="pinline-status-pill">
        <span className="pinline-status-dot" />
        {!isFolder
          ? `${t("projectSpace:versionBadge", { version: doc.version })} · ${t("projectSpace:inline.saved")}`
          : savedTimeText
            ? t("projectSpace:inline.autoSavedAt", { time: savedTimeText })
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
              {title.trim() || getDocDisplayTitle(doc) || untitledFallback}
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

          {!isFolder && draftOnly && (
            <button
              type="button"
              className="btn btn-sm btn-danger-ghost"
              disabled={publishing}
              onClick={handleRequestDiscardDraft}
            >
              {t("projectSpace:inline.deleteDraftBtn")}
            </button>
          )}

          {!isFolder && !draftOnly && (
            <>
              {(hasPersistedDraft || isDirty) && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={publishing}
                  onClick={handleRequestDiscardDraft}
                >
                  {t("projectSpace:inline.discardDraftBtn")}
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm"
                disabled={publishing}
                onClick={() => void handleExitToFormal()}
              >
                {t("projectSpace:inline.exitToFormalBtn")}
              </button>
            </>
          )}

          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={publishing}
            onClick={() => void handlePublish()}
          >
            {isFolder ? t("projectSpace:inline.doneBtn") : t("projectSpace:inline.publishBtn")}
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
            {!isFolder && !draftOnly && presence && (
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
                autoFocus={isFolder || isNewlyCreated || (draftOnly && !title.trim())}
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
