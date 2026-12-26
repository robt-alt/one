import type { TFunction } from "i18next";
import type { SelectOption } from "@/shared/ui/Select";

export const MAX_MEMBERS_PER_ROLE = 4;

export const AGENT_ROLE_KEYS = [
  "planning",
  "execution",
  "review",
  "research",
  "creative",
  "coordination",
  "companion",
  "general",
] as const;

export type AgentRoleKey = (typeof AGENT_ROLE_KEYS)[number];

const ROLE_KEY_SET = new Set<string>(AGENT_ROLE_KEYS);

export function normalizeAgentRoleKey(raw?: string | null): AgentRoleKey {
  const clean = (raw || "").trim().toLowerCase();
  if (ROLE_KEY_SET.has(clean)) {
    return clean as AgentRoleKey;
  }
  return "general";
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyTFunction = TFunction<any, any>;

export function getAgentRoleLabel(raw: string | null | undefined, t: AnyTFunction): string {
  const clean = (raw || "").trim().toLowerCase();
  if (clean === "cross_role") {
    return t("chat:huddle.crossRoleLabel", { defaultValue: "跨角色" });
  }
  const key = normalizeAgentRoleKey(raw);
  return t(`common:roles.${key}.label`, { defaultValue: raw || key });
}

export function getAgentRoleShortLabel(raw: string | null | undefined, t: AnyTFunction): string {
  const clean = (raw || "").trim().toLowerCase();
  if (clean === "cross_role") {
    return t("chat:huddle.crossRoleShortLabel", { defaultValue: "跨角色" });
  }
  const key = normalizeAgentRoleKey(raw);
  return t(`common:roles.${key}.shortLabel`, {
    defaultValue: getAgentRoleLabel(key, t),
  });
}

export function getAgentRoleOptions(t: AnyTFunction): SelectOption[] {
  return AGENT_ROLE_KEYS.map((key) => ({
    value: key,
    label: t(`common:roles.${key}.label`),
    description: t(`common:roles.${key}.desc`),
  }));
}

export function getAgentRoleDefaultPrompt(
  raw: string | null | undefined,
  t: AnyTFunction
): string {
  const key = normalizeAgentRoleKey(raw);
  return t(`common:roles.${key}.defaultPrompt`, { defaultValue: "" }).trim();
}

export function isBuiltInRolePrompt(text: string, t: AnyTFunction): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  return AGENT_ROLE_KEYS.some(
    (key) => t(`common:roles.${key}.defaultPrompt`, { defaultValue: "" }).trim() === trimmed
  );
}

/**
 * Append candidate agent IDs into `selectedIds` while respecting `MAX_MEMBERS_PER_ROLE`
 * per normalized role (used by both CreateGroupModal & AddMembersModal).
 */
export function selectIdsWithinRoleCap(
  selectedIds: string[],
  candidateIds: string[],
  agentById: ReadonlyMap<string, { id: string; title?: string | null }>,
  baseRoleCounts: ReadonlyMap<string, number>,
  options?: { enforceCap?: boolean; exemptAgentId?: string | null; maxPerRole?: number }
): string[] {
  const enforceCap = options?.enforceCap ?? true;
  const exemptId = options?.exemptAgentId || "";
  const maxPerRole = options?.maxPerRole ?? MAX_MEMBERS_PER_ROLE;
  const next = [...selectedIds];
  const nextSet = new Set(selectedIds);
  const counts = new Map(baseRoleCounts);
  for (const id of candidateIds) {
    if (nextSet.has(id)) continue;
    const ag = agentById.get(id);
    if (!ag) continue;
    if (enforceCap && (!exemptId || ag.id !== exemptId)) {
      const rk = normalizeAgentRoleKey(ag.title);
      const cur = counts.get(rk) || 0;
      if (cur >= maxPerRole) continue;
      counts.set(rk, cur + 1);
    }
    next.push(id);
    nextSet.add(id);
  }
  return next;
}
