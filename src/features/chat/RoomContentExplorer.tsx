import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import {
  buildSnippetAroundMatch,
  extractRoomDocHits,
  extractRoomMediaHits,
  groupImagesByDate,
  type DocHit,
} from "@/features/chat/roomExplorerIndexing";
import { ipc } from "@/shared/api/ipcClient";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";
import type { Message, Room } from "@/shared/types/domain";
import { HighlightedText } from "@/shared/ui/HighlightedText";
import { ChevronLeftIcon, FileTextIcon, FolderIcon } from "@/shared/ui/Icons";
import {
  fileBadgeInfo,
  formatFileSize,
  formatFullDateTime,
  formatTimestamp,
} from "@/shared/utils/formatters";

export type ExplorerTab = "images" | "files" | "docs" | "messages";

interface RoomContentExplorerProps {
  room: Room;
  initialTab?: ExplorerTab;
  onBack: () => void;
  onCloseDrawer: () => void;
}

/**
 * Searchable in-chat content explorer inside RoomSettingsDrawer:
 * - Date-grouped image thumbnail gallery with hover sender scrim, lightbox, and jump-to-message
 * - Clean file attachment list with extension badges and jump-to-message
 * - Linked / saved Project Space document cards (open doc + jump-to-message)
 * - Full-text message search with centered keyword-highlighted snippets
 */
export const RoomContentExplorer: React.FC<RoomContentExplorerProps> = ({
  room,
  initialTab = "images",
  onBack,
  onCloseDrawer,
}) => {
  const { t } = useTranslation(["chat", "projectSpace", "common"]);
  const liveMessages = useAppStore((s) => s.messages);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const openLightbox = useAppStore((s) => s.openLightbox);
  const jumpToMessage = useAppStore((s) => s.jumpToMessage);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const openProjectSpace = useAppStore((s) => s.openProjectSpace);

  const [activeTab, setActiveTab] = useState<ExplorerTab>(initialTab);
  const [query, setQuery] = useState("");
  const [fullMessages, setFullMessages] = useState<Message[]>(() =>
    liveMessages.filter((m) => m.room_id === room.id)
  );
  const [loading, setLoading] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (initialTab === "messages") {
      window.setTimeout(() => searchInputRef.current?.focus(), 40);
    }
  }, [initialTab]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    void ipc
      .listMessages(room.id, 0, 500)
      .then((list) => {
        if (!cancelled) setFullMessages(list);
      })
      .catch(() => {
        // keep liveMessages snapshot on error
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [room.id]);

  // Escape steps back cleanly (yields to Lightbox/Modal above; clears query first if non-empty).
  useEscapeKey(true, (e) => {
    const { activeModal, lightboxUrl } = useAppStore.getState();
    if (activeModal || lightboxUrl) return;
    e.stopPropagation();
    if (query) setQuery("");
    else onBack();
  });

  const mergedMessages = useMemo(() => {
    const byId = new Map<number, Message>();
    for (const m of fullMessages) byId.set(m.id, m);
    for (const m of liveMessages) {
      if (m.room_id === room.id) byId.set(m.id, m);
    }
    return Array.from(byId.values()).sort((a, b) => b.id - a.id);
  }, [fullMessages, liveMessages, room.id]);

  const docById = useMemo(() => new Map(projectDocs.map((d) => [d.id, d])), [projectDocs]);

  const { imageHits, fileHits } = useMemo(
    () => extractRoomMediaHits(mergedMessages, uploadsDir),
    [mergedMessages, uploadsDir]
  );

  const docHits = useMemo(
    () => extractRoomDocHits(room.id, projectDocs, mergedMessages, docById),
    [projectDocs, mergedMessages, room.id, docById]
  );

  const chatMessages = useMemo(
    () => mergedMessages.filter((m) => m.sender_type !== "system" && m.content.trim().length > 0),
    [mergedMessages]
  );

  const q = query.trim().toLowerCase();

  const filteredImages = useMemo(
    () =>
      !q
        ? imageHits
        : imageHits.filter(
            (h) =>
              h.attachment.name.toLowerCase().includes(q) ||
              h.senderName.toLowerCase().includes(q)
          ),
    [imageHits, q]
  );

  const groupedImages = useMemo(
    () => groupImagesByDate(filteredImages, t("chat:explorer.today"), t("common:time.yesterday")),
    [filteredImages, t]
  );

  const filteredFiles = useMemo(
    () =>
      !q
        ? fileHits
        : fileHits.filter(
            (h) =>
              h.attachment.name.toLowerCase().includes(q) ||
              h.senderName.toLowerCase().includes(q)
          ),
    [fileHits, q]
  );

  const filteredDocs = useMemo(
    () =>
      !q
        ? docHits
        : docHits.filter(
            (d) =>
              d.title.toLowerCase().includes(q) ||
              d.subtitle.toLowerCase().includes(q) ||
              (d.docId && `#${d.docId}`.includes(q))
          ),
    [docHits, q]
  );

  const filteredMessages = useMemo(
    () =>
      !q
        ? chatMessages.slice(0, 80)
        : chatMessages.filter(
            (m) =>
              m.content.toLowerCase().includes(q) || m.sender_name.toLowerCase().includes(q)
          ),
    [chatMessages, q]
  );

  const handleJump = (msgId: number) => {
    onCloseDrawer();
    void jumpToMessage(room.id, msgId);
  };

  const handleOpenDoc = (hit: DocHit) => {
    onCloseDrawer();
    if (hit.projectDoc) {
      if (room.kind === "self") {
        openProjectSpace(hit.projectDoc.root_workspace_id, hit.projectDoc.id);
      } else {
        openProjectSpaceDrawer(hit.projectDoc.id);
      }
    } else if (hit.msgId) {
      void jumpToMessage(room.id, hit.msgId);
    }
  };

  const tabs: Array<{ id: ExplorerTab; label: string; count: number }> = [
    { id: "images", label: t("chat:explorer.tabImages"), count: filteredImages.length },
    { id: "files", label: t("chat:explorer.tabFiles"), count: filteredFiles.length },
    { id: "docs", label: t("chat:explorer.tabDocs"), count: filteredDocs.length },
    {
      id: "messages",
      label: t("chat:explorer.tabMessages"),
      count: q ? filteredMessages.length : chatMessages.length,
    },
  ];

  const renderEmptyState = (text: string, kind: ExplorerTab) => (
    <div className="rce-empty">
      <div className={`rce-empty-icon is-${kind}`} aria-hidden="true">
        {kind === "images" ? (
          <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
            <rect x="3" y="3" width="18" height="18" rx="3" />
            <circle cx="8.5" cy="8.5" r="1.5" />
            <polyline points="21 15 16 10 5 21" />
          </svg>
        ) : kind === "files" ? (
          <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
            <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
          </svg>
        ) : kind === "docs" ? (
          <FileTextIcon size={22} />
        ) : (
          <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
            <circle cx="11" cy="11" r="7" />
            <line x1="21" y1="21" x2="16.65" y2="16.65" />
          </svg>
        )}
      </div>
      <div className="rce-empty-text">{text}</div>
    </div>
  );

  return (
    <div className="rce-shell">
      <div className="drawer-header">
        <div className="rce-head-left">
          <button
            type="button"
            className="rce-back-btn"
            title={t("chat:explorer.backToDetails")}
            onClick={onBack}
          >
            <ChevronLeftIcon size={16} />
          </button>
          <h3>{t("chat:explorer.title")}</h3>
        </div>
        <button type="button" className="icon-only-btn" onClick={onCloseDrawer}>
          ✕
        </button>
      </div>

      <div className="rce-controls">
        <div className="rce-search-box">
          <svg
            className="rce-search-icon"
            viewBox="0 0 24 24"
            width="14"
            height="14"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="7" />
            <line x1="21" y1="21" x2="16.65" y2="16.65" />
          </svg>
          <input
            ref={searchInputRef}
            type="text"
            value={query}
            placeholder={t("chat:explorer.searchPlaceholder")}
            onChange={(e) => setQuery(e.target.value)}
          />
          {query && (
            <button
              type="button"
              className="rce-search-clear"
              onClick={() => setQuery("")}
              aria-label={t("common:actions.clear")}
            >
              ✕
            </button>
          )}
        </div>

        <div className="rce-seg-track" role="tablist">
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={activeTab === tab.id}
              className={`rce-seg-btn ${activeTab === tab.id ? "active" : ""}`}
              onClick={() => setActiveTab(tab.id)}
            >
              <span>{tab.label}</span>
              {tab.count > 0 && <span className="rce-seg-count">{tab.count}</span>}
            </button>
          ))}
        </div>
      </div>

      <div className="rce-body">
        {loading && mergedMessages.length === 0 ? (
          <div className="rce-empty">
            <div className="rce-empty-text">{t("common:status.loading")}</div>
          </div>
        ) : activeTab === "images" ? (
          groupedImages.length === 0 ? (
            renderEmptyState(t("chat:explorer.emptyImages"), "images")
          ) : (
            <div className="rce-img-groups">
              {groupedImages.map((group) => (
                <div key={group.label} className="rce-img-group">
                  <div className="rce-date-heading">
                    <span>{group.label}</span>
                    <span className="rce-date-count">{group.items.length}</span>
                  </div>
                  <div className="rce-img-grid">
                    {group.items.map((hit) => (
                      <div key={hit.key} className="rce-img-tile">
                        <button
                          type="button"
                          className="rce-img-thumb-btn"
                          title={`${hit.attachment.name} · ${formatFullDateTime(hit.createdAt)}`}
                          onClick={() => openLightbox(hit.src)}
                        >
                          <img src={hit.src} alt={hit.attachment.name} loading="lazy" />
                        </button>
                        <div className="rce-img-scrim">
                          <span className="rce-img-sender">{hit.senderName}</span>
                          <button
                            type="button"
                            className="rce-img-locate-btn"
                            title={t("chat:explorer.locateMessage")}
                            onClick={() => handleJump(hit.msgId)}
                          >
                            ↗
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          )
        ) : activeTab === "files" ? (
          filteredFiles.length === 0 ? (
            renderEmptyState(t("chat:explorer.emptyFiles"), "files")
          ) : (
            <div className="rce-list">
              {filteredFiles.map((hit) => {
                const badge = fileBadgeInfo(hit.attachment.name, hit.attachment.mime);
                return (
                  <button
                    key={hit.key}
                    type="button"
                    className="rce-card"
                    title={formatFullDateTime(hit.createdAt)}
                    onClick={() => handleJump(hit.msgId)}
                  >
                    <span
                      className="att-ext-pill"
                      style={{ backgroundColor: badge.bg, color: badge.color }}
                    >
                      {badge.label}
                    </span>
                    <div className="rce-card-main">
                      <div className="rce-card-title">
                        <HighlightedText text={hit.attachment.name} query={query} />
                      </div>
                      <div className="rce-card-meta">
                        <span>{formatFileSize(hit.attachment.size)}</span>
                        <span>·</span>
                        <span>
                          <HighlightedText text={hit.senderName} query={query} />
                        </span>
                        <span>·</span>
                        <span>{formatTimestamp(hit.createdAt)}</span>
                      </div>
                    </div>
                    <span className="rce-card-arrow" aria-hidden="true">
                      ↗
                    </span>
                  </button>
                );
              })}
            </div>
          )
        ) : activeTab === "docs" ? (
          filteredDocs.length === 0 ? (
            renderEmptyState(t("chat:explorer.emptyDocs"), "docs")
          ) : (
            <div className="rce-list">
              {filteredDocs.map((hit) => (
                <div key={hit.key} className="rce-doc-row">
                  <button
                    type="button"
                    className="rce-doc-main-btn"
                    title={formatFullDateTime(hit.timestamp)}
                    onClick={() => handleOpenDoc(hit)}
                  >
                    <span
                      className={`ptree-icon ${
                        hit.isFolder ? "folder" : `doc cat-${hit.category}`
                      }`}
                    >
                      {hit.isFolder ? <FolderIcon size={15} /> : <FileTextIcon size={15} />}
                    </span>
                    <div className="rce-card-main">
                      <div className="rce-card-title">
                        <HighlightedText text={hit.title} query={query} />
                      </div>
                      {hit.subtitle && (
                        <div className="rce-card-sub">
                          <HighlightedText text={hit.subtitle} query={query} />
                        </div>
                      )}
                      <div className="rce-card-meta">
                        <span className={`rce-rel-pill is-${hit.relation}`}>
                          {hit.relation === "saved"
                            ? t("chat:explorer.docSaved")
                            : hit.relation === "referenced"
                              ? t("chat:explorer.docReferenced")
                              : t("chat:explorer.docCited")}
                        </span>
                        {hit.docId && <span>#{hit.docId}</span>}
                        <span>{formatTimestamp(hit.timestamp)}</span>
                      </div>
                    </div>
                  </button>
                  {hit.msgId && (
                    <button
                      type="button"
                      className="rce-locate-link"
                      title={t("chat:explorer.locateMessage")}
                      onClick={() => handleJump(hit.msgId!)}
                    >
                      ↗
                    </button>
                  )}
                </div>
              ))}
            </div>
          )
        ) : filteredMessages.length === 0 ? (
          renderEmptyState(t("chat:explorer.emptyMessages"), "messages")
        ) : (
          <div className="rce-list">
            {filteredMessages.map((m) => {
              const snippet = buildSnippetAroundMatch(m.content, query, 120);
              return (
                <button
                  key={m.id}
                  type="button"
                  className="rce-msg-card"
                  title={formatFullDateTime(m.created_at)}
                  onClick={() => handleJump(m.id)}
                >
                  <div className="rce-msg-head">
                    <span className="rce-msg-sender">
                      <HighlightedText text={m.sender_name} query={query} />
                    </span>
                    <span className="rce-msg-time">{formatTimestamp(m.created_at)}</span>
                  </div>
                  <div className="rce-msg-snippet">
                    <HighlightedText text={snippet} query={query} />
                  </div>
                </button>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
};
