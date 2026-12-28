import { useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { MentionMenu } from "@/shared/mentions/MentionMenu";
import { ReferenceChipBar } from "@/shared/mentions/ReferenceChipBar";
import {
  getAvailableMentionSources,
  queryMentionGroups,
} from "@/shared/mentions/registry";
import type { MentionItem } from "@/shared/mentions/types";
import { ipc } from "@/shared/api/ipcClient";
import { useImeInput } from "@/shared/hooks/useImeInput";
import { useViewportMode } from "@/shared/hooks/useViewportMode";
import type { Attachment, Room } from "@/shared/types/domain";
import { ArrowUpIcon, AtIcon, BookOpenIcon, FolderIcon } from "@/shared/ui/Icons";
import { fileBadgeInfo, formatFileSize } from "@/shared/utils/formatters";
import { readFileAsBase64, resolveMediaSrc } from "@/shared/utils/media";

interface ComposerProps {
  room: Room;
}

export const Composer: React.FC<ComposerProps> = ({ room }) => {
  const { t } = useTranslation(["chat", "common", "projectSpace"]);
  const draft = useAppStore((s) => s.composerDraft);
  const setDraft = useAppStore((s) => s.setComposerDraft);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const workspaces = useAppStore((s) => s.workspaces);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const skills = useAppStore((s) => s.skills);
  const composerRefsByRoom = useAppStore((s) => s.composerRefsByRoom);
  const setRoomComposerRefs = useAppStore((s) => s.setRoomComposerRefs);
  const openProjectSpaceDrawer = useAppStore((s) => s.openProjectSpaceDrawer);
  const setTab = useAppStore((s) => s.setTab);
  const toast = useAppStore((s) => s.toast);

  const isChiefMode = room.chat_mode === "chief" && !room.parent_room_id;

  const refOpenActions = useMemo(
    () => ({
      openProjectSpaceDrawer: (docId?: number | null) => openProjectSpaceDrawer(docId ?? null),
      openVaultSkills: () => {
        setTab("apps");
      },
    }),
    [openProjectSpaceDrawer, setTab]
  );

  const references = useMemo(
    () => composerRefsByRoom[room.id] || [],
    [composerRefsByRoom, room.id]
  );
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [uploading, setUploading] = useState(false);
  const [sending, setSending] = useState(false);
  const [mentionQuery, setMentionQuery] = useState<string | null>(null);
  const [mentionSourceFilter, setMentionSourceFilter] = useState<string>("all");
  const [mentionIdx, setMentionIdx] = useState(0);

  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const { isMobile } = useViewportMode();

  useEffect(() => {
    setAttachments([]);
    setMentionQuery(null);
    setMentionSourceFilter("all");
  }, [room.id]);

  // Smooth auto-growing height for both the compact floating desktop card and mobile input bar.
  useEffect(() => {
    const ta = textareaRef.current;
    if (!ta) return;
    const minHeight = isMobile ? 36 : 24;
    const maxHeight = isMobile ? 108 : 200;
    if (!draft) {
      ta.style.height = `${minHeight}px`;
      return;
    }
    ta.style.height = "auto";
    ta.style.height = `${Math.max(minHeight, Math.min(ta.scrollHeight, maxHeight))}px`;
  }, [draft, isMobile]);

  const mentionCtx = useMemo(
    () => ({ room, workspaces, projectDocs, skills, t }),
    [room, workspaces, projectDocs, skills, t]
  );

  const availableSources = useMemo(
    () => getAvailableMentionSources(mentionCtx),
    [mentionCtx]
  );

  const effectiveSourceFilter =
    mentionSourceFilter !== "all" && availableSources.some((s) => s.id === mentionSourceFilter)
      ? mentionSourceFilter
      : "all";

  const mentionGroups = useMemo(() => {
    if (mentionQuery === null) return [];
    return queryMentionGroups(mentionQuery, mentionCtx, effectiveSourceFilter);
  }, [mentionQuery, mentionCtx, effectiveSourceFilter]);

  const flatMentionItems: MentionItem[] = useMemo(
    () => mentionGroups.flatMap((g) => g.items),
    [mentionGroups]
  );

  const detectMention = (value: string, caret: number) => {
    if (availableSources.length === 0) {
      setMentionQuery(null);
      return;
    }
    const before = value.slice(0, caret);
    // Avoid triggering inside email addresses (`foo@bar`), while allowing Chinese text right before `@`.
    const match = before.match(/(?:^|[^a-zA-Z0-9._-])@([^\s@]*)$/);
    if (match) {
      setMentionQuery(match[1]);
      setMentionIdx(0);
    } else {
      setMentionQuery(null);
    }
  };

  const applyMention = (item: MentionItem) => {
    const ta = textareaRef.current;
    if (!ta) return;
    const caret = ta.selectionStart ?? draft.length;
    const before = draft.slice(0, caret);
    const after = draft.slice(caret);
    const replaced = before.replace(/@[^\s@]*$/, item.insertText);
    setDraft(replaced + after);

    if (item.reference) {
      const ref = item.reference;
      if (!references.some((r) => r.kind === ref.kind && r.id === ref.id)) {
        setRoomComposerRefs(room.id, [...references, ref]);
      }
    }

    setMentionQuery(null);
    setMentionSourceFilter("all");
    window.setTimeout(() => {
      ta.focus();
      ta.setSelectionRange(replaced.length, replaced.length);
    }, 0);
  };

  const uploadFiles = async (files: FileList | File[]) => {
    const arr = Array.from(files);
    if (!arr.length) return;
    setUploading(true);
    try {
      const uploaded: Attachment[] = [];
      for (const file of arr) {
        const base64 = await readFileAsBase64(file);
        const att = await ipc.uploadFileBytes(file.name, base64, file.type);
        uploaded.push(att);
      }
      setAttachments((prev) => [...prev, ...uploaded]);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setUploading(false);
    }
  };

  const handleSend = async () => {
    const text = draft.trim();
    if (!text && attachments.length === 0 && references.length === 0) return;
    if (sending) return;
    setSending(true);
    try {
      const attCopy = [...attachments];
      const refCopy = [...references];
      setDraft("");
      setAttachments([]);
      setRoomComposerRefs(room.id, []);
      setMentionQuery(null);
      setMentionSourceFilter("all");
      await ipc.sendMessage(room.id, {
        content: text,
        attachments: attCopy,
        references: refCopy,
        trigger_all: false,
      });
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSending(false);
      textareaRef.current?.focus();
    }
  };

  const ime = useImeInput();

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (ime.isComposingEvent(e)) return;

    if (mentionQuery !== null) {
      if (e.key === "Escape") {
        e.preventDefault();
        setMentionQuery(null);
        return;
      }
      if (flatMentionItems.length > 0) {
        if (e.key === "ArrowDown") {
          e.preventDefault();
          setMentionIdx((i) => (i + 1) % flatMentionItems.length);
          return;
        }
        if (e.key === "ArrowUp") {
          e.preventDefault();
          setMentionIdx((i) => (i - 1 + flatMentionItems.length) % flatMentionItems.length);
          return;
        }
        if (e.key === "Enter" || e.key === "Tab") {
          e.preventDefault();
          applyMention(flatMentionItems[mentionIdx] || flatMentionItems[0]);
          return;
        }
      }
    }

    if (e.key === "Backspace" && !draft) {
      if (attachments.length > 0) {
        setAttachments((prev) => prev.slice(0, -1));
        return;
      }
      if (references.length > 0) {
        setRoomComposerRefs(room.id, references.slice(0, -1));
        return;
      }
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void handleSend();
    }
  };

  const placeholderText =
    room.kind === "self"
      ? room.members.length > 0
        ? t("chat:composer.selfMemoAssistPlaceholder")
        : t("chat:composer.selfMemoPlaceholder")
      : isChiefMode
        ? t("chat:chief.composerPlaceholder")
        : t("chat:composer.placeholder");

  const canSend =
    !sending &&
    !uploading &&
    Boolean(draft.trim() || attachments.length > 0 || references.length > 0);

  const handleTextareaFocus = () => {
    if (!isMobile) return;
    // Keep the newest chat message visible right above the compact bar once the soft keyboard opens.
    window.setTimeout(() => {
      const list = document.querySelector(".mobile-chat-stage .message-list");
      if (list) {
        list.scrollTop = list.scrollHeight;
      }
    }, 240);
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const files: File[] = [];
    for (const item of Array.from(e.clipboardData.items || [])) {
      if (item.kind === "file") {
        const f = item.getAsFile();
        if (f) files.push(f);
      }
    }
    if (files.length > 0) {
      e.preventDefault();
      void uploadFiles(files);
    }
  };

  const triggerMentionButton = (sourceFilter = "all") => {
    const next = `${draft}${draft && !draft.endsWith(" ") ? " " : ""}@`;
    setDraft(next);
    setMentionQuery("");
    setMentionSourceFilter(sourceFilter);
    setMentionIdx(0);
    window.setTimeout(() => textareaRef.current?.focus(), 0);
  };

  return (
    <div
      className={`composer-wrap ${isMobile ? "is-mobile-composer" : ""}`}
      data-tour="chat-composer"
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        if (e.dataTransfer.files?.length) {
          void uploadFiles(e.dataTransfer.files);
        }
      }}
    >
      {isMobile && mentionQuery !== null && availableSources.length > 0 && (
        <MentionMenu
          availableSources={availableSources}
          activeSourceId={effectiveSourceFilter}
          groups={mentionGroups}
          activeFlatIdx={mentionIdx}
          onSelectSource={(srcId) => {
            setMentionSourceFilter(srcId);
            setMentionIdx(0);
          }}
          onSelectItem={applyMention}
          onHoverIdx={setMentionIdx}
        />
      )}

      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(e) => {
          if (e.target.files?.length) void uploadFiles(e.target.files);
          e.target.value = "";
        }}
      />

      {!isMobile && (
        <div className="composer-floating-card">
          {mentionQuery !== null && availableSources.length > 0 && (
            <MentionMenu
              availableSources={availableSources}
              activeSourceId={effectiveSourceFilter}
              groups={mentionGroups}
              activeFlatIdx={mentionIdx}
              onSelectSource={(srcId) => {
                setMentionSourceFilter(srcId);
                setMentionIdx(0);
              }}
              onSelectItem={applyMention}
              onHoverIdx={setMentionIdx}
            />
          )}
          {references.length > 0 && (
            <ReferenceChipBar
              references={references}
              variant="composer"
              openActions={refOpenActions}
              onRemove={(target) =>
                setRoomComposerRefs(
                  room.id,
                  references.filter((r) => !(r.kind === target.kind && r.id === target.id))
                )
              }
            />
          )}

          {attachments.length > 0 && (
            <div className="composer-att-bar">
              {attachments.map((att, idx) => {
                const isImg = att.mime.startsWith("image/");
                const src = resolveMediaSrc(att.url, uploadsDir, att.path);
                if (isImg && src) {
                  return (
                    <div key={idx} className="att-img-card">
                      <img src={src} alt={att.name} />
                      <button
                        type="button"
                        className="att-remove-btn"
                        title={t("chat:composer.removeAttachment")}
                        onClick={() => setAttachments((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        ✕
                      </button>
                    </div>
                  );
                }
                const badge = fileBadgeInfo(att.name, att.mime);
                return (
                  <div key={idx} className="att-file-card">
                    <span
                      className="att-ext-pill"
                      style={{ backgroundColor: badge.bg, color: badge.color }}
                    >
                      {badge.label}
                    </span>
                    <div className="att-file-meta">
                      <span className="att-file-name">{att.name}</span>
                      <span className="att-file-size">{formatFileSize(att.size)}</span>
                    </div>
                    <button
                      type="button"
                      className="att-remove-btn"
                      title={t("chat:composer.removeAttachment")}
                      onClick={() => setAttachments((prev) => prev.filter((_, i) => i !== idx))}
                    >
                      ✕
                    </button>
                  </div>
                );
              })}
            </div>
          )}

          <textarea
            ref={textareaRef}
            className="composer-textarea"
            rows={1}
            value={draft}
            placeholder={placeholderText}
            onChange={(e) => {
              setDraft(e.target.value);
              detectMention(e.target.value, e.target.selectionStart || 0);
            }}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
            onKeyDown={onKeyDown}
            onPaste={handlePaste}
          />

          <div className="composer-card-bar">
            <div className="composer-card-tools">
              {isChiefMode ? (
                <span className="composer-chief-tag">
                  <span className="chief-mini-mark" aria-hidden="true">
                    {t("chat:chief.shortMark")}
                  </span>
                  <span>{t("chat:chief.name")}</span>
                </span>
              ) : (
                availableSources.length > 0 && (
                  <button
                    type="button"
                    className="composer-pill-tool"
                    title={t("chat:composer.mentionTip")}
                    onClick={() => triggerMentionButton("all")}
                  >
                    <AtIcon size={14} />
                    <span>{t("chat:mentions.categories.members")}</span>
                  </button>
                )
              )}

              {availableSources.length > 0 && (
                <button
                  type="button"
                  className="composer-pill-tool"
                  title={t("chat:composer.mentionTip")}
                  onClick={() => triggerMentionButton("doc")}
                >
                  <BookOpenIcon size={13.5} />
                  <span>{t("chat:chief.refKnowledgeBtn")}</span>
                </button>
              )}

              <button
                type="button"
                className="composer-pill-tool"
                title={t("chat:composer.attachTip")}
                onClick={() => fileInputRef.current?.click()}
              >
                <FolderIcon size={13.5} />
                <span>{t("chat:chief.attachFileBtn")}</span>
              </button>

              {uploading && (
                <span className="chief-uploading-hint">{t("chat:composer.uploading")}</span>
              )}
            </div>

            <button
              type="button"
              className="composer-send-arrow"
              aria-label={t("common:actions.send")}
              title={t("common:actions.send")}
              disabled={!canSend}
              onClick={() => void handleSend()}
            >
              <ArrowUpIcon size={16} />
            </button>
          </div>
        </div>
      )}

      {isMobile && (
        <>
          {references.length > 0 && (
            <ReferenceChipBar
              references={references}
              variant="composer"
              openActions={refOpenActions}
              onRemove={(target) =>
                setRoomComposerRefs(
                  room.id,
                  references.filter((r) => !(r.kind === target.kind && r.id === target.id))
                )
              }
            />
          )}

          {attachments.length > 0 && (
            <div className="composer-att-bar">
              {attachments.map((att, idx) => {
                const isImg = att.mime.startsWith("image/");
                const src = resolveMediaSrc(att.url, uploadsDir, att.path);
                if (isImg && src) {
                  return (
                    <div key={idx} className="att-img-card">
                      <img src={src} alt={att.name} />
                      <button
                        type="button"
                        className="att-remove-btn"
                        title={t("chat:composer.removeAttachment")}
                        onClick={() => setAttachments((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        ✕
                      </button>
                    </div>
                  );
                }
                const badge = fileBadgeInfo(att.name, att.mime);
                return (
                  <div key={idx} className="att-file-card">
                    <span
                      className="att-ext-pill"
                      style={{ backgroundColor: badge.bg, color: badge.color }}
                    >
                      {badge.label}
                    </span>
                    <div className="att-file-meta">
                      <span className="att-file-name">{att.name}</span>
                      <span className="att-file-size">{formatFileSize(att.size)}</span>
                    </div>
                    <button
                      type="button"
                      className="att-remove-btn"
                      title={t("chat:composer.removeAttachment")}
                      onClick={() => setAttachments((prev) => prev.filter((_, i) => i !== idx))}
                    >
                      ✕
                    </button>
                  </div>
                );
              })}
            </div>
          )}

          {uploading && (
            <div className="composer-mobile-uploading">{t("chat:composer.uploading")}</div>
          )}
          <div className="composer-mobile-row">
            <div className="composer-mobile-tools">
              {availableSources.length > 0 && (
                <button
                  type="button"
                  className="composer-mobile-icon-btn"
                  aria-label={t("chat:composer.mentionTip")}
                  title={t("chat:composer.mentionTip")}
                  onClick={() => triggerMentionButton("all")}
                >
                  <AtIcon size={18} />
                </button>
              )}
              <button
                type="button"
                className="composer-mobile-icon-btn"
                aria-label={t("chat:composer.attachTip")}
                title={t("chat:composer.attachTip")}
                onClick={() => fileInputRef.current?.click()}
              >
                <FolderIcon size={18} />
              </button>
            </div>
            <div className="composer-mobile-input-shell">
              <textarea
                ref={textareaRef}
                className="composer-textarea"
                rows={1}
                enterKeyHint="send"
                value={draft}
                placeholder={placeholderText}
                onFocus={handleTextareaFocus}
                onChange={(e) => {
                  setDraft(e.target.value);
                  detectMention(e.target.value, e.target.selectionStart || 0);
                }}
                onCompositionStart={ime.onCompositionStart}
                onCompositionEnd={ime.onCompositionEnd}
                onKeyDown={onKeyDown}
                onPaste={handlePaste}
              />
            </div>
            <button
              type="button"
              className="btn btn-primary composer-mobile-send"
              disabled={!canSend}
              onClick={() => void handleSend()}
            >
              {t("common:actions.send")}
            </button>
          </div>
        </>
      )}
    </div>
  );
};
