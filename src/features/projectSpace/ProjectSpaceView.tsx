import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useDocPresenceMap } from "@/features/projectSpace/docPresence";
import { ProjectDocInlineEditor } from "@/features/projectSpace/ProjectDocInlineEditor";
import { ProjectDocReaderStage } from "@/features/projectSpace/ProjectDocReaderStage";
import { ProjectDocTree } from "@/features/projectSpace/ProjectDocTree";
import { ProjectFolderStage } from "@/features/projectSpace/ProjectFolderStage";
import { ipc } from "@/shared/api/ipcClient";
import { useResizablePane } from "@/shared/hooks/useResizablePane";
import type {
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocNodeType,
} from "@/shared/types/domain";
import { BookOpenIcon, FileTextIcon, FolderPlusIcon } from "@/shared/ui/Icons";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { formatDocContributors, resolveSelfNickname } from "@/shared/utils/formatters";
import {
  buildDocChildrenMap,
  countReadableDocs,
  getDocAncestors,
  getDocDisplayTitle,
  getFirstSelectableNode,
  isDocDraftOnly,
  isDocFolder,
  planDocMovePatches,
} from "@/shared/utils/projectDocTree";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

const FILTER_TABS: Array<"all" | ProjectDocCategory> = [
  "all",
  "design",
  "contract",
  "decision",
  "experience",
  "note",
];

interface ProjectSpaceViewProps {
  rootWorkspaceId: string;
}

export const ProjectSpaceView: React.FC<ProjectSpaceViewProps> = ({ rootWorkspaceId }) => {
  const { t } = useTranslation(["projectSpace", "common", "chat"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const rooms = useAppStore((s) => s.rooms);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const selectedDocId = useAppStore((s) => s.projectSpaceSelectedDocId);

  const selectProjectSpaceDoc = useAppStore((s) => s.selectProjectSpaceDoc);
  const upsertProjectDoc = useAppStore((s) => s.upsertProjectDoc);
  const backToProjectSpaceHome = useAppStore((s) => s.backToProjectSpaceHome);
  const dismissDocCitation = useAppStore((s) => s.dismissDocCitation);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const [catFilter, setCatFilter] = useState<"all" | ProjectDocCategory>("all");
  const [editingDocId, setEditingDocId] = useState<number | null>(null);
  const [justCreatedDocId, setJustCreatedDocId] = useState<number | null>(null);
  const creatingDocRef = useRef(false);
  const [showToc, setShowToc] = useState<boolean>(() => {
    try {
      return localStorage.getItem("one_pspace_show_toc") !== "0";
    } catch {
      return true;
    }
  });

  const toggleToc = useCallback(() => {
    setShowToc((prev) => {
      const next = !prev;
      try {
        localStorage.setItem("one_pspace_show_toc", next ? "1" : "0");
      } catch {
        // ignore storage errors
      }
      return next;
    });
  }, []);

  const outlinePane = useResizablePane({
    storageKey: "one_pspace_outline_width",
    direction: "x",
    defaultSize: 272,
    minSize: 216,
    getMaxSize: () => Math.min(420, window.innerWidth - 68 - 440),
  });

  const rootWs = useMemo(
    () => resolveRootWorkspace(workspaces, rootWorkspaceId),
    [workspaces, rootWorkspaceId]
  );
  const effectiveRootId = rootWs?.id || rootWorkspaceId;
  const rootName = rootWs?.name || t("common:labels.defaultWorkspace");

  const rootDocs = useMemo(
    () => projectDocs.filter((d) => d.root_workspace_id === effectiveRootId),
    [projectDocs, effectiveRootId]
  );

  const readableDocCount = useMemo(() => countReadableDocs(rootDocs), [rootDocs]);
  const childrenMap = useMemo(() => buildDocChildrenMap(rootDocs), [rootDocs]);
  const presenceMap = useDocPresenceMap(effectiveRootId, rootDocs);

  const activeDoc: ProjectDoc | null = useMemo(() => {
    if (selectedDocId !== null) {
      const exact = rootDocs.find((d) => d.id === selectedDocId);
      if (exact) return exact;
    }
    return getFirstSelectableNode(rootDocs);
  }, [rootDocs, selectedDocId]);

  // Unpublished drafts (`status === "draft"`) always open directly in the draft editor so they
  // are never mistaken for a formal published document before explicit confirmation.
  const isEditingActive = Boolean(
    activeDoc && (editingDocId === activeDoc.id || isDocDraftOnly(activeDoc))
  );

  useEffect(() => {
    if (activeDoc && activeDoc.id !== selectedDocId) {
      selectProjectSpaceDoc(activeDoc.id);
    }
  }, [activeDoc, selectedDocId, selectProjectSpaceDoc]);

  useEffect(() => {
    if (editingDocId !== null && activeDoc?.id !== editingDocId) {
      setEditingDocId(null);
      setJustCreatedDocId(null);
    }
  }, [activeDoc?.id, editingDocId]);

  useEffect(() => {
    setEditingDocId(null);
    setJustCreatedDocId(null);
  }, [effectiveRootId]);

  const activeAncestors = useMemo(
    () => (activeDoc ? getDocAncestors(rootDocs, activeDoc.id) : []),
    [rootDocs, activeDoc]
  );
  const activeChildren = useMemo(
    () => (activeDoc ? childrenMap.get(activeDoc.id) || [] : []),
    [childrenMap, activeDoc]
  );
  const activePresence = activeDoc ? presenceMap.get(activeDoc.id) || null : null;

  const renderBreadcrumb = (inTopbar = false) =>
    activeDoc ? (
      <nav
        className={`pspace-breadcrumb ${inTopbar ? "in-topbar" : ""}`}
        aria-label="Breadcrumb"
      >
        <button type="button" className="pspace-crumb-btn" onClick={backToProjectSpaceHome}>
          {rootName}
        </button>
        {activeAncestors.map((anc) => (
          <span key={anc.id} className="pspace-crumb-seg">
            <span className="pspace-crumb-sep">/</span>
            <button
              type="button"
              className="pspace-crumb-btn"
              onClick={() => {
                setEditingDocId(null);
                setJustCreatedDocId(null);
                selectProjectSpaceDoc(anc.id);
              }}
            >
              {anc.title}
            </button>
          </span>
        ))}
        <span className="pspace-crumb-seg">
          <span className="pspace-crumb-sep">/</span>
          <span className="pspace-crumb-cur">{getDocDisplayTitle(activeDoc)}</span>
        </span>
      </nav>
    ) : null;

  const handleCreateDocImmediate = async (parentId: number | null) => {
    if (creatingDocRef.current) return;
    creatingDocRef.current = true;
    try {
      if (query) setQuery("");
      if (catFilter !== "all") setCatFilter("all");
      const selfName = resolveSelfNickname(rooms, activeRoomId, t("common:labels.meShort"));
      const authors = formatDocContributors(undefined, selfName, t("common:labels.meShort"));
      const created = await ipc.createProjectDocDraft({
        workspace_id: effectiveRootId,
        parent_id: parentId,
        node_type: "doc",
        title: t("projectSpace:inline.untitledDoc"),
        category: "design",
        summary: "",
        content: "",
        source_room_id: "",
        source_room_name: "",
        source_msg_id: null,
        author_name: authors,
      });
      upsertProjectDoc(created);
      setJustCreatedDocId(created.id);
      selectProjectSpaceDoc(created.id);
      setEditingDocId(created.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      creatingDocRef.current = false;
    }
  };

  const openCreateNode = (parentId: number | null, nodeType: ProjectDocNodeType) => {
    if (nodeType === "doc") {
      void handleCreateDocImmediate(parentId);
      return;
    }
    openModal({
      type: "projectDoc",
      existing: null,
      workspaceId: effectiveRootId,
      initialParentId: parentId,
      initialNodeType: nodeType,
    });
  };

  const handleCopy = async (doc: ProjectDoc) => {
    if (await copyTextToClipboard(doc.content)) {
      toast(t("projectSpace:copied"));
    }
  };

  const handleDiscardDraft = (doc: ProjectDoc) => {
    const isUnpublished = isDocDraftOnly(doc);
    const displayTitle = getDocDisplayTitle(doc);
    openModal({
      type: "confirm",
      title: isUnpublished
        ? t("projectSpace:inline.deleteDraftTitle")
        : t("projectSpace:inline.discardDraftTitle"),
      message: isUnpublished
        ? t("projectSpace:inline.deleteDraftConfirm", { title: displayTitle })
        : t("projectSpace:inline.discardDraftConfirm", { title: doc.title }),
      danger: true,
      confirmLabel: isUnpublished
        ? t("projectSpace:inline.deleteDraftBtn")
        : t("projectSpace:inline.discardDraftBtn"),
      onConfirm: async () => {
        const remaining = await ipc.discardProjectDocDraft(doc.id);
        if (remaining) {
          upsertProjectDoc(remaining);
          toast(t("projectSpace:toast.draftDiscarded"));
        } else {
          if (selectedDocId === doc.id) {
            selectProjectSpaceDoc(doc.parent_id ?? null);
          }
          setEditingDocId(null);
          setJustCreatedDocId(null);
          toast(t("projectSpace:toast.draftDeleted", { title: displayTitle }));
        }
      },
    });
  };

  const handleDelete = (doc: ProjectDoc) => {
    const directChildren = childrenMap.get(doc.id) || [];
    const folder = isDocFolder(doc);
    openModal({
      type: "confirm",
      title: folder ? t("projectSpace:deleteFolderTitle") : t("projectSpace:deleteTitle"),
      message:
        directChildren.length > 0
          ? t("projectSpace:deleteConfirmWithChildren", {
              title: doc.title,
              count: directChildren.length,
            })
          : t("projectSpace:deleteConfirm", { title: doc.title }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        await ipc.deleteProjectDoc(doc.id);
        if (selectedDocId === doc.id) {
          selectProjectSpaceDoc(doc.parent_id ?? null);
        }
        toast(t("projectSpace:toast.deleted", { title: doc.title }));
      },
    });
  };

  const handleMoveNode = async (
    doc: ProjectDoc,
    targetParentId: number | null,
    insertIndex?: number
  ) => {
    try {
      const patches = planDocMovePatches(rootDocs, doc, targetParentId, insertIndex);
      if (patches.length === 0) return;
      for (const patch of patches) {
        const body: { parent_id?: number | null; sort_order: number } = {
          sort_order: patch.sort_order,
        };
        if ("parent_id" in patch) {
          body.parent_id = patch.parent_id;
        }
        await ipc.updateProjectDoc(patch.id, body);
      }
      toast(t("projectSpace:toast.moved", { title: doc.title }));
    } catch (e) {
      toast((e as Error).message);
    }
  };

  return (
    <div className="pspace-view">
      <header className="pspace-header">
        <div className="pspace-header-left">
          <button
            type="button"
            className="btn btn-sm pspace-back-home-btn"
            onClick={backToProjectSpaceHome}
          >
            ← {t("projectSpace:home.allSpaces")}
          </button>
          <span className="pspace-header-sep" aria-hidden="true" />
          <div className="pspace-header-icon sm">
            <BookOpenIcon size={16} />
          </div>
          <div className="pspace-header-title-row">
            <h1>{rootName}</h1>
            <span className="badge primary">
              {t("projectSpace:docCount", { count: readableDocCount })}
            </span>
          </div>
        </div>

        <div className="pspace-header-right">
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => openCreateNode(null, "folder")}
          >
            ＋ {t("projectSpace:newFolder")}
          </button>
          <button
            type="button"
            className={`btn btn-sm ${activeDoc ? "" : "btn-primary"}`}
            onClick={() => openCreateNode(null, "doc")}
          >
            ＋ {t("projectSpace:newDoc")}
          </button>
        </div>
      </header>

      {rootDocs.length === 0 ? (
        <div className="pspace-empty-stage">
          <div className="pspace-empty-icon">
            <BookOpenIcon size={28} />
          </div>
          <h2>{t("projectSpace:emptyTitle", { name: rootName })}</h2>
          <p>{t("projectSpace:emptyHint")}</p>
          <div style={{ display: "inline-flex", gap: 10 }}>
            <button
              type="button"
              className="btn"
              onClick={() => openCreateNode(null, "folder")}
            >
              ＋ {t("projectSpace:newFolder")}
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => openCreateNode(null, "doc")}
            >
              ＋ {t("projectSpace:newDoc")}
            </button>
          </div>
        </div>
      ) : (
        <div className="pspace-split">
          <aside className="pspace-list-pane" style={{ width: outlinePane.size }}>
            <div className="pspace-outline-bar">
              <span className="pspace-outline-title">{t("projectSpace:outline.title")}</span>
              <div className="pspace-outline-actions">
                <button
                  type="button"
                  className="pspace-outline-icon-btn"
                  title={t("projectSpace:newFolder")}
                  onClick={() => openCreateNode(null, "folder")}
                >
                  <FolderPlusIcon size={14} />
                </button>
                <button
                  type="button"
                  className="pspace-outline-icon-btn"
                  title={t("projectSpace:newDoc")}
                  onClick={() => openCreateNode(null, "doc")}
                >
                  <FileTextIcon size={14} />
                </button>
              </div>
            </div>

            <div className="pspace-search-box">
              <input
                type="text"
                value={query}
                placeholder={t("projectSpace:searchPlaceholder")}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>

            <div className="pspace-cat-tabs compact">
              {FILTER_TABS.map((cat) => (
                <button
                  key={cat}
                  type="button"
                  className={`pspace-cat-pill ${catFilter === cat ? "active" : ""}`}
                  onClick={() => setCatFilter(cat)}
                >
                  {t(`projectSpace:categories.${cat}`)}
                </button>
              ))}
            </div>

            <div className="pspace-tree-scroll">
              <ProjectDocTree
                docs={rootDocs}
                selectedId={activeDoc?.id ?? null}
                query={query}
                catFilter={catFilter}
                presenceMap={presenceMap}
                onDismissCitation={(doc, roomId) => dismissDocCitation(doc.id, roomId)}
                onSelect={(doc) => {
                  setEditingDocId(null);
                  setJustCreatedDocId(null);
                  selectProjectSpaceDoc(doc.id);
                }}
                onCreateChild={(parentId, nodeType) => openCreateNode(parentId, nodeType)}
                onEdit={(doc) => {
                  setJustCreatedDocId(null);
                  selectProjectSpaceDoc(doc.id);
                  setEditingDocId(doc.id);
                }}
                onDelete={handleDelete}
                onMoveNode={handleMoveNode}
              />
            </div>

            <div
              className={`resize-handle-x ${outlinePane.dragging ? "active" : ""}`}
              role="separator"
              aria-orientation="vertical"
              {...outlinePane.handleProps}
            />
          </aside>

          <section className="pspace-reader-pane is-stage">
            {!activeDoc ? (
              <div className="pspace-empty-stage">
                <div className="empty-inline">{t("projectSpace:selectToRead")}</div>
              </div>
            ) : isEditingActive ? (
              <ProjectDocInlineEditor
                key={activeDoc.id}
                doc={activeDoc}
                isNewlyCreated={justCreatedDocId === activeDoc.id}
                rootDocs={rootDocs}
                presence={activePresence}
                breadcrumb={renderBreadcrumb(true)}
                showToc={showToc}
                onToggleToc={toggleToc}
                onDone={(updated) => {
                  selectProjectSpaceDoc(updated.id);
                  setEditingDocId(null);
                  setJustCreatedDocId(null);
                }}
                onDraftDeleted={(deleted) => {
                  selectProjectSpaceDoc(deleted.parent_id ?? null);
                  setEditingDocId(null);
                  setJustCreatedDocId(null);
                }}
              />
            ) : isDocFolder(activeDoc) ? (
              <ProjectFolderStage
                folder={activeDoc}
                childrenList={activeChildren}
                childrenMap={childrenMap}
                presence={activePresence}
                breadcrumb={renderBreadcrumb(true)}
                onSelectDoc={selectProjectSpaceDoc}
                onCreateChild={(parentId, nodeType) => openCreateNode(parentId, nodeType)}
                onEdit={setEditingDocId}
                onDelete={handleDelete}
                onDismissCitation={dismissDocCitation}
              />
            ) : (
              <ProjectDocReaderStage
                doc={activeDoc}
                effectiveRootId={effectiveRootId}
                childrenList={activeChildren}
                childrenMap={childrenMap}
                rooms={rooms}
                activeRoomId={activeRoomId}
                presence={activePresence}
                breadcrumb={renderBreadcrumb(true)}
                showToc={showToc}
                onToggleToc={toggleToc}
                onSelectDoc={selectProjectSpaceDoc}
                onCreateChildDoc={(parentId) => openCreateNode(parentId, "doc")}
                onCopyMarkdown={(doc) => void handleCopy(doc)}
                onSendToWork={(doc, targetRootWsId) =>
                  openModal({
                    type: "createWorkOrder",
                    prefill: {
                      title: doc.title,
                      brief: doc.summary || doc.content.slice(0, 600),
                      rootWorkspaceId: targetRootWsId,
                      roomId: doc.source_room_id || undefined,
                      sourceDocIds: [doc.id],
                    },
                  })
                }
                onEdit={setEditingDocId}
                onDiscardDraft={handleDiscardDraft}
                onDelete={handleDelete}
                onDismissCitation={dismissDocCitation}
                onJumpToMessage={(roomId, msgId) => void jumpToMessage(roomId, msgId)}
              />
            )}
          </section>
        </div>
      )}
    </div>
  );
};
