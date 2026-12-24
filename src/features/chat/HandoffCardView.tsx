import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { HandoffCard, RoomDoc } from "@/shared/types/domain";
import { FileTextIcon } from "@/shared/ui/Icons";

interface HandoffCardViewProps {
  roomId: string;
  card: HandoffCard;
}

const EMPTY_DOCS: RoomDoc[] = [];

/**
 * Lightweight structured task handoff card rendered beneath an agent message:
 * shows who takes the baton, what to do next, what was provided, and clickable
 * auto-linked room documents.
 */
export const HandoffCardView: React.FC<HandoffCardViewProps> = ({ roomId, card }) => {
  const { t } = useTranslation(["chat"]);
  const roomDocs = useAppStore((s) => s.roomDocsByRoom[roomId] || EMPTY_DOCS);
  const hasLoadedRoomDocs = useAppStore((s) => roomId in s.roomDocsByRoom);
  const openRoomDocDock = useAppStore((s) => s.openRoomDocDock);

  const targets = card.to_names.filter((n) => n.trim().length > 0);
  const task = card.task.trim();
  const provided = card.provided.map((s) => s.trim()).filter(Boolean);
  const docs = card.room_docs.filter((d) => typeof d.id === "number" && d.id > 0);

  if (targets.length === 0 || !task) return null;

  return (
    <div className="msg-handoff-card">
      <div className="msg-handoff-head">
        <svg
          className="msg-handoff-icon"
          viewBox="0 0 24 24"
          width={13}
          height={13}
          fill="none"
          stroke="currentColor"
          strokeWidth="2.1"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <polyline points="15 10 20 15 15 20" />
          <path d="M4 4v7a4 4 0 0 0 4 4h12" />
        </svg>
        <span className="msg-handoff-head-label">{t("chat:handoffCard.headerTo")}</span>
        <div className="msg-handoff-targets">
          {targets.map((name, idx) => (
            <span key={`${name}-${idx}`} className="msg-handoff-target-pill">
              @{name}
            </span>
          ))}
        </div>
      </div>

      <div className="msg-handoff-rows">
        <div className="msg-handoff-row">
          <span className="msg-handoff-label">{t("chat:handoffCard.taskLabel")}</span>
          <span className="msg-handoff-task">{task}</span>
        </div>

        {provided.length > 0 && (
          <div className="msg-handoff-row">
            <span className="msg-handoff-label">{t("chat:handoffCard.providedLabel")}</span>
            <ul className="msg-handoff-provided">
              {provided.map((item, idx) => (
                <li key={idx}>{item}</li>
              ))}
            </ul>
          </div>
        )}

        {docs.length > 0 && (
          <div className="msg-handoff-row is-docs">
            <span className="msg-handoff-label">{t("chat:handoffCard.docsLabel")}</span>
            <div className="msg-handoff-docs">
              {docs.map((doc) => {
                const live = roomDocs.find((d) => d.id === doc.id) || null;
                const isDeleted = hasLoadedRoomDocs && !live;
                const title = live?.title || doc.title || `#${doc.id}`;
                const version = live?.version ?? doc.version ?? 1;
                return (
                  <button
                    key={`hc-doc-${doc.id}`}
                    type="button"
                    disabled={isDeleted}
                    className={`msg-handoff-doc-pill ${isDeleted ? "is-deleted" : ""}`}
                    title={
                      isDeleted
                        ? t("chat:roomDocs.statusDeleted")
                        : t("chat:handoffCard.openDocTip", { title })
                    }
                    onClick={() => {
                      if (!isDeleted) openRoomDocDock(roomId, doc.id);
                    }}
                  >
                    <FileTextIcon size={12} />
                    <span className="msg-handoff-doc-title">{title}</span>
                    <span className="msg-handoff-doc-ver">v{version}</span>
                  </button>
                );
              })}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
