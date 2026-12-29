import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ProjectedTaskCard,
  TaskAlignmentItem,
  TaskDiscussionNote,
  TaskQuestionCard,
} from "@/features/work/taskProjection";
import { ipc } from "@/shared/api/ipcClient";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  Agent,
  ProjectDoc,
  RuntimeInteractionRequest,
} from "@/shared/types/domain";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { ArrowUpIcon, ExpandDiagonalIcon } from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import { normalizeAgentRoleKey } from "@/shared/utils/agentRoles";
import { formatTimestamp } from "@/shared/utils/formatters";

interface TaskQuestionSidebarProps {
  card: ProjectedTaskCard;
  linkedDocs: ProjectDoc[];
  pendingInteractions: RuntimeInteractionRequest[];
  ephemeralAgents?: Agent[];
  activeQuestionId: string | null;
  isFocusWide: boolean;
  onToggleFocusWide: () => void;
  onClose: () => void;
  onSelectQuestionId: (id: string | null) => void;
  onUpsertQuestionCard: (next: TaskQuestionCard) => Promise<void> | void;
  onApproveOrder: () => Promise<void>;
  onDeliverOrder: () => Promise<void>;
  onReworkOrder: (feedback: string) => Promise<void>;
  busyAction: boolean;
}

interface MentionCandidate {
  id: string;
  kind: "chief" | "human" | "agent";
  name: string;
  sub?: string;
  avatarText?: string;
  avatarEmoji?: string;
  avatarColor?: string;
}

function detectAtMention(text: string, caret: number): { start: number; query: string } | null {
  const before = text.slice(0, caret);
  const match = /(^|\s)@([^\s@]*)$/.exec(before);
  if (!match) return null;
  const start = caret - match[2].length - 1;
  return { start, query: match[2] };
}

/**
 * 01-E / 01-G / 01-H · Right 450px Decision & Question Sidebar.
 * Supports:
 * - Question list <-> single QuestionCard detail with original problem anchor (`2.5px #111827` rule)
 * - Collapsible confirmed alignment items (`01-G` collapsed summary <-> `01-H` expanded calm rows) + open amber clause cards
 * - Flat hairline-separated discussion stream + `仅看当前待决项` filter
 * - Smart mode-switching bottom composer (`回复参与者 / 私问主管 / 派 Agent`)
 * - Real `RuntimeInteractionRequest` approvals + THE ONLY solid obsidian primary CTA in `01-E`!
 */
export const TaskQuestionSidebar: React.FC<TaskQuestionSidebarProps> = ({
  card,
  linkedDocs,
  pendingInteractions,
  ephemeralAgents = [],
  activeQuestionId,
  isFocusWide,
  onToggleFocusWide,
  onClose,
  onSelectQuestionId,
  onUpsertQuestionCard,
  onApproveOrder,
  onDeliverOrder,
  onReworkOrder,
  busyAction,
}) => {
  const { t } = useTranslation(["work", "chat", "common"]);
  const respondRuntimeInteraction = useAppStore((s) => s.respondRuntimeInteraction);
  const userProfile = useAppStore((s) => s.userProfile);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const agents = useAppStore((s) => s.agents);
  const toast = useAppStore((s) => s.toast);

  const { order, meta } = card;
  const questionCards = meta?.questionCards || [];
  const isFinished = order.status === "delivered" || order.status === "cancelled";

  const [viewMode, setViewMode] = useState<"detail" | "list" | "create">("detail");
  const [origExpanded, setOrigExpanded] = useState(false);
  const [expandedConfirmed, setExpandedConfirmed] = useState(true);
  const [onlyOpenDiscussion, setOnlyOpenDiscussion] = useState(false);
  const [composerText, setComposerText] = useState("");
  const [mentionTrigger, setMentionTrigger] = useState<{ start: number; query: string } | null>(
    null
  );
  const [mentionIdx, setMentionIdx] = useState(0);
  const [attachedEvidence, setAttachedEvidence] = useState("");
  const [evidenceMenuOpen, setEvidenceMenuOpen] = useState(false);
  const [newClauseText, setNewClauseText] = useState("");
  const [addingClause, setAddingClause] = useState(false);

  // Create QuestionCard inline form
  const [newQTitle, setNewQTitle] = useState("");
  const [newQProblem, setNewQProblem] = useState("");

  // Runtime interaction user-input state
  const [interactionBusy, setInteractionBusy] = useState(false);
  const [askingAgentName, setAskingAgentName] = useState<string | null>(null);
  const [reworkNoteOpen, setReworkNoteOpen] = useState(false);
  const [reworkDraft, setReworkDraft] = useState("");

  const composerRef = useRef<HTMLTextAreaElement>(null);
  const composerBoxRef = useRef<HTMLDivElement>(null);
  const evRef = useRef<HTMLDivElement>(null);
  const closeMention = useCallback(() => setMentionTrigger(null), []);
  const closeEvMenu = useCallback(() => setEvidenceMenuOpen(false), []);
  useDismissibleLayer(composerBoxRef, mentionTrigger !== null, closeMention);
  useDismissibleLayer(evRef, evidenceMenuOpen, closeEvMenu);
  const ime = useImeInput();

  const activeInteraction = pendingInteractions[0] || null;

  const activeQuestion = useMemo(() => {
    if (activeQuestionId) {
      const hit = questionCards.find((q) => q.id === activeQuestionId);
      if (hit) return hit;
    }
    return questionCards.find((q) => !q.decided) || questionCards[0] || null;
  }, [questionCards, activeQuestionId]);

  useEffect(() => {
    setOrigExpanded(false);
  }, [order.id, activeQuestion?.id]);

  const origProblemText = (
    activeQuestion
      ? activeQuestion.originalProblem
      : meta?.rawInput || order.brief || order.title
  ).trim();
  const isOrigLong =
    origProblemText.length > 150 || origProblemText.split(/\r?\n/).length > 4;

  const evidenceCandidates = useMemo(() => {
    const out: string[] = [];
    for (const d of linkedDocs) {
      out.push(d.title);
    }
    for (const st of order.stages) {
      for (const u of st.units) {
        for (const a of u.latest_artifacts) {
          if (out.length < 10 && !out.includes(a.relative_path)) {
            out.push(a.relative_path);
          }
        }
      }
    }
    return out;
  }, [linkedDocs, order.stages]);

  const handleResolveInteraction = async (decision: "allow_once" | "allow_session" | "deny") => {
    if (!activeInteraction) return;
    setInteractionBusy(true);
    try {
      await respondRuntimeInteraction(activeInteraction.request_id, {
        decision,
        note: composerText.trim() || undefined,
      });
      setComposerText("");
    } catch (e) {
      toast((e as Error).message);
    } finally {
      setInteractionBusy(false);
    }
  };

  const meLabel = userProfile.defaultNickname.trim() || t("work:taskRoom.meLabel");

  const handleCreateQuestion = () => {
    const titleTrim = newQTitle.trim();
    const probTrim = newQProblem.trim() || titleTrim;
    if (!titleTrim) return;
    const nextCode = `Q${questionCards.length + 1}`;
    const created: TaskQuestionCard = {
      id: `qc_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
      code: nextCode,
      title: titleTrim,
      originalProblem: probTrim,
      initiatorName: meLabel,
      deadlineLabel: meta?.promisedTimeLabel || meta?.expectedTimeLabel,
      understood: true,
      agreed: false,
      decided: false,
      alignmentItems: [
        {
          id: `al_${Date.now()}`,
          title: titleTrim,
          summary: probTrim,
          status: "pending",
          pendingOwner: meLabel,
        },
      ],
      discussions: [],
      createdAt: Math.floor(Date.now() / 1000),
    };
    onUpsertQuestionCard(created);
    onSelectQuestionId(created.id);
    setNewQTitle("");
    setNewQProblem("");
    setViewMode("detail");
  };

  const handleToggleClause = (itemId: string) => {
    if (!activeQuestion) return;
    const me = meLabel;
    const nextItems: TaskAlignmentItem[] = activeQuestion.alignmentItems.map((it) =>
      it.id === itemId
        ? it.status === "confirmed"
          ? { ...it, status: "pending", pendingOwner: me }
          : { ...it, status: "confirmed", confirmedBy: me }
        : it
    );
    const allConfirmed = nextItems.length > 0 && nextItems.every((i) => i.status === "confirmed");
    onUpsertQuestionCard({
      ...activeQuestion,
      alignmentItems: nextItems,
      agreed: allConfirmed ? true : activeQuestion.agreed,
    });
  };

  const handleAddClause = () => {
    if (!activeQuestion || !newClauseText.trim()) return;
    const nextItem: TaskAlignmentItem = {
      id: `al_${Date.now()}`,
      title: newClauseText.trim(),
      summary: "",
      status: "pending",
      pendingOwner: meLabel,
    };
    onUpsertQuestionCard({
      ...activeQuestion,
      alignmentItems: [...activeQuestion.alignmentItems, nextItem],
    });
    setNewClauseText("");
    setAddingClause(false);
  };

  const chiefName = t("work:createV2.chiefAgentLabel");

  const mentionCandidates = useMemo<MentionCandidate[]>(() => {
    const out: MentionCandidate[] = [
      {
        id: "chief",
        kind: "chief",
        name: chiefName,
        sub: t("work:taskRoom.mentionChiefSub"),
        avatarText: t("chat:chief.shortMark"),
      },
    ];
    for (const m of humanMembers) {
      if (m.isSelf) continue;
      out.push({
        id: `human:${m.id}`,
        kind: "human",
        name: m.name,
        sub: m.roleTitle || t("work:taskRoom.mentionHumanSub"),
        avatarText: m.avatarText || m.name.slice(0, 1),
      });
    }
    const orderAgentIds = new Set(card.assignees.map((a) => a.id));
    const ephemeralIds = new Set(ephemeralAgents.map((a) => a.id));
    const mergedAgents = new Map<string, Agent>();
    for (const a of agents) {
      if (normalizeAgentRoleKey(a.title) !== "coordination") {
        mergedAgents.set(a.id, a);
      }
    }
    for (const ea of ephemeralAgents) {
      mergedAgents.set(ea.id, ea);
    }
    const sortedAgents = Array.from(mergedAgents.values()).sort(
      (a, b) =>
        Number(orderAgentIds.has(b.id) || ephemeralIds.has(b.id)) -
        Number(orderAgentIds.has(a.id) || ephemeralIds.has(a.id))
    );
    for (const ag of sortedAgents) {
      out.push({
        id: `agent:${ag.id}`,
        kind: "agent",
        name: ag.name,
        sub: ephemeralIds.has(ag.id)
          ? t("work:taskRoom.mentionEphemeralAgentSub")
          : orderAgentIds.has(ag.id)
            ? t("work:taskRoom.mentionOrderAgentSub")
            : undefined,
        avatarEmoji: ag.avatar_emoji,
        avatarColor: ag.avatar_color,
      });
    }
    return out;
  }, [chiefName, humanMembers, agents, ephemeralAgents, card.assignees, t]);

  const allAskableAgents = useMemo(() => {
    const map = new Map<string, Agent>();
    for (const a of agents) {
      if (normalizeAgentRoleKey(a.title) !== "coordination") map.set(a.id, a);
    }
    for (const ea of ephemeralAgents) map.set(ea.id, ea);
    return Array.from(map.values()).sort((a, b) => b.name.length - a.name.length);
  }, [agents, ephemeralAgents]);

  const agentById = useMemo(() => {
    const map = new Map<string, Agent>();
    for (const a of agents) map.set(a.id, a);
    for (const ea of ephemeralAgents) map.set(ea.id, ea);
    return map;
  }, [agents, ephemeralAgents]);

  const filteredMentions = useMemo(() => {
    if (!mentionTrigger) return [];
    const q = mentionTrigger.query.trim().toLowerCase();
    if (!q) return mentionCandidates;
    return mentionCandidates.filter(
      (c) =>
        c.name.toLowerCase().includes(q) || (c.sub || "").toLowerCase().includes(q)
    );
  }, [mentionTrigger, mentionCandidates]);

  const insertMentionCandidate = (cand: MentionCandidate) => {
    const el = composerRef.current;
    const caret = el?.selectionStart ?? composerText.length;
    const start = mentionTrigger ? mentionTrigger.start : caret;
    const prefix = composerText.slice(0, start);
    const suffix = composerText.slice(caret);
    const inserted = `@${cand.name} `;
    const nextVal = `${prefix}${inserted}${suffix}`;
    const nextCaret = prefix.length + inserted.length;
    setComposerText(nextVal);
    setMentionTrigger(null);
    setMentionIdx(0);
    window.requestAnimationFrame(() => {
      if (el) {
        el.focus();
        el.setSelectionRange(nextCaret, nextCaret);
      }
    });
  };

  const triggerAtFromToolbar = () => {
    const el = composerRef.current;
    const caret = el?.selectionStart ?? composerText.length;
    const before = composerText.slice(0, caret);
    const after = composerText.slice(caret);
    const needSpace = before.length > 0 && !/\s$/.test(before);
    const insertStr = needSpace ? " @" : "@";
    const nextVal = `${before}${insertStr}${after}`;
    const nextCaret = before.length + insertStr.length;
    setComposerText(nextVal);
    setMentionTrigger({ start: nextCaret - 1, query: "" });
    setMentionIdx(0);
    window.requestAnimationFrame(() => {
      if (el) {
        el.focus();
        el.setSelectionRange(nextCaret, nextCaret);
      }
    });
  };

  const handleSendDiscussion = async () => {
    const content = composerText.trim();
    if (!content || askingAgentName) return;
    const me = meLabel;
    const evidenceSnapshot = attachedEvidence;
    const mentionsChief = content.includes(`@${chiefName}`);
    const matchedAgent = mentionsChief
      ? null
      : allAskableAgents.find((a) => a.name.trim() && content.includes(`@${a.name.trim()}`)) ||
        null;
    const inferredMode: TaskDiscussionNote["mode"] = mentionsChief
      ? "chief"
      : matchedAgent
        ? "dispatch_agent"
        : "participants";
    const note: TaskDiscussionNote = {
      id: `dn_${Date.now()}`,
      authorName: me,
      authorRole:
        inferredMode === "chief"
          ? t("work:taskRoom.modeChief")
          : inferredMode === "dispatch_agent"
            ? t("work:taskRoom.modeDispatchAgent")
            : t("work:taskRoom.laneDeciderSub"),
      authorAvatarText: me.slice(0, 1),
      mode: inferredMode,
      content,
      evidenceRef: evidenceSnapshot || undefined,
      createdAt: Math.floor(Date.now() / 1000),
    };

    let targetQuestionId: string;
    if (activeQuestion) {
      targetQuestionId = activeQuestion.id;
      await onUpsertQuestionCard({
        ...activeQuestion,
        discussions: [...activeQuestion.discussions, note],
      });
    } else {
      // Auto-bootstrap a real QuestionCard from the user's first discussion note
      targetQuestionId = `qc_${Date.now()}`;
      const created: TaskQuestionCard = {
        id: targetQuestionId,
        code: `Q${questionCards.length + 1}`,
        title: content.length > 24 ? `${content.slice(0, 24)}…` : content,
        originalProblem: meta?.rawInput || order.brief || content,
        initiatorName: me,
        understood: true,
        agreed: false,
        decided: false,
        alignmentItems: [],
        discussions: [note],
        createdAt: Math.floor(Date.now() / 1000),
      };
      await onUpsertQuestionCard(created);
      onSelectQuestionId(created.id);
    }

    setComposerText("");
    setAttachedEvidence("");

    if (mentionsChief || matchedAgent) {
      const targetLabel = mentionsChief ? chiefName : matchedAgent!.name;
      setAskingAgentName(targetLabel);
      try {
        await ipc.askWorkOrderAgent({
          order_id: order.id,
          question_id: targetQuestionId,
          target_agent_id: mentionsChief ? "" : matchedAgent!.id,
          prompt: content,
          evidence_ref: evidenceSnapshot || "",
        });
      } catch (err) {
        toast((err as Error).message);
      } finally {
        setAskingAgentName(null);
      }
    }
  };

  const isHumanOnlyOrder =
    order.stages.length === 0 &&
    (order.execution_mode === "human_member" || Boolean(card.humanOwnerName));

  const handleConfirmDecision = async () => {
    if (activeInteraction) {
      await handleResolveInteraction("allow_once");
      return;
    }
    if (activeQuestion && !activeQuestion.decided) {
      onUpsertQuestionCard({
        ...activeQuestion,
        understood: true,
        agreed: true,
        decided: true,
        alignmentItems: activeQuestion.alignmentItems.map((it) => ({
          ...it,
          status: "confirmed",
          confirmedBy: it.confirmedBy || meLabel,
        })),
      });
    }
    if (order.status === "ready_to_deliver" || (isHumanOnlyOrder && order.status === "pending_approval")) {
      await onDeliverOrder();
    } else if (
      order.status === "pending_approval" ||
      order.status === "paused" ||
      order.status === "awaiting_stage_gate" ||
      order.status === "failed"
    ) {
      await onApproveOrder();
    } else {
      toast(t("work:taskRoom.decisionConfirmedToast"));
    }
  };

  const primaryCtaLabel = activeInteraction
    ? t("work:taskRoom.ctaAllowOnce")
    : order.status === "ready_to_deliver" || (isHumanOnlyOrder && order.status === "pending_approval")
      ? t("work:card.deliverBtn")
      : order.status === "pending_approval" || order.status === "paused"
        ? t("work:card.approveBtn")
        : order.status === "awaiting_stage_gate"
          ? t("work:card.continueBtn")
          : t("work:taskRoom.ctaConfirmContinue");

  const confirmedItems = (activeQuestion?.alignmentItems || []).filter(
    (i) => i.status === "confirmed"
  );
  const openItems = (activeQuestion?.alignmentItems || []).filter((i) => i.status === "pending");

  const displayedDiscussions = useMemo(() => {
    const list = activeQuestion?.discussions || [];
    if (!onlyOpenDiscussion) return list;
    return list.filter((d) => !d.confirmed);
  }, [activeQuestion?.discussions, onlyOpenDiscussion]);

  return (
    <aside className="tr-qside">
      {/* Top 50px Minimal Header (Penpot 01-E / 01-H) */}
      <header className="tr-qside-head">
        {viewMode === "list" ? (
          <div className="tr-qside-head-left">
            <span className="tr-qside-head-title">
              {t("work:taskRoom.questionListTitle", {
                count: questionCards.length + pendingInteractions.length,
              })}
            </span>
            <button
              type="button"
              className="tr-qside-mini-link"
              onClick={() => setViewMode("create")}
            >
              {t("work:taskRoom.newQuestionBtn")}
            </button>
          </div>
        ) : (
          <button
            type="button"
            className="tr-qside-back-btn"
            onClick={() => setViewMode(viewMode === "create" ? "detail" : "list")}
          >
            {viewMode === "create"
              ? t("work:taskRoom.backToQuestionDetail")
              : t("work:taskRoom.backToQuestionList")}
          </button>
        )}

        <div className="tr-qside-head-acts">
          <button
            type="button"
            className={`tr-qside-icon-btn ${isFocusWide ? "is-active" : ""}`}
            title={t("work:taskRoom.toggleFocusWidthTip")}
            aria-label={t("work:taskRoom.toggleFocusWidthTip")}
            onClick={onToggleFocusWide}
          >
            <ExpandDiagonalIcon size={12} />
          </button>
          <button
            type="button"
            className="tr-qside-icon-btn"
            title={t("work:taskRoom.closeSidebarTip")}
            aria-label={t("work:taskRoom.closeSidebarTip")}
            onClick={onClose}
          >
            ×
          </button>
        </div>
      </header>

      {/* Scrollable Body */}
      <div className="tr-qside-body">
        {viewMode === "create" ? (
          <div className="tr-qside-create">
            <h3 className="tr-qside-title">{t("work:taskRoom.createQuestionTitle")}</h3>
            <p className="tr-qside-meta">{t("work:taskRoom.createQuestionHint")}</p>
            <input
              type="text"
              className="tr-qside-input"
              autoFocus
              value={newQTitle}
              onChange={(e) => setNewQTitle(e.target.value)}
              placeholder={t("work:taskRoom.questionTitlePlaceholder")}
            />
            <textarea
              className="tr-qside-textarea"
              rows={4}
              value={newQProblem}
              onChange={(e) => setNewQProblem(e.target.value)}
              placeholder={t("work:taskRoom.questionProblemPlaceholder")}
            />
            <div className="tr-qside-create-acts">
              <button
                type="button"
                className="tr-btn-outline"
                onClick={() => setViewMode("detail")}
              >
                {t("common:actions.cancel")}
              </button>
              <button
                type="button"
                className="tr-btn-obsidian"
                disabled={!newQTitle.trim()}
                onClick={handleCreateQuestion}
              >
                {t("work:taskRoom.submitNewQuestionBtn")}
              </button>
            </div>
          </div>
        ) : viewMode === "list" ? (
          <div className="tr-qside-list">
            {pendingInteractions.map((req) => (
              <button
                key={req.request_id}
                type="button"
                className="tr-qlist-card is-urgent"
                onClick={() => {
                  onSelectQuestionId(null);
                  setViewMode("detail");
                }}
              >
                <div className="tr-qlist-card-top">
                  <span className="tr-node-dot is-amber" />
                  <span className="tr-qlist-card-title">{req.title}</span>
                  <span className="tr-mini-pill is-amber">{t("work:board.badgeNeedsMe")}</span>
                </div>
                <div className="tr-qlist-card-sub">
                  {req.agent_name} · {req.summary || req.command}
                </div>
              </button>
            ))}

            {questionCards.map((q) => {
              const doneCnt = q.alignmentItems.filter((i) => i.status === "confirmed").length;
              return (
                <button
                  key={q.id}
                  type="button"
                  className={`tr-qlist-card ${activeQuestion?.id === q.id ? "active" : ""}`}
                  onClick={() => {
                    onSelectQuestionId(q.id);
                    setViewMode("detail");
                  }}
                >
                  <div className="tr-qlist-card-top">
                    <span className={`tr-node-dot ${q.decided ? "is-green" : "is-amber"}`} />
                    <span className="tr-qlist-card-title">{q.title}</span>
                    <span className="tr-qside-code">{q.code}</span>
                  </div>
                  <div className="tr-qlist-card-sub">
                    {q.initiatorName} ·{" "}
                    {q.alignmentItems.length > 0
                      ? t("work:taskRoom.alignCountShort", {
                          done: doneCnt,
                          total: q.alignmentItems.length,
                        })
                      : formatTimestamp(q.createdAt)}
                  </div>
                </button>
              );
            })}

            {pendingInteractions.length === 0 && questionCards.length === 0 && (
              <div className="tr-qside-empty">
                <p>{t("work:taskRoom.emptyQuestionList")}</p>
                <button
                  type="button"
                  className="tr-btn-outline"
                  onClick={() => setViewMode("create")}
                >
                  {t("work:taskRoom.newQuestionBtn")}
                </button>
              </div>
            )}
          </div>
        ) : activeInteraction ? (
          /* Real Runtime Interaction Approval inside Penpot 01-E calm geometry */
          <div className="tr-qside-detail">
            <div className="tr-qside-title-row">
              <h3 className="tr-qside-title">{activeInteraction.title}</h3>
              <span className="tr-qside-amber-badge">{t("work:board.badgeNeedsMe")}</span>
            </div>
            <div className="tr-qside-meta">
              {activeInteraction.agent_name} · {formatTimestamp(Math.floor(activeInteraction.created_at_ms / 1000))}
            </div>

            <div className="tr-orig-problem">
              <div className="tr-orig-rule" aria-hidden="true" />
              <p>{activeInteraction.summary || activeInteraction.command || activeInteraction.title}</p>
            </div>

            {activeInteraction.file_paths.length > 0 && (
              <div className="tr-qside-files">
                {activeInteraction.file_paths.map((fp) => (
                  <span key={fp} className="tr-qside-file-pill">
                    {fp}
                  </span>
                ))}
              </div>
            )}

            {activeInteraction.diff_preview && (
              <pre className="tr-qside-diff">{activeInteraction.diff_preview.slice(0, 1400)}</pre>
            )}
          </div>
        ) : (
          /* Canonical 01-E / 01-G / 01-H QuestionCard & Task Alignment Detail */
          <div className="tr-qside-detail">
            <div className="tr-qside-title-row">
              <div className="tr-qside-title-left">
                <h3 className="tr-qside-title">
                  {activeQuestion ? activeQuestion.title : order.title}
                </h3>
                {activeQuestion && <span className="tr-qside-code">{activeQuestion.code}</span>}
              </div>
              {(activeQuestion?.deadlineLabel || meta?.promisedTimeLabel) && (
                <span className="tr-qside-amber-badge">
                  {activeQuestion?.deadlineLabel || meta?.promisedTimeLabel}
                </span>
              )}
            </div>

            <div className="tr-qside-meta">
              {activeQuestion
                ? `${activeQuestion.initiatorName} · ${formatTimestamp(activeQuestion.createdAt)}`
                : `${card.workspaceName} · ${formatTimestamp(order.updated_at)}`}
              {meta?.promisedTimeLabel ? ` · ${t("work:taskRoom.promisedPrefix")}${meta.promisedTimeLabel}` : ""}
            </div>

            {/* Borderless Original Problem Anchor with Markdown rendering + default 4-line collapse */}
            <div className="tr-orig-problem">
              <div className="tr-orig-rule" aria-hidden="true" />
              <div className="tr-orig-md-col">
                <div
                  className={`tr-orig-md-box ${
                    isOrigLong && !origExpanded ? "is-collapsed" : ""
                  }`}
                >
                  <MarkdownView content={origProblemText} />
                </div>
                {isOrigLong && (
                  <button
                    type="button"
                    className="tr-orig-toggle-btn"
                    onClick={() => setOrigExpanded((v) => !v)}
                  >
                    {origExpanded
                      ? t("work:taskRoom.collapseFullText")
                      : t("work:taskRoom.expandFullText")}
                  </button>
                )}
              </div>
            </div>

            {/* Alignment Clauses Section (Supports Penpot 01-G Collapsed <-> 01-H Expanded!) */}
            {activeQuestion ? (
              <section className="tr-align-section">
                <div className="tr-align-head">
                  <span className="tr-align-head-title">
                    {t("work:taskRoom.alignSectionTitle", {
                      done: confirmedItems.length,
                      total: activeQuestion.alignmentItems.length,
                    })}
                  </span>
                  <div className="tr-align-head-right">
                    {confirmedItems.length > 0 && (
                      <button
                        type="button"
                        className="tr-align-toggle-btn"
                        onClick={() => setExpandedConfirmed((v) => !v)}
                      >
                        {expandedConfirmed
                          ? t("work:taskRoom.collapseConfirmedBtn")
                          : t("work:taskRoom.expandConfirmedBtn")}
                      </button>
                    )}
                    <button
                      type="button"
                      className="tr-align-toggle-btn is-primary"
                      onClick={() => setAddingClause((v) => !v)}
                    >
                      {t("work:createV2.addContractBtn")}
                    </button>
                  </div>
                </div>

                {/* 01-G Collapsed Summary Strip OR 01-H Expanded Calm 2-Line Rows */}
                {confirmedItems.length > 0 && !expandedConfirmed ? (
                  <button
                    type="button"
                    className="tr-align-collapsed-row"
                    onClick={() => setExpandedConfirmed(true)}
                  >
                    <span className="tr-check-dot is-sm" aria-hidden="true">✓</span>
                    <span className="tr-align-collapsed-cnt">
                      {t("work:taskRoom.confirmedCountLabel", { count: confirmedItems.length })}
                    </span>
                    <span className="tr-align-collapsed-preview">
                      {confirmedItems.map((i) => i.title).join("、")}
                    </span>
                  </button>
                ) : (
                  confirmedItems.map((item, idx) => (
                    <div key={item.id} className="tr-align-confirmed-row">
                      <button
                        type="button"
                        className="tr-check-dot is-sm is-clickable"
                        title={t("work:taskRoom.toggleClauseTip")}
                        onClick={() => handleToggleClause(item.id)}
                      >
                        ✓
                      </button>
                      <div className="tr-align-row-body">
                        <div className="tr-align-row-top">
                          <span className="tr-align-row-title">
                            {idx + 1}. {item.title}
                          </span>
                          {item.confirmedBy && (
                            <span className="tr-align-row-who">{item.confirmedBy}</span>
                          )}
                        </div>
                        {item.summary && <div className="tr-align-row-sub">{item.summary}</div>}
                      </div>
                    </div>
                  ))
                )}

                {/* Slim 2-Line Amber Open Clause Cards (Penpot #FFFDF7 / #F3D38C / r=9px) */}
                {openItems.map((item, idx) => (
                  <div key={item.id} className="tr-align-open-card">
                    <button
                      type="button"
                      className="tr-align-open-circle"
                      title={t("work:taskRoom.markClauseConfirmedTip")}
                      onClick={() => handleToggleClause(item.id)}
                    />
                    <div className="tr-align-row-body">
                      <div className="tr-align-row-top">
                        <span className="tr-align-open-title">
                          {confirmedItems.length + idx + 1}. {item.title}
                        </span>
                        <span className="tr-align-open-who">
                          {item.pendingOwner
                            ? t("work:taskRoom.pendingConfirmWho", { name: item.pendingOwner })
                            : t("work:taskRoom.pendingConfirmLabel")}
                        </span>
                      </div>
                      {(item.summary || item.evidenceRef) && (
                        <div className="tr-align-open-foot">
                          <span className="tr-align-row-sub">{item.summary}</span>
                          {item.evidenceRef && (
                            <span className="tr-align-evidence-link">{item.evidenceRef} ↗</span>
                          )}
                        </div>
                      )}
                    </div>
                  </div>
                ))}

                {addingClause && (
                  <div className="tr-align-add-row">
                    <input
                      type="text"
                      className="tr-qside-input is-sm"
                      autoFocus
                      value={newClauseText}
                      onChange={(e) => setNewClauseText(e.target.value)}
                      placeholder={t("work:taskRoom.newClausePlaceholder")}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") handleAddClause();
                        if (e.key === "Escape") setAddingClause(false);
                      }}
                    />
                    <button
                      type="button"
                      className="tr-qside-mini-link"
                      onClick={handleAddClause}
                    >
                      {t("common:actions.confirm")}
                    </button>
                  </div>
                )}
              </section>
            ) : (
              /* Contract Criteria preview when no QuestionCard has been raised yet */
              (meta?.contractItems || []).length > 0 && (
                <section className="tr-align-section">
                  <div className="tr-align-head">
                    <span className="tr-align-head-title">{t("work:createV2.contractTitle")}</span>
                    <button
                      type="button"
                      className="tr-align-toggle-btn is-primary"
                      onClick={() => setViewMode("create")}
                    >
                      {t("work:taskRoom.newQuestionBtn")}
                    </button>
                  </div>
                  {(meta?.contractItems || []).map((c, idx) => (
                    <div key={c.id} className="tr-align-confirmed-row">
                      <span className={`tkc-tag is-${c.kind}`}>
                        {c.kind === "goal"
                          ? t("work:createV2.tagGoal")
                          : c.kind === "accept"
                            ? t("work:createV2.tagAccept")
                            : t("work:createV2.tagGap")}
                      </span>
                      <div className="tr-align-row-body">
                        <div className="tr-align-row-title">
                          {idx + 1}. {c.text}
                        </div>
                      </div>
                    </div>
                  ))}
                </section>
              )
            )}

            <div className="tr-qside-sep" />

            {/* Flat Calm Discussion Zone */}
            <section className="tr-discuss-section">
              <div className="tr-discuss-head">
                <div className="tr-discuss-head-left">
                  <span className="tr-discuss-title">{t("work:taskRoom.discussionTitle")}</span>
                  <span className="tr-discuss-cnt">
                    {t("work:taskRoom.discussionCount", { count: displayedDiscussions.length })}
                  </span>
                </div>
                <button
                  type="button"
                  className={`tr-discuss-filter-pill ${onlyOpenDiscussion ? "is-active" : ""}`}
                  onClick={() => setOnlyOpenDiscussion((v) => !v)}
                >
                  {t("work:taskRoom.onlyOpenClauseFilter")}
                </button>
              </div>

              {displayedDiscussions.length === 0 && !askingAgentName ? (
                <div className="tr-discuss-empty">{t("work:taskRoom.emptyDiscussionHint")}</div>
              ) : (
                <div className="tr-discuss-list">
                  {displayedDiscussions.map((msg) => {
                    const replyAgent = msg.authorAgentId
                      ? agentById.get(msg.authorAgentId)
                      : undefined;
                    return (
                      <div key={msg.id} className="tr-discuss-row">
                        {replyAgent ? (
                          <AgentAvatar
                            emoji={replyAgent.avatar_emoji}
                            color={replyAgent.avatar_color}
                            size="sm"
                          />
                        ) : (
                          <span className="tr-discuss-avatar">
                            {msg.authorAvatarText || msg.authorName.slice(0, 1)}
                          </span>
                        )}
                        <div className="tr-discuss-body">
                          <div className="tr-discuss-meta">
                            <span className="tr-discuss-author">{msg.authorName}</span>
                            {msg.authorRole && (
                              <span className="tr-discuss-role">{msg.authorRole}</span>
                            )}
                            <span className="tr-discuss-time">{formatTimestamp(msg.createdAt)}</span>
                          </div>
                          {msg.authorAgentId ? (
                            <div className="tr-discuss-md">
                              <MarkdownView content={msg.content} />
                            </div>
                          ) : (
                            <p className="tr-discuss-text">{msg.content}</p>
                          )}
                          {msg.evidenceRef && (
                            <span className="tr-discuss-ev-chip">{msg.evidenceRef}</span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                  {askingAgentName && (
                    <div className="tr-discuss-thinking">
                      <span className="tr-node-dot is-blue" aria-hidden="true" />
                      <span>
                        {t("work:taskRoom.agentReplyingStatus", { name: askingAgentName })}
                      </span>
                    </div>
                  )}
                </div>
              )}
            </section>
          </div>
        )}
      </div>

      {/* Sticky Bottom Smart Composer & Decision Bar (Penpot 01-E exact geometry) */}
      {viewMode === "detail" && (
        <footer className="tr-qside-footer">
          <div className="tr-smart-composer" ref={composerBoxRef}>
            {mentionTrigger !== null && (
              <div className="tkc-menu tkc-menu-up tr-mention-popover one-popover-up">
                <div className="tkc-menu-scroll">
                  {filteredMentions.length === 0 ? (
                    <div className="tkc-menu-empty">{t("common:search.emptyMatch")}</div>
                  ) : (
                    filteredMentions.map((cand, idx) => (
                      <button
                        key={cand.id}
                        type="button"
                        className={`tkc-menu-item ${idx === mentionIdx ? "active" : ""}`}
                        onMouseDown={(e) => {
                          e.preventDefault();
                          insertMentionCandidate(cand);
                        }}
                      >
                        {cand.kind === "chief" ? (
                          <span className="tkc-inline-chief-av is-sm">{cand.avatarText}</span>
                        ) : cand.kind === "human" ? (
                          <span className="tkc-human-dot">{cand.avatarText}</span>
                        ) : (
                          <AgentAvatar
                            emoji={cand.avatarEmoji}
                            color={cand.avatarColor}
                            size="sm"
                          />
                        )}
                        <span className="tkc-menu-item-name">{cand.name}</span>
                        {cand.sub && <span className="tkc-menu-item-sub">{cand.sub}</span>}
                      </button>
                    ))
                  )}
                </div>
              </div>
            )}

            <textarea
              ref={composerRef}
              className="tr-composer-input"
              rows={2}
              value={composerText}
              onChange={(e) => {
                const nextVal = e.target.value;
                const caret = e.target.selectionStart ?? nextVal.length;
                setComposerText(nextVal);
                const hit = detectAtMention(nextVal, caret);
                setMentionTrigger(hit);
                setMentionIdx(0);
              }}
              onClick={(e) => {
                const el = e.currentTarget;
                setMentionTrigger(detectAtMention(el.value, el.selectionStart ?? el.value.length));
              }}
              placeholder={t("work:taskRoom.composerPlaceholder")}
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onKeyDown={(e) => {
                if (ime.isComposingEvent(e)) return;
                if (mentionTrigger !== null && filteredMentions.length > 0) {
                  if (e.key === "ArrowDown") {
                    e.preventDefault();
                    setMentionIdx((i) => (i + 1) % filteredMentions.length);
                    return;
                  }
                  if (e.key === "ArrowUp") {
                    e.preventDefault();
                    setMentionIdx((i) => (i - 1 + filteredMentions.length) % filteredMentions.length);
                    return;
                  }
                  if (e.key === "Enter" || e.key === "Tab") {
                    e.preventDefault();
                    const picked = filteredMentions[mentionIdx] || filteredMentions[0];
                    if (picked) insertMentionCandidate(picked);
                    return;
                  }
                  if (e.key === "Escape") {
                    e.preventDefault();
                    setMentionTrigger(null);
                    return;
                  }
                }
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && composerText.trim()) {
                  e.preventDefault();
                  void handleSendDiscussion();
                }
              }}
            />

            {attachedEvidence && (
              <div className="tr-composer-ev-row">
                <span className="tr-discuss-ev-chip">
                  {attachedEvidence}
                  <button
                    type="button"
                    className="tkc-chip-x"
                    onClick={() => setAttachedEvidence("")}
                  >
                    ×
                  </button>
                </span>
              </div>
            )}

            <div className="tr-composer-bottom">
              <div className="tr-composer-tools">
                <div className="tkc-pop-anchor" ref={evRef}>
                  <button
                    type="button"
                    className="tr-composer-tool-link"
                    onClick={() => setEvidenceMenuOpen((v) => !v)}
                  >
                    {t("work:taskRoom.citeEvidenceBtn")}
                  </button>
                  {evidenceMenuOpen && (
                    <div className="tkc-menu tkc-menu-up tkc-menu-wide tkc-menu-scroll one-popover-up">
                      {evidenceCandidates.length === 0 ? (
                        <div className="tkc-menu-empty">{t("common:search.emptyMatch")}</div>
                      ) : (
                        evidenceCandidates.map((ev) => (
                          <button
                            key={ev}
                            type="button"
                            className="tkc-menu-item"
                            onClick={() => {
                              setAttachedEvidence(ev);
                              setEvidenceMenuOpen(false);
                            }}
                          >
                            <span className="tkc-menu-item-name">{ev}</span>
                          </button>
                        ))
                      )}
                    </div>
                  )}
                </div>

                <button
                  type="button"
                  className="tr-composer-tool-link"
                  onClick={triggerAtFromToolbar}
                >
                  {t("work:taskRoom.mentionStakeholderBtn")}
                </button>
              </div>

              <button
                type="button"
                className="tr-send-circle-btn"
                disabled={!composerText.trim() || Boolean(askingAgentName)}
                aria-label={t("common:actions.send")}
                onClick={() => void handleSendDiscussion()}
              >
                <ArrowUpIcon size={13} />
              </button>
            </div>
          </div>

          {isFinished && !activeInteraction ? (
            <div className="tr-archived-foot">{t("work:taskRoom.archivedSidebarFoot")}</div>
          ) : (
            <>
              {reworkNoteOpen && (
                <div className="tr-rework-inline">
                  <input
                    type="text"
                    className="tr-qside-input is-sm"
                    autoFocus
                    value={reworkDraft}
                    onChange={(e) => setReworkDraft(e.target.value)}
                    placeholder={t("work:detail.reworkPlaceholder")}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && reworkDraft.trim()) {
                        void onReworkOrder(reworkDraft.trim()).then(() => {
                          setReworkDraft("");
                          setReworkNoteOpen(false);
                        });
                      }
                    }}
                  />
                  <button
                    type="button"
                    className="tr-qside-mini-link"
                    disabled={busyAction || !reworkDraft.trim()}
                    onClick={() => {
                      void onReworkOrder(reworkDraft.trim()).then(() => {
                        setReworkDraft("");
                        setReworkNoteOpen(false);
                      });
                    }}
                  >
                    {t("work:detail.reworkSubmit")}
                  </button>
                </div>
              )}

              <div className="tr-decision-hint">
                {activeInteraction
                  ? t("work:taskRoom.decisionInteractionHint", {
                      agent: activeInteraction.agent_name,
                    })
                  : t("work:taskRoom.decisionBarHint")}
              </div>

              <div className="tr-decision-actions">
                {activeInteraction ? (
                  <button
                    type="button"
                    className="tr-btn-outline is-lg"
                    disabled={interactionBusy}
                    onClick={() => void handleResolveInteraction("deny")}
                  >
                    {t("work:taskRoom.ctaDeny")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="tr-btn-outline is-lg"
                    disabled={busyAction}
                    onClick={() => setReworkNoteOpen((v) => !v)}
                  >
                    {t("work:detail.reworkBtn")}
                  </button>
                )}

                <button
                  type="button"
                  className="tr-btn-obsidian is-lg"
                  disabled={busyAction || interactionBusy}
                  onClick={() => void handleConfirmDecision()}
                >
                  {primaryCtaLabel}
                </button>
              </div>
            </>
          )}
        </footer>
      )}
    </aside>
  );
};
