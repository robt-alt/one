import { useCallback, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type {
  ProjectedTaskCard,
  TaskAlignmentItem,
  TaskDiscussionNote,
  TaskQuestionCard,
} from "@/features/work/taskProjection";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { useImeInput } from "@/shared/hooks/useImeInput";
import type {
  ProjectDoc,
  RuntimeInteractionRequest,
} from "@/shared/types/domain";
import { ArrowUpIcon, ChevronDownIcon, ExpandDiagonalIcon } from "@/shared/ui/Icons";
import { formatTimestamp } from "@/shared/utils/formatters";

interface TaskQuestionSidebarProps {
  card: ProjectedTaskCard;
  linkedDocs: ProjectDoc[];
  pendingInteractions: RuntimeInteractionRequest[];
  activeQuestionId: string | null;
  isFocusWide: boolean;
  onToggleFocusWide: () => void;
  onClose: () => void;
  onSelectQuestionId: (id: string | null) => void;
  onUpsertQuestionCard: (next: TaskQuestionCard) => void;
  onApproveOrder: () => Promise<void>;
  onDeliverOrder: () => Promise<void>;
  onReworkOrder: (feedback: string) => Promise<void>;
  busyAction: boolean;
}

type ComposerMode = "participants" | "chief" | "dispatch_agent";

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
  const { t } = useTranslation(["work", "common"]);
  const respondRuntimeInteraction = useAppStore((s) => s.respondRuntimeInteraction);
  const userProfile = useAppStore((s) => s.userProfile);
  const humanMembers = useAppStore((s) => s.humanMembers);
  const toast = useAppStore((s) => s.toast);

  const { order, meta } = card;
  const questionCards = meta?.questionCards || [];

  const [viewMode, setViewMode] = useState<"detail" | "list" | "create">("detail");
  const [expandedConfirmed, setExpandedConfirmed] = useState(true);
  const [onlyOpenDiscussion, setOnlyOpenDiscussion] = useState(false);
  const [composerMode, setComposerMode] = useState<ComposerMode>("participants");
  const [modeMenuOpen, setModeMenuOpen] = useState(false);
  const [composerText, setComposerText] = useState("");
  const [attachedEvidence, setAttachedEvidence] = useState("");
  const [evidenceMenuOpen, setEvidenceMenuOpen] = useState(false);
  const [newClauseText, setNewClauseText] = useState("");
  const [addingClause, setAddingClause] = useState(false);

  // Create QuestionCard inline form
  const [newQTitle, setNewQTitle] = useState("");
  const [newQProblem, setNewQProblem] = useState("");

  // Runtime interaction user-input state
  const [interactionBusy, setInteractionBusy] = useState(false);
  const [reworkNoteOpen, setReworkNoteOpen] = useState(false);
  const [reworkDraft, setReworkDraft] = useState("");

  const modeRef = useRef<HTMLDivElement>(null);
  const evRef = useRef<HTMLDivElement>(null);
  const closeModeMenu = useCallback(() => setModeMenuOpen(false), []);
  const closeEvMenu = useCallback(() => setEvidenceMenuOpen(false), []);
  useDismissibleLayer(modeRef, modeMenuOpen, closeModeMenu);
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

  const handleSendDiscussion = () => {
    const content = composerText.trim();
    if (!content) return;
    const me = meLabel;
    const note: TaskDiscussionNote = {
      id: `dn_${Date.now()}`,
      authorName: me,
      authorRole:
        composerMode === "chief"
          ? t("work:taskRoom.modeChief")
          : composerMode === "dispatch_agent"
            ? t("work:taskRoom.modeDispatchAgent")
            : t("work:taskRoom.laneDeciderSub"),
      authorAvatarText: me.slice(0, 1),
      mode: composerMode,
      content,
      evidenceRef: attachedEvidence || undefined,
      createdAt: Math.floor(Date.now() / 1000),
    };

    if (activeQuestion) {
      onUpsertQuestionCard({
        ...activeQuestion,
        discussions: [...activeQuestion.discussions, note],
      });
    } else {
      // Auto-bootstrap a real QuestionCard from the user's first discussion note
      const created: TaskQuestionCard = {
        id: `qc_${Date.now()}`,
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
      onUpsertQuestionCard(created);
      onSelectQuestionId(created.id);
    }

    setComposerText("");
    setAttachedEvidence("");
  };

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
    if (order.status === "ready_to_deliver") {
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
    : order.status === "ready_to_deliver"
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

            {/* Borderless Original Problem with 2.5px #111827 Left Rule */}
            <div className="tr-orig-problem">
              <div className="tr-orig-rule" aria-hidden="true" />
              <p>
                {activeQuestion
                  ? activeQuestion.originalProblem
                  : (meta?.rawInput || order.brief || order.title).trim()}
              </p>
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

              {displayedDiscussions.length === 0 ? (
                <div className="tr-discuss-empty">{t("work:taskRoom.emptyDiscussionHint")}</div>
              ) : (
                <div className="tr-discuss-list">
                  {displayedDiscussions.map((msg) => (
                    <div key={msg.id} className="tr-discuss-row">
                      <span className="tr-discuss-avatar">
                        {msg.authorAvatarText || msg.authorName.slice(0, 1)}
                      </span>
                      <div className="tr-discuss-body">
                        <div className="tr-discuss-meta">
                          <span className="tr-discuss-author">{msg.authorName}</span>
                          {msg.authorRole && (
                            <span className="tr-discuss-role">{msg.authorRole}</span>
                          )}
                          <span className="tr-discuss-time">{formatTimestamp(msg.createdAt)}</span>
                        </div>
                        <p className="tr-discuss-text">{msg.content}</p>
                        {msg.evidenceRef && (
                          <span className="tr-discuss-ev-chip">{msg.evidenceRef}</span>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>
          </div>
        )}
      </div>

      {/* Sticky Bottom Smart Composer & Decision Bar (Penpot 01-E exact geometry) */}
      {viewMode === "detail" && (
        <footer className="tr-qside-footer">
          <div className="tr-smart-composer">
            <div className="tr-composer-top">
              <div className="tkc-pop-anchor" ref={modeRef}>
                <button
                  type="button"
                  className="tr-composer-mode-pill"
                  onClick={() => setModeMenuOpen((v) => !v)}
                >
                  <span>
                    {composerMode === "participants"
                      ? t("work:taskRoom.modeParticipants")
                      : composerMode === "chief"
                        ? t("work:taskRoom.modeChief")
                        : t("work:taskRoom.modeDispatchAgent")}
                  </span>
                  <ChevronDownIcon size={10.5} />
                </button>
                {modeMenuOpen && (
                  <div className="tkc-menu tkc-menu-up one-popover-up">
                    {(
                      [
                        { id: "participants", label: t("work:taskRoom.modeParticipants") },
                        { id: "chief", label: t("work:taskRoom.modeChief") },
                        { id: "dispatch_agent", label: t("work:taskRoom.modeDispatchAgent") },
                      ] as const
                    ).map((m) => (
                      <button
                        key={m.id}
                        type="button"
                        className={`tkc-menu-item ${composerMode === m.id ? "active" : ""}`}
                        onClick={() => {
                          setComposerMode(m.id);
                          setModeMenuOpen(false);
                        }}
                      >
                        <span>{m.label}</span>
                      </button>
                    ))}
                  </div>
                )}
              </div>
              <span className="tr-composer-switch-hint">
                {t("work:taskRoom.modeSwitchHint")}
              </span>
            </div>

            <textarea
              className="tr-composer-input"
              rows={2}
              value={composerText}
              onChange={(e) => setComposerText(e.target.value)}
              placeholder={t("work:taskRoom.composerPlaceholder")}
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onKeyDown={(e) => {
                if (ime.isComposingEvent(e)) return;
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && composerText.trim()) {
                  e.preventDefault();
                  handleSendDiscussion();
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

                {humanMembers.length > 0 && (
                  <button
                    type="button"
                    className="tr-composer-tool-link"
                    onClick={() => {
                      const first = humanMembers.find((m) => !m.isSelf) || humanMembers[0];
                      if (first) {
                        setComposerText((prev) => `${prev}${prev ? " " : ""}@${first.name} `);
                      }
                    }}
                  >
                    {t("work:taskRoom.mentionStakeholderBtn")}
                  </button>
                )}
              </div>

              <button
                type="button"
                className="tr-send-circle-btn"
                disabled={!composerText.trim()}
                aria-label={t("common:actions.send")}
                onClick={handleSendDiscussion}
              >
                <ArrowUpIcon size={13} />
              </button>
            </div>
          </div>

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
              ? t("work:taskRoom.decisionInteractionHint", { agent: activeInteraction.agent_name })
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
                disabled={busyAction || order.status === "delivered" || order.status === "cancelled"}
                onClick={() => setReworkNoteOpen((v) => !v)}
              >
                {t("work:detail.reworkBtn")}
              </button>
            )}

            <button
              type="button"
              className="tr-btn-obsidian is-lg"
              disabled={busyAction || interactionBusy || order.status === "delivered"}
              onClick={() => void handleConfirmDecision()}
            >
              {primaryCtaLabel}
            </button>
          </div>
        </footer>
      )}
    </aside>
  );
};
