import type React from "react";

export interface HighlightedTextProps {
  text: string;
  query: string;
  markClassName?: string;
}

/**
 * Shared case-insensitive keyword highlight renderer for search results across domains.
 */
export const HighlightedText: React.FC<HighlightedTextProps> = ({
  text,
  query,
  markClassName = "rce-hl",
}) => {
  const q = query.trim();
  if (!q) return <>{text}</>;
  const lower = text.toLowerCase();
  const qLower = q.toLowerCase();
  const nodes: React.ReactNode[] = [];
  let cursor = 0;
  let keyIdx = 0;
  while (cursor < text.length) {
    const found = lower.indexOf(qLower, cursor);
    if (found < 0) {
      nodes.push(text.slice(cursor));
      break;
    }
    if (found > cursor) {
      nodes.push(text.slice(cursor, found));
    }
    nodes.push(
      <mark key={keyIdx++} className={markClassName}>
        {text.slice(found, found + q.length)}
      </mark>
    );
    cursor = found + q.length;
  }
  return <>{nodes}</>;
};
