import { useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { DocPresenceBanner } from "@/features/projectSpace/DocPresenceBar";
import { useDocPresenceMap } from "@/features/projectSpace/docPresence";
import { ProjectDocInlineEditor } from "@/features/projectSpace/ProjectDocInlineEditor";
import { ProjectDocTree } from "@/features/projectSpace/ProjectDocTree";
import { ipc } from "@/shared/api/ipcClient";
import type {
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocNodeType,
  Room,
} from "@/shared/types/domain";
import {
  BookOpenIcon,
  ChatRailIcon,
  ChevronRightIcon,
  FileTextIcon,
  FolderIcon,
  FolderPlusIcon,
} from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import {
  formatDocContributors,
  formatFullDateTime,
  resolveSelfNickname,
} from "@/shared/utils/formatters";
import {
  buildDocChildrenMap,
  countReadableDocs,
  getDocAncestors,
  isDocFolder,
  planDocMovePatches,
} from "@/shared/utils/projectDocTree";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

interface ProjectSpaceDockProps {
  room: Room;
  onCollapse: () => void;
}

/**
 * Non-blocking Project Space panel docked in the left sidebar slot alongside the live chat,
 * so users can read/edit project documents side-by-side while chatting and collapse back to
 * the chat list at any time.
 */
export const ProjectSpaceDock: React.FC<ProjectSpaceDockProps> = ({ room, onCollapse }) => {
  const { t } = useTranslation(["projectSpace", "common", "chat"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const selectedDocId = useAppStore((s) => s.projectSpaceSelectedDocId);
  const selectProjectSpaceDoc = useAppStore((s) => s.selectProjectSpaceDoc);
  const openProjectSpace = useAppStore((s) => s.openProjectSpace);
  const dismissDocCitation = useAppStore((s) => s.dismissDocCitation);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const [catFilter, setCatFilter] = useState<"all" | ProjectDocCategory>("all");
  const [editingDocId, setEditingDocId] = useState<number | null>(null);
  const [creatingDraft, setCreatingDraft] = useState<{
    parentId: number | null;
    nonce: number;
  } | null>(null);
  const [dockShowToc, setDockShowToc] = useState(false);

  const rootWs = useMemo(
    () => resolveRootWorkspace(workspaces, room.workspace_id),
    [workspaces, room.workspace_id]
  );
  const rootId = rootWs?.id || room.workspace_id;
  const rootName = rootWs?.name || t("common:labels.defaultWorkspace");

  const rootDocs = useMemo(
    () => projectDocs.filter((d) => d.root_workspace_id === rootId),
    [projectDocs, rootId]
  );

  const readableCount = useMemo(() => countReadableDocs(rootDocs), [rootDocs]);
  const childrenMap = useMemo(() => buildDocChildrenMap(rootDocs), [rootDocs]);
  const presenceMap = useDocPresenceMap(rootId, rootDocs);

  const viewingDoc: ProjectDoc | null =
    selectedDocId !== null ? rootDocs.find((d) => d.id === selectedDocId) || null : null;
  const isEditingViewing = Boolean(viewingDoc && editingDocId === viewingDoc.id);
  const viewingPresence = viewingDoc ? presenceMap.get(viewingDoc.id) || null : null;

  useEffect(() => {
    if (editingDocId !== null && viewingDoc?.id !== editingDocId) {
      setEditingDocId(null);
    }
  }, [viewingDoc?.id, editingDocId]);

  useEffect(() => {
    setCreatingDraft(null);
    setEditingDocId(null);
  }, [rootId]);
  const viewingSourceRoom = viewingDoc?.source_room_id
    ? rooms.find((r) => r.id === viewingDoc.source_room_id) || null
    : null;
  const viewingSourceName = viewingSourceRoom?.name || viewingDoc?.source_room_name || "";

  const viewingAncestors = useMemo(
    () => (viewingDoc ? getDocAncestors(rootDocs, viewingDoc.id) : []),
    [rootDocs, viewingDoc]
  );

  const viewingChildren = useMemo(
    () => (viewingDoc ? childrenMap.get(viewingDoc.id) || [] : []),
    [childrenMap, viewingDoc]
  );

  const openCreateNode = (parentId: number | null, nodeType: ProjectDocNodeType) => {
    if (nodeType === "doc") {
      setEditingDocId(null);
      setCreatingDraft({ parentId, nonce: Date.now() });
      return;
    }
    openModal({
      type: "projectDoc",
      existing: null,
      workspaceId: room.workspace_id || rootId,
      initialParentId: parentId,
      initialNodeType: nodeType,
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
          selectProjectSpaceDoc(null);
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
    <div className="pspace-dock">
      <div className="pspace-dock-header">
        <div className="pspace-drawer-title" title={t("projectSpace:titleWithRoot", { name: rootName })}>
          <BookOpenIcon size={15} />
          <h3>{rootName}</h3>
          <span className="pspace-meta-chip">{readableCount}</span>
        </div>
        <div className="pspace-dock-head-acts">
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => openProjectSpace(rootId, viewingDoc?.id ?? null)}
          >
            {t("projectSpace:openFullView")}
          </button>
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

      <div
        className={`pspace-dock-body ${isEditingViewing || creatingDraft ? "is-editing-dock" : ""}`}
      >
        {creatingDraft ? (
          <div className="pspace-drawer-detail is-editing-dock">
            <ProjectDocInlineEditor
              key={`dock-create-${creatingDraft.nonce}`}
              createContext={{
                workspaceId: room.workspace_id || rootId,
                rootName,
                initialParentId: creatingDraft.parentId,
                sourceRoomId: room.id,
                sourceRoomName: room.name,
                draftNonce: creatingDraft.nonce,
              }}
              rootDocs={rootDocs}
              compact
              showToc={dockShowToc}
              onToggleToc={() => setDockShowToc((v) => !v)}
              onCancel={() => setCreatingDraft(null)}
              onSaved={(created) => {
                setCreatingDraft(null);
                setEditingDocId(null);
                selectProjectSpaceDoc(created.id);
              }}
            />
          </div>
        ) : viewingDoc ? (
          <div className={`pspace-drawer-detail ${isEditingViewing ? "is-editing-dock" : ""}`}>
            {isEditingViewing ? (
              <ProjectDocInlineEditor
                key={`dock-edit-${viewingDoc.id}`}
                doc={viewingDoc}
                rootDocs={rootDocs}
                presence={viewingPresence}
                compact
                showToc={dockShowToc}
                onToggleToc={() => setDockShowToc((v) => !v)}
                onCancel={() => setEditingDocId(null)}
                onSaved={(updated) => {
                  selectProjectSpaceDoc(updated.id);
                  setEditingDocId(null);
                }}
              />
            ) : (
              <>
                <div className="pspace-drawer-detail-bar">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => {
                      setEditingDocId(null);
                      selectProjectSpaceDoc(null);
                    }}
                  >
                    ← {t("projectSpace:outline.title")}（{readableCount}）
                  </button>
                  <div style={{ display: "inline-flex", gap: 6 }}>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() =>
                        openModal({
                          type: "createWorkOrder",
                          prefill: {
                            title: viewingDoc.title,
                            brief: viewingDoc.summary || viewingDoc.content.slice(0, 600),
                            rootWorkspaceId: viewingDoc.source_workspace_id || room.workspace_id,
                            roomId: room.id,
                            sourceDocIds: [viewingDoc.id],
                          },
                        })
                      }
                    >
                      🛠️ {t("chat:message.sendToWork")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => setEditingDocId(viewingDoc.id)}
                    >
                      {t("common:actions.edit")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-danger-ghost"
                      onClick={() => handleDelete(viewingDoc)}
                    >
                      {t("common:actions.delete")}
                    </button>
                  </div>
                </div>

            {viewingAncestors.length > 0 && (
              <div className="pspace-breadcrumb" style={{ marginBottom: 8 }}>
                {viewingAncestors.map((anc, idx) => (
                  <span key={anc.id} className="pspace-crumb-seg">
                    {idx > 0 && <span className="pspace-crumb-sep">/</span>}
                    <button
                      type="button"
                      className="pspace-crumb-btn"
                      onClick={() => selectProjectSpaceDoc(anc.id)}
                    >
                      {anc.title}
                    </button>
                  </span>
                ))}
              </div>
            )}

            <h3 className="pspace-drawer-doc-title">{viewingDoc.title}</h3>

            {viewingPresence && (
              <DocPresenceBanner
                summary={viewingPresence}
                currentVersion={viewingDoc.version}
                onDismiss={() =>
                  dismissDocCitation(viewingDoc.id, viewingPresence.dismissRoomId || room.id)
                }
              />
            )}

            {isDocFolder(viewingDoc) ? (
              <>
                {viewingDoc.summary && (
                  <div className="pspace-reader-summary">{viewingDoc.summary}</div>
                )}
                <div style={{ display: "flex", gap: 6, marginBottom: 10 }}>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => openCreateNode(viewingDoc.id, "doc")}
                  >
                    ＋ {t("projectSpace:newChildDoc")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => openCreateNode(viewingDoc.id, "folder")}
                  >
                    ＋ {t("projectSpace:newChildFolder")}
                  </button>
                </div>
                {viewingChildren.length === 0 ? (
                  <div className="empty-inline">{t("projectSpace:outline.folderEmpty")}</div>
                ) : (
                  <div className="pspace-doc-list">
                    {viewingChildren.map((child) => {
                      const childFolder = isDocFolder(child);
                      return (
                        <button
                          key={child.id}
                          type="button"
                          className="pspace-doc-item"
                          onClick={() => selectProjectSpaceDoc(child.id)}
                        >
                          <div className="pspace-child-card-head">
                            <span
                              className={`ptree-icon ${
                                childFolder ? "folder" : `doc cat-${child.category}`
                              }`}
                            >
                              {childFolder ? (
                                <FolderIcon size={14} />
                              ) : (
                                <FileTextIcon size={14} />
                              )}
                            </span>
                            <span className="pspace-doc-item-title">{child.title}</span>
                          </div>
                          {child.summary && (
                            <div className="pspace-doc-item-sum">{child.summary}</div>
                          )}
                        </button>
                      );
                    })}
                  </div>
                )}
              </>
            ) : (
              <>
                <div className="pspace-reader-meta" style={{ marginBottom: 10 }}>
                  <span className={`pspace-cat-tag cat-${viewingDoc.category}`}>
                    {t(`projectSpace:categories.${viewingDoc.category}` as never, {
                      defaultValue: viewingDoc.category,
                    })}
                  </span>
                  <span className="pspace-meta-chip">
                    {t("projectSpace:docIdBadge", { id: viewingDoc.id })}
                  </span>
                  <span className="pspace-meta-chip">
                    {t("projectSpace:versionBadge", { version: viewingDoc.version })}
                  </span>
                  <span className="pspace-meta-text">
                    {t("projectSpace:authorBy", {
                      author: formatDocContributors(
                        viewingDoc.author_name,
                        resolveSelfNickname(
                          rooms,
                          viewingDoc.source_room_id || room.id,
                          t("common:labels.meShort")
                        ),
                        t("common:labels.meShort")
                      ),
                    })}
                  </span>
                  <span className="pspace-meta-text">
                    {formatFullDateTime(viewingDoc.updated_at)}
                  </span>
                </div>

                {viewingSourceName ? (
                  viewingSourceRoom ? (
                    <button
                      type="button"
                      className="pspace-source-card is-clickable"
                      title={
                        viewingDoc.source_msg_id
                          ? t("projectSpace:jumpSourceMsgTip")
                          : t("projectSpace:jumpSourceRoom")
                      }
                      onClick={() =>
                        void jumpToMessage(viewingSourceRoom.id, viewingDoc.source_msg_id)
                      }
                    >
                      <div className="pspace-source-card-head">
                        <span className="pspace-source-room">
                          <ChatRailIcon size={13} />
                          <span>{viewingSourceName}</span>
                        </span>
                        <span className="pspace-source-jump">
                          {viewingDoc.source_msg_id
                            ? t("projectSpace:locateSourceMsg")
                            : t("projectSpace:jumpSourceRoom")}{" "}
                          →
                        </span>
                      </div>
                      {viewingDoc.summary && (
                        <div className="pspace-source-quote">{viewingDoc.summary}</div>
                      )}
                    </button>
                  ) : (
                    <div className="pspace-source-card">
                      <div className="pspace-source-card-head">
                        <span className="pspace-source-room">
                          <ChatRailIcon size={13} />
                          <span>{viewingSourceName}</span>
                        </span>
                      </div>
                      {viewingDoc.summary && (
                        <div className="pspace-source-quote">{viewingDoc.summary}</div>
                      )}
                    </div>
                  )
                ) : (
                  viewingDoc.summary && (
                    <div className="pspace-reader-summary">{viewingDoc.summary}</div>
                  )
                )}

                <div className="pspace-drawer-md">
                  <MarkdownView content={viewingDoc.content} />
                </div>
              </>
            )}
              </>
            )}
          </div>
        ) : (
          <>
            <div className="pspace-drawer-toolbar">
              <input
                type="text"
                className="pspace-drawer-search"
                value={query}
                placeholder={t("projectSpace:searchPlaceholder")}
                onChange={(e) => setQuery(e.target.value)}
              />
              <button
                type="button"
                className="pspace-outline-icon-btn"
                title={t("projectSpace:newFolder")}
                onClick={() => openCreateNode(null, "folder")}
              >
                <FolderPlusIcon size={15} />
              </button>
              <button
                type="button"
                className="pspace-outline-icon-btn"
                title={t("projectSpace:newDoc")}
                onClick={() => openCreateNode(null, "doc")}
              >
                <FileTextIcon size={15} />
              </button>
            </div>

            <div className="pspace-cat-tabs compact">
              {(["all", "design", "contract", "decision", "experience", "note"] as const).map(
                (cat) => (
                  <button
                    key={cat}
                    type="button"
                    className={`pspace-cat-pill ${catFilter === cat ? "active" : ""}`}
                    onClick={() => setCatFilter(cat)}
                  >
                    {t(`projectSpace:categories.${cat}`)}
                  </button>
                )
              )}
            </div>

            {rootDocs.length === 0 ? (
              <div className="empty-inline" style={{ marginTop: 12 }}>
                {t("projectSpace:emptyTitle", { name: rootName })}
              </div>
            ) : (
              <div className="pspace-tree-scroll">
                <ProjectDocTree
                  docs={rootDocs}
                  selectedId={null}
                  query={query}
                  catFilter={catFilter}
                  presenceMap={presenceMap}
                  onDismissCitation={(doc, roomId) =>
                    dismissDocCitation(doc.id, roomId || room.id)
                  }
                  compact
                  onSelect={(doc) => {
                    setCreatingDraft(null);
                    setEditingDocId(null);
                    selectProjectSpaceDoc(doc.id);
                  }}
                  onCreateChild={(parentId, nodeType) => openCreateNode(parentId, nodeType)}
                  onEdit={(doc) => {
                    setCreatingDraft(null);
                    selectProjectSpaceDoc(doc.id);
                    setEditingDocId(doc.id);
                  }}
                  onDelete={handleDelete}
                  onMoveNode={handleMoveNode}
                />
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
};
