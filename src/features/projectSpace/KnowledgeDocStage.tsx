import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";
import type { DocContextWeight } from "@/app/store";
import { DocPresenceBanner } from "@/features/projectSpace/DocPresenceBar";
import type { DocPresenceSummary } from "@/features/projectSpace/docPresence";
import { DocOutlineNav } from "@/features/projectSpace/editor/DocOutlineNav";
import { extractOutlineFromMarkdown } from "@/features/projectSpace/editor/docOutline";
import type { DocOutlineHeading } from "@/features/projectSpace/editor/types";
import type { KnowledgeDrawerTab } from "@/features/projectSpace/KnowledgeRevisionDrawer";
import { KnowledgeSelectionBar } from "@/features/projectSpace/KnowledgeSelectionBar";
import { ProjectSpaceChildGrid } from "@/features/projectSpace/ProjectSpaceChildGrid";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { needsHumanDecisionOnOrder } from "@/shared/utils/workOrder";
import type {
  ProjectDoc,
  ProjectDocProposal,
  Room,
  WorkOrder,
  Workspace,
} from "@/shared/types/domain";
import {
  BranchIcon,
  ChatRailIcon,
  ChevronDownIcon,
  FileTextIcon,
  LinkIcon,
  MoreHorizontalIcon,
  OutlineIcon,
  SidebarToggleIcon,
} from "@/shared/ui/Icons";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import {
  formatDocContributors,
  formatTimestamp,
  resolveSelfNickname,
} from "@/shared/utils/formatters";
import { getDocDisplayTitle } from "@/shared/utils/projectDocTree";

export interface KnowledgeDocStageProps {
  doc: ProjectDoc;
  rootWorkspace: Workspace | null;
  ancestors: ProjectDoc[];
  childrenList: ProjectDoc[];
  childrenMap: Map<number | null, ProjectDoc[]>;
  linkedOrders: WorkOrder[];
  pendingProposals: ProjectDocProposal[];
  activeReviewProposal: ProjectDocProposal | null;
  totalLinksCount: number;
  rooms: Room[];
  activeRoomId: string | null;
  presence: DocPresenceSummary | null;
  contextWeight: DocContextWeight;
  sidebarCollapsed: boolean;
  drawerTab: KnowledgeDrawerTab | null;
  showToc: boolean;
  directoryOpen?: boolean;
  directoryPane?: React.ReactNode;
  onToggleDirectory?: () => void;
  onExpandSidebar: () => void;
  onChangeContextWeight: (weight: DocContextWeight) => void;
  onToggleDrawerTab: (tab: KnowledgeDrawerTab) => void;
  onToggleToc: () => void;
  onSelectProjectHome: () => void;
  onSelectDoc: (docId: number) => void;
  onCreateChildDoc: (parentId: number) => void;
  onCreateChildFolder: (parentId: number) => void;
  onCopyMarkdown: (doc: ProjectDoc) => void;
  onEdit: (docId: number) => void;
  onDelete: (doc: ProjectDoc) => void;
  onDismissCitation: (docId: number, roomId?: string | null) => void;
  onJumpToMessage: (roomId: string, msgId?: number | null) => void;
  onOpenWorkOrder: (orderId: string) => void;
  onAskChiefSelection: (selectedText: string) => void;
  onCreateTaskSelection: (selectedText: string) => void;
  onAskConfirmSelection: (selectedText: string) => void;
}

/**
 * 06-A / 06-B · Editorial Knowledge Document Stage (1:1 Penpot alignment):
 * Clean 54px breadcrumb + context-weight pill + quiet links/revisions controls,
 * 760px centered editorial sheet with text-selection 3-action bar, bidirectional task chips,
 * inline pending-draft callout when reviewing revisions, and local working directory strip.
 */
export const KnowledgeDocStage: React.FC<KnowledgeDocStageProps> = ({
  doc,
  rootWorkspace,
  ancestors,
  childrenList,
  childrenMap,
  linkedOrders,
  pendingProposals,
  activeReviewProposal,
  totalLinksCount,
  rooms,
  activeRoomId,
  presence,
  contextWeight,
  sidebarCollapsed,
  drawerTab,
  showToc,
  directoryOpen = false,
  directoryPane,
  onToggleDirectory,
  onExpandSidebar,
  onChangeContextWeight,
  onToggleDrawerTab,
  onToggleToc,
  onSelectProjectHome,
  onSelectDoc,
  onCreateChildDoc,
  onCreateChildFolder,
  onCopyMarkdown,
  onEdit,
  onDelete,
  onDismissCitation,
  onJumpToMessage,
  onOpenWorkOrder,
  onAskChiefSelection,
  onCreateTaskSelection,
  onAskConfirmSelection,
}) => {
  const { t } = useTranslation(["projectSpace", "common", "work"]);
  const [weightMenuOpen, setWeightMenuOpen] = useState(false);
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const [activeHeadingIdx, setActiveHeadingIdx] = useState(0);

  const weightAnchorRef = useRef<HTMLDivElement>(null);
  const moreAnchorRef = useRef<HTMLDivElement>(null);
  const paperScrollRef = useRef<HTMLDivElement>(null);
  const articleBodyRef = useRef<HTMLDivElement>(null);

  const closeWeightMenu = useCallback(() => setWeightMenuOpen(false), []);
  const closeMoreMenu = useCallback(() => setMoreMenuOpen(false), []);
  useDismissibleLayer(weightAnchorRef, weightMenuOpen, closeWeightMenu);
  useDismissibleLayer(moreAnchorRef, moreMenuOpen, closeMoreMenu);

  const hasDraft = Boolean(doc.has_draft);
  const pendingRevisionCount = (hasDraft ? 1 : 0) + pendingProposals.length;
  const effectiveShowToc = showToc && drawerTab === null;

  const headings = useMemo(() => extractOutlineFromMarkdown(doc.content), [doc.content]);

  const sourceRoom = doc.source_room_id
    ? rooms.find((r) => r.id === doc.source_room_id) || null
    : null;
  const sourceRoomName = sourceRoom?.name || doc.source_room_name || "";

  const contributorsText = useMemo(
    () =>
      formatDocContributors(
        doc.author_name,
        resolveSelfNickname(
          rooms,
          doc.source_room_id || activeRoomId,
          t("common:labels.meShort")
        ),
        t("common:labels.meShort")
      ),
    [doc.author_name, doc.source_room_id, rooms, activeRoomId, t]
  );

  useEffect(() => {
    setActiveHeadingIdx(0);
    if (paperScrollRef.current) {
      paperScrollRef.current.scrollTop = 0;
    }
  }, [doc.id]);

  useEffect(() => {
    if (!effectiveShowToc) return;
    const scroller = paperScrollRef.current;
    if (!scroller) return;
    const onScroll = () => {
      const nodes = scroller.querySelectorAll<HTMLElement>(".md-body h1, .md-body h2, .md-body h3");
      if (nodes.length === 0) return;
      const topEdge = scroller.getBoundingClientRect().top + 88;
      let current = 0;
      nodes.forEach((el, idx) => {
        if (el.getBoundingClientRect().top <= topEdge) current = idx;
      });
      setActiveHeadingIdx(current);
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => scroller.removeEventListener("scroll", onScroll);
  }, [doc.id, effectiveShowToc, headings.length]);

  const handleJumpHeading = useCallback((heading: DocOutlineHeading) => {
    setActiveHeadingIdx(heading.index);
    const scroller = paperScrollRef.current;
    if (!scroller) return;
    const nodes = scroller.querySelectorAll<HTMLElement>(".md-body h1, .md-body h2, .md-body h3");
    nodes[heading.index]?.scrollIntoView({ behavior: "smooth", block: "start" });
  }, []);

  const weightLabel =
    contextWeight === "core"
      ? t("projectSpace:hub.weightCore")
      : contextWeight === "excluded"
        ? t("projectSpace:hub.weightExcluded")
        : t("projectSpace:hub.weightOnDemand");

  const draftExcerpt = useMemo(() => {
    if (!hasDraft) return "";
    const text = (doc.draft_content || doc.draft_summary || "").trim();
    if (!text) return "";
    const clean = text.replace(/^#+\s*/gm, "").trim();
    return clean.length > 180 ? `${clean.slice(0, 180)}…` : clean;
  }, [hasDraft, doc.draft_content, doc.draft_summary]);

  const proposalExcerpt = useMemo(() => {
    if (!activeReviewProposal) return "";
    const text = (
      activeReviewProposal.proposed_content ||
      activeReviewProposal.proposed_summary ||
      ""
    ).trim();
    if (!text) return "";
    const clean = text.replace(/^#+\s*/gm, "").trim();
    return clean.length > 220 ? `${clean.slice(0, 220)}…` : clean;
  }, [activeReviewProposal]);

  return (
    <div className="kb-doc-stage">
      {/* Top Header Bar (h=54) */}
      <header className="kb-stage-header" data-tauri-drag-region>
        <div className="kb-stage-header-left">
          {sidebarCollapsed ? (
            <button
              type="button"
              className="kb-expand-sb-btn"
              title={t("common:shell.expandSidebar")}
              aria-label={t("common:shell.expandSidebar")}
              onClick={onExpandSidebar}
            >
              <SidebarToggleIcon size={14} />
            </button>
          ) : onToggleDirectory ? (
            <button
              type="button"
              className={`kb-expand-sb-btn ${directoryOpen ? "is-active" : ""}`}
              title={t("projectSpace:outline.title")}
              aria-label={t("projectSpace:outline.title")}
              onClick={onToggleDirectory}
            >
              <OutlineIcon size={14} />
            </button>
          ) : null}

          <nav className="kb-breadcrumb" aria-label="Breadcrumb">
            <button
              type="button"
              className="kb-crumb-link is-root"
              onClick={onSelectProjectHome}
            >
              {rootWorkspace?.name || t("common:labels.defaultWorkspace")}
            </button>
            {ancestors.map((anc) => (
              <span key={anc.id} className="kb-crumb-seg">
                <span className="kb-crumb-sep">/</span>
                <button
                  type="button"
                  className="kb-crumb-link"
                  onClick={() => onSelectDoc(anc.id)}
                >
                  {anc.title}
                </button>
              </span>
            ))}
            <span className="kb-crumb-sep">/</span>
            <span className="kb-crumb-cur">{getDocDisplayTitle(doc)}</span>
          </nav>

          {/* Context Weight Selector Pill */}
          <div className="kb-pop-anchor" ref={weightAnchorRef}>
            <button
              type="button"
              className={`kb-weight-pill is-${contextWeight}`}
              onClick={() => setWeightMenuOpen((v) => !v)}
            >
              <span
                className={`kb-sb-dot is-${
                  contextWeight === "core"
                    ? "green"
                    : contextWeight === "excluded"
                      ? "red"
                      : "neutral"
                }`}
                aria-hidden="true"
              />
              <span>{weightLabel}</span>
              <ChevronDownIcon size={10} />
            </button>

            {weightMenuOpen && (
              <div className="kb-popover-menu">
                {(
                  [
                    {
                      id: "core",
                      dot: "green",
                      label: t("projectSpace:hub.weightCore"),
                      desc: t("projectSpace:hub.weightCoreShort"),
                    },
                    {
                      id: "on_demand",
                      dot: "neutral",
                      label: t("projectSpace:hub.weightOnDemand"),
                      desc: t("projectSpace:hub.weightOnDemandShort"),
                    },
                    {
                      id: "excluded",
                      dot: "red",
                      label: t("projectSpace:hub.weightExcluded"),
                      desc: t("projectSpace:hub.weightExcludedShort"),
                    },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    className={`kb-popover-item ${contextWeight === opt.id ? "is-active" : ""}`}
                    onClick={() => {
                      onChangeContextWeight(opt.id);
                      closeWeightMenu();
                    }}
                  >
                    <div className="kb-popover-item-top">
                      <span className={`kb-sb-dot is-${opt.dot}`} aria-hidden="true" />
                      <span>{opt.label}</span>
                    </div>
                    <span className="kb-popover-item-desc">{opt.desc}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
        </div>

        {/* Right Quiet Controls (ZERO heavy obsidian CTA in reader header!) */}
        <div className="kb-stage-header-right">
          <button
            type="button"
            className={`kb-ctrl-btn ${drawerTab === "links" ? "is-active" : ""}`}
            onClick={() => onToggleDrawerTab("links")}
          >
            <LinkIcon size={13} />
            <span>{t("projectSpace:hub.linksBtn", { count: totalLinksCount })}</span>
          </button>

          <button
            type="button"
            className={`kb-ctrl-btn ${drawerTab === "revisions" ? "is-active" : ""}`}
            onClick={() => onToggleDrawerTab("revisions")}
          >
            {pendingRevisionCount > 0 ? (
              <>
                <span className="kb-sb-dot is-amber" aria-hidden="true" />
                <span>
                  {t("projectSpace:hub.revisionBtnCount", { count: pendingRevisionCount })}
                </span>
              </>
            ) : (
              <>
                <FileTextIcon size={13} />
                <span>{t("projectSpace:hub.versionBtn", { version: doc.version })}</span>
              </>
            )}
          </button>

          <button
            type="button"
            className="kb-ctrl-btn"
            onClick={() => onEdit(doc.id)}
          >
            <span>{t("common:actions.edit")}</span>
          </button>

          <div className="kb-pop-anchor" ref={moreAnchorRef}>
            <button
              type="button"
              className={`kb-more-btn ${moreMenuOpen ? "is-active" : ""}`}
              aria-label={t("projectSpace:outline.moreTip")}
              title={t("projectSpace:outline.moreTip")}
              onClick={() => setMoreMenuOpen((v) => !v)}
            >
              <MoreHorizontalIcon size={16} />
            </button>

            {moreMenuOpen && (
              <div className="kb-popover-menu is-right">
                <button
                  type="button"
                  className="kb-popover-action"
                  onClick={() => {
                    closeMoreMenu();
                    onCreateChildDoc(doc.id);
                  }}
                >
                  {t("projectSpace:newChildDoc")}
                </button>
                <button
                  type="button"
                  className="kb-popover-action"
                  onClick={() => {
                    closeMoreMenu();
                    onCreateChildFolder(doc.id);
                  }}
                >
                  {t("projectSpace:newChildFolder")}
                </button>
                <button
                  type="button"
                  className="kb-popover-action"
                  onClick={() => {
                    closeMoreMenu();
                    onCopyMarkdown(doc);
                  }}
                >
                  {t("projectSpace:copyMarkdown")}
                </button>
                <button
                  type="button"
                  className="kb-popover-action"
                  onClick={() => {
                    closeMoreMenu();
                    onToggleToc();
                  }}
                >
                  {showToc
                    ? t("projectSpace:editor.collapseToc")
                    : t("projectSpace:editor.expandToc")}
                </button>
                <button
                  type="button"
                  className="kb-popover-action"
                  onClick={() => {
                    closeMoreMenu();
                    onToggleDrawerTab("context");
                  }}
                >
                  {t("projectSpace:hub.tabContextSettings")}
                </button>
                <div className="kb-popover-sep" />
                <button
                  type="button"
                  className="kb-popover-action is-danger"
                  onClick={() => {
                    closeMoreMenu();
                    onDelete(doc);
                  }}
                >
                  {t("common:actions.delete")}
                </button>
              </div>
            )}
          </div>
        </div>
      </header>

      {/* Main Centered Editorial Canvas + Left Directory Tree + Optional TOC */}
      <div className="kb-stage-main">
        {directoryPane}
        <div className="kb-paper-scroll" ref={paperScrollRef}>
          <article className="kb-paper-sheet">
            <div className="kb-paper-title-row">
              <h1 className="kb-paper-title">{doc.title}</h1>
              {doc.category === "decision" && (
                <span className="kb-status-pill is-green">
                  {t("projectSpace:hub.activeDecisionPill")}
                </span>
              )}
              {pendingRevisionCount > 0 && drawerTab === "revisions" && (
                <span className="kb-status-pill is-amber">
                  {t("projectSpace:hub.comparingInDrawerPill")}
                </span>
              )}
            </div>

            <div className="kb-paper-meta-line">
              <span>{t("projectSpace:hub.docTypeMeta")}</span>
              <span className="kb-meta-sep">·</span>
              <span>
                {t("projectSpace:hub.updatedAtMeta", { time: formatTimestamp(doc.updated_at) })}
              </span>
              <span className="kb-meta-sep">·</span>
              <span>{t("projectSpace:hub.collaboratorsMeta", { names: contributorsText })}</span>
              <span className="kb-meta-sep">·</span>
              <span>v{doc.version}</span>
              {pendingRevisionCount > 0 && (
                <>
                  <span className="kb-meta-sep">·</span>
                  <button
                    type="button"
                    className="kb-meta-amber-link"
                    onClick={() => onToggleDrawerTab("revisions")}
                  >
                    {pendingProposals.length > 0
                      ? t("projectSpace:hub.pendingRevisionsMeta", {
                          count: pendingRevisionCount,
                        })
                      : t("projectSpace:hub.pendingDraftMeta")}
                  </button>
                </>
              )}
            </div>

            <div className="kb-paper-divider" />

            {/* Synced Pending Proposal / Draft Callout Block (Penpot 06-B green preview) */}
            {drawerTab === "revisions" && activeReviewProposal && proposalExcerpt ? (
              <div className="kb-inline-rev-block">
                <div className="kb-inline-rev-label">
                  {t("projectSpace:hub.proposalInlineHeading", {
                    author:
                      activeReviewProposal.author_name ||
                      t("projectSpace:hub.proposalDefaultAuthor"),
                    version: doc.version + 1,
                  })}
                </div>
                {activeReviewProposal.reason && (
                  <p className="kb-inline-rev-reason">{activeReviewProposal.reason}</p>
                )}
                <p className="kb-inline-rev-text">{proposalExcerpt}</p>
              </div>
            ) : (
              hasDraft &&
              drawerTab === "revisions" &&
              draftExcerpt && (
                <div className="kb-inline-rev-block">
                  <div className="kb-inline-rev-label">
                    {t("projectSpace:hub.proposedUpdateHeading", { version: doc.version + 1 })}
                  </div>
                  <p className="kb-inline-rev-text">{draftExcerpt}</p>
                </div>
              )
            )}

            {presence && (
              <DocPresenceBanner
                summary={presence}
                currentVersion={doc.version}
                onDismiss={() => onDismissCitation(doc.id, presence.dismissRoomId)}
              />
            )}

            {sourceRoomName && (
              <div className="kb-source-strip">
                <span className="kb-source-strip-left">
                  <ChatRailIcon size={13} />
                  <span>{t("projectSpace:sourceFrom", { source: sourceRoomName })}</span>
                </span>
                {sourceRoom && (
                  <button
                    type="button"
                    className="kb-source-strip-link"
                    onClick={() => onJumpToMessage(sourceRoom.id, doc.source_msg_id)}
                  >
                    {doc.source_msg_id
                      ? t("projectSpace:locateSourceMsg")
                      : t("projectSpace:jumpSourceRoom")}{" "}
                    ›
                  </button>
                )}
              </div>
            )}

            {/* Document Body + Text-Selection 3-Action Bar */}
            <div className="kb-paper-body" ref={articleBodyRef}>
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
              <KnowledgeSelectionBar
                containerRef={articleBodyRef}
                onAskChief={onAskChiefSelection}
                onCreateTask={onCreateTaskSelection}
                onAskHumanConfirm={onAskConfirmSelection}
              />
            </div>

            {/* Inline Bidirectional Linked Task Reference Chips (Penpot 06-A/B) */}
            {linkedOrders.length > 0 && (
              <div className="kb-bidir-chips">
                {linkedOrders.map((ord) => {
                  const isDone = ord.status === "delivered";
                  const statusText = isDone
                    ? t("projectSpace:hub.taskPassedBadge")
                    : ord.status === "running"
                      ? t("work:board.colRunning")
                      : needsHumanDecisionOnOrder(ord)
                        ? t("work:board.colNeedsMe")
                        : t("work:board.colQueued");
                  const rawCitations = Array.isArray(ord.task_meta?.docCitations)
                    ? (ord.task_meta.docCitations as Array<{
                        docId?: number;
                        docVersion?: number;
                        quote?: string;
                      }>)
                    : [];
                  const citation = rawCitations.find((c) => c.docId === doc.id) || null;
                  const isStale =
                    Boolean(citation?.docVersion) && Number(citation?.docVersion) < doc.version;
                  return (
                    <button
                      key={ord.id}
                      type="button"
                      className="kb-bidir-task-chip"
                      onClick={() => onOpenWorkOrder(ord.id)}
                    >
                      <span className="kb-bidir-task-left">
                        <BranchIcon size={13} className="kb-bidir-task-ico" />
                        <span className="kb-bidir-task-title">
                          {t("projectSpace:hub.linkedTaskPrefix", { title: ord.title })}
                        </span>
                        <span
                          className={`kb-status-pill ${isDone ? "is-green" : "is-blue"}`}
                        >
                          {statusText}
                        </span>
                        {isStale && citation?.docVersion && (
                          <span className="kb-status-pill is-amber">
                            {t("projectSpace:hub.citedOutdatedBadge", {
                              oldVersion: citation.docVersion,
                              currentVersion: doc.version,
                            })}
                          </span>
                        )}
                      </span>
                      <span className="kb-bidir-task-link">
                        {t("projectSpace:hub.openTaskDetailLink")} ›
                      </span>
                    </button>
                  );
                })}
              </div>
            )}

            {/* Child Sub-Pages */}
            {childrenList.length > 0 && (
              <div className="pspace-children-section with-divider">
                <div className="pspace-children-heading">
                  {t("projectSpace:outline.childrenSectionTitle", {
                    count: childrenList.length,
                  })}
                </div>
                <ProjectSpaceChildGrid
                  childrenList={childrenList}
                  childrenMap={childrenMap}
                  onSelect={onSelectDoc}
                />
              </div>
            )}
          </article>
        </div>

        {effectiveShowToc && headings.length > 0 && (
          <DocOutlineNav
            headings={headings}
            activeIndex={activeHeadingIdx}
            collapsed={false}
            onToggle={onToggleToc}
            onSelect={handleJumpHeading}
          />
        )}
      </div>
    </div>
  );
};
