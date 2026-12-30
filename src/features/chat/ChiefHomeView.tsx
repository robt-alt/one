import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { PulseDrawerTab } from "@/app/store/types";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type { Attachment, MessageReference, ProjectDoc } from "@/shared/types/domain";
import {
  ArrowUpIcon,
  BookOpenIcon,
  ChevronRightIcon,
} from "@/shared/ui/Icons";
import {
  fileBadgeInfo,
  formatFileSize,
  formatTimestamp,
} from "@/shared/utils/formatters";
import { getHuddleStatus, isLiveHuddle } from "@/shared/utils/huddle";
import { readFileAsBase64, resolveMediaSrc } from "@/shared/utils/media";

type BriefingFilterTab = "all" | PulseDrawerTab;

interface BriefingRow {
  id: string;
  tone: "urgent" | "active" | "ok";
  tag: string;
  title: string;
  detail: string;
  time: string;
  cta: string;
  targetTab: PulseDrawerTab;
}

function deriveChatTitleFromPrompt(raw: string, fallback: string): string {
  const firstLine = raw
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find(Boolean);
  if (!firstLine) return fallback;
  const cleaned = firstLine.replace(/^[#>*\-\s]+/, "").trim();
  if (!cleaned) return fallback;
  return cleaned.length > 26 ? `${cleaned.slice(0, 26)}…` : cleaned;
}

/**
 * 04-D · Universal Workbench Home (Type-and-Chat with My Chief + Live 3-Row Chief Briefing).
 * Shown whenever no specific conversation is selected (initial launch or clicking New Chat),
 * allowing instant delegation with zero modal friction.
 */
export const ChiefHomeView: React.FC = () => {
  const { t } = useTranslation(["chat", "common"]);
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const agents = useAppStore((s) => s.agents);
  const projectDocs = useAppStore((s) => s.projectDocs);
  const workOrders = useAppStore((s) => s.workOrders);
  const pendingInteractions = useAppStore((s) => s.pendingInteractions);
  const memories = useAppStore((s) => s.memories);
  const settings = useAppStore((s) => s.settings);
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const newChatWorkspaceId = useAppStore((s) => s.newChatWorkspaceId);
  const newChatPrefill = useAppStore((s) => s.newChatPrefill);
  const pulseDrawerOpen = useAppStore((s) => s.pulseDrawerOpen);

  const selectRoom = useAppStore((s) => s.selectRoom);
  const setTab = useAppStore((s) => s.setTab);
  const openPulseDrawer = useAppStore((s) => s.openPulseDrawer);
  const setPulseDrawerOpen = useAppStore((s) => s.setPulseDrawerOpen);
  const clearNewChatPrefill = useAppStore((s) => s.clearNewChatPrefill);
  const toast = useAppStore((s) => s.toast);

  const defaultWsId = useMemo(
    () =>
      workspaces.find((w) => w.id === newChatWorkspaceId)?.id ||
      workspaces.find((w) => !w.is_default)?.id ||
      workspaces.find((w) => w.is_default)?.id ||
      workspaces[0]?.id ||
      "",
    [workspaces, newChatWorkspaceId]
  );

  const [workspaceId, setWorkspaceId] = useState(defaultWsId);
  const [draft, setDraft] = useState("");
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [selectedDocs, setSelectedDocs] = useState<ProjectDoc[]>([]);
  const [docPickerOpen, setDocPickerOpen] = useState(false);
  const [briefingTab, setBriefingTab] = useState<BriefingFilterTab>("all");
  const [uploading, setUploading] = useState(false);
  const [sending, setSending] = useState(false);

  const fileInputRef = useRef<HTMLInputElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const docPickerRef = useRef<HTMLDivElement>(null);
  const closeDocPicker = useCallback(() => setDocPickerOpen(false), []);
  useDismissibleLayer(docPickerRef, docPickerOpen, closeDocPicker);
  const ime = useImeInput();

  useEffect(() => {
    if (newChatWorkspaceId && workspaces.some((w) => w.id === newChatWorkspaceId)) {
      setWorkspaceId(newChatWorkspaceId);
    } else if (!workspaceId && defaultWsId) {
      setWorkspaceId(defaultWsId);
    }
  }, [newChatWorkspaceId, workspaces, workspaceId, defaultWsId]);

  useEffect(() => {
    if (!newChatPrefill) return;
    if (newChatPrefill.workspaceId && workspaces.some((w) => w.id === newChatPrefill.workspaceId)) {
      setWorkspaceId(newChatPrefill.workspaceId);
    }
    if (newChatPrefill.prompt) {
      setDraft(newChatPrefill.prompt);
    }
    if (newChatPrefill.docIds?.length) {
      const matched = projectDocs.filter((d) => newChatPrefill.docIds!.includes(d.id));
      if (matched.length > 0) {
        setSelectedDocs(matched);
      }
    }
    clearNewChatPrefill();
    requestAnimationFrame(() => textareaRef.current?.focus());
  }, [newChatPrefill, workspaces, projectDocs, clearNewChatPrefill]);

  const currentWsName = useMemo(
    () => workspaces.find((w) => w.id === workspaceId)?.name || t("chat:chiefHome.allProjects"),
    [workspaces, workspaceId, t]
  );

  const availableDocs = useMemo(() => {
    const published = projectDocs.filter((d) => d.node_type !== "folder" && d.status !== "draft");
    if (!workspaceId) return published.slice(0, 12);
    const matching = published.filter((d) => d.root_workspace_id === workspaceId);
    return (matching.length > 0 ? matching : published).slice(0, 12);
  }, [projectDocs, workspaceId]);

  // Real-time 3-row Chief Briefing pulled directly from live store state.
  const briefing = useMemo(() => {
    const awaitingHuddles = rooms.filter(
      (r) => Boolean(r.parent_room_id) && isLiveHuddle(r) && getHuddleStatus(r) === "awaiting_human"
    );
    const dissolvedIds = new Set(rooms.filter((r) => Boolean(r.dissolved_at)).map((r) => r.id));
    const activeOrders = workOrders
      .filter(
        (o) =>
          !(o.source_room_id && dissolvedIds.has(o.source_room_id)) &&
          o.status !== "delivered" &&
          o.status !== "cancelled"
      )
      .sort((a, b) => {
        const aReady = a.status === "ready_to_deliver" ? 0 : 1;
        const bReady = b.status === "ready_to_deliver" ? 0 : 1;
        return aReady - bReady || b.updated_at - a.updated_at;
      });
    const pendingLessons = memories
      .filter((m) => m.status === "pending")
      .sort((a, b) => b.updated_at - a.updated_at);

    const decisionsCount = pendingInteractions.length + awaitingHuddles.length;
    const tasksCount = activeOrders.length;
    const lessonsCount = pendingLessons.length;

    const decisionRows: BriefingRow[] = [
      ...pendingInteractions.map((req) => ({
        id: `int:${req.request_id}`,
        tone: "urgent" as const,
        tag: t("chat:chiefHome.tagDecision"),
        title: req.title || req.summary || t("common:interaction.waitingHeadline"),
        detail: req.summary && req.summary !== req.title ? req.summary : req.agent_name || "",
        time: formatTimestamp(Math.floor(req.created_at_ms / 1000)),
        cta: t("chat:chiefHome.ctaDecide"),
        targetTab: "approvals" as const,
      })),
      ...awaitingHuddles.map((hud) => ({
        id: `hud:${hud.id}`,
        tone: "urgent" as const,
        tag: t("chat:chiefHome.tagDecision"),
        title: hud.name,
        detail: t("chat:pulse.huddleAwaitingTag"),
        time: formatTimestamp(hud.updated_at),
        cta: t("chat:chiefHome.ctaDecide"),
        targetTab: "approvals" as const,
      })),
    ];

    const taskRows: BriefingRow[] = activeOrders.map((ord) => {
      const isReady = ord.status === "ready_to_deliver";
      return {
        id: `ord:${ord.id}`,
        tone: isReady ? ("ok" as const) : ("active" as const),
        tag: isReady ? t("chat:chiefHome.tagReady") : t("chat:chiefHome.tagTask"),
        title: ord.title,
        detail: isReady ? t("chat:pulse.readyToDeliverBadge") : t("chat:pulse.runningBadge"),
        time: formatTimestamp(ord.updated_at),
        cta: isReady ? t("chat:chiefHome.ctaDeliver") : t("chat:chiefHome.ctaInspect"),
        targetTab: "tasks" as const,
      };
    });

    const lessonRows: BriefingRow[] = pendingLessons.map((mem) => ({
      id: `mem:${mem.id}`,
      tone: "ok" as const,
      tag: t("chat:chiefHome.tagLesson"),
      title: mem.title,
      detail: mem.content.replace(/\s+/g, " ").slice(0, 48),
      time: formatTimestamp(mem.updated_at),
      cta: t("chat:chiefHome.ctaReview"),
      targetTab: "lessons" as const,
    }));

    const allRows: BriefingRow[] = [];
    if (decisionRows[0]) allRows.push(decisionRows[0]);
    if (taskRows[0]) allRows.push(taskRows[0]);
    if (lessonRows[0]) allRows.push(lessonRows[0]);
    else if (taskRows[1]) allRows.push(taskRows[1]);

    return {
      decisionsCount,
      tasksCount,
      lessonsCount,
      totalCount: decisionsCount + tasksCount + lessonsCount,
      byTab: {
        all: allRows.slice(0, 3),
        approvals: decisionRows.slice(0, 4),
        tasks: taskRows.slice(0, 4),
        lessons: lessonRows.slice(0, 4),
      } as Record<BriefingFilterTab, BriefingRow[]>,
    };
  }, [rooms, workOrders, pendingInteractions, memories, t]);

  const activeBriefingRows = briefing.byTab[briefingTab];
  const briefingEmptyText =
    briefingTab === "approvals"
      ? t("chat:pulse.emptyApprovals")
      : briefingTab === "tasks"
        ? t("chat:pulse.emptyTasks")
        : briefingTab === "lessons"
          ? t("chat:pulse.emptyLessons")
          : t("chat:chiefHome.briefingEmpty");

  const uploadFiles = async (files: FileList | File[]) => {
    const list = Array.from(files);
    if (!list.length) return;
    setUploading(true);
    try {
      const uploaded: Attachment[] = [];
      for (const f of list) {
        const b64 = await readFileAsBase64(f);
        const att = await ipc.uploadFileBytes(f.name, b64, f.type);
        uploaded.push(att);
      }
      setAttachments((prev) => [...prev, ...uploaded]);
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setUploading(false);
    }
  };

  const canSend = !sending && !uploading && Boolean(draft.trim() || attachments.length > 0);

  const handleLaunchChiefChat = async () => {
    if (!canSend) return;
    const text = draft.trim();
    const refs: MessageReference[] = selectedDocs.map((d) => ({
      kind: "doc",
      id: String(d.id),
      label: d.title,
      subtitle: d.summary || "",
    }));
    const fallbackTitle = currentWsName
      ? `${currentWsName} · ${t("chat:chief.name")}`
      : t("chat:createGroup.chiefDefaultName");
    const roomTitle = deriveChatTitleFromPrompt(text, fallbackTitle);

    setSending(true);
    try {
      const room = await ipc.createRoom({
        name: roomTitle,
        kind: "group",
        chat_mode: "chief",
        workspace_id: workspaceId,
        member_ids: [],
        auto_relay: true,
        admin_enabled: true,
        admin_agent_id: settings.default_admin_agent_id || agents[0]?.id || "",
      });
      await selectRoom(room.id);
      setDraft("");
      setAttachments([]);
      setSelectedDocs([]);
      await ipc.sendMessage(room.id, {
        content: text,
        attachments,
        references: refs.length > 0 ? refs : undefined,
      });
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setSending(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (ime.isComposingEvent(e)) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void handleLaunchChiefChat();
    }
  };

  return (
    <div className="chief-home-shell">
      <header className="chief-home-topbar" data-tauri-drag-region>
        <div className="chief-home-crumb">
          <span className="chat-header-crumb-ws">{currentWsName}</span>
          <span className="chat-header-crumb-sep" aria-hidden="true">
            /
          </span>
          <span className="chief-home-crumb-cur">{t("chat:chiefHome.newChatCrumb")}</span>
        </div>

        <div className="chief-home-topbar-right">
          <button
            type="button"
            className={`chat-v2-pill-btn ${pulseDrawerOpen ? "is-active" : ""}`}
            title={t("chat:header.pulseTip")}
            onClick={() => setPulseDrawerOpen(!pulseDrawerOpen)}
          >
            {briefing.totalCount > 0 && (
              <span
                className={`chat-pulse-dot ${briefing.decisionsCount > 0 ? "is-urgent" : ""}`}
                aria-hidden="true"
              />
            )}
            <span>{t("chat:header.pulseBtn")}</span>
            {briefing.totalCount > 0 && (
              <span className="chat-v2-pill-count">{briefing.totalCount}</span>
            )}
          </button>
        </div>
      </header>

      <div className="chief-home-stage">
        <div className="chief-home-center">
          <div className="chief-home-hero">
            <div className="chief-home-mark" aria-hidden="true">
              {t("chat:chief.shortMark")}
            </div>
            <h1>{t("chat:chiefHome.heading")}</h1>
          </div>

          <div
            className="chief-prompt-card"
            data-tour="chief-home-composer"
            onDragOver={(e) => e.preventDefault()}
            onDrop={(e) => {
              e.preventDefault();
              if (e.dataTransfer.files?.length) void uploadFiles(e.dataTransfer.files);
            }}
          >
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

            {selectedDocs.length > 0 && (
              <div className="chief-prompt-refs">
                {selectedDocs.map((doc) => (
                  <span key={doc.id} className="chief-ref-chip">
                    <BookOpenIcon size={12} />
                    <span>{doc.title}</span>
                    <button
                      type="button"
                      onClick={() =>
                        setSelectedDocs((prev) => prev.filter((d) => d.id !== doc.id))
                      }
                    >
                      ×
                    </button>
                  </span>
                ))}
              </div>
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
                          onClick={() =>
                            setAttachments((prev) => prev.filter((_, i) => i !== idx))
                          }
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
                        onClick={() =>
                          setAttachments((prev) => prev.filter((_, i) => i !== idx))
                        }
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
              className="chief-prompt-textarea"
              rows={3}
              value={draft}
              placeholder={t("chat:chiefHome.inputPlaceholder")}
              onChange={(e) => setDraft(e.target.value)}
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onKeyDown={handleKeyDown}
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

            <div className="chief-prompt-bar">
              <div className="chief-prompt-bar-left">
                <div className="chief-prompt-doc-wrap" ref={docPickerRef}>
                  <button
                    type="button"
                    className={`composer-pill-tool ${docPickerOpen ? "is-open" : ""}`}
                    onClick={() => setDocPickerOpen((v) => !v)}
                  >
                    <span>{t("chat:chief.refKnowledgeBtn")}</span>
                  </button>

                  {docPickerOpen && (
                    <div className="chief-doc-popover">
                      {availableDocs.length === 0 ? (
                        <div className="chief-doc-popover-empty">
                          {t("common:search.emptyMatch")}
                        </div>
                      ) : (
                        availableDocs.map((doc) => {
                          const picked = selectedDocs.some((d) => d.id === doc.id);
                          return (
                            <button
                              key={doc.id}
                              type="button"
                              className={`chief-doc-popover-item ${picked ? "is-picked" : ""}`}
                              onClick={() => {
                                setSelectedDocs((prev) =>
                                  picked ? prev.filter((d) => d.id !== doc.id) : [...prev, doc]
                                );
                                setDocPickerOpen(false);
                              }}
                            >
                              <BookOpenIcon size={12.5} />
                              <span>{doc.title}</span>
                            </button>
                          );
                        })
                      )}
                    </div>
                  )}
                </div>

                <button
                  type="button"
                  className="composer-pill-tool"
                  onClick={() => fileInputRef.current?.click()}
                >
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
                disabled={!canSend}
                onClick={() => void handleLaunchChiefChat()}
              >
                <ArrowUpIcon size={16} />
              </button>
            </div>
          </div>

          <section className="chief-briefing-block" aria-label={t("chat:chiefHome.briefingTitle")}>
            <div className="chief-briefing-head">
              <div className="chief-briefing-tabs" role="tablist">
                <button
                  type="button"
                  role="tab"
                  aria-selected={briefingTab === "all"}
                  className={`chief-briefing-tab ${briefingTab === "all" ? "active" : ""}`}
                  onClick={() => setBriefingTab("all")}
                >
                  <span>{t("chat:chiefHome.briefingTitle")}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={briefingTab === "approvals"}
                  className={`chief-briefing-tab ${briefingTab === "approvals" ? "active" : ""}`}
                  onClick={() => setBriefingTab("approvals")}
                >
                  <span>{t("chat:chiefHome.tagDecision")}</span>
                  <span className="chief-briefing-tab-count">{briefing.decisionsCount}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={briefingTab === "tasks"}
                  className={`chief-briefing-tab ${briefingTab === "tasks" ? "active" : ""}`}
                  onClick={() => setBriefingTab("tasks")}
                >
                  <span>{t("chat:chiefHome.tagTask")}</span>
                  <span className="chief-briefing-tab-count">{briefing.tasksCount}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={briefingTab === "lessons"}
                  className={`chief-briefing-tab ${briefingTab === "lessons" ? "active" : ""}`}
                  onClick={() => setBriefingTab("lessons")}
                >
                  <span>{t("chat:chiefHome.tagLesson")}</span>
                  <span className="chief-briefing-tab-count">{briefing.lessonsCount}</span>
                </button>
              </div>
              <button
                type="button"
                className="chief-briefing-all-link"
                onClick={() => setTab("work")}
              >
                <span>{t("chat:chiefHome.viewAllTasks")}</span>
                <ChevronRightIcon size={11} />
              </button>
            </div>

            <div key={briefingTab} className="chief-briefing-body one-tab-pane">
              {activeBriefingRows.length === 0 ? (
                <div className="chief-briefing-empty">{briefingEmptyText}</div>
              ) : (
                <div className="chief-briefing-rows">
                  {activeBriefingRows.map((row) => (
                    <button
                      key={row.id}
                      type="button"
                      className="chief-briefing-row"
                      onClick={() => openPulseDrawer(row.targetTab)}
                    >
                      <span className={`chief-briefing-tag is-${row.tone}`}>
                        <span className="chief-briefing-dot" aria-hidden="true" />
                        <span>{row.tag}</span>
                      </span>
                      <span className="chief-briefing-title">{row.title}</span>
                      {row.detail && <span className="chief-briefing-detail">{row.detail}</span>}
                      <span className="chief-briefing-time">{row.time}</span>
                      <span className="chief-briefing-cta">
                        <span>{row.cta}</span>
                        <ChevronRightIcon size={10} />
                      </span>
                    </button>
                  ))}
                </div>
              )}
            </div>

            <p className="chief-briefing-foot">{t("chat:chiefHome.briefingFooter")}</p>
          </section>
        </div>
      </div>
    </div>
  );
};
