import type { ProjectDoc } from "@/shared/types/domain";

export function isDocFolder(doc: Pick<ProjectDoc, "node_type">): boolean {
  return doc.node_type === "folder";
}

/** True when a document has never been published yet (`status === "draft"`). */
export function isDocDraftOnly(doc: Pick<ProjectDoc, "node_type" | "status">): boolean {
  return !isDocFolder(doc) && doc.status === "draft";
}

/** True when a node is visible as a formal published item (folders or `status === "published"`). */
export function isDocPublished(doc: Pick<ProjectDoc, "node_type" | "status">): boolean {
  return isDocFolder(doc) || doc.status !== "draft";
}

/** True when a document has unconfirmed draft content (either never published or edited since last publish). */
export function hasUnpublishedDraft(
  doc: Pick<ProjectDoc, "node_type" | "status" | "has_draft">
): boolean {
  return !isDocFolder(doc) && (doc.status === "draft" || Boolean(doc.has_draft));
}

/** Display title for outline/cards: unpublished drafts show their latest draft title; published docs show formal title. */
export function getDocDisplayTitle(
  doc: Pick<ProjectDoc, "node_type" | "status" | "title" | "draft_title">
): string {
  if (isDocDraftOnly(doc)) {
    return doc.draft_title?.trim() || doc.title;
  }
  return doc.title;
}

export function buildDocMap(docs: ProjectDoc[]): Map<number, ProjectDoc> {
  const map = new Map<number, ProjectDoc>();
  for (const d of docs) {
    map.set(d.id, d);
  }
  return map;
}

/**
 * Group project docs by normalized `parent_id` (`null` for root nodes)
 * preserving sibling order (`sort_order ASC, id ASC`).
 * Orphaned `parent_id` references safely fall back to root (`null`).
 */
export function buildDocChildrenMap(docs: ProjectDoc[]): Map<number | null, ProjectDoc[]> {
  const byId = buildDocMap(docs);
  const children = new Map<number | null, ProjectDoc[]>();
  children.set(null, []);

  for (const doc of docs) {
    const pid =
      doc.parent_id !== null && doc.parent_id !== doc.id && byId.has(doc.parent_id)
        ? doc.parent_id
        : null;
    if (!children.has(pid)) {
      children.set(pid, []);
    }
    children.get(pid)!.push(doc);
  }

  for (const list of children.values()) {
    list.sort((a, b) => a.sort_order - b.sort_order || a.id - b.id);
  }

  return children;
}

/** Return ordered root-to-parent ancestor chain (excluding `docId` itself). */
export function getDocAncestors(docs: ProjectDoc[], docId: number): ProjectDoc[] {
  const byId = buildDocMap(docs);
  const chain: ProjectDoc[] = [];
  const seen = new Set<number>([docId]);
  let cursor = byId.get(docId)?.parent_id ?? null;

  while (cursor !== null && !seen.has(cursor)) {
    const parent = byId.get(cursor);
    if (!parent) break;
    seen.add(cursor);
    chain.unshift(parent);
    cursor = parent.parent_id;
  }
  return chain;
}

/** Return the set of all IDs in `rootDocId`'s subtree (including `rootDocId`). */
export function getDocDescendantIds(docs: ProjectDoc[], rootDocId: number): Set<number> {
  const childrenMap = buildDocChildrenMap(docs);
  const result = new Set<number>();
  const stack: number[] = [rootDocId];

  while (stack.length) {
    const id = stack.pop()!;
    if (result.has(id)) continue;
    result.add(id);
    for (const child of childrenMap.get(id) || []) {
      stack.push(child.id);
    }
  }
  return result;
}

/** Build slash-separated hierarchy path for every doc (`"商品域 / SKU 设计"`). */
export function buildDocPathMap(docs: ProjectDoc[]): Map<number, string> {
  const result = new Map<number, string>();
  for (const doc of docs) {
    const ancestors = getDocAncestors(docs, doc.id);
    const parts = [...ancestors.map((a) => getDocDisplayTitle(a)), getDocDisplayTitle(doc)];
    result.set(doc.id, parts.join(" / "));
  }
  return result;
}

export interface DocParentOption {
  id: number;
  label: string;
  depth: number;
  isFolder: boolean;
}

/** Flatten valid parent choices in Yuque outline order, excluding `excludeSubtreeOfId`. */
export function flattenDocParentOptions(
  docs: ProjectDoc[],
  excludeSubtreeOfId?: number | null
): DocParentOption[] {
  const excluded =
    excludeSubtreeOfId !== undefined && excludeSubtreeOfId !== null
      ? getDocDescendantIds(docs, excludeSubtreeOfId)
      : new Set<number>();
  const childrenMap = buildDocChildrenMap(docs);
  const options: DocParentOption[] = [];
  const visited = new Set<number>();

  const walk = (parentId: number | null, depth: number) => {
    for (const node of childrenMap.get(parentId) || []) {
      if (visited.has(node.id) || excluded.has(node.id)) continue;
      if (isDocDraftOnly(node)) continue;
      visited.add(node.id);
      const prefix = depth > 0 ? `${"　".repeat(Math.min(depth, 5))}└ ` : "";
      const icon = isDocFolder(node) ? "📁 " : "📄 ";
      options.push({
        id: node.id,
        label: `${prefix}${icon}${node.title}`,
        depth,
        isFolder: isDocFolder(node),
      });
      walk(node.id, depth + 1);
    }
  };

  walk(null, 0);
  return options;
}

/** Return the first actual document in outline order, falling back to the first node. */
export function getFirstSelectableNode(docs: ProjectDoc[]): ProjectDoc | null {
  const childrenMap = buildDocChildrenMap(docs);
  const ordered: ProjectDoc[] = [];
  const visited = new Set<number>();

  const walk = (parentId: number | null) => {
    for (const node of childrenMap.get(parentId) || []) {
      if (visited.has(node.id)) continue;
      visited.add(node.id);
      ordered.push(node);
      walk(node.id);
    }
  };

  walk(null);
  return (
    ordered.find((d) => !isDocFolder(d) && isDocPublished(d)) ||
    ordered.find((d) => !isDocFolder(d)) ||
    ordered[0] ||
    null
  );
}

/** Count formal published document items (excluding folders and unpublished drafts). */
export function countReadableDocs(docs: ProjectDoc[]): number {
  let count = 0;
  for (const d of docs) {
    if (!isDocFolder(d) && isDocPublished(d)) count += 1;
  }
  return count;
}

export interface DocMovePatch {
  id: number;
  parent_id?: number | null;
  sort_order: number;
}

const SORT_ORDER_STEP = 1024;

/**
 * Compute minimal `(parent_id, sort_order)` updates to move `movingDoc` into
 * `targetParentId` at `insertIndex` (0-based among target siblings, or end if omitted).
 *
 * Uses midpoint gap spacing (`SORT_ORDER_STEP = 1024`) so 99% of drags require
 * strictly O(1) — a single SQLite row update — and only rebalances sibling
 * `sort_order` values when two adjacent neighbors collide (`next - prev <= 1`).
 */
export function planDocMovePatches(
  docs: ProjectDoc[],
  movingDoc: ProjectDoc,
  targetParentId: number | null,
  insertIndex?: number
): DocMovePatch[] {
  const childrenMap = buildDocChildrenMap(docs);
  const currentSiblings = childrenMap.get(targetParentId) || [];
  const existingSiblings = currentSiblings.filter((d) => d.id !== movingDoc.id);

  const idx =
    insertIndex === undefined
      ? existingSiblings.length
      : Math.max(0, Math.min(insertIndex, existingSiblings.length));

  // No-op if already in the exact target parent and exact ordinal slot.
  if (movingDoc.parent_id === targetParentId) {
    const oldIdx = currentSiblings.findIndex((d) => d.id === movingDoc.id);
    if (oldIdx === idx) return [];
  }

  // Fast O(1) path: compute a single midpoint/edge sort_order without touching siblings.
  let fastSortOrder: number | null = null;
  if (existingSiblings.length === 0) {
    fastSortOrder = SORT_ORDER_STEP;
  } else if (idx === 0) {
    const firstOrder = existingSiblings[0].sort_order;
    fastSortOrder =
      firstOrder > SORT_ORDER_STEP ? Math.floor(firstOrder / 2) : firstOrder - SORT_ORDER_STEP;
  } else if (idx === existingSiblings.length) {
    const lastOrder = existingSiblings[existingSiblings.length - 1].sort_order;
    fastSortOrder = lastOrder + SORT_ORDER_STEP;
  } else {
    const prevOrder = existingSiblings[idx - 1].sort_order;
    const nextOrder = existingSiblings[idx].sort_order;
    if (nextOrder - prevOrder >= 2) {
      fastSortOrder = Math.floor((prevOrder + nextOrder) / 2);
    }
  }

  if (fastSortOrder !== null) {
    return [
      {
        id: movingDoc.id,
        parent_id: targetParentId,
        sort_order: fastSortOrder,
      },
    ];
  }

  // Rare fallback when adjacent siblings have no integer gap left (e.g. legacy 1, 2):
  // rebalance this sibling list cleanly with wide 1024 gaps for future O(1) drops.
  const nextOrder = [
    ...existingSiblings.slice(0, idx),
    movingDoc,
    ...existingSiblings.slice(idx),
  ];

  const patches: DocMovePatch[] = [];
  nextOrder.forEach((item, i) => {
    const desiredSort = (i + 1) * SORT_ORDER_STEP;
    if (item.id === movingDoc.id) {
      patches.push({
        id: item.id,
        parent_id: targetParentId,
        sort_order: desiredSort,
      });
    } else if (item.sort_order !== desiredSort) {
      patches.push({
        id: item.id,
        sort_order: desiredSort,
      });
    }
  });

  return patches;
}
