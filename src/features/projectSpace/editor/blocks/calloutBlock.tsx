import { mergeAttributes, Node } from "@tiptap/core";
import { NodeViewContent, NodeViewWrapper, ReactNodeViewRenderer } from "@tiptap/react";
import type { NodeViewProps } from "@tiptap/react";
import { useTranslation } from "react-i18next";
import type { EditorBlockPlugin } from "../types";

export type CalloutTone = "info" | "tip" | "warning" | "danger";

const TONES: CalloutTone[] = ["info", "tip", "warning", "danger"];

const TONE_ICON: Record<CalloutTone, string> = {
  info: "💡",
  tip: "✅",
  warning: "⚠️",
  danger: "🚨",
};

const TONE_MD_TAG: Record<CalloutTone, string> = {
  info: "NOTE",
  tip: "TIP",
  warning: "WARNING",
  danger: "CAUTION",
};

export function normalizeCalloutTone(raw: string | null | undefined): CalloutTone {
  const v = (raw || "").toLowerCase();
  if (v === "tip" || v === "success") return "tip";
  if (v === "warning" || v === "warn" || v === "important") return "warning";
  if (v === "danger" || v === "caution" || v === "error") return "danger";
  return "info";
}

const CalloutNodeView: React.FC<NodeViewProps> = ({ node, updateAttributes, selected }) => {
  const { t } = useTranslation(["projectSpace"]);
  const tone = normalizeCalloutTone(node.attrs.tone as string);

  const cycleTone = () => {
    const next = TONES[(TONES.indexOf(tone) + 1) % TONES.length];
    updateAttributes({ tone: next });
  };

  return (
    <NodeViewWrapper
      className={`pdoc-callout tone-${tone} ${selected ? "is-selected" : ""}`}
      data-callout={tone}
    >
      <button
        type="button"
        className="pdoc-callout-icon-btn"
        contentEditable={false}
        title={t("projectSpace:editor.calloutSwitchTone")}
        onMouseDown={(e) => e.preventDefault()}
        onClick={cycleTone}
      >
        {TONE_ICON[tone]}
      </button>
      <NodeViewContent className="pdoc-callout-body" />
    </NodeViewWrapper>
  );
};

/**
 * First-class Highlight Callout block ("高亮块") stored as standard GitHub/Obsidian
 * Alert Markdown (`> [!NOTE]` / `> [!TIP]` / `> [!WARNING]` / `> [!CAUTION]`)
 * so both humans and cross-chat Agents understand it natively.
 */
export const CalloutExtension = Node.create({
  name: "callout",
  group: "block",
  content: "block+",
  defining: true,

  addAttributes() {
    return {
      tone: {
        default: "info",
        parseHTML: (el) => normalizeCalloutTone(el.getAttribute("data-callout")),
        renderHTML: (attrs) => ({ "data-callout": attrs.tone }),
      },
    };
  },

  parseHTML() {
    return [{ tag: "div[data-callout]" }];
  },

  renderHTML({ HTMLAttributes }) {
    const tone = normalizeCalloutTone(HTMLAttributes["data-callout"] as string);
    return [
      "div",
      mergeAttributes(HTMLAttributes, { class: `pdoc-callout tone-${tone}` }),
      0,
    ];
  },

  addKeyboardShortcuts() {
    return {
      Backspace: () => {
        const { state } = this.editor;
        const { selection } = state;
        if (!selection.empty) return false;
        const { $from } = selection;
        if ($from.parentOffset !== 0) return false;
        // Unwrap callout when pressing Backspace at the very start of its first child.
        for (let d = $from.depth; d > 0; d--) {
          if ($from.node(d).type.name === this.name) {
            const isFirstChild = $from.index(d) === 0;
            if (isFirstChild) {
              return this.editor.commands.lift(this.name);
            }
            break;
          }
        }
        return false;
      },
    };
  },

  addNodeView() {
    return ReactNodeViewRenderer(CalloutNodeView);
  },
});

export const calloutBlockPlugin: EditorBlockPlugin = {
  id: "callout",
  group: "advanced",
  glyph: "💡",
  labelKey: "projectSpace:editor.blocks.callout",
  descKey: "projectSpace:editor.blocks.calloutDesc",
  extensions: [CalloutExtension],
  nodeName: "callout",
  serializeMarkdown: (node, ctx) => {
    const tone = normalizeCalloutTone(node.attrs?.tone as string);
    const tag = TONE_MD_TAG[tone];
    const inner = ctx.serializeChildren(node.content, "");
    const lines = inner ? inner.split("\n") : [""];
    return [`> [!${tag}]`, ...lines.map((l) => (l.trim() ? `> ${l}` : ">"))].join("\n");
  },
  run: (editor) => {
    if (editor.isActive("callout")) {
      editor.chain().focus().lift("callout").run();
    } else {
      editor.chain().focus().wrapIn("callout", { tone: "info" }).run();
    }
  },
  isActive: (editor) => editor.isActive("callout"),
};
