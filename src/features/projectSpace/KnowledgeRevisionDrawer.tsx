import { useCallback, useEffect, useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { DocContextWeight } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type {
  DocRevisionSummary,
  DocStructuredDiff,
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocProposal,
  Room,
  WorkOrder,
  Workspace,
} from "@/shared/types/domain";
import {
  BookOpenIcon,
  BranchIcon,
  ChatRailIcon,
  CheckIcon,
  FileTextIcon,
} from "@/shared/ui/Icons";
import { formatFullDateTime, formatTimestamp } from "@/shared/utils/formatters";
import { isDocFolder } from "@/shared/utils/projectDocTree";
import { needsHumanDecisionOnOrder } from "@/shared/utils/workOrder";

export type KnowledgeDrawerTab = "revisions" | "links" | "context";
export type PendingReviewTarget =
  | { kind: "proposal"; proposalId: number }
  | { kind: "draft" };

export interface KnowledgeRevisionDrawerProps {
  doc: ProjectDoc;
  width?: number;
  rootWorkspace: Workspace | null;
  rootDocs: ProjectDoc[];
  linkedOrders: WorkOrder[];
  allWorkOrders: WorkOrder[];
  pendingProposals: ProjectDocProposal[];
  reviewTarget: PendingReviewTarget | null;
  rooms: Room[];
  activeTab: KnowledgeDrawerTab;
  contextWeight: DocContextWeight;
  onChangeTab: (tab: KnowledgeDrawerTab) => void;
  onSelectReviewTarget: (target: PendingReviewTarget) => void;
  onChangeContextWeight: (weight: DocContextWeight) => void;
  onChangeCategory: (category: ProjectDocCategory) => Promise<void>;
  onAcceptProposal: (proposal: ProjectDocProposal) => Promise<void>;
  onRejectProposal: (proposal: ProjectDocProposal) => Promise<void>;
  onPublishDraft: () => Promise<void>;
  onDiscardDraft: () => Promise<void>;
  onEditDoc: () => void;
  onDiscussInChat: () => void;
  onOpenWorkOrder: (orderId: string) => void;
  onSelectDoc: (docId: number) => void;
  onJumpToMessage: (roomId: string, msgId?: number | null) => void;
  onCreateTaskFromDoc: () => void;
  onClose: () => void;
}

interface DraftLineDiffRow {
  kind: "del" | "add" | "context";
  text: string;
}

function computeSimpleLineDiff(oldText: string, newText: string): {
  rows: DraftLineDiffRow[];
  added: number;
  removed: number;
} {
  const oldLines = oldText.split(/\r?\n/);
  const newLines = newText.split(/\r?\n/);
  const oldSet = new Set(oldLines.map((l) => l.trim()).filter(Boolean));
  const newSet = new Set(newLines.map((l) => l.trim()).filter(Boolean));

  const rows: DraftLineDiffRow[] = [];
  let removed = 0;
  let added = 0;

  for (const line of oldLines) {
    const t = line.trim();
    if (!t) continue;
    if (!newSet.has(t)) {
      rows.push({ kind: "del", text: `- ${t}` });
      removed += 1;
    }
  }
  for (const line of newLines) {
    const t = line.trim();
    if (!t) continue;
    if (!oldSet.has(t)) {
      rows.push({ kind: "add", text: `+ ${t}` });
      added += 1;
    }
  }
  return { rows: rows.slice(0, 60), added, removed };
}

const CATEGORIES: ProjectDocCategory[] = ["design", "contract", "decision", "experience", "note"];

/**
 * 06-B · Right 480px Revision Diff, Bidirectional Lineage & Context Weight Drawer:
 * Enforces Global Max-2-Column Law (auto-collapses left sidebar on open).
 */
export const KnowledgeRevisionDrawer: React.FC<KnowledgeRevisionDrawerProps> = ({
  doc,
  width = 480,
  rootWorkspace,
  rootDocs,
  linkedOrders,
  allWorkOrders,
  pendingProposals,
  reviewTarget,
  rooms,
  activeTab,
  contextWeight,
  onChangeTab,
  onSelectReviewTarget,
  onChangeContextWeight,
  onChangeCategory,
  onAcceptProposal,
  onRejectProposal,
  onPublishDraft,
  onDiscardDraft,
  onEditDoc,
  onDiscussInChat,
  onOpenWorkOrder,
  onSelectDoc,
  onJumpToMessage,
  onCreateTaskFromDoc,
  onClose,
}) => {
  const { t } = useTranslation(["projectSpace", "common", "work"]);
  const [revisions, setRevisions] = useState<DocRevisionSummary[]>([]);
  const [selectedToVer, setSelectedToVer] = useState<number>(doc.version);
  const [structuredDiff, setStructuredDiff] = useState<DocStructuredDiff | null>(null);
  const [loadingDiff, setLoadingDiff] = useState(false);
  const [proposalDiff, setProposalDiff] = useState<DocStructuredDiff | null>(null);
  const [loadingProposalDiff, setLoadingProposalDiff] = useState(false);
  const [busyAction, setBusyAction] = useState<
    "publish" | "discard" | "acceptProposal" | "rejectProposal" | "category" | null
  >(null);

  const hasDraft = Boolean(doc.has_draft);
  const pendingRevisionCount = pendingProposals.length + (hasDraft ? 1 : 0);

  const activeProposal = useMemo<ProjectDocProposal | null>(() => {
    if (reviewTarget?.kind === "draft") return null;
    if (reviewTarget?.kind === "proposal") {
      const exact = pendingProposals.find((p) => p.id === reviewTarget.proposalId);
      if (exact) return exact;
    }
    return pendingProposals[0] || null;
  }, [reviewTarget, pendingProposals]);

  const showingDraftReview = Boolean(hasDraft && !activeProposal);

  // Compute live draft diff when unpublished edits exist.
  const draftDiff = useMemo(() => {
    if (!hasDraft) return null;
    return computeSimpleLineDiff(doc.content || "", doc.draft_content || "");
  }, [hasDraft, doc.content, doc.draft_content]);

  // Load real backend structured Myers diff for the selected Agent revision proposal.
  useEffect(() => {
    let cancelled = false;
    if (!activeProposal) {
      setProposalDiff(null);
      setLoadingProposalDiff(false);
      return;
    }
    setLoadingProposalDiff(true);
    ipc
      .diffProjectDocProposal(activeProposal.id)
      .then((res) => {
        if (!cancelled) setProposalDiff(res);
      })
      .catch(() => {
        if (!cancelled) setProposalDiff(null);
      })
      .finally(() => {
        if (!cancelled) setLoadingProposalDiff(false);
      });
    return () => {
      cancelled = true;
    };
  }, [activeProposal?.id, doc.version]);

  // Load persisted historical revisions when doc has version > 1.
  useEffect(() => {
    let cancelled = false;
    setSelectedToVer(doc.version);
    if (doc.version <= 1) {
      setRevisions([]);
      setStructuredDiff(null);
      return;
    }
    ipc
      .listProjectDocRevisions(doc.id)
      .then((list) => {
        if (cancelled) return;
        const sorted = [...list].sort((a, b) => b.version - a.version);
        setRevisions(sorted);
        if (sorted.length > 0) {
          setSelectedToVer(sorted[0].version);
        }
      })
      .catch(() => {
        if (!cancelled) setRevisions([]);
      });
    return () => {
      cancelled = true;
    };
  }, [doc.id, doc.version]);

  // Load structured diff for the selected historical version pair.
  useEffect(() => {
    let cancelled = false;
    if (pendingRevisionCount > 0 || doc.version <= 1 || selectedToVer <= 1) {
      setStructuredDiff(null);
      return;
    }
    const fromVer = Math.max(1, selectedToVer - 1);
    setLoadingDiff(true);
    ipc
      .diffProjectDocRevisions(doc.id, fromVer, selectedToVer)
      .then((res) => {
        if (!cancelled) setStructuredDiff(res);
      })
      .catch(() => {
        if (!cancelled) setStructuredDiff(null);
      })
      .finally(() => {
        if (!cancelled) setLoadingDiff(false);
      });
    return () => {
      cancelled = true;
    };
  }, [doc.id, doc.version, pendingRevisionCount, selectedToVer]);

  const sourceRoom = useMemo(
    () => (doc.source_room_id ? rooms.find((r) => r.id === doc.source_room_id) || null : null),
    [rooms, doc.source_room_id]
  );

  // Related sibling / cross-referenced docs within the same root project space.
  const relatedDocs = useMemo(() => {
    const bodyLower = `${doc.title}\n${doc.summary}\n${doc.content}`.toLowerCase();
    const others = rootDocs.filter((d) => d.id !== doc.id && !isDocFolder(d));
    const mentioned = others.filter((d) => {
      const titleLower = d.title.trim().toLowerCase();
      return (
        (titleLower.length >= 2 && bodyLower.includes(titleLower)) ||
        bodyLower.includes(`#${d.id}`) ||
        d.parent_id === doc.id ||
        (doc.parent_id !== null && d.id === doc.parent_id)
      );
    });
    return mentioned.slice(0, 8);
  }, [doc, rootDocs]);

  const totalLinksCount =
    linkedOrders.length + (sourceRoom ? 1 : 0) + relatedDocs.length;

  const docCharCount = useMemo(
    () => (doc.content || "").replace(/\s+/g, "").length,
    [doc.content]
  );

  const handlePublish = useCallback(async () => {
    if (busyAction) return;
    setBusyAction("publish");
    try {
      await onPublishDraft();
    } finally {
      setBusyAction(null);
    }
  }, [busyAction, onPublishDraft]);

  const handleDiscard = useCallback(async () => {
    if (busyAction) return;
    setBusyAction("discard");
    try {
      await onDiscardDraft();
    } finally {
      setBusyAction(null);
    }
  }, [busyAction, onDiscardDraft]);

  const handleAcceptActiveProposal = useCallback(async () => {
    if (busyAction || !activeProposal) return;
    setBusyAction("acceptProposal");
    try {
      await onAcceptProposal(activeProposal);
    } finally {
      setBusyAction(null);
    }
  }, [busyAction, activeProposal, onAcceptProposal]);

  const handleRejectActiveProposal = useCallback(async () => {
    if (busyAction || !activeProposal) return;
    setBusyAction("rejectProposal");
    try {
      await onRejectProposal(activeProposal);
    } finally {
      setBusyAction(null);
    }
  }, [busyAction, activeProposal, onRejectProposal]);

  const handlePickCategory = useCallback(
    async (cat: ProjectDocCategory) => {
      if (busyAction || cat === doc.category) return;
      setBusyAction("category");
      try {
        await onChangeCategory(cat);
      } finally {
        setBusyAction(null);
      }
    },
    [busyAction, doc.category, onChangeCategory]
  );

  const renderLineageList = (limit?: number) => {
    const items: React.ReactNode[] = [];

    for (const order of linkedOrders) {
      const statusLabel =
        order.status === "delivered"
          ? t("work:board.colDone")
          : order.status === "running"
            ? t("work:board.colRunning")
            : needsHumanDecisionOnOrder(order)
              ? t("work:board.colNeedsMe")
              : t("work:board.colQueued");
      const rawCitations = Array.isArray(order.task_meta?.docCitations)
        ? (order.task_meta.docCitations as Array<{
            docId?: number;
            docVersion?: number;
            quote?: string;
          }>)
        : [];
      const citation = rawCitations.find((c) => c.docId === doc.id) || null;
      const isStale =
        Boolean(citation?.docVersion) && Number(citation?.docVersion) < doc.version;

      items.push(
        <button
          key={`ord-${order.id}`}
          type="button"
          className={`kb-rev-link-row ${citation?.quote || isStale ? "has-detail" : ""}`}
          onClick={() => onOpenWorkOrder(order.id)}
        >
          <div className="kb-rev-link-top-line">
            <span className="kb-rev-link-left">
              <BranchIcon size={13} className="kb-rev-link-ico is-brand" />
              <span className="kb-rev-link-title">{order.title}</span>
            </span>
            <span className="kb-rev-link-meta">
              {isStale && citation?.docVersion ? (
                <span className="kb-status-pill is-amber">
                  {t("projectSpace:hub.citedOutdatedBadge", {
                    oldVersion: citation.docVersion,
                    currentVersion: doc.version,
                  })}
                </span>
              ) : null}
              <span>{t("projectSpace:hub.linkedTaskMeta", { status: statusLabel })} ›</span>
            </span>
          </div>
          {citation?.quote && (
            <div className="kb-rev-link-quote">“{citation.quote}”</div>
          )}
        </button>
      );
    }

    if (sourceRoom) {
      items.push(
        <button
          key={`room-${sourceRoom.id}`}
          type="button"
          className="kb-rev-link-row"
          onClick={() => onJumpToMessage(sourceRoom.id, doc.source_msg_id)}
        >
          <span className="kb-rev-link-left">
            <ChatRailIcon size={13} className="kb-rev-link-ico" />
            <span className="kb-rev-link-title">{sourceRoom.name}</span>
          </span>
          <span className="kb-rev-link-meta">
            {t("projectSpace:hub.sourceChatMeta")} ›
          </span>
        </button>
      );
    }

    for (const rel of relatedDocs) {
      items.push(
        <button
          key={`doc-${rel.id}`}
          type="button"
          className="kb-rev-link-row"
          onClick={() => onSelectDoc(rel.id)}
        >
          <span className="kb-rev-link-left">
            <BookOpenIcon size={13} className="kb-rev-link-ico" />
            <span className="kb-rev-link-title">{rel.title}</span>
          </span>
          <span className="kb-rev-link-meta">
            {t("projectSpace:hub.crossRefDocMeta")} ›
          </span>
        </button>
      );
    }

    if (items.length === 0) {
      return (
        <div className="kb-rev-empty-card">
          <p>{t("projectSpace:hub.noLinksYet")}</p>
          <button
            type="button"
            className="kb-rev-inline-cta"
            onClick={onCreateTaskFromDoc}
          >
            + {t("projectSpace:hub.createTaskFromDoc")}
          </button>
        </div>
      );
    }

    const visible = typeof limit === "number" ? items.slice(0, limit) : items;
    return <div className="kb-rev-link-list">{visible}</div>;
  };

  const authorBadge = (doc.author_name || "O").trim().slice(0, 1);

  return (
    <aside
      className="kb-rev-drawer"
      style={{ width }}
      aria-label={t("projectSpace:hub.drawerTitle")}
    >

      {/* Header (h=54) */}
      <header className="kb-rev-header">
        <h3 className="kb-rev-title">{t("projectSpace:hub.drawerTitle")}</h3>
        <button
          type="button"
          className="kb-rev-close-btn"
          aria-label={t("common:actions.close")}
          onClick={onClose}
        >
          ×
        </button>
      </header>

      {/* 3 Clean Underline Tabs (h=40) */}
      <nav className="kb-rev-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "revisions"}
          className={`kb-rev-tab ${activeTab === "revisions" ? "is-active" : ""}`}
          onClick={() => onChangeTab("revisions")}
        >
          {pendingRevisionCount > 0 && (
            <span className="kb-sb-dot is-amber" aria-hidden="true" />
          )}
          <span>
            {pendingRevisionCount > 0
              ? t("projectSpace:hub.tabPendingRevision", { count: pendingRevisionCount })
              : t("projectSpace:hub.tabVersionHistory", { version: doc.version })}
          </span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "links"}
          className={`kb-rev-tab ${activeTab === "links" ? "is-active" : ""}`}
          onClick={() => onChangeTab("links")}
        >
          <span>{t("projectSpace:hub.tabBidirectionalLinks", { count: totalLinksCount })}</span>
        </button>

        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "context"}
          className={`kb-rev-tab ${activeTab === "context" ? "is-active" : ""}`}
          onClick={() => onChangeTab("context")}
        >
          <span>{t("projectSpace:hub.tabContextSettings")}</span>
        </button>
      </nav>

      {/* Body */}
      <div className="kb-rev-body">
        {activeTab === "revisions" && (
          <>
            {pendingRevisionCount > 1 && (
              <div className="kb-rev-ver-strip">
                {pendingProposals.map((prop) => {
                  const label =
                    prop.author_name || t("projectSpace:hub.proposalDefaultAuthor");
                  const selected = activeProposal?.id === prop.id;
                  return (
                    <button
                      key={`prop-${prop.id}`}
                      type="button"
                      className={`kb-rev-ver-pill ${selected ? "is-active" : ""}`}
                      onClick={() =>
                        onSelectReviewTarget({ kind: "proposal", proposalId: prop.id })
                      }
                    >
                      {label} · #{prop.id}
                    </button>
                  );
                })}
                {hasDraft && (
                  <button
                    type="button"
                    className={`kb-rev-ver-pill ${showingDraftReview ? "is-active" : ""}`}
                    onClick={() => onSelectReviewTarget({ kind: "draft" })}
                  >
                    {t("projectSpace:hub.proposalSelectorDraft")}
                  </button>
                )}
              </div>
            )}

            {activeProposal ? (
              (() => {
                const propAuthor =
                  activeProposal.author_name || t("projectSpace:hub.proposalDefaultAuthor");
                const propSourceOrder = activeProposal.source_work_order_id
                  ? allWorkOrders.find((o) => o.id === activeProposal.source_work_order_id) ||
                    null
                  : null;
                const propSourceRoom = activeProposal.source_room_id
                  ? rooms.find((r) => r.id === activeProposal.source_room_id) || null
                  : null;
                const isBaseOutdated =
                  activeProposal.base_version > 0 && activeProposal.base_version < doc.version;
                return (
                  <>
                    <div className="kb-rev-attr-row">
                      <span className="kb-rev-avatar-chip is-agent">
                        {propAuthor.slice(0, 1)}
                      </span>
                      <div className="kb-rev-attr-main">
                        <div className="kb-rev-attr-top">
                          <span className="kb-rev-attr-title">
                            {t("projectSpace:hub.proposalHeadline", {
                              author: propAuthor,
                              from: doc.version,
                              to: doc.version + 1,
                            })}
                          </span>
                          <span className="kb-rev-attr-time">
                            {formatTimestamp(activeProposal.created_at)}
                          </span>
                        </div>
                        {activeProposal.reason && (
                          <p className="kb-rev-attr-sub">{activeProposal.reason}</p>
                        )}
                        {(propSourceOrder || propSourceRoom) && (
                          <div className="kb-rev-origin-links">
                            {propSourceOrder && (
                              <button
                                type="button"
                                className="kb-rev-origin-chip"
                                onClick={() => onOpenWorkOrder(propSourceOrder.id)}
                              >
                                <BranchIcon size={11.5} />
                                <span>
                                  {t("projectSpace:hub.proposalSourceTaskLink", {
                                    title: propSourceOrder.title,
                                  })}
                                </span>
                                <span aria-hidden="true">›</span>
                              </button>
                            )}
                            {propSourceRoom && (
                              <button
                                type="button"
                                className="kb-rev-origin-chip"
                                onClick={() => onJumpToMessage(propSourceRoom.id, null)}
                              >
                                <ChatRailIcon size={11.5} />
                                <span>
                                  {t("projectSpace:hub.proposalSourceChatLink", {
                                    name: propSourceRoom.name,
                                  })}
                                </span>
                                <span aria-hidden="true">›</span>
                              </button>
                            )}
                          </div>
                        )}
                      </div>
                    </div>

                    {isBaseOutdated && (
                      <div className="kb-rev-warn-card">
                        {t("projectSpace:hub.proposalBaseOutdated", {
                          baseVersion: activeProposal.base_version,
                          currentVersion: doc.version,
                        })}
                      </div>
                    )}

                    <div className="kb-rev-diff-head">
                      <span className="kb-rev-diff-section-title">
                        {activeProposal.proposed_title || doc.title}
                      </span>
                      {proposalDiff && (
                        <span className="kb-rev-diff-stats">
                          <span className="is-add">+{proposalDiff.added_lines}</span>
                          <span className="is-del">-{proposalDiff.removed_lines}</span>
                        </span>
                      )}
                    </div>

                    {loadingProposalDiff ? (
                      <div className="kb-rev-empty-card">
                        <p>{t("projectSpace:hub.loadingDiff")}</p>
                      </div>
                    ) : proposalDiff ? (
                      <>
                        {proposalDiff.meta_changes.length > 0 && (
                          <div className="kb-rev-meta-changes">
                            {proposalDiff.meta_changes.map((mc, idx) => (
                              <div key={idx} className="kb-rev-meta-change-pill">
                                {mc.field === "title"
                                  ? t("projectSpace:hub.proposalMetaTitleChanged", {
                                      old: mc.old_value,
                                      next: mc.new_value,
                                    })
                                  : t("projectSpace:hub.proposalMetaSummaryChanged", {
                                      next: mc.new_value,
                                    })}
                              </div>
                            ))}
                          </div>
                        )}
                        {proposalDiff.status === "too_large" ? (
                          <div className="kb-rev-empty-card">
                            <p>{t("projectSpace:hub.proposalTooLargeHint")}</p>
                          </div>
                        ) : proposalDiff.hunks.length === 0 ? (
                          <div className="kb-rev-empty-card">
                            <p>{t("projectSpace:hub.diffNoContentDelta")}</p>
                          </div>
                        ) : (
                          <div className="kb-rev-diff-rows">
                            {proposalDiff.hunks.map((hunk, hi) => (
                              <div key={hi} className="kb-rev-diff-hunk">
                                {hunk.heading && (
                                  <div className="kb-rev-diff-hunk-heading">
                                    {hunk.heading}
                                  </div>
                                )}
                                {hunk.lines
                                  .filter((ln) => ln.kind === "add" || ln.kind === "del")
                                  .map((ln, li) => (
                                    <div
                                      key={`${hi}-${li}`}
                                      className={`kb-rev-diff-line is-${ln.kind}`}
                                    >
                                      {ln.kind === "add" ? "+ " : "- "}
                                      {ln.text}
                                    </div>
                                  ))}
                              </div>
                            ))}
                          </div>
                        )}
                      </>
                    ) : (
                      <div className="kb-rev-empty-card">
                        <p>{t("projectSpace:hub.diffNoContentDelta")}</p>
                      </div>
                    )}

                    <div className="kb-rev-check-card">
                      <span className="kb-rev-check-dot" aria-hidden="true">
                        <CheckIcon size={10} />
                      </span>
                      <div className="kb-rev-check-body">
                        <div className="kb-rev-check-title">
                          {t("projectSpace:hub.proposalIsolationVerifiedTitle")}
                        </div>
                        <div className="kb-rev-check-sub">
                          {t("projectSpace:hub.proposalIsolationVerifiedSub", {
                            version: doc.version,
                            nextVersion: doc.version + 1,
                          })}
                        </div>
                      </div>
                    </div>
                  </>
                );
              })()
            ) : showingDraftReview && draftDiff ? (
              <>
                <div className="kb-rev-attr-row">
                  <span className="kb-rev-avatar-chip">{authorBadge}</span>
                  <div className="kb-rev-attr-main">
                    <div className="kb-rev-attr-top">
                      <span className="kb-rev-attr-title">
                        {t("projectSpace:hub.draftRevisionHeadline", {
                          from: doc.version,
                          to: doc.version + 1,
                        })}
                      </span>
                      <span className="kb-rev-attr-time">
                        {formatTimestamp(doc.draft_updated_at || doc.updated_at)}
                      </span>
                    </div>
                    <p className="kb-rev-attr-sub">
                      {t("projectSpace:hub.draftRevisionSubtitle", { from: doc.version })}
                    </p>
                  </div>
                </div>

                <div className="kb-rev-diff-head">
                  <span className="kb-rev-diff-section-title">
                    {doc.draft_title || doc.title}
                  </span>
                  <span className="kb-rev-diff-stats">
                    <span className="is-add">+{draftDiff.added}</span>
                    <span className="is-del">-{draftDiff.removed}</span>
                  </span>
                </div>

                {draftDiff.rows.length === 0 ? (
                  <div className="kb-rev-empty-card">
                    <p>{t("projectSpace:hub.draftMetaOnlyChange")}</p>
                  </div>
                ) : (
                  <div className="kb-rev-diff-rows">
                    {draftDiff.rows.map((row, idx) => (
                      <div key={idx} className={`kb-rev-diff-line is-${row.kind}`}>
                        {row.text}
                      </div>
                    ))}
                  </div>
                )}

                <div className="kb-rev-check-card">
                  <span className="kb-rev-check-dot" aria-hidden="true">
                    <CheckIcon size={10} />
                  </span>
                  <div className="kb-rev-check-body">
                    <div className="kb-rev-check-title">
                      {t("projectSpace:hub.draftIsolationVerifiedTitle")}
                    </div>
                    <div className="kb-rev-check-sub">
                      {t("projectSpace:hub.draftIsolationVerifiedSub", {
                        version: doc.version,
                      })}
                    </div>
                  </div>
                </div>
              </>
            ) : doc.version > 1 ? (
              <>
                {revisions.length > 1 && (
                  <div className="kb-rev-ver-strip">
                    {revisions
                      .filter((r) => r.version > 1)
                      .slice(0, 6)
                      .map((rev) => (
                        <button
                          key={rev.version}
                          type="button"
                          className={`kb-rev-ver-pill ${
                            selectedToVer === rev.version ? "is-active" : ""
                          }`}
                          onClick={() => setSelectedToVer(rev.version)}
                        >
                          v{rev.version - 1} → v{rev.version}
                        </button>
                      ))}
                  </div>
                )}

                {loadingDiff ? (
                  <div className="kb-rev-empty-card">
                    <p>{t("projectSpace:hub.loadingDiff")}</p>
                  </div>
                ) : structuredDiff ? (
                  <>
                    <div className="kb-rev-attr-row">
                      <span className="kb-rev-avatar-chip">
                        {(structuredDiff.to_author || authorBadge).slice(0, 1)}
                      </span>
                      <div className="kb-rev-attr-main">
                        <div className="kb-rev-attr-top">
                          <span className="kb-rev-attr-title">
                            {structuredDiff.to_author || doc.author_name} · v
                            {structuredDiff.from_version} → v{structuredDiff.to_version}
                          </span>
                          <span className="kb-rev-attr-time">
                            {formatTimestamp(structuredDiff.to_created_at)}
                          </span>
                        </div>
                      </div>
                    </div>

                    <div className="kb-rev-diff-head">
                      <span className="kb-rev-diff-section-title">{doc.title}</span>
                      <span className="kb-rev-diff-stats">
                        <span className="is-add">+{structuredDiff.added_lines}</span>
                        <span className="is-del">-{structuredDiff.removed_lines}</span>
                      </span>
                    </div>

                    {structuredDiff.hunks.length === 0 ? (
                      <div className="kb-rev-empty-card">
                        <p>{t("projectSpace:hub.diffNoContentDelta")}</p>
                      </div>
                    ) : (
                      <div className="kb-rev-diff-rows">
                        {structuredDiff.hunks.flatMap((hunk, hi) =>
                          hunk.lines
                            .filter((ln) => ln.kind === "add" || ln.kind === "del")
                            .map((ln, li) => (
                              <div
                                key={`${hi}-${li}`}
                                className={`kb-rev-diff-line is-${ln.kind}`}
                              >
                                {ln.kind === "add" ? "+ " : "- "}
                                {ln.text}
                              </div>
                            ))
                        )}
                      </div>
                    )}
                  </>
                ) : (
                  <div className="kb-rev-empty-card">
                    <p>{t("projectSpace:hub.diffNoContentDelta")}</p>
                  </div>
                )}
              </>
            ) : (
              <div className="kb-rev-empty-card">
                <FileTextIcon size={18} />
                <p>{t("projectSpace:hub.initialVersionHint")}</p>
              </div>
            )}

            <div className="kb-rev-divider" />

            <div className="kb-rev-subhead">
              <span>{t("projectSpace:hub.lineageSectionTitle", { count: totalLinksCount })}</span>
              {totalLinksCount > 3 && (
                <button
                  type="button"
                  className="kb-rev-view-all-btn"
                  onClick={() => onChangeTab("links")}
                >
                  {t("projectSpace:hub.viewAllLinks")} ›
                </button>
              )}
            </div>
            {renderLineageList(3)}
          </>
        )}

        {activeTab === "links" && (
          <div className="kb-rev-links-tab">
            <div className="kb-rev-subhead">
              <span>{t("projectSpace:hub.lineageSectionTitle", { count: totalLinksCount })}</span>
              <button
                type="button"
                className="kb-rev-view-all-btn is-brand"
                onClick={onCreateTaskFromDoc}
              >
                + {t("projectSpace:hub.createTaskFromDoc")}
              </button>
            </div>
            {renderLineageList()}
          </div>
        )}

        {activeTab === "context" && (
          <div className="kb-rev-context-tab">
            <div className="kb-rev-section-label">
              {t("projectSpace:hub.contextWeightSectionTitle")}
            </div>
            <div className="kb-rev-weight-list">
              {(
                [
                  {
                    id: "core",
                    dot: "green",
                    title: t("projectSpace:hub.weightCore"),
                    desc: t("projectSpace:hub.weightCoreDesc"),
                  },
                  {
                    id: "on_demand",
                    dot: "neutral",
                    title: t("projectSpace:hub.weightOnDemand"),
                    desc: t("projectSpace:hub.weightOnDemandDesc"),
                  },
                  {
                    id: "excluded",
                    dot: "red",
                    title: t("projectSpace:hub.weightExcluded"),
                    desc: t("projectSpace:hub.weightExcludedDesc"),
                  },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className={`kb-rev-weight-card ${
                    contextWeight === opt.id ? "is-active" : ""
                  }`}
                  onClick={() => onChangeContextWeight(opt.id)}
                >
                  <div className="kb-rev-weight-top">
                    <span className={`kb-sb-dot is-${opt.dot}`} aria-hidden="true" />
                    <span className="kb-rev-weight-title">{opt.title}</span>
                  </div>
                  <p className="kb-rev-weight-desc">{opt.desc}</p>
                </button>
              ))}
            </div>

            <div className="kb-rev-divider" />

            <div className="kb-rev-section-label">{t("projectSpace:categoryLabel")}</div>
            <div className="kb-rev-cat-pills">
              {CATEGORIES.map((cat) => (
                <button
                  key={cat}
                  type="button"
                  disabled={busyAction === "category"}
                  className={`kb-rev-cat-pill ${doc.category === cat ? "is-active" : ""}`}
                  onClick={() => void handlePickCategory(cat)}
                >
                  {t(`projectSpace:categories.${cat}`)}
                </button>
              ))}
            </div>

            <div className="kb-rev-divider" />

            <div className="kb-rev-meta-grid">
              <div className="kb-rev-meta-row">
                <span>{t("projectSpace:hub.metaDocId")}</span>
                <strong>#{doc.id}</strong>
              </div>
              <div className="kb-rev-meta-row">
                <span>{t("projectSpace:hub.metaVersion")}</span>
                <strong>v{doc.version}</strong>
              </div>
              <div className="kb-rev-meta-row">
                <span>{t("projectSpace:hub.metaProject")}</span>
                <strong>{rootWorkspace?.name || "—"}</strong>
              </div>
              <div className="kb-rev-meta-row">
                <span>{t("projectSpace:hub.metaLength")}</span>
                <strong>{t("projectSpace:inline.charCount", { count: docCharCount })}</strong>
              </div>
              <div className="kb-rev-meta-row">
                <span>{t("projectSpace:hub.metaUpdatedAt")}</span>
                <strong>{formatFullDateTime(doc.updated_at)}</strong>
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Sticky Footer (h=66) */}
      <footer className="kb-rev-footer">
        {activeProposal ? (
          <>
            <button
              type="button"
              className="kb-rev-footer-text-btn"
              disabled={busyAction !== null}
              onClick={() => void handleRejectActiveProposal()}
            >
              {t("projectSpace:hub.rejectProposalBtn")}
            </button>
            <div className="kb-rev-footer-right">
              <button
                type="button"
                className="kb-rev-btn-secondary"
                disabled={busyAction !== null}
                onClick={onDiscussInChat}
              >
                {t("projectSpace:hub.discussInChatBtn")}
              </button>
              <button
                type="button"
                className="kb-rev-btn-primary"
                disabled={busyAction !== null}
                onClick={() => void handleAcceptActiveProposal()}
              >
                {t("projectSpace:hub.acceptProposalBtn", { version: doc.version + 1 })}
              </button>
            </div>
          </>
        ) : showingDraftReview ? (
          <>
            <button
              type="button"
              className="kb-rev-footer-text-btn"
              disabled={busyAction !== null}
              onClick={() => void handleDiscard()}
            >
              {t("projectSpace:inline.discardDraftBtn")}
            </button>
            <div className="kb-rev-footer-right">
              <button
                type="button"
                className="kb-rev-btn-secondary"
                disabled={busyAction !== null}
                onClick={onEditDoc}
              >
                {t("projectSpace:inline.continueDraftBtn")}
              </button>
              <button
                type="button"
                className="kb-rev-btn-primary"
                disabled={busyAction !== null}
                onClick={() => void handlePublish()}
              >
                {t("projectSpace:hub.acceptAndPublishBtn", { version: doc.version + 1 })}
              </button>
            </div>
          </>
        ) : (
          <>
            <button
              type="button"
              className="kb-rev-footer-text-btn"
              onClick={onCreateTaskFromDoc}
            >
              {t("projectSpace:hub.selectionCreateTask")}
            </button>
            <div className="kb-rev-footer-right">
              <button
                type="button"
                className="kb-rev-btn-secondary"
                onClick={onDiscussInChat}
              >
                {t("projectSpace:hub.discussInChatBtn")}
              </button>
              <button
                type="button"
                className="kb-rev-btn-primary"
                onClick={onEditDoc}
              >
                {t("common:actions.edit")}
              </button>
            </div>
          </>
        )}
      </footer>
    </aside>
  );
};
