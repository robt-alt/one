import { useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { roomDocRelationI18nKey } from "@/features/chat/roomDocLineage";
import { ipc } from "@/shared/api/ipcClient";
import type { Room, RoomDoc } from "@/shared/types/domain";
import { BookOpenIcon, ChatRailIcon, FileTextIcon } from "@/shared/ui/Icons";
import { formatTimestamp, resolveSelfNickname } from "@/shared/utils/formatters";

interface RoomDocsTabProps {
  room: Room;
  docs: RoomDoc[];
  loading: boolean;
  onCloseDrawer: () => void;
  onJumpToMsg: (msgId: number) => void;
}

/**
 * Room-scoped documents tab inside the Group Digest ("群纪要") drawer.
 * Lists every document produced inside this group chat with promotion state,
 * one-click side-dock preview/edit, and explicit "Promote to Project Space" action.
 */
export const RoomDocsTab: React.FC<RoomDocsTabProps> = ({
  room,
  docs,
  loading,
  onCloseDrawer,
  onJumpToMsg,
}) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const rooms = useAppStore((s) => s.rooms);
  const upsertRoomDoc = useAppStore((s) => s.upsertRoomDoc);
  const removeRoomDoc = useAppStore((s) => s.removeRoomDoc);
  const openRoomDocDock = useAppStore((s) => s.openRoomDocDock);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const openModal = useAppStore((s) => s.openModal);
  const toast = useAppStore((s) => s.toast);

  const [query, setQuery] = useState("");
  const creatingRef = useRef(false);
  const isDissolved = Boolean(room.dissolved_at);

  const docById = useMemo(() => new Map(docs.map((d) => [d.id, d])), [docs]);
  const childrenCountById = useMemo(() => {
    const counts = new Map<number, number>();
    for (const d of docs) {
      if (d.parent_doc_id !== null && docById.has(d.parent_doc_id)) {
        counts.set(d.parent_doc_id, (counts.get(d.parent_doc_id) || 0) + 1);
      }
    }
    return counts;
  }, [docs, docById]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return docs;
    return docs.filter((d) => {
      const parentTitle = d.parent_doc_id !== null ? docById.get(d.parent_doc_id)?.title || "" : "";
      return (
        d.title.toLowerCase().includes(q) ||
        d.summary.toLowerCase().includes(q) ||
        d.author_name.toLowerCase().includes(q) ||
        parentTitle.toLowerCase().includes(q)
      );
    });
  }, [docs, query, docById]);

  const handleCreateDoc = async () => {
    if (creatingRef.current || isDissolved) return;
    creatingRef.current = true;
    try {
      const selfName = resolveSelfNickname(rooms, room.id, t("common:labels.meShort"));
      const created = await ipc.createRoomDoc(room.id, {
        title: t("projectSpace:inline.untitledDoc"),
        category: "design",
        summary: "",
        content: "",
        author_agent_id: "user",
        author_name: selfName,
      });
      upsertRoomDoc(created);
      onCloseDrawer();
      openRoomDocDock(room.id, created.id);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      creatingRef.current = false;
    }
  };

  const handleDelete = (doc: RoomDoc) => {
    openModal({
      type: "confirm",
      title: t("chat:roomDocs.deleteTitle"),
      message: t("chat:roomDocs.deleteConfirm", { title: doc.title }),
      danger: true,
      confirmLabel: t("common:actions.delete"),
      onConfirm: async () => {
        await ipc.deleteRoomDoc(room.id, doc.id);
        removeRoomDoc(room.id, doc.id);
        toast(t("chat:roomDocs.deletedToast", { title: doc.title }));
      },
    });
  };

  const showToolbar = docs.length > 0 && (docs.length > 2 || !isDissolved);

  return (
    <div className="memory-tab-body room-docs-tab">
      {showToolbar && (
        <div className={`room-docs-toolbar ${docs.length <= 2 ? "is-end" : ""}`}>
          {docs.length > 2 && (
            <input
              type="text"
              className="room-docs-search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("chat:roomDocs.searchPlaceholder")}
            />
          )}
          {!isDissolved && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void handleCreateDoc()}
            >
              + {t("chat:roomDocs.newDocBtn")}
            </button>
          )}
        </div>
      )}

      {loading && docs.length === 0 ? (
        <div className="room-docs-empty">
          <div className="room-docs-empty-sub">{t("common:status.loading")}</div>
        </div>
      ) : docs.length === 0 ? (
        <div className="room-docs-empty">
          <div className="room-docs-empty-icon" aria-hidden="true">
            <FileTextIcon size={20} />
          </div>
          <div className="room-docs-empty-title">{t("chat:roomDocs.emptyTitle")}</div>
          <div className="room-docs-empty-sub">{t("chat:roomDocs.emptySub")}</div>
          {!isDissolved && (
            <button
              type="button"
              className="btn btn-sm room-docs-empty-btn"
              onClick={() => void handleCreateDoc()}
            >
              + {t("chat:roomDocs.newDocBtn")}
            </button>
          )}
        </div>
      ) : filtered.length === 0 ? (
        <div className="room-docs-empty">
          <div className="room-docs-empty-title">{t("chat:roomDocs.emptySearchTitle")}</div>
          <div className="room-docs-empty-sub">{t("chat:roomDocs.emptySearchDesc")}</div>
        </div>
      ) : (
        <div className="room-docs-list">
          {filtered.map((doc) => {
            const hasUnpromotedUpdates =
              doc.promoted_project_doc_id !== null && doc.version > doc.promoted_version;
            const isPromotedSynced =
              doc.promoted_project_doc_id !== null && !hasUnpromotedUpdates;
            const catLabel = t(`projectSpace:categories.${doc.category}`, {
              defaultValue: doc.category,
            });
            const parentDoc =
              doc.parent_doc_id !== null ? docById.get(doc.parent_doc_id) || null : null;
            const derivedCount = childrenCountById.get(doc.id) || 0;
            return (
              <div
                key={doc.id}
                role="button"
                tabIndex={0}
                className="room-doc-item"
                onClick={() => {
                  onCloseDrawer();
                  openRoomDocDock(room.id, doc.id);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onCloseDrawer();
                    openRoomDocDock(room.id, doc.id);
                  }
                }}
              >
                <div className="room-doc-item-head">
                  <FileTextIcon size={14} className="room-doc-item-icon" />
                  <span className="room-doc-item-title">{doc.title}</span>
                  <span className="msg-room-doc-ver">v{doc.version}</span>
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
                </div>

                {parentDoc && (
                  <div className="room-doc-lineage-row">
                    <button
                      type="button"
                      className="room-doc-lineage-btn"
                      title={t("chat:roomDocs.lineage.openParentTip", { title: parentDoc.title })}
                      onClick={(e) => {
                        e.stopPropagation();
                        onCloseDrawer();
                        openRoomDocDock(room.id, parentDoc.id);
                      }}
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

                {doc.summary && (
                  <div className="room-doc-item-summary">{doc.summary}</div>
                )}

                <div className="room-doc-item-foot">
                  <div className="room-doc-item-meta">
                    <span className="msg-room-doc-cat">{catLabel}</span>
                    {doc.author_name && <span>{doc.author_name}</span>}
                    <span>{formatTimestamp(doc.updated_at)}</span>
                    {derivedCount > 0 && (
                      <span className="room-doc-derived-tag">
                        {t("chat:roomDocs.lineage.derivedCount", { count: derivedCount })}
                      </span>
                    )}
                    {doc.source_msg_id && (
                      <button
                        type="button"
                        className="room-doc-link-btn"
                        onClick={(e) => {
                          e.stopPropagation();
                          onJumpToMsg(doc.source_msg_id!);
                        }}
                      >
                        <ChatRailIcon size={11} />
                        <span>#{doc.source_msg_id}</span>
                      </button>
                    )}
                  </div>

                  <div
                    className="room-doc-item-acts"
                    onClick={(e) => e.stopPropagation()}
                    onKeyDown={(e) => e.stopPropagation()}
                  >
                    {isPromotedSynced && doc.promoted_project_doc_id !== null ? (
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => {
                          onCloseDrawer();
                          openProjectSpaceDrawer(doc.promoted_project_doc_id);
                        }}
                      >
                        <BookOpenIcon size={11.5} />
                        <span>{t("chat:roomDocs.viewProjectDoc")}</span>
                      </button>
                    ) : !isDissolved ? (
                      <button
                        type="button"
                        className={`btn btn-sm ${
                          hasUnpromotedUpdates ? "msg-room-doc-btn is-sync" : "msg-room-doc-btn is-promote"
                        }`}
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
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
