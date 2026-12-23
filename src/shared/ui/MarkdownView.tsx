import { memo, useCallback, useMemo } from "react";
import type React from "react";
import DOMPurify from "dompurify";
import { marked } from "marked";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { renderCalloutOrBlockquote } from "@/shared/utils/markdownCallout";
import i18n from "@/i18n";
import { ipc } from "@/shared/api/ipcClient";
import {
  escapeHtml,
  formatLanguageLabel,
  highlightCodeHtml,
} from "@/shared/utils/syntaxHighlight";

marked.setOptions({
  breaks: true,
  gfm: true,
});

const readRenderer = new marked.Renderer();
readRenderer.blockquote = function (token) {
  const inner = this.parser.parse(token.tokens);
  return renderCalloutOrBlockquote(inner, true);
};
readRenderer.code = function (token) {
  const rawLang = (token.lang || "").trim();
  const { html, grammar } = highlightCodeHtml(token.text || "", rawLang);
  const label = formatLanguageLabel(rawLang) || formatLanguageLabel(grammar) || "Text";
  const langClass = grammar ? ` language-${grammar}` : "";
  const copyLabel = escapeHtml(String(i18n.t("common:actions.copy")));
  return (
    `<div class="md-code-block">` +
    `<div class="md-code-head">` +
    `<span class="md-code-lang">${escapeHtml(label)}</span>` +
    `<button type="button" class="md-code-copy-btn" data-copy-code="1">${copyLabel}</button>` +
    `</div>` +
    `<pre class="md-code-pre"><code class="hljs${langClass}">${html}</code></pre>` +
    `</div>`
  );
};

// Permit http(s)/ftp(s)/mailto/file URLs, Windows drive paths (`C:/...`, `C:\...`),
// root-level `file.ext:line(:col)` links (e.g. `pyproject.toml:39`), and relative/absolute local
// paths while blocking dangerous URI schemes (`javascript:`, `data:`, `vbscript:`).
const SAFE_MARKDOWN_URI_RE =
  /^(?:(?:(?:f|ht)tps?|mailto|file):|[a-z]:[\\/]|[a-z0-9_+.-]+\.[a-z0-9_+.-]+:\d+(?::\d+)?(?:$|[#?])|[^a-z]|[a-z+.-]+(?:[^a-z+.\-:]|$))/i;

const EXTERNAL_WEB_SCHEME_RE = /^(?:https?|mailto):/i;

function resolveFallbackBaseCwd(): string {
  const state = useAppStore.getState();
  const activeRoom = state.rooms.find((r) => r.id === state.activeRoomId);
  if (activeRoom?.cwd?.trim()) {
    return activeRoom.cwd.trim();
  }
  if (activeRoom?.workspace_id) {
    const byId = new Map(state.workspaces.map((w) => [w.id, w]));
    let cur = byId.get(activeRoom.workspace_id);
    const seen = new Set<string>();
    while (cur && !seen.has(cur.id)) {
      seen.add(cur.id);
      if (cur.cwd?.trim()) return cur.cwd.trim();
      cur = cur.parent_id ? byId.get(cur.parent_id) : undefined;
    }
  }
  return state.settings.default_workspace?.trim() || state.defaultWorkspace?.trim() || "";
}

const MARKDOWN_HTML_CACHE_MAX = 400;
const markdownHtmlCache = new Map<string, string>();

function renderMarkdownCached(content: string, lang: string): string {
  const text = content || "";
  if (!text) return "";
  const key = `${lang}\0${text}`;
  const hit = markdownHtmlCache.get(key);
  if (hit !== undefined) {
    markdownHtmlCache.delete(key);
    markdownHtmlCache.set(key, hit);
    return hit;
  }
  const raw = marked.parse(text, {
    async: false,
    gfm: true,
    breaks: true,
    renderer: readRenderer,
  }) as string;
  const clean = DOMPurify.sanitize(raw, {
    ADD_ATTR: ["data-callout", "data-copy-code"],
    ALLOWED_URI_REGEXP: SAFE_MARKDOWN_URI_RE,
  });
  markdownHtmlCache.set(key, clean);
  if (markdownHtmlCache.size > MARKDOWN_HTML_CACHE_MAX) {
    const oldest = markdownHtmlCache.keys().next().value;
    if (oldest !== undefined) markdownHtmlCache.delete(oldest);
  }
  return clean;
}

interface MarkdownViewProps {
  content: string;
  /** Optional working directory used to resolve relative local file links (e.g. `docs/mcp.md`). */
  baseCwd?: string;
  /** When true, clicking nested local file links pushes onto the left file dock history stack. */
  inFileDock?: boolean;
}

export const MarkdownView: React.FC<MarkdownViewProps> = memo(({
  content,
  baseCwd,
  inFileDock = false,
}) => {
  const { i18n: activeI18n } = useTranslation("common");
  const html = useMemo(
    () => renderMarkdownCached(content || "", activeI18n.language),
    [content, activeI18n.language]
  );

  const handleClick = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      const target = e.target as HTMLElement | null;
      const copyBtn = target?.closest<HTMLButtonElement>("[data-copy-code]");
      if (copyBtn) {
        e.preventDefault();
        e.stopPropagation();
        const codeEl = copyBtn.closest(".md-code-block")?.querySelector("code");
        const text = codeEl?.textContent || "";
        if (text) {
          void copyTextToClipboard(text).then((ok) => {
            if (!ok) return;
            const copyText = String(i18n.t("common:actions.copy"));
            const copiedText = String(i18n.t("common:actions.copied"));
            copyBtn.textContent = copiedText;
            copyBtn.classList.add("is-copied");
            window.setTimeout(() => {
              copyBtn.textContent = copyText;
              copyBtn.classList.remove("is-copied");
            }, 1400);
          });
        }
        return;
      }

      const anchor = target?.closest("a");
      if (!anchor) return;

      const rawHref = (anchor.getAttribute("href") || "").trim();
      if (!rawHref) return;

      // Always prevent WebView full-page navigation so clicking links never reloads One.
      e.preventDefault();
      e.stopPropagation();

      if (rawHref.startsWith("#")) {
        const anchorId = decodeURIComponent(rawHref.slice(1));
        if (anchorId) {
          const esc = typeof CSS !== "undefined" && CSS.escape ? CSS.escape(anchorId) : anchorId;
          const el = e.currentTarget.querySelector<HTMLElement>(`#${esc}`);
          el?.scrollIntoView({ behavior: "smooth", block: "start" });
        }
        return;
      }

      if (EXTERNAL_WEB_SCHEME_RE.test(rawHref)) {
        void ipc.openLink(rawHref).catch((err) => {
          useAppStore.getState().toast((err as Error).message || String(err));
        });
        return;
      }

      const effectiveCwd = baseCwd?.trim() || resolveFallbackBaseCwd();
      useAppStore.getState().openLocalFileDock(rawHref, effectiveCwd, inFileDock);
    },
    [baseCwd, inFileDock]
  );

  return (
    <div
      className="md-body"
      onClick={handleClick}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
});
MarkdownView.displayName = "MarkdownView";
