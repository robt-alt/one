import type { AgentJournal, RoomDoc, RoomMember } from "@/shared/types/domain";

export type CanonicalRoomDocRelation = "derived" | "review" | "reference";

const EXPLICIT_DOC_REF_RE =
  /(?:(?:群?文档|方案|设计|报告|契约|room\s*doc|doc)\s*#(\d+)|#(\d+)\s+v\d+)/gi;
const MEMBER_KEY_MENTION_RE = /(?:<@(ag_[a-z0-9_-]+)>|@(ag_[a-z0-9_-]+))/gi;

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

function localDayKeyFromEpoch(epochSecs: number): string {
  if (!Number.isFinite(epochSecs) || epochSecs <= 0) return "";
  const d = new Date(epochSecs * 1000);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

/**
 * Resolve room documents linked to a Stage Report / Weekly Rollup.
 * Uses persisted `journal.room_doc_ids` first; for legacy reports with empty `room_doc_ids`,
 * safely falls back to explicit doc citations (`方案 #3`, `#3 v2`, `《exact title》`) and
 * same-day authored room docs so users can immediately click to jump.
 */
export function resolveJournalRoomDocs(
  journal: AgentJournal,
  roomDocs: RoomDoc[],
  roomDocById: Map<number, RoomDoc>
): RoomDoc[] {
  const out: RoomDoc[] = [];
  const seen = new Set<number>();
  const pushDoc = (doc: RoomDoc | undefined) => {
    if (doc && !seen.has(doc.id)) {
      seen.add(doc.id);
      out.push(doc);
    }
  };

  for (const id of journal.room_doc_ids || []) {
    pushDoc(roomDocById.get(id));
  }
  if (out.length > 0 || roomDocs.length === 0) {
    return out;
  }

  const texts = [
    journal.summary || "",
    journal.open_items || "",
    ...(journal.deliverables || []),
  ];
  for (const text of texts) {
    if (!text.trim()) continue;
    EXPLICIT_DOC_REF_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = EXPLICIT_DOC_REF_RE.exec(text)) !== null) {
      const id = Number(m[1] || m[2]);
      if (id > 0) pushDoc(roomDocById.get(id));
    }
    for (const doc of roomDocs) {
      const title = doc.title.trim();
      if (title.length >= 4 && text.includes(`《${title}》`)) {
        pushDoc(doc);
      }
    }
  }

  for (const doc of roomDocs) {
    if (seen.has(doc.id)) continue;
    const inMsgRange =
      doc.source_msg_id !== null &&
      journal.start_msg_id > 0 &&
      journal.end_msg_id >= journal.start_msg_id &&
      doc.source_msg_id >= journal.start_msg_id &&
      doc.source_msg_id <= journal.end_msg_id &&
      doc.author_agent_id === journal.agent_id;
    const sameDayAuthor =
      journal.kind === "stage" &&
      doc.author_agent_id === journal.agent_id &&
      Boolean(journal.period_key) &&
      (localDayKeyFromEpoch(doc.created_at) === journal.period_key ||
        localDayKeyFromEpoch(doc.updated_at) === journal.period_key);
    if (inMsgRange || sameDayAuthor) {
      pushDoc(doc);
    }
  }

  return out;
}

/**
 * Render ASCII member-key mentions (`@ag_3` / `<@ag_3>`) as human display names (`@审核专家`).
 */
export function renderJournalMemberMentions(
  text: string,
  memberById: Map<string, RoomMember>
): string {
  if (!text || !text.includes("ag_")) return text;
  return text.replace(MEMBER_KEY_MENTION_RE, (full, k1, k2) => {
    const key = String(k1 || k2 || "");
    const member = memberById.get(key);
    return member ? `@${member.display_name}` : full;
  });
}
