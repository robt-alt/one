import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { DocPresenceDots } from "@/features/projectSpace/DocPresenceBar";
import type { DocPresenceSummary } from "@/features/projectSpace/docPresence";
import { useProjectDocDrag } from "@/features/projectSpace/useProjectDocDrag";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import type {
  ProjectDoc,
  ProjectDocCategory,
  ProjectDocNodeType,
} from "@/shared/types/domain";
import {
  ChevronRightIcon,
  FileTextIcon,
  FolderIcon,
  FolderPlusIcon,
} from "@/shared/ui/Icons";
import {
  buildDocChildrenMap,
  getDocAncestors,
  isDocFolder,
} from "@/shared/utils/projectDocTree";

const COLLAPSED_PDOCS_KEY = "agent_chat_collapsed_pdocs";

function loadCollapsedIds(): Set<number> {
  try {
    const raw = localStorage.getItem(COLLAPSED_PDOCS_KEY);
    const parsed = raw ? JSON.parse(raw) : [];
    if (Array.isArray(parsed)) {
      return new Set(parsed.filter((x): x is number => typeof x === "number"));
    }
  } catch {
    // ignore storage errors
  }
  return new Set<number>();
}

function saveCollapsedIds(ids: Set<number>): void {
  try {
    localStorage.setItem(COLLAPSED_PDOCS_KEY, JSON.stringify(Array.from(ids)));
  } catch {
    // ignore storage errors
  }
}

export interface ProjectDocTreeDraftNode {
  parentId: number | null;
  title: string;
}

export interface ProjectDocTreeProps {
  docs: ProjectDoc[];
  selectedId: number | null;
  draftNode?: ProjectDocTreeDraftNode | null;
  query: string;
  catFilter: "all" | ProjectDocCategory;
  presenceMap?: Map<number, DocPresenceSummary>;
  onDismissCitation?: (doc: ProjectDoc, roomId?: string) => void;
  compact?: boolean;
  onSelect: (doc: ProjectDoc) => void;
  onCreateChild: (parentId: number | null, nodeType: ProjectDocNodeType) => void;
  onEdit: (doc: ProjectDoc) => void;
  onDelete: (doc: ProjectDoc) => void;
  onMoveNode?: (
    doc: ProjectDoc,
    targetParentId: number | null,
    insertIndex?: number
  ) => Promise<void>;
}

type OpenMenuState = { id: number; kind: "add" | "more" } | null;

export const ProjectDocTree: React.FC<ProjectDocTreeProps> = ({
  docs,
  selectedId,
  draftNode = null,
  query,
  catFilter,
  presenceMap,
  onDismissCitation,
  compact = false,
  onSelect,
  onCreateChild,
  onEdit,
  onDelete,
  onMoveNode,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const [collapsedIds, setCollapsedIds] = useState<Set<number>>(() => loadCollapsedIds());
  const [openMenu, setOpenMenu] = useState<OpenMenuState>(null);

  const rootElRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useDismissibleLayer(menuRef, Boolean(openMenu), () => setOpenMenu(null));

  const childrenMap = useMemo(() => buildDocChildrenMap(docs), [docs]);
  const docById = useMemo(() => new Map(docs.map((d) => [d.id, d])), [docs]);

  const q = query.trim().toLowerCase();
  const filtering = Boolean(q) || catFilter !== "all";

  // Compute matching nodes + all their ancestors so hierarchy context stays visible while searching.
  const visibleIds = useMemo(() => {
    if (!filtering) return null;
    const visible = new Set<number>();
    for (const d of docs) {
      const folder = isDocFolder(d);
      const catMatch = catFilter === "all" || (!folder && d.category === catFilter);
      const textMatch =
        !q ||
        d.title.toLowerCase().includes(q) ||
        d.summary.toLowerCase().includes(q) ||
        d.content.toLowerCase().includes(q) ||
        d.source_room_name.toLowerCase().includes(q);
      const directMatch = catFilter !== "all" ? !folder && catMatch && textMatch : textMatch;
      if (directMatch) {
        visible.add(d.id);
        for (const anc of getDocAncestors(docs, d.id)) {
          visible.add(anc.id);
        }
      }
    }
    return visible;
  }, [docs, filtering, q, catFilter]);

  // Count total readable docs inside each node's subtree (for folder count hints).
  const subtreeDocCount = useMemo(() => {
    const cache = new Map<number, number>();
    const compute = (id: number, visiting: Set<number>): number => {
      if (cache.has(id)) return cache.get(id)!;
      if (visiting.has(id)) return 0;
      visiting.add(id);
      let count = 0;
      for (const child of childrenMap.get(id) || []) {
        if (!isDocFolder(child)) count += 1;
        count += compute(child.id, visiting);
      }
      visiting.delete(id);
      cache.set(id, count);
      return count;
    };
    for (const d of docs) {
      compute(d.id, new Set());
    }
    return cache;
  }, [docs, childrenMap]);

  const toggleCollapsed = (id: number) => {
    setCollapsedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      saveCollapsedIds(next);
      return next;
    });
  };

  const expandNode = useCallback((id: number) => {
    setCollapsedIds((prev) => {
      if (!prev.has(id)) return prev;
      const next = new Set(prev);
      next.delete(id);
      saveCollapsedIds(next);
      return next;
    });
  }, []);

  // Automatically expand the parent branch whenever an inline draft is created under a node.
  const draftParentId = draftNode?.parentId ?? null;
  useEffect(() => {
    if (draftParentId === null) return;
    const toExpand = [draftParentId, ...getDocAncestors(docs, draftParentId).map((a) => a.id)];
    setCollapsedIds((prev) => {
      let changed = false;
      const next = new Set(prev);
      for (const id of toExpand) {
        if (next.delete(id)) changed = true;
      }
      if (!changed) return prev;
      saveCollapsedIds(next);
      return next;
    });
  }, [draftParentId, docs]);

  const { activeDrag, ghostRef, justDraggedRef, startPointerDrag } = useProjectDocDrag({
    rootElRef,
    docs,
    docById,
    childrenMap,
    collapsedIds,
    visibleIds,
    expandNode,
    onDragStarted: () => setOpenMenu(null),
    onMoveNode,
  });

  const rootNodes = (childrenMap.get(null) || []).filter(
    (n) => !visibleIds || visibleIds.has(n.id)
  );

  // Actively referenced docs pinned to the top so collaborators' active citations are always front-and-center.
  const pinnedNodes = useMemo(() => {
    if (!presenceMap || presenceMap.size === 0) return [];
    const list: Array<{ doc: ProjectDoc; presence: DocPresenceSummary }> = [];
    for (const d of docs) {
      if (visibleIds && !visibleIds.has(d.id)) continue;
      const p = presenceMap.get(d.id);
      if (p && p.collaborators.length > 0) {
        list.push({ doc: d, presence: p });
      }
    }
    list.sort((a, b) => {
      const score = (p: DocPresenceSummary) =>
        (p.hasLiveComposing ? 4 : 0) + (p.hasLiveReading ? 2 : 0) + (p.hasStaleCitation ? 1 : 0);
      const diff = score(b.presence) - score(a.presence);
      if (diff !== 0) return diff;
      const latestA = a.presence.collaborators[0]?.updatedAt || 0;
      const latestB = b.presence.collaborators[0]?.updatedAt || 0;
      return latestB - latestA;
    });
    return list;
  }, [docs, presenceMap, visibleIds]);

  const draggedDoc = activeDrag?.doc || null;

  const renderDraftRow = (depth: number): React.ReactNode => {
    if (!draftNode) return null;
    const indentPx = Math.min(depth * 15, 60);
    const hasTitle = Boolean(draftNode.title.trim());
    const displayTitle = hasTitle ? draftNode.title.trim() : t("projectSpace:inline.untitledDoc");
    return (
      <div key="__draft__" className="ptree-node">
        <div
          className={`ptree-row active is-doc is-draft ${hasTitle ? "" : "is-untitled"}`}
          style={{ paddingLeft: 6 + indentPx }}
          title={displayTitle}
        >
          {depth > 0 && (
            <span
              className="ptree-guide"
              style={{ left: Math.max(8, indentPx - 1) }}
              aria-hidden="true"
            />
          )}
          <span className="ptree-chevron-spacer" aria-hidden="true" />
          <span className="ptree-icon doc cat-design">
            <FileTextIcon size={14} />
          </span>
          <span className="ptree-title">{displayTitle}</span>
          <span className="ptree-draft-tag">{t("projectSpace:inline.draftBadge")}</span>
        </div>
      </div>
    );
  };

  const renderNode = (node: ProjectDoc, depth: number): React.ReactNode => {
    if (visibleIds && !visibleIds.has(node.id)) return null;

    const folder = isDocFolder(node);
    const allChildren = childrenMap.get(node.id) || [];
    const visibleChildren = allChildren.filter((c) => !visibleIds || visibleIds.has(c.id));
    const hasDraftChild = Boolean(draftNode && draftNode.parentId === node.id);
    const hasChildren = allChildren.length > 0;
    const expandable = folder || hasChildren || hasDraftChild;
    const isCollapsed = !filtering && collapsedIds.has(node.id);
    const isActive = selectedId === node.id;
    const addOpen = openMenu?.id === node.id && openMenu.kind === "add";
    const moreOpen = openMenu?.id === node.id && openMenu.kind === "more";
    const isDragging = draggedDoc?.id === node.id;
    const dropPos =
      activeDrag?.indicator?.kind === "node" && activeDrag.indicator.targetId === node.id
        ? activeDrag.indicator.position
        : null;
    const indentPx = Math.min(depth * 15, 60);
    const descDocCount = subtreeDocCount.get(node.id) || 0;
    const presence = presenceMap?.get(node.id);
    const hasPresence = Boolean(presence && presence.collaborators.length > 0);

    return (
      <div key={node.id} className="ptree-node">
        <div
          data-ptree-row-id={node.id}
          className={`ptree-row ${isActive ? "active" : ""} ${folder ? "is-folder" : "is-doc"} ${
            hasPresence ? "has-presence" : ""
          } ${presence?.hasLiveComposing ? "is-live-composing" : ""} ${
            addOpen || moreOpen ? "menu-open" : ""
          } ${dropPos === "inside" ? "is-drop-target" : ""} ${
            dropPos === "before" ? "is-drop-before" : ""
          } ${dropPos === "after" ? "is-drop-after" : ""} ${isDragging ? "is-dragging" : ""}`}
          style={{
            paddingLeft: 6 + indentPx,
            ...(hasPresence && !isActive && dropPos !== "inside"
              ? { backgroundColor: `${presence!.primaryColor}10` }
              : {}),
          }}
          onPointerDown={(e) => startPointerDrag(e, node)}
          onClick={() => {
            if (justDraggedRef.current) return;
            if (folder && isCollapsed) {
              expandNode(node.id);
            }
            onSelect(node);
          }}
          title={node.summary ? `${node.title} — ${node.summary}` : node.title}
        >
          {dropPos === "before" && (
            <span
              className="ptree-drop-line is-before"
              style={{ left: 10 + indentPx }}
              aria-hidden="true"
            />
          )}
          {dropPos === "after" && (
            <span
              className="ptree-drop-line is-after"
              style={{ left: 10 + indentPx }}
              aria-hidden="true"
            />
          )}

          {hasPresence && (
            <span
              className="ptree-presence-stripe"
              style={{ background: presence!.stripeBackground }}
              aria-hidden="true"
            />
          )}

          {depth > 0 && (
            <span
              className="ptree-guide"
              style={{ left: Math.max(8, indentPx - 1) }}
              aria-hidden="true"
            />
          )}

          {expandable ? (
            <button
              type="button"
              className={`ptree-chevron ${!isCollapsed ? "expanded" : ""}`}
              aria-label={
                isCollapsed
                  ? t("projectSpace:outline.expandAll")
                  : t("projectSpace:outline.collapseAll")
              }
              onClick={(e) => {
                e.stopPropagation();
                toggleCollapsed(node.id);
              }}
            >
              <ChevronRightIcon size={11} />
            </button>
          ) : (
            <span className="ptree-chevron-spacer" aria-hidden="true" />
          )}

          <span className={`ptree-icon ${folder ? "folder" : `doc cat-${node.category}`}`}>
            {folder ? <FolderIcon size={14} /> : <FileTextIcon size={14} />}
          </span>

          <span className="ptree-title">{node.title}</span>

          {dropPos === "inside" ? (
            <span className="ptree-drop-inside-pill">
              {t("projectSpace:outline.dropInsidePill")}
            </span>
          ) : hasPresence ? (
            <DocPresenceDots summary={presence!} currentVersion={node.version} maxVisible={2} />
          ) : folder ? (
            descDocCount > 0 && <span className="ptree-meta-count">{descDocCount}</span>
          ) : (
            !compact && <span className="ptree-meta-id">#{node.id}</span>
          )}

          <div
            className="ptree-actions"
            ref={addOpen || moreOpen ? menuRef : undefined}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="ptree-menu-wrap">
              <button
                type="button"
                className={`ptree-act-btn ${addOpen ? "active" : ""}`}
                title={t("projectSpace:outline.addChildTip")}
                onClick={() =>
                  setOpenMenu((cur) =>
                    cur?.id === node.id && cur.kind === "add"
                      ? null
                      : { id: node.id, kind: "add" }
                  )
                }
              >
                ＋
              </button>
              {addOpen && (
                <div className="ptree-popover" role="menu">
                  <button
                    type="button"
                    className="ptree-popover-item"
                    role="menuitem"
                    onClick={() => {
                      setOpenMenu(null);
                      expandNode(node.id);
                      onCreateChild(node.id, "doc");
                    }}
                  >
                    <FileTextIcon size={14} />
                    <span>{t("projectSpace:newChildDoc")}</span>
                  </button>
                  <button
                    type="button"
                    className="ptree-popover-item"
                    role="menuitem"
                    onClick={() => {
                      setOpenMenu(null);
                      expandNode(node.id);
                      onCreateChild(node.id, "folder");
                    }}
                  >
                    <FolderPlusIcon size={14} />
                    <span>{t("projectSpace:newChildFolder")}</span>
                  </button>
                </div>
              )}
            </div>

            <div className="ptree-menu-wrap">
              <button
                type="button"
                className={`ptree-act-btn ${moreOpen ? "active" : ""}`}
                title={t("projectSpace:outline.moreTip")}
                onClick={() =>
                  setOpenMenu((cur) =>
                    cur?.id === node.id && cur.kind === "more"
                      ? null
                      : { id: node.id, kind: "more" }
                  )
                }
              >
                ⋯
              </button>
              {moreOpen && (
                <div className="ptree-popover" role="menu">
                  <button
                    type="button"
                    className="ptree-popover-item"
                    role="menuitem"
                    onClick={() => {
                      setOpenMenu(null);
                      onEdit(node);
                    }}
                  >
                    <span>{t("common:actions.edit")}</span>
                  </button>
                  <button
                    type="button"
                    className="ptree-popover-item danger"
                    role="menuitem"
                    onClick={() => {
                      setOpenMenu(null);
                      onDelete(node);
                    }}
                  >
                    <span>{t("common:actions.delete")}</span>
                  </button>
                </div>
              )}
            </div>
          </div>
        </div>

        {!isCollapsed && (visibleChildren.length > 0 || hasDraftChild) && (
          <div className="ptree-children">
            {visibleChildren.map((child) => renderNode(child, depth + 1))}
            {hasDraftChild && renderDraftRow(depth + 1)}
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="ptree-root" ref={rootElRef}>
      {onMoveNode && draggedDoc && draggedDoc.parent_id !== null && (
        <div
          data-ptree-root-drop="true"
          className={`ptree-root-dropzone ${activeDrag?.indicator?.kind === "root" ? "active" : ""}`}
        >
          {t("projectSpace:outline.dropToRoot")}
        </div>
      )}

      {pinnedNodes.length > 0 && (
        <div className="ptree-pinned-section">
          <div className="ptree-pinned-header">
            <span>📌 {t("projectSpace:presence.pinnedTitle", { count: pinnedNodes.length })}</span>
          </div>
          <div className="ptree-pinned-list">
            {pinnedNodes.map(({ doc, presence }) => {
              const folder = isDocFolder(doc);
              const isActive = selectedId === doc.id;
              return (
                <div
                  key={`pin-${doc.id}`}
                  role="button"
                  tabIndex={0}
                  className={`ptree-pinned-row ${isActive ? "active" : ""} ${
                    presence.hasLiveComposing || presence.hasLiveReading ? "is-live" : ""
                  }`}
                  style={{
                    backgroundColor: isActive ? undefined : `${presence.primaryColor}12`,
                    borderColor: `${presence.primaryColor}38`,
                  }}
                  onClick={() => onSelect(doc)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onSelect(doc);
                    }
                  }}
                >
                  <span
                    className="ptree-presence-stripe"
                    style={{ background: presence.stripeBackground }}
                    aria-hidden="true"
                  />
                  <span className={`ptree-icon ${folder ? "folder" : `doc cat-${doc.category}`}`}>
                    {folder ? <FolderIcon size={14} /> : <FileTextIcon size={14} />}
                  </span>
                  <span className="ptree-title">{doc.title}</span>
                  <DocPresenceDots summary={presence} currentVersion={doc.version} maxVisible={3} />
                  {onDismissCitation && (
                    <button
                      type="button"
                      className="ptree-pinned-dismiss"
                      title={t("projectSpace:presence.dismissTip")}
                      aria-label={t("projectSpace:presence.dismissBtn")}
                      onClick={(e) => {
                        e.stopPropagation();
                        onDismissCitation(doc, presence.dismissRoomId);
                      }}
                    >
                      ✕
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {rootNodes.length === 0 && !(draftNode && draftNode.parentId === null) ? (
        <div className="empty-inline">{t("projectSpace:emptySearch")}</div>
      ) : (
        <>
          {rootNodes.map((node) => renderNode(node, 0))}
          {draftNode && draftNode.parentId === null && renderDraftRow(0)}
        </>
      )}

      {activeDrag &&
        createPortal(
          <div ref={ghostRef} className="ptree-drag-ghost" aria-hidden="true">
            <span
              className={`ptree-icon ${
                isDocFolder(activeDrag.doc) ? "folder" : `doc cat-${activeDrag.doc.category}`
              }`}
            >
              {isDocFolder(activeDrag.doc) ? (
                <FolderIcon size={14} />
              ) : (
                <FileTextIcon size={14} />
              )}
            </span>
            <span className="ptree-drag-ghost-title">{activeDrag.doc.title}</span>
          </div>,
          document.body
        )}
    </div>
  );
};
