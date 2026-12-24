import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { DocPresenceBanner } from "@/features/projectSpace/DocPresenceBar";
import type { DocPresenceSummary } from "@/features/projectSpace/docPresence";
import { DocOutlineNav } from "@/features/projectSpace/editor/DocOutlineNav";
import { extractOutlineFromMarkdown } from "@/features/projectSpace/editor/docOutline";
import type { DocOutlineHeading } from "@/features/projectSpace/editor/types";
import { ProjectSpaceChildGrid } from "@/features/projectSpace/ProjectSpaceChildGrid";
import type { ProjectDoc, Room } from "@/shared/types/domain";
import { ChatRailIcon, OutlineIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import {
  formatDocContributors,
  formatFullDateTime,
  resolveSelfNickname,
} from "@/shared/utils/formatters";

export interface ProjectDocReaderStageProps {
  doc: ProjectDoc;
  effectiveRootId: string;
  childrenList: ProjectDoc[];
  childrenMap: Map<number | null, ProjectDoc[]>;
  rooms: Room[];
  activeRoomId: string | null;
  presence: DocPresenceSummary | null;
  breadcrumb: React.ReactNode;
  showToc: boolean;
  onToggleToc: () => void;
  onSelectDoc: (docId: number) => void;
  onCreateChildDoc: (parentId: number) => void;
  onCopyMarkdown: (doc: ProjectDoc) => void;
  onSendToWork: (doc: ProjectDoc, rootWorkspaceId: string) => void;
  onEdit: (docId: number) => void;
  onDiscardDraft?: (doc: ProjectDoc) => void;
  onDelete: (doc: ProjectDoc) => void;
  onDismissCitation: (docId: number, roomId?: string | null) => void;
  onJumpToMessage: (roomId: string, msgId?: number | null) => void;
}

/**
 * Full-bleed Markdown reading stage inside ProjectSpaceView with scroll-spy TOC outline,
 * provenance banner, source room deep-link, and child sub-pages.
 */
export const ProjectDocReaderStage: React.FC<ProjectDocReaderStageProps> = ({
  doc,
  effectiveRootId,
  childrenList,
  childrenMap,
  rooms,
  activeRoomId,
  presence,
  breadcrumb,
  showToc,
  onToggleToc,
  onSelectDoc,
  onCreateChildDoc,
  onCopyMarkdown,
  onSendToWork,
  onEdit,
  onDiscardDraft,
  onDelete,
  onDismissCitation,
  onJumpToMessage,
}) => {
  const { t } = useTranslation(["projectSpace", "common", "chat"]);
  const [readActiveHeadingIdx, setReadActiveHeadingIdx] = useState(0);
  const readPaperRef = useRef<HTMLDivElement>(null);

  const sourceRoom = doc.source_room_id
    ? rooms.find((r) => r.id === doc.source_room_id) || null
    : null;
  const sourceRoomDisplayName = sourceRoom?.name || doc.source_room_name || "";

  const readHeadings = useMemo(() => extractOutlineFromMarkdown(doc.content), [doc.content]);
  const readCharCount = useMemo(() => doc.content.replace(/\s+/g, "").length, [doc.content]);

  useEffect(() => {
    setReadActiveHeadingIdx(0);
    if (readPaperRef.current) {
      readPaperRef.current.scrollTop = 0;
    }
  }, [doc.id]);

  useEffect(() => {
    if (!showToc) return;
    const scroller = readPaperRef.current;
    if (!scroller) return;

    const onScroll = () => {
      const nodes = scroller.querySelectorAll<HTMLElement>(".md-body h1, .md-body h2, .md-body h3");
      if (nodes.length === 0) return;
      const topEdge = scroller.getBoundingClientRect().top + 88;
      let current = 0;
      nodes.forEach((el, idx) => {
        if (el.getBoundingClientRect().top <= topEdge) {
          current = idx;
        }
      });
      setReadActiveHeadingIdx(current);
    };

    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => scroller.removeEventListener("scroll", onScroll);
  }, [doc.id, showToc, readHeadings.length]);

  const handleJumpReadHeading = useCallback((heading: DocOutlineHeading) => {
    setReadActiveHeadingIdx(heading.index);
    const scroller = readPaperRef.current;
    if (!scroller) return;
    const nodes = scroller.querySelectorAll<HTMLElement>(".md-body h1, .md-body h2, .md-body h3");
    const target = nodes[heading.index];
    if (target) {
      target.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  }, []);

  return (
    <div className="pdoc-editor-stage">
      <div className="pdoc-stage-topbar">
        <div className="pdoc-stage-topbar-left">
          {breadcrumb}
          <span className="pinline-status-pill">
            {t("projectSpace:docIdBadge", { id: doc.id })} ·{" "}
            {t("projectSpace:versionBadge", { version: doc.version })}
          </span>
        </div>

        <div className="pdoc-stage-topbar-right">
          <button
            type="button"
            className="pdoc-topbar-ghost-btn"
            onClick={() => onSendToWork(doc, doc.source_workspace_id || effectiveRootId)}
          >
            🛠️ {t("chat:message.sendToWork")}
          </button>
          <button
            type="button"
            className="pdoc-topbar-ghost-btn"
            onClick={() => onCreateChildDoc(doc.id)}
          >
            ＋ {t("projectSpace:newChildDoc")}
          </button>
          <button
            type="button"
            className="pdoc-topbar-ghost-btn"
            onClick={() => onCopyMarkdown(doc)}
          >
            {t("projectSpace:copyMarkdown")}
          </button>
          <button
            type="button"
            className={`pdoc-topbar-icon-btn ${showToc ? "is-active" : ""}`}
            title={
              showToc ? t("projectSpace:editor.collapseToc") : t("projectSpace:editor.expandToc")
            }
            onClick={onToggleToc}
          >
            <OutlineIcon size={15} />
          </button>
          <button type="button" className="btn btn-primary btn-sm" onClick={() => onEdit(doc.id)}>
            {t("common:actions.edit")}
          </button>
          <button
            type="button"
            className="btn btn-sm btn-danger-ghost"
            onClick={() => onDelete(doc)}
          >
            {t("common:actions.delete")}
          </button>
        </div>
      </div>

      <div className="pdoc-stage-main">
        <div className="pdoc-paper-scroll" ref={readPaperRef}>
          <article className="pdoc-paper-sheet">
            {doc.has_draft && (
              <div className="pdoc-draft-notice-bar">
                <div className="pdoc-draft-notice-text">
                  <span className="pdoc-draft-notice-dot" aria-hidden="true" />
                  <span>
                    {t("projectSpace:inline.pendingDraftNotice", {
                      time: doc.draft_updated_at
                        ? formatFullDateTime(doc.draft_updated_at)
                        : formatFullDateTime(doc.updated_at),
                      version: doc.version,
                    })}
                  </span>
                </div>
                <div className="pdoc-draft-notice-actions">
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    onClick={() => onEdit(doc.id)}
                  >
                    {t("projectSpace:inline.continueDraftBtn")}
                  </button>
                  {onDiscardDraft && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => onDiscardDraft(doc)}
                    >
                      {t("projectSpace:inline.discardDraftBtn")}
                    </button>
                  )}
                </div>
              </div>
            )}

            <h1 className="pdoc-paper-title">{doc.title}</h1>

            <div className="pdoc-paper-meta">
              <span className={`pspace-cat-tag cat-${doc.category}`}>
                {t(`projectSpace:categories.${doc.category}` as never, {
                  defaultValue: doc.category,
                })}
              </span>
              <span className="pspace-meta-text">
                {t("projectSpace:authorBy", {
                  author: formatDocContributors(
                    doc.author_name,
                    resolveSelfNickname(
                      rooms,
                      doc.source_room_id || activeRoomId,
                      t("common:labels.meShort")
                    ),
                    t("common:labels.meShort")
                  ),
                })}
              </span>
              <span className="pspace-meta-text">{formatFullDateTime(doc.updated_at)}</span>
            </div>

            {presence && (
              <DocPresenceBanner
                summary={presence}
                currentVersion={doc.version}
                onDismiss={() => onDismissCitation(doc.id, presence.dismissRoomId)}
              />
            )}

            {sourceRoomDisplayName ? (
              sourceRoom ? (
                <button
                  type="button"
                  className="pspace-source-card is-clickable"
                  title={
                    doc.source_msg_id
                      ? t("projectSpace:jumpSourceMsgTip")
                      : t("projectSpace:jumpSourceRoom")
                  }
                  onClick={() => onJumpToMessage(sourceRoom.id, doc.source_msg_id)}
                >
                  <div className="pspace-source-card-head">
                    <span className="pspace-source-room">
                      <ChatRailIcon size={13} />
                      <span>{sourceRoomDisplayName}</span>
                      {doc.author_name && (
                        <span className="pspace-source-author">· {doc.author_name}</span>
                      )}
                    </span>
                    <span className="pspace-source-jump">
                      {doc.source_msg_id
                        ? t("projectSpace:locateSourceMsg")
                        : t("projectSpace:jumpSourceRoom")}{" "}
                      →
                    </span>
                  </div>
                  {doc.summary && <div className="pspace-source-quote">{doc.summary}</div>}
                </button>
              ) : (
                <div className="pspace-source-card">
                  <div className="pspace-source-card-head">
                    <span className="pspace-source-room">
                      <ChatRailIcon size={13} />
                      <span>{sourceRoomDisplayName}</span>
                      {doc.author_name && (
                        <span className="pspace-source-author">· {doc.author_name}</span>
                      )}
                    </span>
                  </div>
                  {doc.summary && <div className="pspace-source-quote">{doc.summary}</div>}
                </div>
              )
            ) : (
              doc.summary && <div className="pspace-reader-summary">{doc.summary}</div>
            )}

            <div className="pdoc-paper-body">
              {doc.content.trim() ? (
                <MarkdownView content={doc.content} />
              ) : (
                <button
                  type="button"
                  className="pdoc-empty-body-cta"
                  onClick={() => onEdit(doc.id)}
                >
                  {t("projectSpace:inline.emptyBodyPlaceholder")}
                </button>
              )}
            </div>

            {childrenList.length > 0 && (
              <div className="pspace-children-section with-divider">
                <div className="pspace-children-heading">
                  {t("projectSpace:outline.childrenSectionTitle", { count: childrenList.length })}
                </div>
                <ProjectSpaceChildGrid
                  childrenList={childrenList}
                  childrenMap={childrenMap}
                  onSelect={onSelectDoc}
                />
              </div>
            )}
          </article>

          <div className="pdoc-paper-wordcount">
            {t("projectSpace:inline.charCount", { count: readCharCount })}
          </div>
        </div>

        <DocOutlineNav
          headings={readHeadings}
          activeIndex={readActiveHeadingIdx}
          collapsed={!showToc}
          onToggle={onToggleToc}
          onSelect={handleJumpReadHeading}
        />
      </div>
    </div>
  );
};
