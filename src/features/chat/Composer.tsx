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
import { useResizablePane } from "@/shared/hooks/useResizablePane";
import type { Attachment, Room } from "@/shared/types/domain";
import { AtIcon, FolderIcon } from "@/shared/ui/Icons";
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
  const setVaultSubTab = useAppStore((s) => s.setVaultSubTab);
  const toast = useAppStore((s) => s.toast);

  const refOpenActions = useMemo(
    () => ({
      openProjectSpaceDrawer: (docId?: number | null) => openProjectSpaceDrawer(docId ?? null),
      openVaultSkills: () => {
        setVaultSubTab("skills");
        setTab("vault");
      },
    }),
    [openProjectSpaceDrawer, setTab, setVaultSubTab]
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

  const composerPane = useResizablePane({
    storageKey: "one_composer_height",
    direction: "y-top",
    defaultSize: 168,
    minSize: 132,
    getMaxSize: () => {
      const chatAvail = window.innerHeight - 58;
      return Math.min(420, Math.floor(chatAvail * 0.55), chatAvail - 240);
    },
  });

  useEffect(() => {
    setAttachments([]);
    setMentionQuery(null);
    setMentionSourceFilter("all");
  }, [room.id]);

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

  const extraHeight =
    (attachments.length > 0 ? 44 : 0) + (references.length > 0 ? 34 : 0);

  return (
    <div
      className="composer-wrap"
      data-tour="chat-composer"
      style={{
        height: extraHeight > 0 ? Math.max(composerPane.size, 168 + extraHeight) : composerPane.size,
      }}
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault();
        if (e.dataTransfer.files?.length) {
          void uploadFiles(e.dataTransfer.files);
        }
      }}
    >
      <div
        className={`resize-handle-y ${composerPane.dragging ? "active" : ""}`}
        role="separator"
        aria-orientation="horizontal"
        {...composerPane.handleProps}
      />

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

      <div className="composer-toolbar">
        {availableSources.length > 0 && (
          <button
            type="button"
            className="tool-icon-btn"
            title={t("chat:composer.mentionTip")}
            onClick={() => {
              const next = `${draft}${draft && !draft.endsWith(" ") ? " " : ""}@`;
              setDraft(next);
              setMentionQuery("");
              setMentionSourceFilter("all");
              setMentionIdx(0);
              window.setTimeout(() => textareaRef.current?.focus(), 0);
            }}
          >
            <AtIcon size={17} />
          </button>
        )}
        <button
          type="button"
          className="tool-icon-btn"
          title={t("chat:composer.attachTip")}
          onClick={() => fileInputRef.current?.click()}
        >
          <FolderIcon size={17} />
        </button>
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
        {uploading && (
          <span style={{ fontSize: 12, color: "var(--text-muted)", marginLeft: 6 }}>
            {t("chat:composer.uploading")}
          </span>
        )}
      </div>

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
                <span className="att-ext-pill" style={{ backgroundColor: badge.bg, color: badge.color }}>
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
        rows={3}
        value={draft}
        placeholder={
          room.kind === "self"
            ? room.members.length > 0
              ? t("chat:composer.selfMemoAssistPlaceholder")
              : t("chat:composer.selfMemoPlaceholder")
            : t("chat:composer.placeholder")
        }
        onChange={(e) => {
          setDraft(e.target.value);
          detectMention(e.target.value, e.target.selectionStart || 0);
        }}
        onCompositionStart={ime.onCompositionStart}
        onCompositionEnd={ime.onCompositionEnd}
        onKeyDown={onKeyDown}
        onPaste={(e) => {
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
        }}
      />

      <div className="composer-footer">
        <span className="composer-hint">
          {room.kind === "self"
            ? room.members.length > 0
              ? t("chat:composer.selfMemoAssistFooterHint")
              : t("chat:composer.selfMemoFooterHint")
            : t("chat:composer.footerHint")}
        </span>
        <button
          type="button"
          className="btn btn-primary"
          disabled={
            sending ||
            uploading ||
            (!draft.trim() && attachments.length === 0 && references.length === 0)
          }
          onClick={() => void handleSend()}
        >
          {t("common:actions.send")}
        </button>
      </div>
    </div>
  );
};
