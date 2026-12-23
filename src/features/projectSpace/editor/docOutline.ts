import type { JSONContent } from "@tiptap/core";
import type { DocOutlineHeading } from "./types";

/**
 * Extract H1-H3 headings from raw Markdown while ignoring fenced code blocks.
 * Ordinal `index` matches the rendered `h1, h2, h3` DOM order inside MarkdownView.
 */
export function extractOutlineFromMarkdown(markdown: string): DocOutlineHeading[] {
  const lines = (markdown || "").replace(/\r\n/g, "\n").split("\n");
  const headings: DocOutlineHeading[] = [];
  let inFence = false;
  let fenceChar = "";

  for (const line of lines) {
    const fenceMatch = line.match(/^\s*(`{3,}|~{3,})/);
    if (fenceMatch) {
      const marker = fenceMatch[1][0];
      if (!inFence) {
        inFence = true;
        fenceChar = marker;
      } else if (marker === fenceChar) {
        inFence = false;
        fenceChar = "";
      }
      continue;
    }
    if (inFence) continue;

    const match = line.match(/^(#{1,3})\s+(.+?)\s*#*\s*$/);
    if (!match) continue;
    const level = match[1].length as 1 | 2 | 3;
    const text = match[2]
      .replace(/!\[([^\]]*)\]\([^)]+\)/g, "$1")
      .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
      .replace(/[`*_~]/g, "")
      .trim();
    if (!text) continue;
    headings.push({ index: headings.length, level, text });
  }

  return headings;
}

function collectPlainText(node: JSONContent): string {
  if (typeof node.text === "string") return node.text;
  if (!node.content) return "";
  return node.content.map(collectPlainText).join("");
}

/**
 * Extract H1-H3 headings live from TipTap's ProseMirror JSON document.
 */
export function extractOutlineFromEditorJson(doc: JSONContent | null | undefined): DocOutlineHeading[] {
  if (!doc?.content) return [];
  const headings: DocOutlineHeading[] = [];

  const visit = (nodes: JSONContent[]) => {
    for (const node of nodes) {
      if (node.type === "heading") {
        const rawLevel = Number(node.attrs?.level) || 1;
        if (rawLevel >= 1 && rawLevel <= 3) {
          const text = collectPlainText(node).trim();
          if (text) {
            headings.push({
              index: headings.length,
              level: rawLevel as 1 | 2 | 3,
              text,
            });
          }
        }
      } else if (node.content) {
        visit(node.content);
      }
    }
  };

  visit(doc.content);
  return headings;
}
