import { useState } from "react";
import { mergeAttributes, Node } from "@tiptap/core";
import { NodeViewWrapper, ReactNodeViewRenderer } from "@tiptap/react";
import type { NodeViewProps } from "@tiptap/react";
import { useTranslation } from "react-i18next";
import { MarkdownView } from "@/shared/ui/MarkdownView";
import type { EditorBlockPlugin } from "../types";

const DEFAULT_TABLE_TEMPLATE =
  "| 列 1 | 列 2 | 列 3 |\n| --- | --- | --- |\n| 内容 | 内容 | 内容 |";

const PreservedMarkdownNodeView: React.FC<NodeViewProps> = ({ node, updateAttributes, selected }) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const rawMarkdown = typeof node.attrs.rawMarkdown === "string" ? node.attrs.rawMarkdown : "";
  const kind = typeof node.attrs.kind === "string" ? node.attrs.kind : "table";
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(rawMarkdown);

  const commit = () => {
    updateAttributes({ rawMarkdown: draft.trim() || rawMarkdown });
    setEditing(false);
  };

  return (
    <NodeViewWrapper
      className={`pdoc-custom-block ${selected ? "is-selected" : ""}`}
      data-preserved-md={kind}
    >
      <div className="pdoc-custom-block-bar" contentEditable={false}>
        <span className="pdoc-custom-block-tag">
          {kind === "table"
            ? t("projectSpace:editor.preservedTableTag")
            : t("projectSpace:editor.preservedBlockTag")}
        </span>
        <div className="pdoc-custom-block-acts">
          {editing ? (
            <>
              <button
                type="button"
                className="pdoc-custom-block-btn"
                onClick={() => {
                  setDraft(rawMarkdown);
                  setEditing(false);
                }}
              >
                {t("common:actions.cancel")}
              </button>
              <button
                type="button"
                className="pdoc-custom-block-btn is-primary"
                onClick={commit}
              >
                {t("common:actions.confirm")}
              </button>
            </>
          ) : (
            <button
              type="button"
              className="pdoc-custom-block-btn"
              onClick={() => {
                setDraft(rawMarkdown);
                setEditing(true);
              }}
            >
              {t("projectSpace:editor.editBlockSource")}
            </button>
          )}
        </div>
      </div>

      {editing ? (
        <div className="pdoc-custom-block-edit" contentEditable={false}>
          <textarea
            className="pdoc-custom-block-textarea"
            value={draft}
            rows={Math.max(4, draft.split("\n").length + 1)}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                e.preventDefault();
                commit();
              }
            }}
          />
        </div>
      ) : (
        <div
          className="pdoc-custom-block-preview"
          contentEditable={false}
          onDoubleClick={() => {
            setDraft(rawMarkdown);
            setEditing(true);
          }}
        >
          <MarkdownView content={rawMarkdown} />
        </div>
      )}
    </NodeViewWrapper>
  );
};

/**
 * Custom TipTap block node that preserves GFM Markdown tables (and future rich
 * Markdown blocks) lossless inside the WYSIWYG editor via a React NodeView.
 * Serves as the architectural reference for upcoming Table / Diagram plugins.
 */
export const PreservedMarkdownExtension = Node.create({
  name: "preservedMarkdown",
  group: "block",
  atom: true,
  selectable: true,
  draggable: true,

  addAttributes() {
    return {
      kind: {
        default: "table",
        parseHTML: (el) => el.getAttribute("data-preserved-md") || "table",
        renderHTML: (attrs) => ({ "data-preserved-md": attrs.kind }),
      },
      rawMarkdown: {
        default: DEFAULT_TABLE_TEMPLATE,
        parseHTML: (el) => el.getAttribute("data-raw") || "",
        renderHTML: (attrs) => ({ "data-raw": attrs.rawMarkdown }),
      },
    };
  },

  parseHTML() {
    return [{ tag: "div[data-preserved-md]" }];
  },

  renderHTML({ HTMLAttributes }) {
    return ["div", mergeAttributes(HTMLAttributes)];
  },

  addNodeView() {
    return ReactNodeViewRenderer(PreservedMarkdownNodeView);
  },
});

export const preservedTableBlockPlugin: EditorBlockPlugin = {
  id: "markdownTable",
  group: "advanced",
  glyph: "⊞",
  labelKey: "projectSpace:editor.blocks.markdownTable",
  descKey: "projectSpace:editor.blocks.markdownTableDesc",
  extensions: [PreservedMarkdownExtension],
  nodeName: "preservedMarkdown",
  serializeMarkdown: (node) => {
    const raw = typeof node.attrs?.rawMarkdown === "string" ? node.attrs.rawMarkdown.trim() : "";
    return raw;
  },
  run: (editor) => {
    editor
      .chain()
      .focus()
      .insertContent({
        type: "preservedMarkdown",
        attrs: {
          kind: "table",
          rawMarkdown: DEFAULT_TABLE_TEMPLATE,
        },
      })
      .run();
  },
};
