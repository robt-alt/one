import { FEATURE_FLAGS } from "@/shared/config/features";
import { memberMentionSource } from "@/shared/mentions/sources/memberSource";
import { projectDocMentionSource } from "@/shared/mentions/sources/projectDocSource";
import { skillMentionSource } from "@/shared/mentions/sources/skillSource";
import type {
  MentionContext,
  MentionItem,
  MentionSource,
  MentionTFunction,
  ReferenceAppearance,
  ReferenceOpenActions,
} from "@/shared/mentions/types";
import type { MessageReference } from "@/shared/types/domain";

/**
 * Single registration point for all `@` mention & reference sources.
 * Adding future capabilities (e.g. MCP tools, local files, memories) only requires
 * registering one new `MentionSource` entry here — zero changes to `Composer` or `MessageList`.
 */
export const MENTION_SOURCES: readonly MentionSource[] = [
  memberMentionSource,
  projectDocMentionSource,
  skillMentionSource,
];

export interface MentionSourceGroup {
  source: MentionSource;
  items: MentionItem[];
}

export function getAvailableMentionSources(ctx: MentionContext): MentionSource[] {
  return MENTION_SOURCES.filter((src) => {
    if (!FEATURE_FLAGS.VAULT_ENABLED && src.id === "skills") return false;
    return src.isAvailable(ctx);
  });
}

export function queryMentionGroups(
  query: string,
  ctx: MentionContext,
  sourceFilter: string = "all"
): MentionSourceGroup[] {
  const available = getAvailableMentionSources(ctx);
  const groups: MentionSourceGroup[] = [];
  for (const source of available) {
    if (sourceFilter !== "all" && source.id !== sourceFilter) continue;
    const items = source.search(query, ctx);
    if (items.length > 0) {
      groups.push({ source, items });
    }
  }
  return groups;
}

export function findMentionSourceByKind(kind: string): MentionSource | undefined {
  const norm = kind.trim().toLowerCase();
  return MENTION_SOURCES.find((s) => s.ownedKinds.includes(norm));
}

export function describeMessageReference(
  ref: MessageReference,
  t: MentionTFunction
): ReferenceAppearance {
  const source = findMentionSourceByKind(ref.kind);
  if (source?.describeReference) {
    return source.describeReference(ref, t);
  }
  return {
    iconKind: "generic",
    toneClass: "tone-generic",
    tagLabel: ref.kind,
  };
}

export function openMessageReference(
  ref: MessageReference,
  actions: ReferenceOpenActions
): void {
  const source = findMentionSourceByKind(ref.kind);
  source?.onOpenReference?.(ref, actions);
}
