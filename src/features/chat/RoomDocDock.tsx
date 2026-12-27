import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import type { Editor } from "@tiptap/core";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  collectSelfAndDescendantIds,
  normalizeRoomDocRelation,
  roomDocRelationI18nKey,
  type CanonicalRoomDocRelation,
} from "@/features/chat/roomDocLineage";
import { BlockHandleOverlay } from "@/features/projectSpace/editor/BlockHandleOverlay";
import { DocOutlineNav } from "@/features/projectSpace/editor/DocOutlineNav";
import { extractOutlineFromMarkdown } from "@/features/projectSpace/editor/docOutline";
import { EditorToolbarRibbon } from "@/features/projectSpace/editor/EditorToolbarRibbon";
import { RichDocEditor } from "@/features/projectSpace/editor/RichDocEditor";
import type { DocOutlineHeading } from "@/features/projectSpace/editor/types";
import { ipc } from "@/shared/api/ipcClient";
import type { ProjectDocCategory, Room, RoomDoc } from "@/shared/types/domain";
import { CopyButton } from "@/shared/ui/CopyButton";
import { DocDiffPanel } from "@/shared/ui/DocDiffPanel";
import {
  BookOpenIcon,
  ChatRailIcon,
  ChevronRightIcon,
  FileTextIcon,
  OutlineIcon,
} from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { Select } from "@/shared/ui/Select";
import { formatFullDateTime, resolveSelfNickname } from "@/shared/utils/formatters";

const AUTO_SAVE_DEBOUNCE_MS = 600;
const CATEGORIES: ProjectDocCategory[] = ["design", "contract", "decision", "experience", "note"];
const EMPTY_DOCS: RoomDoc[] = [];

interface RoomDocSnapshot {
  title: string;
  category: ProjectDocCategory;
  summary: string;
  content: string;
}

function formatClockHHMMSS(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function snapshotsEqual(a: RoomDocSnapshot, b: RoomDocSnapshot): boolean {
  return (
    a.title === b.title &&
    a.category === b.category &&
    a.summary === b.summary &&
    a.content === b.content
  );
}

interface RoomDocEditorPaneProps {
  room: Room;
  doc: RoomDoc;
  onDone: (latest: RoomDoc) => void;
}

const RoomDocEditorPane: React.FC<RoomDocEditorPaneProps> = ({ room, doc, onDone }) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const upsertRoomDoc = useAppStore((s) => s.upsertRoomDoc);
  const toast = useAppStore((s) => s.toast);

  const initialSnap = useMemo<RoomDocSnapshot>(
    () => ({
      title: (doc.title || "").trim(),
      category: ((doc.category || "design") as ProjectDocCategory),
      summary: (doc.summary || "").trim(),
      content: (doc.content || "").trim(),
    }),
    // Capture once per mounted doc id (`key={doc.id}`).
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [doc.id]
  );

  const [title, setTitle] = useState(doc.title || "");
  const [category, setCategory] = useState<ProjectDocCategory>(initialSnap.category);
  const [summary, setSummary] = useState(doc.summary || "");
  const [content, setContent] = useState(doc.content || "");
  const [sourceMode, setSourceMode] = useState(false);
  const [showToc, setShowToc] = useState(false);

  const [savedSnap, setSavedSnap] = useState<RoomDocSnapshot>(initialSnap);
  const [saveStatus, setSaveStatus] = useState<"idle" | "saving" | "saved" | "error">("idle");
  const [savedTimeText, setSavedTimeText] = useState("");
  const [finishing, setFinishing] = useState(false);

  const [editorInstance, setEditorInstance] = useState<Editor | null>(null);
  const [liveHeadings, setLiveHeadings] = useState<DocOutlineHeading[]>(() =>
    extractOutlineFromMarkdown(doc.content || "")
  );
  const [activeHeadingIdx, setActiveHeadingIdx] = useState(0);

  const paperScrollRef = useRef<HTMLDivElement>(null);
  const paperSheetRef = useRef<HTMLDivElement>(null);
  const sourceTextareaRef = useRef<HTMLTextAreaElement>(null);
  const composingRef = useRef(false);
  const savingInFlightRef = useRef(false);
  const hadSessionChangesRef = useRef(false);
  const latestDocRef = useRef<RoomDoc>(doc);

  const selfName = useMemo(
    () => resolveSelfNickname(rooms, room.id, t("common:labels.meShort")),
    [rooms, room.id, t]
  );

  const currentSnap = useMemo<RoomDocSnapshot>(
    () => ({
      title: title.trim(),
      category,
      summary: summary.trim(),
      content: content.trim(),
    }),
    [title, category, summary, content]
  );

  const isDirty = useMemo(
    () => !snapshotsEqual(currentSnap, savedSnap),
    [currentSnap, savedSnap]
  );

  const stateRef = useRef({ currentSnap, savedSnap, isDirty, selfName });
  stateRef.current = { currentSnap, savedSnap, isDirty, selfName };

  useEffect(() => {
    setLiveHeadings(extractOutlineFromMarkdown(content));
  }, [content]);

  const performSave = useCallback(
    async (bumpVersion: boolean): Promise<RoomDoc | null> => {
      const { currentSnap: snap, isDirty: dirty, selfName: author } = stateRef.current;
      if (!dirty && !bumpVersion) return latestDocRef.current;
      if (!dirty && bumpVersion && !hadSessionChangesRef.current) {
        return latestDocRef.current;
      }
      if (savingInFlightRef.current && !bumpVersion) return null;

      savingInFlightRef.current = true;
      setSaveStatus("saving");
      try {
        const updated = await ipc.updateRoomDoc(room.id, doc.id, {
          title: snap.title || latestDocRef.current.title || t("projectSpace:inline.untitledDoc"),
          category: snap.category,
          summary: snap.summary,
          content: snap.content,
          author_name: author,
          bump_version: bumpVersion,
        });
        latestDocRef.current = updated;
        upsertRoomDoc(updated);
        hadSessionChangesRef.current = true;
        setSavedSnap(snap);
        setSaveStatus("saved");
        setSavedTimeText(formatClockHHMMSS(new Date()));
        return updated;
      } catch (e) {
        setSaveStatus("error");
        if (bumpVersion) {
          toast((e as Error).message);
        }
        return null;
      } finally {
        savingInFlightRef.current = false;
      }
    },
    [room.id, doc.id, upsertRoomDoc, toast, t]
  );

  useEffect(() => {
    if (!isDirty) return;
    const timer = window.setTimeout(() => {
      if (composingRef.current) return;
      void performSave(false);
    }, AUTO_SAVE_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [isDirty, currentSnap, performSave]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void performSave(false);
      }
    };
    const onVisChange = () => {
      if (document.visibilityState === "hidden" && stateRef.current.isDirty) {
        void performSave(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    document.addEventListener("visibilitychange", onVisChange);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("visibilitychange", onVisChange);
      if (stateRef.current.isDirty) {
        const snap = stateRef.current.currentSnap;
        void ipc
          .updateRoomDoc(room.id, doc.id, {
            title: snap.title || latestDocRef.current.title || t("projectSpace:inline.untitledDoc"),
            category: snap.category,
            summary: snap.summary,
            content: snap.content,
            author_name: stateRef.current.selfName,
            bump_version: false,
          })
          .catch(() => {});
      }
    };
  }, [performSave, room.id, doc.id, t]);

  const handleFinish = async () => {
    if (finishing) return;
    setFinishing(true);
    try {
      const shouldBump = stateRef.current.isDirty || hadSessionChangesRef.current;
      const updated = shouldBump ? await performSave(true) : latestDocRef.current;
      if (updated) {
        onDone(updated);
      }
    } finally {
      setFinishing(false);
    }
  };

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

  const charCount = content.replace(/\s+/g, "").length;

  return (
    <div
      className="pdoc-editor-stage is-compact"
      onCompositionStart={() => {
        composingRef.current = true;
      }}
      onCompositionEnd={() => {
        composingRef.current = false;
      }}
    >
      <div className="pdoc-stage-topbar">
        <div className="pdoc-stage-topbar-left">
          {saveStatus === "error" ? (
            <button
              type="button"
              className="pinline-status-pill is-error"
              onClick={() => void performSave(false)}
            >
              <span className="pinline-status-dot" />
              {t("projectSpace:inline.saveFailed")}
            </button>
          ) : saveStatus === "saving" ? (
            <span className="pinline-status-pill is-saving">
              <span className="pinline-status-dot" />
              {t("projectSpace:inline.saving")}
            </span>
          ) : isDirty ? (
            <span className="pinline-status-pill is-dirty">
              <span className="pinline-status-dot" />
              {t("projectSpace:inline.unsaved")}
            </span>
          ) : (
            <span className="pinline-status-pill">
              <span className="pinline-status-dot" />
              {savedTimeText
                ? t("chat:roomDocs.dock.autoSavedShort", { time: savedTimeText })
                : `v${doc.version} · ${t("projectSpace:inline.saved")}`}
            </span>
          )}
        </div>

        <div className="pdoc-stage-topbar-right">
          <div style={{ width: 96 }}>
            <Select
              value={category}
              onChange={(v) => setCategory(v as ProjectDocCategory)}
              options={CATEGORIES.map((c) => ({
                value: c,
                label: t(`projectSpace:categories.${c}`),
              }))}
            />
          </div>

          <button
            type="button"
            className={`pdoc-topbar-ghost-btn ${sourceMode ? "is-active" : ""}`}
            onClick={() => setSourceMode((v) => !v)}
          >
            {sourceMode
              ? t("projectSpace:editor.visualMode")
              : t("projectSpace:editor.sourceMode")}
          </button>

          <button
            type="button"
            className={`pdoc-topbar-icon-btn ${showToc ? "is-active" : ""}`}
            title={
              showToc
                ? t("projectSpace:editor.collapseToc")
                : t("projectSpace:editor.expandToc")
            }
            onClick={() => setShowToc((v) => !v)}
          >
            <OutlineIcon size={15} />
          </button>

          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={finishing}
            onClick={() => void handleFinish()}
          >
            {finishing ? t("projectSpace:inline.saving") : t("projectSpace:inline.doneBtn")}
          </button>
        </div>
      </div>

      {!sourceMode && <EditorToolbarRibbon editor={editorInstance} compact />}

      <div className="pdoc-stage-main">
        <div className="pdoc-paper-scroll" ref={paperScrollRef}>
          <div ref={paperSheetRef} className="pdoc-paper-sheet is-compact">
            {!sourceMode && (
              <BlockHandleOverlay
                editor={editorInstance}
                containerRef={paperSheetRef}
                compact
              />
            )}

            <div className="pinline-title-row">
              <input
                type="text"
                className="pdoc-paper-title-input"
                value={title}
                placeholder={t("projectSpace:fields.titlePlaceholder")}
                onChange={(e) => setTitle(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    if (sourceMode) sourceTextareaRef.current?.focus();
                    else editorInstance?.commands.focus("start");
                  }
                }}
              />
            </div>

            <div className="pinline-summary-callout" style={{ marginTop: 8, marginBottom: 12 }}>
              <input
                type="text"
                className="pinline-summary-ghost"
                value={summary}
                placeholder={t("projectSpace:fields.summaryPlaceholder")}
                onChange={(e) => setSummary(e.target.value)}
              />
            </div>

            {sourceMode ? (
              <textarea
                ref={sourceTextareaRef}
                className="pdoc-source-textarea"
                value={content}
                placeholder={t("projectSpace:fields.contentPlaceholder")}
                onChange={(e) => setContent(e.target.value)}
              />
            ) : (
              <RichDocEditor
                docKey={`rdoc-${doc.id}`}
                markdown={content}
                placeholder={t("projectSpace:fields.contentPlaceholder")}
                onChangeMarkdown={setContent}
                onOutlineChange={setLiveHeadings}
                onEditorReady={setEditorInstance}
              />
            )}
          </div>

          <div className="pdoc-paper-wordcount">
            {t("projectSpace:inline.charCount", { count: charCount })}
          </div>
        </div>

        <DocOutlineNav
          headings={liveHeadings}
          activeIndex={activeHeadingIdx}
          collapsed={!showToc}
          onToggle={() => setShowToc((v) => !v)}
          onSelect={handleJumpHeading}
        />
      </div>
    </div>
  );
};

interface RoomDocDockProps {
  room: Room;
  docId: number;
  onCollapse: () => void;
}

/**
 * Left side-panel viewer & inline editor for room-scoped collaborative documents,
 * allowing users to inspect/revise an agent's artifact side-by-side with the live group chat
 * and explicitly promote/sync it into Project Space when ready.
 */
export const RoomDocDock: React.FC<RoomDocDockProps> = ({ room, docId, onCollapse }) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const roomDocs = useAppStore((s) => s.roomDocsByRoom[room.id] || EMPTY_DOCS);
  const setRoomDocs = useAppStore((s) => s.setRoomDocs);
  const upsertRoomDoc = useAppStore((s) => s.upsertRoomDoc);
  const removeRoomDoc = useAppStore((s) => s.removeRoomDoc);
  const openRoomDocDock = useAppStore((s) => s.openRoomDocDock);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [showList, setShowList] = useState(false);
  const [editing, setEditing] = useState(false);
  const [diffMode, setDiffMode] = useState(false);
  const [loading, setLoading] = useState(false);
  const [editingLineage, setEditingLineage] = useState(false);
  const [savingLineage, setSavingLineage] = useState(false);
  const derivingRef = useRef(false);

  const isDissolved = Boolean(room.dissolved_at);
  const docById = useMemo(() => new Map(roomDocs.map((d) => [d.id, d])), [roomDocs]);
  const doc = useMemo(
    () => docById.get(docId) || null,
    [docById, docId]
  );
  const parentDoc = useMemo(
    () => (doc && doc.parent_doc_id !== null ? docById.get(doc.parent_doc_id) || null : null),
    [doc, docById]
  );
  const childDocs = useMemo(
    () => (doc ? roomDocs.filter((d) => d.parent_doc_id === doc.id) : EMPTY_DOCS),
    [doc, roomDocs]
  );
  const eligibleParents = useMemo(() => {
    if (!doc) return EMPTY_DOCS;
    const excluded = collectSelfAndDescendantIds(roomDocs, doc.id);
    return roomDocs.filter((d) => !excluded.has(d.id));
  }, [doc, roomDocs]);

  useEffect(() => {
    setShowList(false);
    setDiffMode(false);
    setEditingLineage(false);
    setEditing(Boolean(doc && !doc.content.trim() && !isDissolved));
    // Reset only when switching to another doc ID.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [docId, room.id]);

  const listRoomRevs = useCallback(
    () => ipc.listRoomDocRevisions(room.id, docId),
    [room.id, docId]
  );
  const loadRoomDiff = useCallback(
    (fromVer: number, toVer: number) =>
      ipc.diffRoomDocRevisions(room.id, docId, fromVer, toVer),
    [room.id, docId]
  );

  const handleUpdateLineage = async (
    nextParentId: number | null,
    nextRelation: CanonicalRoomDocRelation
  ) => {
    if (!doc || savingLineage || isDissolved) return;
    setSavingLineage(true);
    try {
      const updated = await ipc.updateRoomDoc(room.id, doc.id, {
        parent_doc_id: nextParentId,
        relation: nextParentId !== null ? nextRelation : "",
        bump_version: false,
      });
      upsertRoomDoc(updated);
      toast(
        nextParentId !== null
          ? t("chat:roomDocs.lineage.parentUpdatedToast")
          : t("chat:roomDocs.lineage.parentClearedToast")
      );
      if (nextParentId === null) {
        setEditingLineage(false);
      }
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSavingLineage(false);
    }
  };

  const handleDeriveChildDoc = async () => {
    if (!doc || derivingRef.current || isDissolved) return;
    derivingRef.current = true;
    try {
      const selfName = resolveSelfNickname(rooms, room.id, t("common:labels.meShort"));
      const created = await ipc.createRoomDoc(room.id, {
        title: t("projectSpace:inline.untitledDoc"),
        category: "design",
        summary: "",
        content: "",
        author_agent_id: "user",
        author_name: selfName,
        parent_doc_id: doc.id,
        relation: "derived",
      });
      upsertRoomDoc(created);
      openRoomDocDock(room.id, created.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      derivingRef.current = false;
    }
  };

  useEffect(() => {
    if (doc) return;
    let cancelled = false;
    setLoading(true);
    void ipc
      .listRoomDocs(room.id)
      .then((list) => {
        if (!cancelled) setRoomDocs(room.id, list);
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [doc, room.id, setRoomDocs]);

  const handleDelete = (target: RoomDoc) => {
    openModal({
      type: "confirm",
      title: t("chat:roomDocs.deleteTitle"),
      message: t("chat:roomDocs.deleteConfirm", { title: target.title }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        await ipc.deleteRoomDoc(room.id, target.id);
        removeRoomDoc(room.id, target.id);
        toast(t("chat:roomDocs.deletedToast", { title: target.title }));
      },
    });
  };

  const hasUnpromotedUpdates = Boolean(
    doc && doc.promoted_project_doc_id !== null && doc.version > doc.promoted_version
  );
  const isPromotedSynced = Boolean(
    doc && doc.promoted_project_doc_id !== null && !hasUnpromotedUpdates
  );
  const canViewDiff = Boolean(doc && doc.version > 1);

  const toggleDiffMode = () => {
    if (!canViewDiff) return;
    setShowList(false);
    setEditing(false);
    setDiffMode((v) => !v);
  };

  return (
    <div className="pspace-dock">
      <div className="pspace-dock-header">
        <div className="pspace-drawer-title" title={doc?.title || t("chat:roomDocs.dock.headerTitle")}>
          <FileTextIcon size={15} />
          <h3>{t("chat:roomDocs.dock.headerTitle")}</h3>
          {doc &&
            (canViewDiff ? (
              <button
                type="button"
                className={`pspace-meta-chip is-clickable ${diffMode ? "is-active" : ""}`}
                title={t("chat:roomDocs.diff.toggleTip")}
                onClick={toggleDiffMode}
              >
                v{doc.version}
              </button>
            ) : (
              <span className="pspace-meta-chip">v{doc.version}</span>
            ))}
          {doc &&
            (hasUnpromotedUpdates && canViewDiff ? (
              <button
                type="button"
                className={`msg-room-doc-status is-stale is-clickable ${diffMode ? "is-active" : ""}`}
                title={t("chat:roomDocs.diff.pendingSyncTip")}
                onClick={() => {
                  setShowList(false);
                  setEditing(false);
                  setDiffMode(true);
                }}
              >
                {t("chat:roomDocs.statusPendingSync")}
              </button>
            ) : (
              <span
                className={`msg-room-doc-status ${
                  hasUnpromotedUpdates
                    ? "is-stale"
                    : isPromotedSynced
                      ? "is-promoted"
                      : "is-room-only"
                }`}
              >
                {hasUnpromotedUpdates
                  ? t("chat:roomDocs.statusPendingSync")
                  : isPromotedSynced
                    ? t("chat:roomDocs.statusPromoted")
                    : t("chat:roomDocs.statusRoomOnly")}
              </span>
            ))}
        </div>

        <div className="pspace-dock-head-acts">
          <button
            type="button"
            className="btn btn-sm pspace-dock-collapse-btn"
            title={t("projectSpace:dock.collapseTip")}
            onClick={onCollapse}
          >
            <ChevronRightIcon size={12} className="pspace-flip-left" />
            <span>{t("projectSpace:dock.collapse")}</span>
          </button>
        </div>
      </div>

      <div className={`pspace-dock-body ${editing && !showList ? "is-editing-dock" : ""}`}>
        {showList ? (
          <div className="rdoc-dock-list">
            <div className="rdoc-dock-list-head">
              <span>{t("chat:roomDocs.dock.allDocsCount", { count: roomDocs.length })}</span>
              {doc && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => setShowList(false)}
                >
                  {t("common:actions.back")}
                </button>
              )}
            </div>
            {roomDocs.map((item) => {
              const itemStale =
                item.promoted_project_doc_id !== null && item.version > item.promoted_version;
              const itemPromoted = item.promoted_project_doc_id !== null && !itemStale;
              const itemParent =
                item.parent_doc_id !== null ? docById.get(item.parent_doc_id) || null : null;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`rdoc-dock-list-item ${item.id === docId ? "is-active" : ""}`}
                  onClick={() => {
                    openRoomDocDock(room.id, item.id);
                    setShowList(false);
                  }}
                >
                  <div className="rdoc-dock-list-title-row">
                    <span className="rdoc-dock-list-title">{item.title}</span>
                    <span className="msg-room-doc-ver">v{item.version}</span>
                    <span
                      className={`msg-room-doc-status ${
                        itemStale ? "is-stale" : itemPromoted ? "is-promoted" : "is-room-only"
                      }`}
                    >
                      {itemStale
                        ? t("chat:roomDocs.statusPendingSync")
                        : itemPromoted
                          ? t("chat:roomDocs.statusPromoted")
                          : t("chat:roomDocs.statusRoomOnly")}
                    </span>
                  </div>
                  {itemParent && (
                    <div className="rdoc-dock-list-lineage">
                      <span aria-hidden="true">↳</span>{" "}
                      {t(roomDocRelationI18nKey(item.relation))}{" "}
                      {t("chat:roomDocs.lineage.quotedTitle", { title: itemParent.title })}
                    </div>
                  )}
                  {item.summary && (
                    <div className="rdoc-dock-list-summary">{item.summary}</div>
                  )}
                </button>
              );
            })}
          </div>
        ) : !doc ? (
          <div className="memory-empty-state">
            {loading ? t("common:status.loading") : t("chat:roomDocs.dock.notFound")}
          </div>
        ) : editing && !isDissolved ? (
          <div className="pspace-drawer-detail is-editing-dock">
            <RoomDocEditorPane
              key={doc.id}
              room={room}
              doc={doc}
              onDone={() => setEditing(false)}
            />
          </div>
        ) : (
          <div className="pspace-drawer-detail">
            <div className="pspace-drawer-detail-bar rdoc-dock-bar">
              <div className="rdoc-dock-bar-left">
                {roomDocs.length > 1 && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => setShowList(true)}
                  >
                    ← {t("chat:roomDocs.dock.listBtn", { count: roomDocs.length })}
                  </button>
                )}
              </div>
              <div className="rdoc-dock-bar-right">
                {canViewDiff && (
                  <button
                    type="button"
                    className={`btn btn-sm ${diffMode ? "is-active-diff" : ""}`}
                    title={t("chat:roomDocs.diff.toggleTip")}
                    onClick={toggleDiffMode}
                  >
                    {diffMode ? t("chat:roomDocs.diff.backToBody") : t("chat:roomDocs.diff.compareBtn")}
                  </button>
                )}
                <CopyButton text={doc.content} className="btn btn-sm" />
                {!isDissolved && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => {
                      setDiffMode(false);
                      setEditing(true);
                    }}
                  >
                    {t("common:actions.edit")}
                  </button>
                )}
                {isPromotedSynced && doc.promoted_project_doc_id !== null ? (
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => openProjectSpaceDrawer(doc.promoted_project_doc_id)}
                  >
                    <BookOpenIcon size={12} />
                    <span>{t("chat:roomDocs.viewProjectDoc")}</span>
                  </button>
                ) : !isDissolved ? (
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => openModal({ type: "promoteRoomDoc", roomDoc: doc, room })}
                  >
                    {hasUnpromotedUpdates
                      ? t("chat:roomDocs.syncToProjectSpace")
                      : t("chat:roomDocs.promoteToProjectSpace")}
                  </button>
                ) : null}
                {!isDissolved && (
                  <button
                    type="button"
                    className="btn btn-sm btn-danger-ghost"
                    onClick={() => handleDelete(doc)}
                  >
                    {t("common:actions.delete")}
                  </button>
                )}
              </div>
            </div>

            <div className="rdoc-dock-reader">
              <h2 className="rdoc-dock-title">{doc.title}</h2>
              <div className="rdoc-dock-meta">
                <span className="msg-room-doc-cat">
                  {t(`projectSpace:categories.${doc.category}`, { defaultValue: doc.category })}
                </span>
                <span>#{doc.id} · v{doc.version}</span>
                {doc.author_name && (
                  <span>{t("chat:roomDocs.byAuthor", { author: doc.author_name })}</span>
                )}
                <span>{formatFullDateTime(doc.updated_at)}</span>
                {doc.source_msg_id && (
                  <button
                    type="button"
                    className="rdoc-dock-source-btn"
                    onClick={() => void jumpToMessage(room.id, doc.source_msg_id)}
                  >
                    <ChatRailIcon size={11.5} />
                    <span>{t("chat:roomDocs.locateSourceMsg", { id: doc.source_msg_id })}</span>
                  </button>
                )}
                {!isDissolved && eligibleParents.length > 0 && (
                  <button
                    type="button"
                    className={`rdoc-dock-source-btn ${editingLineage ? "is-active" : ""}`}
                    onClick={() => setEditingLineage((v) => !v)}
                  >
                    <span>
                      {parentDoc
                        ? t("chat:roomDocs.lineage.editLinkBtn")
                        : t("chat:roomDocs.lineage.linkParentBtn")}
                    </span>
                  </button>
                )}
                {!isDissolved && (
                  <button
                    type="button"
                    className="rdoc-dock-source-btn"
                    onClick={() => void handleDeriveChildDoc()}
                  >
                    <span>{t("chat:roomDocs.lineage.deriveNewBtn")}</span>
                  </button>
                )}
              </div>

              {(parentDoc || childDocs.length > 0 || editingLineage) && (
                <div className="rdoc-dock-lineage">
                  {parentDoc && (
                    <div className="rdoc-dock-lineage-line">
                      <button
                        type="button"
                        className="room-doc-lineage-btn"
                        title={t("chat:roomDocs.lineage.openParentTip", { title: parentDoc.title })}
                        onClick={() => openRoomDocDock(room.id, parentDoc.id)}
                      >
                        <span className="room-doc-lineage-arrow" aria-hidden="true">↳</span>
                        <span className="room-doc-lineage-verb">
                          {t(roomDocRelationI18nKey(doc.relation))}
                        </span>
                        <span className="room-doc-lineage-target">
                          {t("chat:roomDocs.lineage.quotedTitle", { title: parentDoc.title })}
                        </span>
                      </button>
                    </div>
                  )}

                  {childDocs.length > 0 && (
                    <div className="rdoc-dock-lineage-children">
                      <span className="rdoc-dock-lineage-label">
                        {t("chat:roomDocs.lineage.childrenLabel")}：
                      </span>
                      {childDocs.map((child) => (
                        <button
                          key={child.id}
                          type="button"
                          className="rdoc-dock-child-chip"
                          onClick={() => openRoomDocDock(room.id, child.id)}
                        >
                          <FileTextIcon size={11} />
                          <span>{child.title}</span>
                          <span className="rdoc-dock-child-ver">v{child.version}</span>
                        </button>
                      ))}
                    </div>
                  )}

                  {editingLineage && !isDissolved && (
                    <div className="rdoc-dock-lineage-editor">
                      <div className="rdoc-dock-lineage-select">
                        <Select
                          value={doc.parent_doc_id !== null ? String(doc.parent_doc_id) : ""}
                          disabled={savingLineage}
                          onChange={(val) => {
                            const nextParent = val ? Number(val) : null;
                            const nextRel = normalizeRoomDocRelation(doc.relation);
                            void handleUpdateLineage(nextParent, nextRel);
                          }}
                          options={[
                            { value: "", label: t("chat:roomDocs.lineage.parentNone") },
                            ...eligibleParents.map((cand) => ({
                              value: String(cand.id),
                              label: `#${cand.id} ${cand.title}`,
                            })),
                          ]}
                        />
                      </div>
                      {doc.parent_doc_id !== null && (
                        <div className="rdoc-dock-lineage-rel-select">
                          <Select
                            value={normalizeRoomDocRelation(doc.relation)}
                            disabled={savingLineage}
                            onChange={(val) => {
                              void handleUpdateLineage(
                                doc.parent_doc_id,
                                normalizeRoomDocRelation(val)
                              );
                            }}
                            options={[
                              { value: "derived", label: t("chat:roomDocs.lineage.relationDerived") },
                              { value: "review", label: t("chat:roomDocs.lineage.relationReview") },
                              { value: "reference", label: t("chat:roomDocs.lineage.relationReference") },
                            ]}
                          />
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}

              {diffMode && canViewDiff ? (
                <DocDiffPanel
                  docId={doc.id}
                  currentVersion={doc.version}
                  defaultFromVersion={hasUnpromotedUpdates ? doc.promoted_version : null}
                  promotedVersion={
                    doc.promoted_project_doc_id !== null ? doc.promoted_version : null
                  }
                  listRevisions={listRoomRevs}
                  loadDiff={loadRoomDiff}
                  onClose={() => setDiffMode(false)}
                  compact
                />
              ) : (
                <>
                  {doc.summary && (
                    <div className="rdoc-dock-summary-box">{doc.summary}</div>
                  )}

                  <div className="rdoc-dock-markdown">
                    <MarkdownView content={doc.content} baseCwd={room.cwd} />
                  </div>
                </>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
