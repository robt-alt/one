import type { AnyExtension } from "@tiptap/core";
import Placeholder from "@tiptap/extension-placeholder";
import TaskItem from "@tiptap/extension-task-item";
import TaskList from "@tiptap/extension-task-list";
import StarterKit from "@tiptap/starter-kit";
import { calloutBlockPlugin } from "./blocks/calloutBlock";
import { preservedTableBlockPlugin } from "./blocks/preservedMarkdownBlock";
import type { EditorBlockPlugin, MarkdownNodeSerializer } from "./types";

/**
 * Central Open-Closed registry of document blocks available in Project Space.
 *
 * Adding a new block type later (interactive Table, Mermaid diagram, Excalidraw
 * whiteboard, Callout card, Image uploader, etc.) only requires adding an entry
 * here — the "+ Insert" menu, TipTap extension loader, and Markdown serializer
 * pick it up automatically without modifying the editor shell.
 */
export const EDITOR_BLOCK_PLUGINS: EditorBlockPlugin[] = [
  {
    id: "heading1",
    group: "basic",
    glyph: "H1",
    labelKey: "projectSpace:editor.blocks.heading1",
    shortcut: "#",
    run: (editor) => editor.chain().focus().toggleHeading({ level: 1 }).run(),
    isActive: (editor) => editor.isActive("heading", { level: 1 }),
  },
  {
    id: "heading2",
    group: "basic",
    glyph: "H2",
    labelKey: "projectSpace:editor.blocks.heading2",
    shortcut: "##",
    run: (editor) => editor.chain().focus().toggleHeading({ level: 2 }).run(),
    isActive: (editor) => editor.isActive("heading", { level: 2 }),
  },
  {
    id: "heading3",
    group: "basic",
    glyph: "H3",
    labelKey: "projectSpace:editor.blocks.heading3",
    shortcut: "###",
    run: (editor) => editor.chain().focus().toggleHeading({ level: 3 }).run(),
    isActive: (editor) => editor.isActive("heading", { level: 3 }),
  },
  {
    id: "bulletList",
    group: "list",
    glyph: "•",
    labelKey: "projectSpace:editor.blocks.bulletList",
    shortcut: "-",
    run: (editor) => editor.chain().focus().toggleBulletList().run(),
    isActive: (editor) => editor.isActive("bulletList"),
  },
  {
    id: "orderedList",
    group: "list",
    glyph: "1.",
    labelKey: "projectSpace:editor.blocks.orderedList",
    shortcut: "1.",
    run: (editor) => editor.chain().focus().toggleOrderedList().run(),
    isActive: (editor) => editor.isActive("orderedList"),
  },
  {
    id: "taskList",
    group: "list",
    glyph: "☑",
    labelKey: "projectSpace:editor.blocks.taskList",
    shortcut: "[ ]",
    extensions: [TaskList, TaskItem.configure({ nested: true })],
    run: (editor) => editor.chain().focus().toggleTaskList().run(),
    isActive: (editor) => editor.isActive("taskList"),
  },
  calloutBlockPlugin,
  {
    id: "blockquote",
    group: "advanced",
    glyph: "❝",
    labelKey: "projectSpace:editor.blocks.blockquote",
    shortcut: ">",
    run: (editor) => editor.chain().focus().toggleBlockquote().run(),
    isActive: (editor) => editor.isActive("blockquote"),
  },
  {
    id: "codeBlock",
    group: "advanced",
    glyph: "{ }",
    labelKey: "projectSpace:editor.blocks.codeBlock",
    shortcut: "```",
    run: (editor) => editor.chain().focus().toggleCodeBlock().run(),
    isActive: (editor) => editor.isActive("codeBlock"),
  },
  {
    id: "divider",
    group: "advanced",
    glyph: "—",
    labelKey: "projectSpace:editor.blocks.divider",
    shortcut: "---",
    run: (editor) => editor.chain().focus().setHorizontalRule().run(),
  },
  preservedTableBlockPlugin,
];

/** Assemble TipTap extensions from StarterKit + Placeholder + all registered block plugins. */
export function buildEditorExtensions(placeholderText: string): AnyExtension[] {
  const seenNames = new Set<string>();
  const extraExtensions: AnyExtension[] = [];

  for (const plugin of EDITOR_BLOCK_PLUGINS) {
    for (const ext of plugin.extensions ?? []) {
      const name = (ext as { name?: string }).name;
      if (name && seenNames.has(name)) continue;
      if (name) seenNames.add(name);
      extraExtensions.push(ext);
    }
  }

  return [
    StarterKit.configure({
      heading: { levels: [1, 2, 3, 4] },
      link: {
        openOnClick: false,
        autolink: true,
      },
      underline: false,
    }),
    Placeholder.configure({
      placeholder: placeholderText,
    }),
    ...extraExtensions,
  ];
}

/** Collect custom Markdown serializers contributed by registered block plugins. */
export function buildBlockSerializerMap(): Record<string, MarkdownNodeSerializer> {
  const map: Record<string, MarkdownNodeSerializer> = {};
  for (const plugin of EDITOR_BLOCK_PLUGINS) {
    if (plugin.nodeName && plugin.serializeMarkdown) {
      map[plugin.nodeName] = plugin.serializeMarkdown;
    }
  }
  return map;
}
