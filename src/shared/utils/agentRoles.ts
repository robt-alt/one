import type { TFunction } from "i18next";
import type { SelectOption } from "@/shared/ui/Select";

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
  const key = normalizeAgentRoleKey(raw);
  return t(`common:roles.${key}.label`, { defaultValue: raw || key });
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
