import type { SavedTaskDraft, TaskOrderMeta } from "@/features/work/taskProjection";
import type {
  AgentShareConfig,
  AgentSquad,
  BorrowedAgentLease,
  ExecutionStep,
  ExternalNotifChannel,
  HumanMember,
  HumanTeam,
  Message,
  NavTab,
} from "@/shared/types/domain";
import type { AppState } from "@/app/store/types";

const COLLAPSED_WS_KEY = "agent_chat_collapsed_ws";
const DISMISSED_DOC_CITE_KEY = "agent_chat_dismissed_doc_cites";
const LAST_ACTIVE_ROOM_KEY = "agent_chat_last_active_room";
const PINNED_FLYOUT_TABS_KEY = "one_pinned_flyout_tabs_v2";
const TASK_DRAFTS_KEY = "one_task_drafts_v1";
const TASK_ORDER_METAS_KEY = "one_task_order_metas_v1";
const TEAM_SQUADS_KEY = "one_team_squads_v1";
const TEAM_SHARE_CONFIGS_KEY = "one_team_share_configs_v1";
const TEAM_BORROW_LEASES_KEY = "one_team_borrow_leases_v1";
const TEAM_HUMAN_TEAMS_KEY = "one_team_human_teams_v1";
const TEAM_HUMAN_MEMBERS_KEY = "one_team_human_members_v1";
const TEAM_NOTIF_CHANNELS_KEY = "one_team_notif_channels_v1";
const DEFAULT_PINNED_FLYOUT_TABS: NavTab[] = [];
const VALID_FLYOUT_TABS = new Set<NavTab>([
  "work",
  "projectSpace",
  "contacts",
  "messages",
  "apps",
  "settings",
]);

const MAX_CACHED_ROOMS = 12;
const MAX_CACHED_MESSAGES_PER_ROOM = 200;
const roomMessagesCache = new Map<string, Message[]>();
const seenCreatedMessageIds = new Set<number>();

export function loadLastActiveRoomId(): string | null {
  try {
    const raw = localStorage.getItem(LAST_ACTIVE_ROOM_KEY)?.trim() || "";
    return raw || null;
  } catch {
    return null;
  }
}

export function saveLastActiveRoomId(roomId: string | null): void {
  try {
    if (roomId && roomId.trim()) {
      localStorage.setItem(LAST_ACTIVE_ROOM_KEY, roomId.trim());
    } else {
      localStorage.removeItem(LAST_ACTIVE_ROOM_KEY);
    }
  } catch {
    // ignore storage errors
  }
}

export function loadDismissedDocCitations(): Record<string, number> {
  try {
    const raw = localStorage.getItem(DISMISSED_DOC_CITE_KEY);
    const parsed = raw ? JSON.parse(raw) : {};
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      const clean: Record<string, number> = {};
      for (const [k, v] of Object.entries(parsed)) {
        if (typeof v === "number" && Number.isFinite(v)) {
          clean[k] = v;
        }
      }
      return clean;
    }
  } catch {
    // ignore storage errors
  }
  return {};
}

export function saveDismissedDocCitations(map: Record<string, number>): void {
  try {
    // Keep only recent 200 dismissal timestamps so localStorage never grows unbounded.
    const entries = Object.entries(map)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 200);
    localStorage.setItem(DISMISSED_DOC_CITE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // ignore storage errors
  }
}

export function loadCollapsedWorkspaces(): string[] {
  try {
    const raw = localStorage.getItem(COLLAPSED_WS_KEY);
    const parsed = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed.filter((x) => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function saveCollapsedWorkspaces(ids: string[]): void {
  try {
    localStorage.setItem(COLLAPSED_WS_KEY, JSON.stringify(ids));
  } catch {
    // ignore
  }
}

export function loadPinnedFlyoutTabs(): NavTab[] {
  try {
    const raw = localStorage.getItem(PINNED_FLYOUT_TABS_KEY);
    if (!raw) return [...DEFAULT_PINNED_FLYOUT_TABS];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [...DEFAULT_PINNED_FLYOUT_TABS];
    return parsed.filter((x): x is NavTab => typeof x === "string" && VALID_FLYOUT_TABS.has(x as NavTab));
  } catch {
    return [...DEFAULT_PINNED_FLYOUT_TABS];
  }
}

export function savePinnedFlyoutTabs(tabs: NavTab[]): void {
  try {
    localStorage.setItem(PINNED_FLYOUT_TABS_KEY, JSON.stringify(tabs));
  } catch {
    // ignore
  }
}

export function loadTaskDrafts(): SavedTaskDraft[] {
  try {
    const raw = localStorage.getItem(TASK_DRAFTS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is SavedTaskDraft =>
        Boolean(item) &&
        typeof item === "object" &&
        typeof item.id === "string" &&
        Boolean(item.draft) &&
        Array.isArray(item.draft.stages)
    );
  } catch {
    return [];
  }
}

export function saveTaskDrafts(drafts: SavedTaskDraft[]): void {
  try {
    localStorage.setItem(TASK_DRAFTS_KEY, JSON.stringify(drafts.slice(0, 100)));
  } catch {
    // ignore
  }
}

export function loadTaskOrderMetas(): Record<string, TaskOrderMeta> {
  try {
    const raw = localStorage.getItem(TASK_ORDER_METAS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, TaskOrderMeta>)
      : {};
  } catch {
    return {};
  }
}

export function saveTaskOrderMetas(map: Record<string, TaskOrderMeta>): void {
  try {
    localStorage.setItem(TASK_ORDER_METAS_KEY, JSON.stringify(map));
  } catch {
    // ignore
  }
}

function loadJsonArray<T>(key: string): T[] {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? (parsed as T[]) : [];
  } catch {
    return [];
  }
}

function saveJson(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // ignore
  }
}

export function loadAgentSquads(): AgentSquad[] {
  return loadJsonArray<AgentSquad>(TEAM_SQUADS_KEY);
}
export function saveAgentSquads(items: AgentSquad[]): void {
  saveJson(TEAM_SQUADS_KEY, items);
}

export function loadAgentShareConfigs(): Record<string, AgentShareConfig> {
  try {
    const raw = localStorage.getItem(TEAM_SHARE_CONFIGS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, AgentShareConfig>)
      : {};
  } catch {
    return {};
  }
}
export function saveAgentShareConfigs(map: Record<string, AgentShareConfig>): void {
  saveJson(TEAM_SHARE_CONFIGS_KEY, map);
}

export function loadBorrowedLeases(): BorrowedAgentLease[] {
  return loadJsonArray<BorrowedAgentLease>(TEAM_BORROW_LEASES_KEY);
}
export function saveBorrowedLeases(items: BorrowedAgentLease[]): void {
  saveJson(TEAM_BORROW_LEASES_KEY, items);
}

export function loadHumanTeams(): HumanTeam[] {
  return loadJsonArray<HumanTeam>(TEAM_HUMAN_TEAMS_KEY);
}
export function saveHumanTeams(items: HumanTeam[]): void {
  saveJson(TEAM_HUMAN_TEAMS_KEY, items);
}

export function loadHumanMembers(): HumanMember[] {
  return loadJsonArray<HumanMember>(TEAM_HUMAN_MEMBERS_KEY);
}
export function saveHumanMembers(items: HumanMember[]): void {
  saveJson(TEAM_HUMAN_MEMBERS_KEY, items);
}

export function loadExternalNotifChannels(): ExternalNotifChannel[] {
  return loadJsonArray<ExternalNotifChannel>(TEAM_NOTIF_CHANNELS_KEY);
}
export function saveExternalNotifChannels(items: ExternalNotifChannel[]): void {
  saveJson(TEAM_NOTIF_CHANNELS_KEY, items);
}

export function getCachedRoomMessages(roomId: string): Message[] | null {
  const existing = roomMessagesCache.get(roomId);
  if (!existing) return null;
  // Refresh LRU recency
  roomMessagesCache.delete(roomId);
  roomMessagesCache.set(roomId, existing);
  return existing;
}

export function setCachedRoomMessages(roomId: string, msgs: Message[]): void {
  roomMessagesCache.delete(roomId);
  roomMessagesCache.set(roomId, msgs);
  while (roomMessagesCache.size > MAX_CACHED_ROOMS) {
    const oldest = roomMessagesCache.keys().next().value;
    if (!oldest) break;
    roomMessagesCache.delete(oldest);
  }
}

export function appendCachedRoomMessage(roomId: string, msg: Message): void {
  const existing = roomMessagesCache.get(roomId);
  if (!existing) return;
  if (existing.some((m) => m.id === msg.id)) return;
  const next = [...existing, msg];
  setCachedRoomMessages(
    roomId,
    next.length > MAX_CACHED_MESSAGES_PER_ROOM
      ? next.slice(next.length - MAX_CACHED_MESSAGES_PER_ROOM)
      : next
  );
}

export function updateCachedRoomMessage(roomId: string, msg: Message): void {
  const existing = roomMessagesCache.get(roomId);
  if (!existing) return;
  let changed = false;
  const next = existing.map((m) => {
    if (m.id === msg.id) {
      changed = true;
      return msg;
    }
    return m;
  });
  if (changed) {
    setCachedRoomMessages(roomId, next);
  }
}

export function pruneRoomMessagesCache(validRoomIds: Set<string>): void {
  for (const key of Array.from(roomMessagesCache.keys())) {
    if (!validRoomIds.has(key)) {
      roomMessagesCache.delete(key);
    }
  }
}

export function isSameMessageList(a: Message[], b: Message[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  if (a.length === 0) return true;
  for (let i = 0; i < a.length; i += 1) {
    const ma = a[i];
    const mb = b[i];
    if (
      ma.id !== mb.id ||
      ma.content !== mb.content ||
      ma.created_at !== mb.created_at ||
      Boolean(ma.meta?.is_error) !== Boolean(mb.meta?.is_error)
    ) {
      return false;
    }
    if (ma.meta?.is_huddle_card || mb.meta?.is_huddle_card) {
      if (
        ma.meta?.huddle_status !== mb.meta?.huddle_status ||
        ma.meta?.huddle_round !== mb.meta?.huddle_round ||
        ma.meta?.huddle_summary !== mb.meta?.huddle_summary
      ) {
        return false;
      }
    }
  }
  return true;
}

export function markMessageEventSeen(msgId: number): boolean {
  if (seenCreatedMessageIds.has(msgId)) {
    return false;
  }
  seenCreatedMessageIds.add(msgId);
  if (seenCreatedMessageIds.size > 500) {
    const oldest = seenCreatedMessageIds.values().next().value;
    if (oldest !== undefined) {
      seenCreatedMessageIds.delete(oldest);
    }
  }
  return true;
}

export function upsertExecutionStep(
  prev: ExecutionStep[] | undefined,
  incoming: ExecutionStep | null | undefined,
  maxSteps = 120
): ExecutionStep[] {
  const base = prev ? [...prev] : [];
  if (!incoming || !incoming.id) return base;
  const idx = base.findIndex((s) => s.id === incoming.id);
  if (idx >= 0) {
    const cur = base[idx];
    base[idx] = {
      ...cur,
      status: incoming.status,
      kind: incoming.kind !== "tool" || cur.kind === "tool" ? incoming.kind : cur.kind,
      title: incoming.title?.trim() ? incoming.title : cur.title,
      file_path: incoming.file_path?.trim() ? incoming.file_path : cur.file_path,
      line_range: incoming.line_range?.trim() ? incoming.line_range : cur.line_range,
      added_lines: incoming.added_lines ?? cur.added_lines,
      removed_lines: incoming.removed_lines ?? cur.removed_lines,
      exit_code: incoming.exit_code ?? cur.exit_code,
      command: incoming.command?.trim() ? incoming.command : cur.command,
      detail: incoming.detail?.trim() ? incoming.detail : cur.detail,
      started_at_ms: cur.started_at_ms || incoming.started_at_ms,
      finished_at_ms: incoming.finished_at_ms ?? cur.finished_at_ms,
    };
    return base;
  }
  base.push(incoming);
  return base.length > maxSteps ? base.slice(-maxSteps) : base;
}

export function isViewingRoom(state: AppState, roomId: string): boolean {
  return (
    Boolean(roomId) &&
    state.tab === "messages" &&
    state.activeRoomId === roomId &&
    typeof document !== "undefined" &&
    !document.hidden
  );
}
