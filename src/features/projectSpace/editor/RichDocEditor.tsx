import { useEffect, useMemo, useRef } from "react";
import type React from "react";
import type { Editor } from "@tiptap/core";
import { EditorContent, useEditor } from "@tiptap/react";
import { buildBlockSerializerMap, buildEditorExtensions } from "./blockRegistry";
import { extractOutlineFromEditorJson } from "./docOutline";
import { editorJsonToMarkdown, markdownToEditorHtml } from "./markdownCodec";
import type { DocOutlineHeading } from "./types";

interface RichDocEditorProps {
  docKey: string;
  markdown: string;
  placeholder: string;
  onChangeMarkdown: (nextMarkdown: string) => void;
  onOutlineChange?: (headings: DocOutlineHeading[]) => void;
  onEditorReady?: (editor: Editor | null) => void;
}

/**
 * TipTap-backed WYSIWYG Markdown editor canvas.
 * Loads standard GFM Markdown via `markdownToEditorHtml`, edits visually with
 * registered block extensions, and emits clean GFM Markdown via AST serialization.
 */
export const RichDocEditor: React.FC<RichDocEditorProps> = ({
  docKey,
  markdown,
  placeholder,
  onChangeMarkdown,
  onOutlineChange,
  onEditorReady,
}) => {
  const serializers = useMemo(() => buildBlockSerializerMap(), []);
  const extensions = useMemo(() => buildEditorExtensions(placeholder), [placeholder]);

  const onChangeRef = useRef(onChangeMarkdown);
  const onOutlineRef = useRef(onOutlineChange);
  const lastEmittedMdRef = useRef(markdown);
  const lastDocKeyRef = useRef(docKey);

  onChangeRef.current = onChangeMarkdown;
  onOutlineRef.current = onOutlineChange;

  const editor = useEditor(
    {
      extensions,
      content: markdownToEditorHtml(markdown),
      editorProps: {
        attributes: {
          class: "pdoc-prosemirror",
        },
      },
      onCreate: ({ editor: ed }) => {
        onOutlineRef.current?.(extractOutlineFromEditorJson(ed.getJSON()));
      },
      onUpdate: ({ editor: ed }) => {
        const json = ed.getJSON();
        const nextMd = editorJsonToMarkdown(json, serializers);
        lastEmittedMdRef.current = nextMd;
        onChangeRef.current(nextMd);
        onOutlineRef.current?.(extractOutlineFromEditorJson(json));
      },
    },
    [docKey]
  );

  useEffect(() => {
    onEditorReady?.(editor);
    return () => onEditorReady?.(null);
  }, [editor, onEditorReady]);

  // Sync external Markdown changes (e.g. toggling back from raw MD source mode).
  useEffect(() => {
    if (!editor) return;
    if (docKey !== lastDocKeyRef.current) {
      lastDocKeyRef.current = docKey;
      lastEmittedMdRef.current = markdown;
      return;
    }
    if (markdown !== lastEmittedMdRef.current) {
      lastEmittedMdRef.current = markdown;
      editor.commands.setContent(markdownToEditorHtml(markdown), { emitUpdate: false });
      onOutlineRef.current?.(extractOutlineFromEditorJson(editor.getJSON()));
    }
  }, [editor, docKey, markdown]);

  return <EditorContent editor={editor} className="pdoc-wysiwyg-host" />;
};
