import i18n from "@/i18n";
import { loadUserProfile } from "@/shared/utils/userProfile";

/** Format Unix epoch seconds cleanly using the active locale's Intl formatter. */
export function formatTimestamp(epochSeconds: number | undefined | null): string {
  if (!epochSeconds || epochSeconds <= 0) return "";
  const d = new Date(epochSeconds * 1000);
  const now = new Date();
  const locale = i18n.language || "zh-CN";

  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  if (sameDay) {
    return new Intl.DateTimeFormat(locale, {
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }).format(d);
  }
  const sameYear = d.getFullYear() === now.getFullYear();
  if (sameYear) {
    return new Intl.DateTimeFormat(locale, {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }).format(d);
  }
  return new Intl.DateTimeFormat(locale, {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(d);
}

/** Format Unix epoch seconds as full YYYY-MM-DD HH:mm:ss using Intl.DateTimeFormat parts. */
export function formatFullDateTime(epochSeconds: number | undefined | null): string {
  if (!epochSeconds || epochSeconds <= 0) return "";
  const d = new Date(epochSeconds * 1000);
  const locale = i18n.language || "zh-CN";
  const parts = new Intl.DateTimeFormat(locale, {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  }).formatToParts(d);

  const pick = (type: Intl.DateTimeFormatPartTypes) =>
    parts.find((p) => p.type === type)?.value || "00";
  const hour = pick("hour") === "24" ? "00" : pick("hour");
  return `${pick("year")}-${pick("month")}-${pick("day")} ${hour}:${pick("minute")}:${pick("second")}`;
}

/** Resolve the current user's display nickname from the preferred room, any configured room, or fallback. */
export function resolveSelfNickname(
  rooms: Array<{ id: string; user_nickname?: string }>,
  preferredRoomId: string | null | undefined,
  fallbackMe: string
): string {
  if (preferredRoomId) {
    const exact = rooms.find((r) => r.id === preferredRoomId)?.user_nickname?.trim();
    if (exact) return exact;
  }
  const anyNick = rooms.find((r) => Boolean(r.user_nickname?.trim()))?.user_nickname?.trim();
  const profileNick = loadUserProfile().defaultNickname.trim();
  return anyNick || profileNick || fallbackMe;
}

/**
 * Format document contributors ("沉淀人"): always includes the current user
 * alongside any contributing Agent(s), deduplicated cleanly.
 */
export function formatDocContributors(
  rawAuthorName: string | null | undefined,
  currentUserName: string | null | undefined,
  fallbackSelfLabel = "我"
): string {
  const selfName = (currentUserName || "").trim() || fallbackSelfLabel;
  const list: string[] = [selfName];
  const seen = new Set<string>([selfName.toLowerCase()]);

  const extras = (rawAuthorName || "")
    .split(/[、,，·]/g)
    .map((s) => s.trim())
    .filter(Boolean);

  for (const name of extras) {
    const key = name.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      list.push(name);
    }
  }

  const locale = (i18n.language || "zh-CN").toLowerCase();
  return list.join(locale.startsWith("zh") ? "、" : ", ");
}

export function formatFileSize(bytes?: number): string {
  const n = Number(bytes || 0);
  if (!n) return "";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatUnreadBadge(count: number): string {
  if (count <= 0) return "";
  return count > 99 ? "99+" : String(count);
}

/** Format an elapsed millisecond duration as `MM:SS`. */
export function formatElapsedClock(ms: number): string {
  const totalSecs = Math.max(0, Math.floor(ms / 1000));
  const mins = Math.floor(totalSecs / 60);
  const secs = totalSecs % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

/** Compute whole elapsed seconds from a start timestamp (`Date.now()`). */
export function computeElapsedSeconds(
  startedAt: number | undefined,
  nowMs: number
): number | null {
  if (!startedAt || startedAt <= 0) return null;
  return Math.max(0, Math.floor((nowMs - startedAt) / 1000));
}

/** Derive a concise title from a Markdown body's first heading (H1–H3) or leading text. */
export function extractMarkdownTitle(
  content: string,
  fallback?: string,
  maxLen = 48
): string {
  const headingMatch = content.match(/^\s*#{1,3}\s+(.+?)\s*$/m);
  return (headingMatch?.[1] || fallback || content.replace(/\s+/g, " "))
    .trim()
    .slice(0, maxLen);
}

export function fileBadgeInfo(name: string, mime?: string): { label: string; bg: string; color: string } {
  const ext = (name.split(".").pop() || "").toLowerCase();
  if (ext === "pdf" || (mime || "").includes("pdf")) {
    return { label: "PDF", bg: "#feeceb", color: "#d83931" };
  }
  if (["zip", "rar", "7z", "tar", "gz"].includes(ext)) {
    return { label: ext.toUpperCase(), bg: "#fff5e5", color: "#b76e00" };
  }
  if (["xls", "xlsx", "csv"].includes(ext)) {
    return { label: ext.toUpperCase(), bg: "#e8f8ef", color: "#0f9d58" };
  }
  if (["rs", "py", "js", "ts", "tsx", "jsx", "cs", "json", "yaml", "yml", "toml", "sh"].includes(ext)) {
    return { label: ext.toUpperCase().slice(0, 4), bg: "#eef2ff", color: "#4f46e5" };
  }
  if (["doc", "docx", "md", "txt"].includes(ext)) {
    return { label: ext.toUpperCase(), bg: "#e8f1ff", color: "#1456f0" };
  }
  return { label: (ext || "FILE").toUpperCase().slice(0, 4), bg: "#f2f3f5", color: "#646a73" };
}
