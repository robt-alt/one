import type { JSONContent } from "@tiptap/core";
import DOMPurify from "dompurify";
import { marked } from "marked";
import {
  ALERT_LINE_RE,
  renderCalloutOrBlockquote,
} from "@/shared/utils/markdownCallout";
import type { MarkdownNodeSerializer, MarkdownSerializeContext } from "./types";

const PRESERVED_TABLE_TAG = "div";

function escapeAttr(val: string): string {
  return val
    .replace(/&/g, "&amp;")
    .replace(/"/g, "&quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

// Re-export shared callout helpers for editor consumers.
export { ALERT_LINE_RE, renderCalloutOrBlockquote };

/**
 * Convert GFM Markdown stored in SQLite into TipTap-compatible HTML.
 * - Transforms GFM task list items (`- [ ]` / `- [x]`) into TipTap's
 *   `ul[data-type="taskList"] > li[data-type="taskItem"]` structure.
 * - Preserves GFM tables intact inside a `div[data-preserved-md="table"]` node
 *   so Agent-authored tables render visually in WYSIWYG and round-trip lossless.
 */
export function markdownToEditorHtml(markdown: string): string {
  const src = (markdown || "").replace(/\r\n/g, "\n");
  if (!src.trim()) return "<p></p>";

  const renderer = new marked.Renderer();
  renderer.table = (token) => {
    const rawTable = token.raw.trim();
    return `<${PRESERVED_TABLE_TAG} data-preserved-md="table" data-raw="${escapeAttr(rawTable)}"></${PRESERVED_TABLE_TAG}>\n`;
  };
  renderer.blockquote = function (token) {
    const inner = this.parser.parse(token.tokens);
    return renderCalloutOrBlockquote(inner, false);
  };

  const html = marked.parse(src, {
    async: false,
    gfm: true,
    breaks: true,
    renderer,
  }) as string;

  const sanitized = DOMPurify.sanitize(html, {
    ADD_ATTR: [
      "data-preserved-md",
      "data-raw",
      "data-callout",
      "data-type",
      "data-checked",
      "checked",
      "type",
    ],
  });

  // Transform standard marked checkbox lists into TipTap TaskList markup.
  if (typeof document === "undefined") {
    return sanitized;
  }

  const wrapper = document.createElement("div");
  wrapper.innerHTML = sanitized;

  const lists = Array.from(wrapper.querySelectorAll("ul"));
  for (const ul of lists) {
    const directItems = Array.from(ul.children).filter((el) => el.tagName === "LI");
    const hasTaskCheckbox = directItems.some((li) =>
      Boolean(li.querySelector(':scope > input[type="checkbox"], :scope > p > input[type="checkbox"]'))
    );
    if (!hasTaskCheckbox) continue;

    ul.setAttribute("data-type", "taskList");
    for (const li of directItems) {
      const cb = li.querySelector<HTMLInputElement>(
        ':scope > input[type="checkbox"], :scope > p > input[type="checkbox"]'
      );
      if (!cb) continue;
      const checked = cb.hasAttribute("checked") || cb.checked;
      cb.remove();
      li.setAttribute("data-type", "taskItem");
      li.setAttribute("data-checked", checked ? "true" : "false");

      // Trim leading whitespace left after removing checkbox input.
      const firstChild = li.firstChild;
      if (firstChild && firstChild.nodeType === Node.TEXT_NODE && firstChild.textContent) {
        firstChild.textContent = firstChild.textContent.replace(/^\s+/, "");
      } else if (
        firstChild &&
        firstChild.nodeType === Node.ELEMENT_NODE &&
        (firstChild as HTMLElement).tagName === "P" &&
        firstChild.firstChild?.nodeType === Node.TEXT_NODE &&
        firstChild.firstChild.textContent
      ) {
        firstChild.firstChild.textContent = firstChild.firstChild.textContent.replace(/^\s+/, "");
      }
    }
  }

  return wrapper.innerHTML || "<p></p>";
}

function wrapInlineCode(text: string): string {
  const longestRun = (text.match(/`+/g) || []).reduce((m, s) => Math.max(m, s.length), 0);
  const fence = "`".repeat(longestRun + 1);
  const needsPad = text.startsWith("`") || text.endsWith("`");
  return needsPad ? `${fence} ${text} ${fence}` : `${fence}${text}${fence}`;
}

function serializeInline(nodes: JSONContent[] | undefined): string {
  if (!nodes || nodes.length === 0) return "";
  return nodes
    .map((node) => {
      if (node.type === "hardBreak") return "  \n";
      if (node.type !== "text") {
        return node.content ? serializeInline(node.content) : "";
      }
      const rawText = node.text ?? "";
      const marks = node.marks ?? [];
      if (marks.length === 0) return rawText;

      // Preserve leading/trailing spaces outside emphasis delimiters so Markdown stays valid.
      const leading = rawText.match(/^\s*/)?.[0] ?? "";
      const trailing = rawText.match(/\s*$/)?.[0] ?? "";
      const core = rawText.slice(leading.length, rawText.length - trailing.length);
      if (!core) return rawText;

      const hasCode = marks.some((m) => m.type === "code");
      let out = hasCode ? wrapInlineCode(core) : core;

      for (const mark of marks) {
        if (mark.type === "code") continue;
        if (mark.type === "bold") out = `**${out}**`;
        else if (mark.type === "italic") out = `*${out}*`;
        else if (mark.type === "strike") out = `~~${out}~~`;
        else if (mark.type === "link") {
          const href = typeof mark.attrs?.href === "string" ? mark.attrs.href : "";
          if (href) out = `[${out}](${href})`;
        }
      }

      return `${leading}${out}${trailing}`;
    })
    .join("");
}

function serializeListItem(
  item: JSONContent,
  marker: string,
  indent: string,
  serializeBlock: (node: JSONContent, curIndent: string) => string
): string {
  const children = item.content ?? [];
  if (children.length === 0) return `${indent}${marker}`;

  const subIndent = `${indent}${" ".repeat(marker.length)}`;
  const lines: string[] = [];

  children.forEach((child, idx) => {
    if (idx === 0 && child.type === "paragraph") {
      const text = serializeInline(child.content);
      const split = text.split("\n");
      lines.push(`${indent}${marker}${split[0] ?? ""}`);
      for (let i = 1; i < split.length; i++) {
        lines.push(`${subIndent}${split[i]}`);
      }
      return;
    }
    const block = serializeBlock(child, subIndent);
    if (!block) return;
    if (idx === 0) {
      // First child is a non-paragraph block (e.g., nested list or blockquote)
      lines.push(`${indent}${marker}${block.trimStart()}`);
    } else if (child.type === "bulletList" || child.type === "orderedList" || child.type === "taskList") {
      lines.push(block);
    } else {
      const indented = block
        .split("\n")
        .map((line) => (line ? `${subIndent}${line}` : ""))
        .join("\n");
      lines.push(indented);
    }
  });

  return lines.join("\n");
}

/**
 * Deterministic ProseMirror JSON AST -> clean GFM Markdown serializer.
 * Supports custom block plugins via `customSerializers` map so future Table,
 * Mermaid, or Drawing nodes serialize cleanly without modifying this file.
 */
export function editorJsonToMarkdown(
  doc: JSONContent,
  customSerializers: Record<string, MarkdownNodeSerializer> = {}
): string {
  const ctx: MarkdownSerializeContext = {
    serializeInline,
    serializeChildren: (nodes, indent = "") => serializeBlocks(nodes, indent),
  };

  function serializeBlock(node: JSONContent, indent = ""): string {
    if (node.type && customSerializers[node.type]) {
      return customSerializers[node.type](node, ctx, indent);
    }

    switch (node.type) {
      case "heading": {
        const level = Math.min(6, Math.max(1, Number(node.attrs?.level) || 1));
        return `${"#".repeat(level)} ${serializeInline(node.content).trim()}`;
      }
      case "paragraph": {
        return serializeInline(node.content);
      }
      case "bulletList": {
        const items = node.content ?? [];
        return items
          .map((item) => serializeListItem(item, "- ", indent, serializeBlock))
          .join("\n");
      }
      case "orderedList": {
        const start = Number(node.attrs?.start) || 1;
        const items = node.content ?? [];
        return items
          .map((item, idx) => serializeListItem(item, `${start + idx}. `, indent, serializeBlock))
          .join("\n");
      }
      case "taskList": {
        const items = node.content ?? [];
        return items
          .map((item) => {
            const checked = Boolean(item.attrs?.checked);
            return serializeListItem(item, checked ? "- [x] " : "- [ ] ", indent, serializeBlock);
          })
          .join("\n");
      }
      case "blockquote": {
        const inner = serializeBlocks(node.content, "");
        return inner
          .split("\n")
          .map((line) => (line.trim() ? `> ${line}` : ">"))
          .join("\n");
      }
      case "codeBlock": {
        const lang = typeof node.attrs?.language === "string" ? node.attrs.language.trim() : "";
        const code = (node.content ?? []).map((n) => n.text ?? "").join("");
        const fence = code.includes("```") ? "````" : "```";
        return `${fence}${lang}\n${code}\n${fence}`;
      }
      case "horizontalRule": {
        return "---";
      }
      default: {
        if (node.content) {
          return serializeBlocks(node.content, indent);
        }
        return node.text ?? "";
      }
    }
  }

  function serializeBlocks(nodes: JSONContent[] | undefined, indent = ""): string {
    if (!nodes || nodes.length === 0) return "";
    const out: string[] = [];
    for (const node of nodes) {
      const rendered = serializeBlock(node, indent);
      out.push(rendered);
    }
    return out.join("\n\n").replace(/\n{3,}/g, "\n\n").trimEnd();
  }

  return serializeBlocks(doc.content, "").trim();
}
