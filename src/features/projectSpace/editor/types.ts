import type { AnyExtension, Editor, JSONContent } from "@tiptap/core";

export type BlockInsertGroup = "basic" | "list" | "advanced";

export interface MarkdownSerializeContext {
  serializeChildren: (nodes: JSONContent[] | undefined, indent?: string) => string;
  serializeInline: (nodes: JSONContent[] | undefined) => string;
}

export type MarkdownNodeSerializer = (
  node: JSONContent,
  ctx: MarkdownSerializeContext,
  indent: string
) => string;

/**
 * Open-Closed extension contract for Project Space document blocks.
 * Adding future rich blocks (Tables, Mermaid diagrams, Excalidraw canvases,
 * Callouts, Images) only requires creating a new plugin implementing this
 * interface and registering it in `blockRegistry.ts`.
 */
export interface EditorBlockPlugin {
  /** Unique stable block identifier (also matches TipTap node name for custom blocks). */
  id: string;
  /** Menu grouping inside the toolbar "+ Insert" popover (and future "/" slash menu). */
  group: BlockInsertGroup;
  /** Short glyph or text badge shown in menus/toolbars. */
  glyph: string;
  /** i18n key under `projectSpace:editor.blocks.<id>` */
  labelKey: string;
  /** Optional i18n description key shown in the "+ Insert" popover. */
  descKey?: string;
  /** Optional keyboard hint shown in the "+ Insert" popover (e.g. "```"). */
  shortcut?: string;
  /** Optional TipTap extensions contributed by this plugin (deduplicated by name). */
  extensions?: AnyExtension[];
  /** TipTap node type name when this plugin owns a custom Markdown serializer. */
  nodeName?: string;
  /** Optional AST-to-Markdown serializer for custom block nodes. */
  serializeMarkdown?: MarkdownNodeSerializer;
  /** Command executed when the user picks this block from "+ Insert" or toolbar. */
  run: (editor: Editor) => void;
  /** Active state check for toolbar highlighting. */
  isActive?: (editor: Editor) => boolean;
}

export interface DocOutlineHeading {
  /** 0-based ordinal index among headings in the document (matches DOM order). */
  index: number;
  level: 1 | 2 | 3;
  text: string;
  /** Optional ProseMirror document position when extracted from a live TipTap editor. */
  pos?: number;
}
