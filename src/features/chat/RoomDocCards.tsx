import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { roomDocRelationI18nKey } from "@/features/chat/roomDocLineage";
import type { MessageRoomDocRef, RoomDoc } from "@/shared/types/domain";
import { BookOpenIcon, ChevronRightIcon, FileTextIcon } from "@/shared/ui/Icons";

interface RoomDocCardsProps {
  roomId: string;
  refs: MessageRoomDocRef[];
  isRoomDissolved: boolean;
}

const EMPTY_DOCS: RoomDoc[] = [];

/**
 * Interactive Feishu/Artifact-style room document cards rendered below an agent message
 * whenever that turn created or updated one or more room-scoped documents.
 */
export const RoomDocCards: React.FC<RoomDocCardsProps> = ({
  roomId,
  refs,
  isRoomDissolved,
}) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const roomDocs = useAppStore((s) => s.roomDocsByRoom[roomId] || EMPTY_DOCS);
  const hasLoadedRoomDocs = useAppStore((s) => roomId in s.roomDocsByRoom);
  const rooms = useAppStore((s) => s.rooms);
  const openRoomDocDock = useAppStore((s) => s.openRoomDocDock);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const openModal = useAppStore((s) => s.openModal);

  if (refs.length === 0) return null;

  const room = rooms.find((r) => r.id === roomId) || null;

  return (
    <div className="msg-room-doc-cards">
      {refs.map((ref) => {
        const live = roomDocs.find((d) => d.id === ref.id) || null;
        const parentDoc =
          live && live.parent_doc_id !== null
            ? roomDocs.find((d) => d.id === live.parent_doc_id) || null
            : null;
        const isDeleted = hasLoadedRoomDocs && !live;
        const title = live?.title || ref.title || `#${ref.id}`;
        const category = live?.category || ref.category || "design";
        const version = live?.version ?? ref.version ?? 1;
        const summary = (live?.summary || ref.summary || "").trim();
        const promotedId = live?.promoted_project_doc_id ?? null;
        const hasUnpromotedUpdates = Boolean(
          live && promotedId !== null && live.version > live.promoted_version
        );
        const isPromotedSynced = Boolean(promotedId !== null && !hasUnpromotedUpdates);
        const catLabel = t(`projectSpace:categories.${category}`, { defaultValue: category });
        const actionLabel =
          ref.action === "updated"
            ? t("chat:roomDocs.actionUpdated")
            : t("chat:roomDocs.actionCreated");

        return (
          <div
            key={`rdoc-${ref.id}`}
            role="button"
            tabIndex={isDeleted ? -1 : 0}
            className={`msg-room-doc-card ${isDeleted ? "is-deleted" : ""} ${
              isPromotedSynced ? "is-promoted" : hasUnpromotedUpdates ? "is-stale" : ""
            }`}
            onClick={() => {
              if (!isDeleted) openRoomDocDock(roomId, ref.id);
            }}
            onKeyDown={(e) => {
              if (!isDeleted && (e.key === "Enter" || e.key === " ")) {
                e.preventDefault();
                openRoomDocDock(roomId, ref.id);
              }
            }}
          >
            <div className="msg-room-doc-icon" aria-hidden="true">
              <FileTextIcon size={16} />
            </div>

            <div className="msg-room-doc-body">
              <div className="msg-room-doc-title-row">
                <span className="msg-room-doc-title" title={title}>
                  {title}
                </span>
                <span className="msg-room-doc-ver">v{version}</span>
              </div>
              <div className="msg-room-doc-sub">
                <span className="msg-room-doc-cat">{catLabel}</span>
                {isDeleted ? (
                  <span className="msg-room-doc-status is-deleted">
                    {t("chat:roomDocs.statusDeleted")}
                  </span>
                ) : hasUnpromotedUpdates ? (
                  <span className="msg-room-doc-status is-stale">
                    {t("chat:roomDocs.statusPendingSync")}
                  </span>
                ) : isPromotedSynced ? (
                  <span className="msg-room-doc-status is-promoted">
                    {t("chat:roomDocs.statusPromoted")}
                  </span>
                ) : (
                  <span className="msg-room-doc-status is-room-only">
                    {t("chat:roomDocs.statusRoomOnly")}
                  </span>
                )}
                <span className="msg-room-doc-sep" aria-hidden="true">·</span>
                {summary ? (
                  <span className="msg-room-doc-summary" title={summary}>
                    {summary}
                  </span>
                ) : (
                  <span className="msg-room-doc-summary is-muted">
                    {actionLabel} · {t("chat:roomDocs.clickToPreview")}
                  </span>
                )}
              </div>
              {parentDoc && (
                <div className="room-doc-lineage-row is-compact">
                  <button
                    type="button"
                    className="room-doc-lineage-btn"
                    title={t("chat:roomDocs.lineage.openParentTip", { title: parentDoc.title })}
                    onClick={(e) => {
                      e.stopPropagation();
                      openRoomDocDock(roomId, parentDoc.id);
                    }}
                  >
                    <span className="room-doc-lineage-arrow" aria-hidden="true">↳</span>
                    <span className="room-doc-lineage-verb">
                      {t(roomDocRelationI18nKey(live?.relation))}
                    </span>
                    <span className="room-doc-lineage-target">
                      {t("chat:roomDocs.lineage.quotedTitle", { title: parentDoc.title })}
                    </span>
                  </button>
                </div>
              )}
            </div>

            <div
              className="msg-room-doc-actions"
              onClick={(e) => e.stopPropagation()}
              onKeyDown={(e) => e.stopPropagation()}
            >
              {!isDeleted && live && room && (
                <>
                  {isPromotedSynced && promotedId !== null ? (
                    <button
                      type="button"
                      className="btn btn-sm msg-room-doc-btn"
                      title={t("chat:roomDocs.viewProjectDocTip")}
                      onClick={() => openProjectSpaceDrawer(promotedId)}
                    >
                      <BookOpenIcon size={12} />
                      <span>{t("chat:roomDocs.viewProjectDoc")}</span>
                    </button>
                  ) : !isRoomDissolved ? (
                    <button
                      type="button"
                      className={`btn btn-sm msg-room-doc-btn ${
                        hasUnpromotedUpdates ? "is-sync" : "is-promote"
                      }`}
                      onClick={() => openModal({ type: "promoteRoomDoc", roomDoc: live, room })}
                    >
                      <span>
                        {hasUnpromotedUpdates
                          ? t("chat:roomDocs.syncToProjectSpace")
                          : t("chat:roomDocs.promoteToProjectSpace")}
                      </span>
                    </button>
                  ) : null}
                </>
              )}
              {!isDeleted && (
                <ChevronRightIcon size={14} className="msg-room-doc-chevron" />
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
};
