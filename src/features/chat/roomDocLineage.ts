import type { RoomDoc } from "@/shared/types/domain";

export type CanonicalRoomDocRelation = "derived" | "review" | "reference";

export function normalizeRoomDocRelation(raw?: string | null): CanonicalRoomDocRelation {
  const s = (raw || "").trim().toLowerCase();
  if (s === "review") return "review";
  if (s === "reference") return "reference";
  return "derived";
}

export type RoomDocRelationI18nKey =
  | "chat:roomDocs.lineage.derivedFrom"
  | "chat:roomDocs.lineage.reviewOf"
  | "chat:roomDocs.lineage.referenceOf";

export function roomDocRelationI18nKey(raw?: string | null): RoomDocRelationI18nKey {
  const rel = normalizeRoomDocRelation(raw);
  if (rel === "review") return "chat:roomDocs.lineage.reviewOf";
  if (rel === "reference") return "chat:roomDocs.lineage.referenceOf";
  return "chat:roomDocs.lineage.derivedFrom";
}

/**
 * Collect `rootId` plus all transitive descendant room doc IDs so the UI parent selector
 * never offers a cyclic upstream document.
 */
export function collectSelfAndDescendantIds(docs: RoomDoc[], rootId: number): Set<number> {
  const excluded = new Set<number>([rootId]);
  let changed = true;
  while (changed) {
    changed = false;
    for (const d of docs) {
      if (d.parent_doc_id !== null && excluded.has(d.parent_doc_id) && !excluded.has(d.id)) {
        excluded.add(d.id);
        changed = true;
      }
    }
  }
  return excluded;
}
