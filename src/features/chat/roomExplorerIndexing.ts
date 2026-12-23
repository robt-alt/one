import type { Attachment, Message, MessageReference, ProjectDoc } from "@/shared/types/domain";
import { resolveMediaSrc } from "@/shared/utils/media";
import { isDocFolder } from "@/shared/utils/projectDocTree";

export interface MediaHit {
  key: string;
  msgId: number;
  senderName: string;
  createdAt: number;
  attachment: Attachment;
  src: string;
}

export interface DocHit {
  key: string;
  docId: number | null;
  title: string;
  subtitle: string;
  isFolder: boolean;
  category: string;
  relation: "saved" | "referenced" | "cited";
  msgId: number | null;
  timestamp: number;
  projectDoc: ProjectDoc | null;
}

export function dateBucketLabel(
  epochSeconds: number,
  todayLabel: string,
  yesterdayLabel: string
): string {
  if (!epochSeconds || epochSeconds <= 0) return "";
  const d = new Date(epochSeconds * 1000);
  const now = new Date();
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const startOfItem = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const diffDays = Math.round((startOfToday - startOfItem) / 86400000);
  if (diffDays === 0) return todayLabel;
  if (diffDays === 1) return yesterdayLabel;
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

/** Extract a snippet centered around the first keyword match so hits in long messages are visible. */
export function buildSnippetAroundMatch(raw: string, query: string, maxLen = 110): string {
  const clean = raw.replace(/\s+/g, " ").trim();
  if (!query || clean.length <= maxLen) return clean.slice(0, maxLen);
  const idx = clean.toLowerCase().indexOf(query.toLowerCase());
  if (idx < 0) return clean.slice(0, maxLen);
  const half = Math.floor((maxLen - query.length) / 2);
  const start = Math.max(0, idx - half);
  const end = Math.min(clean.length, start + maxLen);
  const prefix = start > 0 ? "…" : "";
  const suffix = end < clean.length ? "…" : "";
  return `${prefix}${clean.slice(start, end)}${suffix}`;
}

export function extractRoomMediaHits(
  messages: Message[],
  uploadsDir: string
): { imageHits: MediaHit[]; fileHits: MediaHit[] } {
  const imageHits: MediaHit[] = [];
  const fileHits: MediaHit[] = [];
  for (const m of messages) {
    if (!m.attachments || m.attachments.length === 0) continue;
    m.attachments.forEach((att, idx) => {
      const src = resolveMediaSrc(att.url, uploadsDir, att.path);
      const item: MediaHit = {
        key: `${m.id}:${idx}`,
        msgId: m.id,
        senderName: m.sender_name,
        createdAt: m.created_at,
        attachment: att,
        src,
      };
      if (att.mime.startsWith("image/") && src) {
        imageHits.push(item);
      } else {
        fileHits.push(item);
      }
    });
  }
  return { imageHits, fileHits };
}

export function extractRoomDocHits(
  roomId: string,
  projectDocs: ProjectDoc[],
  messages: Message[],
  docById: Map<number, ProjectDoc>
): DocHit[] {
  const map = new Map<string, DocHit>();

  for (const d of projectDocs) {
    if (d.source_room_id !== roomId) continue;
    const key = `doc:${d.id}`;
    map.set(key, {
      key,
      docId: d.id,
      title: d.title,
      subtitle: d.summary,
      isFolder: isDocFolder(d),
      category: String(d.category),
      relation: "saved",
      msgId: d.source_msg_id ?? null,
      timestamp: d.updated_at,
      projectDoc: d,
    });
  }

  for (const m of messages) {
    const refs = Array.isArray(m.meta?.references)
      ? (m.meta.references as MessageReference[])
      : [];
    for (const r of refs) {
      if (r.kind !== "doc" && r.kind !== "doc_folder") continue;
      const idNum = Number(r.id);
      const validId = Number.isFinite(idNum) && idNum > 0 ? idNum : null;
      const key = validId ? `doc:${validId}` : `ref:${r.kind}:${r.id}`;
      if (map.has(key)) continue;
      const existing = validId ? docById.get(validId) || null : null;
      map.set(key, {
        key,
        docId: validId,
        title: existing?.title || r.label,
        subtitle: existing?.summary || r.subtitle || "",
        isFolder: existing ? isDocFolder(existing) : r.kind === "doc_folder",
        category: existing ? String(existing.category) : "design",
        relation: "referenced",
        msgId: m.id,
        timestamp: m.created_at,
        projectDoc: existing,
      });
    }

    const fetched = Array.isArray(m.meta?.fetched_docs)
      ? (m.meta.fetched_docs as Array<{ id: number; title?: string }>)
      : [];
    const cited = Array.isArray(m.meta?.cited_docs)
      ? (m.meta.cited_docs as Array<{ id: number; title?: string }>)
      : [];

    for (const item of [...fetched, ...cited]) {
      if (!item?.id) continue;
      const key = `doc:${item.id}`;
      if (map.has(key)) continue;
      const existing = docById.get(item.id) || null;
      map.set(key, {
        key,
        docId: item.id,
        title: existing?.title || item.title || `#${item.id}`,
        subtitle: existing?.summary || "",
        isFolder: existing ? isDocFolder(existing) : false,
        category: existing ? String(existing.category) : "design",
        relation: "cited",
        msgId: m.id,
        timestamp: m.created_at,
        projectDoc: existing,
      });
    }
  }

  return Array.from(map.values()).sort((a, b) => b.timestamp - a.timestamp);
}

export function groupImagesByDate(
  images: MediaHit[],
  todayLabel: string,
  yesterdayLabel: string
): Array<{ label: string; items: MediaHit[] }> {
  const groups: Array<{ label: string; items: MediaHit[] }> = [];
  const byLabel = new Map<string, MediaHit[]>();
  for (const hit of images) {
    const label = dateBucketLabel(hit.createdAt, todayLabel, yesterdayLabel) || todayLabel;
    let arr = byLabel.get(label);
    if (!arr) {
      arr = [];
      byLabel.set(label, arr);
      groups.push({ label, items: arr });
    }
    arr.push(hit);
  }
  return groups;
}
