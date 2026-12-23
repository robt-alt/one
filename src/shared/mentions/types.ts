import type { TFunction } from "i18next";
import type {
  MessageReference,
  ProjectDoc,
  Room,
  Skill,
  Workspace,
} from "@/shared/types/domain";

export type MentionIconKind = "member" | "all" | "doc" | "folder" | "skill" | "generic";

export interface MentionBadge {
  iconKind: MentionIconKind;
  emoji?: string;
  color?: string;
  tagText?: string;
  docCategory?: string;
}

export interface MentionItem {
  key: string;
  sourceId: string;
  kind: string;
  label: string;
  subtitle: string;
  badge: MentionBadge;
  /** Text inserted into composer replacing `@query`. Empty string cleanly strips `@query`. */
  insertText: string;
  /** Structured reference attached to the outgoing message for backend `ReferenceResolverRegistry`. */
  reference?: MessageReference;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type MentionTFunction = TFunction<any, any>;

export interface MentionContext {
  room: Room;
  workspaces: Workspace[];
  projectDocs: ProjectDoc[];
  skills: Skill[];
  t: MentionTFunction;
}

export interface ReferenceAppearance {
  iconKind: MentionIconKind;
  toneClass: string;
  tagLabel: string;
}

export interface ReferenceOpenActions {
  openProjectSpaceDrawer: (docId?: number | null) => void;
  openVaultSkills: () => void;
}

/**
 * Frontend `@` Mention / Reference plugin interface (Open-Closed Principle).
 *
 * To add a new `@` target type (e.g. MCP tool, local file, memory):
 * 1. Implement `MentionSource` in a standalone file under `src/shared/mentions/sources/`.
 * 2. Register one entry in `src/shared/mentions/registry.ts`.
 * `Composer`, `MentionMenu`, `ReferenceChipBar`, and `MessageList` need zero changes.
 */
export interface MentionSource {
  id: string;
  labelKey: string;
  ownedKinds: string[];
  isAvailable: (ctx: MentionContext) => boolean;
  search: (query: string, ctx: MentionContext) => MentionItem[];
  describeReference?: (ref: MessageReference, t: MentionTFunction) => ReferenceAppearance;
  onOpenReference?: (ref: MessageReference, actions: ReferenceOpenActions) => void;
}
