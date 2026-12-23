import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import type { Message, MessageReference, ProjectDoc } from "@/shared/types/domain";
import { resolveRootWorkspace } from "@/shared/utils/workspaceTree";

export type DocPresenceSource = "composer" | "agent_reading" | "chat_citation" | "remote";
export type DocCollaboratorKind = "user" | "agent" | "remote_user";

/** Default active-topic citation TTL in minutes when unset. */
const DEFAULT_DOC_CITATION_TTL_MINUTES = 30;
/** Grace turns after a cited turn before treating a silent turn as a topic switch. */
const MAX_FOLLOWUP_TURNS_WITHOUT_RECITE = 1;

/**
 * Multiplayer-ready presence entry recording who is actively referencing a Project Space document.
 * Local composer `@` drafts, active-topic chat citations (`@doc`, `[READ_DOC]`, `[CITE_DOC]`),
 * live agent reads, and future cloud WebSocket/CRDT teammate presences all conform to this contract.
 */
export interface DocCollaboratorPresence {
  docId: number;
  actorId: string;
  actorName: string;
  actorKind: DocCollaboratorKind;
  color: string;
  emoji?: string;
  source: DocPresenceSource;
  roomId?: string;
  roomName?: string;
  citedVersion?: number;
  updatedAt: number;
}

export interface DocPresenceSummary {
  docId: number;
  collaborators: DocCollaboratorPresence[];
  hasLiveComposing: boolean;
  hasLiveReading: boolean;
  hasStaleCitation: boolean;
  staleMinVersion: number | null;
  primaryColor: string;
  stripeBackground: string;
  dismissRoomId?: string;
}

const LOCAL_USER_COLOR = "#1456f0";

/** High-contrast distinct collaborator palette for deduplicating colors & cloud teammates. */
const COLLABORATOR_PALETTE = [
  "#db2777", // rose
  "#10a37f", // emerald
  "#7c5cff", // purple
  "#ea580c", // orange
  "#0891b2", // cyan
  "#d97706", // amber
  "#0f766e", // teal
  "#e11d48", // crimson
  "#4f46e5", // indigo
  "#65a30d", // lime
];

function hashString(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i += 1) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return Math.abs(h);
}

/**
 * Assign a stable, distinct color for a collaborator.
 * Local user owns `#1456f0`; agents keep their avatar color unless it collides with the local user,
 * in which case a deterministic palette color is selected so side-by-side badges stay distinguishable.
 */
export function resolveCollaboratorColor(
  actorId: string,
  actorKind: DocCollaboratorKind,
  preferredColor?: string
): string {
  if (actorKind === "user") {
    return LOCAL_USER_COLOR;
  }
  const clean = (preferredColor || "").trim().toLowerCase();
  if (clean && clean !== LOCAL_USER_COLOR) {
    return clean;
  }
  return COLLABORATOR_PALETTE[hashString(actorId) % COLLABORATOR_PALETTE.length];
}

const SOURCE_PRIORITY: Record<DocPresenceSource, number> = {
  composer: 4,
  agent_reading: 3,
  remote: 2,
  chat_citation: 1,
};

function parseDocRefId(ref: MessageReference): number | null {
  if (ref.kind !== "doc" && ref.kind !== "doc_folder") return null;
  const n = Number(ref.id);
  return Number.isFinite(n) && n > 0 ? n : null;
}

function parseRefVersion(ref: MessageReference): number | undefined {
  const raw = ref.meta?.version;
  if (typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
    return raw;
  }
  return undefined;
}

function collectMessageDocIds(m: Message, docMap: Map<number, ProjectDoc>): number[] {
  const ids: number[] = [];
  if (m.sender_type === "user" && Array.isArray(m.meta?.references)) {
    for (const r of m.meta.references as MessageReference[]) {
      const id = parseDocRefId(r);
      if (id !== null && docMap.has(id) && !ids.includes(id)) {
        ids.push(id);
      }
    }
  } else if (m.sender_type === "agent") {
    for (const key of ["fetched_docs", "cited_docs"] as const) {
      const arr = m.meta?.[key];
      if (!Array.isArray(arr)) continue;
      for (const item of arr as Array<{ id?: number }>) {
        if (typeof item.id === "number" && docMap.has(item.id) && !ids.includes(item.id)) {
          ids.push(item.id);
        }
      }
    }
  }
  return ids;
}

function buildStripeBackground(colors: string[]): string {
  const unique = Array.from(new Set(colors));
  if (unique.length <= 1) {
    return unique[0] || LOCAL_USER_COLOR;
  }
  const stops = unique
    .slice(0, 4)
    .map((c, idx, arr) => {
      const start = Math.round((idx / arr.length) * 100);
      const end = Math.round(((idx + 1) / arr.length) * 100);
      return `${c} ${start}%, ${c} ${end}%`;
    })
    .join(", ");
  return `linear-gradient(180deg, ${stops})`;
}

/**
 * Aggregate all active document presences for a Root Project Space with automatic lifecycle expiry:
 * 1. Live `@` references currently staged in any room's Composer (clears immediately on remove/send)
 * 2. Live thinking agents currently reading a referenced document (clears immediately when done)
 * 3. Current active topic citations in the active chat room — stays alive & slides the 30-min TTL
 *    forward on every turn where the user `@`s or any Agent `[READ_DOC]`/`[CITE_DOC]`s the doc,
 *    and automatically expires on:
 *    - Manual dismiss (`✕ 取消引用`)
 *    - Switching to a different document
 *    - Moving past the topic (>1 subsequent user turn with zero citations)
 *    - Room pause / session reset (`relay_paused` / `session_reset`)
 *    - 30 minutes of topic inactivity (sliding TTL)
 * 4. Remote cloud collaborators (`store.remoteDocPresences`) for future multiplayer sync
 */
export function useDocPresenceMap(
  rootWorkspaceId: string,
  rootDocs: ProjectDoc[]
): Map<number, DocPresenceSummary> {
  const { t } = useTranslation("chat");
  const workspaces = useAppStore((s) => s.workspaces);
  const rooms = useAppStore((s) => s.rooms);
  const agents = useAppStore((s) => s.agents);
  const activeRoomId = useAppStore((s) => s.activeRoomId);
  const messages = useAppStore((s) => s.messages);
  const liveTraces = useAppStore((s) => s.liveTraces);
  const composerRefsByRoom = useAppStore((s) => s.composerRefsByRoom);
  const dismissedDocCitations = useAppStore((s) => s.dismissedDocCitations);
  const remoteDocPresences = useAppStore((s) => s.remoteDocPresences);
  const ttlMinutesRaw = useAppStore((s) => s.settings.doc_citation_ttl_minutes);

  const ttlMinutes =
    typeof ttlMinutesRaw === "number" && Number.isFinite(ttlMinutesRaw)
      ? Math.max(0, Math.min(1440, Math.floor(ttlMinutesRaw)))
      : DEFAULT_DOC_CITATION_TTL_MINUTES;

  // Periodic clock tick so configured TTL expires naturally even without user clicks.
  const [nowSecs, setNowSecs] = useState<number>(() => Math.floor(Date.now() / 1000));
  useEffect(() => {
    setNowSecs(Math.floor(Date.now() / 1000));
    if (ttlMinutes <= 0) return;
    const intervalMs = ttlMinutes <= 5 ? 15_000 : 60_000;
    const timer = window.setInterval(() => {
      setNowSecs(Math.floor(Date.now() / 1000));
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [ttlMinutes]);

  return useMemo(() => {
    const docMap = new Map<number, ProjectDoc>(rootDocs.map((d) => [d.id, d]));
    if (docMap.size === 0) return new Map<number, DocPresenceSummary>();

    const agentMap = new Map(agents.map((a) => [a.id, a]));
    const roomMap = new Map(rooms.map((r) => [r.id, r]));

    // Map<docId, Map<actorId, DocCollaboratorPresence>>
    const byDoc = new Map<number, Map<string, DocCollaboratorPresence>>();

    const upsert = (entry: DocCollaboratorPresence) => {
      if (!docMap.has(entry.docId)) return;
      let actors = byDoc.get(entry.docId);
      if (!actors) {
        actors = new Map<string, DocCollaboratorPresence>();
        byDoc.set(entry.docId, actors);
      }
      const prev = actors.get(entry.actorId);
      if (!prev) {
        actors.set(entry.actorId, entry);
        return;
      }
      const incomingWins =
        SOURCE_PRIORITY[entry.source] > SOURCE_PRIORITY[prev.source] ||
        (SOURCE_PRIORITY[entry.source] === SOURCE_PRIORITY[prev.source] &&
          entry.updatedAt >= prev.updatedAt);

      // Prefer the newest explicit version read by this actor (so re-reading v2 clears an older v1 warning).
      const resolvedVersion =
        entry.citedVersion !== undefined && entry.updatedAt >= prev.updatedAt
          ? entry.citedVersion
          : prev.citedVersion ?? entry.citedVersion;

      actors.set(entry.actorId, {
        ...(incomingWins ? entry : prev),
        citedVersion: resolvedVersion,
      });
    };

    // 1. Live `@` references currently staged in Composer across rooms under this root project.
    for (const [roomId, refs] of Object.entries(composerRefsByRoom)) {
      if (!refs?.length) continue;
      const room = roomMap.get(roomId);
      if (!room) continue;
      const roomRoot = resolveRootWorkspace(workspaces, room.workspace_id);
      if (roomRoot && roomRoot.id !== rootWorkspaceId) continue;

      const userLabel = room.user_nickname?.trim() || t("message.me");
      for (const ref of refs) {
        const docId = parseDocRefId(ref);
        if (docId === null) continue;
        const doc = docMap.get(docId);
        if (!doc) continue;
        upsert({
          docId,
          actorId: "user:local",
          actorName: userLabel,
          actorKind: "user",
          color: resolveCollaboratorColor("user:local", "user"),
          source: "composer",
          roomId: room.id,
          roomName: room.name,
          citedVersion: parseRefVersion(ref) ?? doc.version,
          updatedAt: nowSecs,
        });
      }
    }

    // 2. Current active topic citations & live agent readers in the active room.
    const activeRoom = activeRoomId ? roomMap.get(activeRoomId) || null : null;
    const activeRoomRoot = activeRoom
      ? resolveRootWorkspace(workspaces, activeRoom.workspace_id)
      : null;

    if (activeRoom && (!activeRoomRoot || activeRoomRoot.id === rootWorkspaceId)) {
      const isDismissed = (docId: number, ts: number): boolean => {
        const dismissedAt = dismissedDocCitations[`${activeRoom.id}:${docId}`];
        return typeof dismissedAt === "number" && ts <= dismissedAt;
      };

      // Walk backwards from the latest message to find the continuous active doc discussion window:
      // - Anchor `activeDocIds` on the newest message that cites/fetches/`@`s any doc
      // - Continue walking back across earlier turns that discuss ANY doc in `activeDocIds`
      //   so multi-turn follow-ups (`[CITE_DOC: #1]` across 3+ turns) keep all collaborators & extend TTL
      // - Stop immediately at `relay_paused`/`session_reset`, at a turn citing a DIFFERENT doc set,
      //   or once > MAX_FOLLOWUP_TURNS_WITHOUT_RECITE non-citing user turns pass.
      const activeDocIds = new Set<number>();
      let startIdx = messages.length;
      let trailingSilentUserTurns = 0;
      let gapSilentUserTurns = 0;
      let latestWindowActivityAt = 0;

      for (let i = messages.length - 1; i >= 0; i -= 1) {
        const m = messages[i];
        if (m.created_at > latestWindowActivityAt) {
          latestWindowActivityAt = m.created_at;
        }
        if (m.sender_type === "system") {
          const code = typeof m.meta?.sys_code === "string" ? m.meta.sys_code : "";
          if (code === "relay_paused" || code === "session_reset") {
            break;
          }
          continue;
        }

        const msgDocs = collectMessageDocIds(m, docMap);
        if (msgDocs.length > 0) {
          if (activeDocIds.size === 0) {
            for (const id of msgDocs) activeDocIds.add(id);
            gapSilentUserTurns = 0;
            startIdx = i;
          } else {
            const overlaps = msgDocs.some((id) => activeDocIds.has(id));
            if (!overlaps) {
              // Earlier turn belongs to a different document topic -> stop boundary here.
              break;
            }
            for (const id of msgDocs) activeDocIds.add(id);
            gapSilentUserTurns = 0;
            startIdx = i;
          }
          continue;
        }

        if (m.sender_type === "user") {
          if (activeDocIds.size === 0) {
            trailingSilentUserTurns += 1;
            if (trailingSilentUserTurns > MAX_FOLLOWUP_TURNS_WITHOUT_RECITE) {
              break;
            }
            startIdx = i;
          } else {
            gapSilentUserTurns += 1;
            if (gapSilentUserTurns > MAX_FOLLOWUP_TURNS_WITHOUT_RECITE) {
              break;
            }
            startIdx = i;
          }
        } else if (activeDocIds.size > 0) {
          startIdx = i;
        }
      }

      const activeRoomLiveThinking = Object.values(liveTraces).some((bucket) =>
        Object.values(bucket || {}).some((e) => e.room_id === activeRoom.id)
      );
      const withinTtl =
        ttlMinutes === 0 ||
        activeRoomLiveThinking ||
        (latestWindowActivityAt > 0 && nowSecs - latestWindowActivityAt <= ttlMinutes * 60);

      if (activeDocIds.size > 0 && withinTtl && startIdx < messages.length) {
        // Track last actual version delivered to each `(actorId, docId)` across the room history
        // so an agent citing `[CITE_DOC: #1]` without re-reading v2 accurately retains its v1 version.
        const lastReadVersion = new Map<string, number>();
        const traceDocRefsAll = new Map<number, Array<{ docId: number; version?: number }>>();
        for (const m of messages) {
          if (m.sender_type === "user" && Array.isArray(m.meta?.references)) {
            const attached: Array<{ docId: number; version?: number }> = [];
            for (const ref of m.meta.references as MessageReference[]) {
              const docId = parseDocRefId(ref);
              if (docId === null || !docMap.has(docId)) continue;
              const ver = parseRefVersion(ref);
              attached.push({ docId, version: ver });
              if (ver) lastReadVersion.set(`user:local:${docId}`, ver);
            }
            if (attached.length) traceDocRefsAll.set(m.id, attached);
          } else if (m.sender_type === "agent") {
            const actorKey = `agent:${m.sender_id}`;
            if (Array.isArray(m.meta?.fetched_docs)) {
              for (const fd of m.meta.fetched_docs as Array<{ id?: number; version?: number }>) {
                if (typeof fd.id === "number" && typeof fd.version === "number" && fd.version > 0) {
                  lastReadVersion.set(`${actorKey}:${fd.id}`, fd.version);
                }
              }
            }
            const tid = typeof m.meta?.trace_id === "number" ? m.meta.trace_id : null;
            if (tid !== null && traceDocRefsAll.has(tid)) {
              for (const item of traceDocRefsAll.get(tid)!) {
                if (item.version) {
                  lastReadVersion.set(`${actorKey}:${item.docId}`, item.version);
                }
              }
            }
          }
        }

        const activeSlice = messages.slice(startIdx);
        const traceDocRefs = new Map<number, Array<{ docId: number; version?: number; ts: number }>>();

        for (const m of activeSlice) {
          if (m.sender_type === "user") {
            const refs = Array.isArray(m.meta?.references)
              ? (m.meta.references as MessageReference[])
              : [];
            const attached: Array<{ docId: number; version?: number; ts: number }> = [];
            for (const ref of refs) {
              const docId = parseDocRefId(ref);
              if (docId === null || !activeDocIds.has(docId)) continue;
              const ver = parseRefVersion(ref);
              attached.push({ docId, version: ver, ts: m.created_at });
              if (!isDismissed(docId, m.created_at)) {
                upsert({
                  docId,
                  actorId: "user:local",
                  actorName: m.sender_name || activeRoom.user_nickname || t("message.me"),
                  actorKind: "user",
                  color: resolveCollaboratorColor("user:local", "user"),
                  source: "chat_citation",
                  roomId: activeRoom.id,
                  roomName: activeRoom.name,
                  citedVersion: ver,
                  updatedAt: m.created_at,
                });
              }
            }
            if (attached.length > 0) {
              traceDocRefs.set(m.id, attached);
            }
          } else if (m.sender_type === "agent") {
            const actorId = `agent:${m.sender_id}`;
            const agent = agentMap.get(m.sender_id);
            const color = resolveCollaboratorColor(actorId, "agent", agent?.avatar_color);
            const emoji =
              typeof m.meta?.avatar_emoji === "string"
                ? m.meta.avatar_emoji
                : agent?.avatar_emoji;

            // 2a. Explicit `[READ_DOC: #id]` pulls (carries exact pulled version)
            const fetchedDocs = Array.isArray(m.meta?.fetched_docs)
              ? (m.meta.fetched_docs as Array<{ id?: number; version?: number }>)
              : [];
            for (const fd of fetchedDocs) {
              if (typeof fd.id !== "number" || !activeDocIds.has(fd.id)) continue;
              if (isDismissed(fd.id, m.created_at)) continue;
              const ver =
                typeof fd.version === "number" && fd.version > 0
                  ? fd.version
                  : lastReadVersion.get(`${actorId}:${fd.id}`);
              upsert({
                docId: fd.id,
                actorId,
                actorName: m.sender_name,
                actorKind: "agent",
                color,
                emoji,
                source: "chat_citation",
                roomId: activeRoom.id,
                roomName: activeRoom.name,
                citedVersion: ver,
                updatedAt: m.created_at,
              });
            }

            // 2b. Built-in `[CITE_DOC: #id]` self-citations on ongoing follow-up turns
            const citedDocs = Array.isArray(m.meta?.cited_docs)
              ? (m.meta.cited_docs as Array<{ id?: number }>)
              : [];
            for (const cd of citedDocs) {
              if (typeof cd.id !== "number" || !activeDocIds.has(cd.id)) continue;
              if (isDismissed(cd.id, m.created_at)) continue;
              const knownVer = lastReadVersion.get(`${actorId}:${cd.id}`);
              upsert({
                docId: cd.id,
                actorId,
                actorName: m.sender_name,
                actorKind: "agent",
                color,
                emoji,
                source: "chat_citation",
                roomId: activeRoom.id,
                roomName: activeRoom.name,
                citedVersion: knownVer,
                updatedAt: m.created_at,
              });
            }

            // 2c. Agent replied directly to a user message that attached `@doc`
            const traceId = typeof m.meta?.trace_id === "number" ? m.meta.trace_id : null;
            if (traceId !== null && traceDocRefs.has(traceId)) {
              for (const item of traceDocRefs.get(traceId)!) {
                if (isDismissed(item.docId, Math.max(item.ts, m.created_at))) continue;
                upsert({
                  docId: item.docId,
                  actorId,
                  actorName: m.sender_name,
                  actorKind: "agent",
                  color,
                  emoji,
                  source: "chat_citation",
                  roomId: activeRoom.id,
                  roomName: activeRoom.name,
                  citedVersion: item.version,
                  updatedAt: m.created_at,
                });
              }
            }
          }
        }

        // Live thinking agents currently processing a trace that attached `@doc`
        for (const [traceKeyStr, entries] of Object.entries(liveTraces)) {
          const traceId = Number(traceKeyStr);
          const attached = traceDocRefs.get(traceId);
          if (!attached?.length) continue;
          for (const entry of Object.values(entries || {})) {
            if (entry.room_id !== activeRoom.id) continue;
            const actorId = `agent:${entry.agent_id}`;
            const agent = agentMap.get(entry.agent_id);
            const color = resolveCollaboratorColor(
              actorId,
              "agent",
              entry.avatar_color || agent?.avatar_color
            );
            for (const item of attached) {
              upsert({
                docId: item.docId,
                actorId,
                actorName: entry.agent_name,
                actorKind: "agent",
                color,
                emoji: entry.avatar_emoji || agent?.avatar_emoji,
                source: "agent_reading",
                roomId: activeRoom.id,
                roomName: activeRoom.name,
                citedVersion: item.version,
                updatedAt: nowSecs,
              });
            }
          }
        }
      }
    }

    // 4. Future cloud multiplayer remote collaborator presences (WebSocket / CRDT awareness)
    for (const remote of remoteDocPresences) {
      if (!docMap.has(remote.docId)) continue;
      upsert({
        ...remote,
        color: resolveCollaboratorColor(remote.actorId, remote.actorKind, remote.color),
      });
    }

    const summaries = new Map<number, DocPresenceSummary>();
    for (const [docId, actorMap] of byDoc.entries()) {
      const doc = docMap.get(docId);
      if (!doc) continue;
      const collaborators = Array.from(actorMap.values()).sort(
        (a, b) =>
          SOURCE_PRIORITY[b.source] - SOURCE_PRIORITY[a.source] ||
          b.updatedAt - a.updatedAt
      );
      if (collaborators.length === 0) continue;

      let staleMinVersion: number | null = null;
      if (doc.node_type !== "folder") {
        for (const c of collaborators) {
          if (c.citedVersion && c.citedVersion < doc.version) {
            staleMinVersion =
              staleMinVersion === null
                ? c.citedVersion
                : Math.min(staleMinVersion, c.citedVersion);
          }
        }
      }

      const colors = collaborators.map((c) => c.color);
      const dismissRoomId = collaborators.find((c) => c.roomId)?.roomId;
      summaries.set(docId, {
        docId,
        collaborators,
        hasLiveComposing: collaborators.some((c) => c.source === "composer"),
        hasLiveReading: collaborators.some((c) => c.source === "agent_reading"),
        hasStaleCitation: staleMinVersion !== null,
        staleMinVersion,
        primaryColor: colors[0] || LOCAL_USER_COLOR,
        stripeBackground: buildStripeBackground(colors),
        dismissRoomId,
      });
    }

    return summaries;
  }, [
    rootWorkspaceId,
    rootDocs,
    workspaces,
    rooms,
    agents,
    activeRoomId,
    messages,
    liveTraces,
    composerRefsByRoom,
    dismissedDocCitations,
    remoteDocPresences,
    ttlMinutes,
    nowSecs,
    t,
  ]);
}
