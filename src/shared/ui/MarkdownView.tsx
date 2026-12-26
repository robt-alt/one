import { memo, useCallback, useEffect, useMemo, useRef } from "react";
import type React from "react";
import DOMPurify from "dompurify";
import { marked } from "marked";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { renderCalloutOrBlockquote } from "@/shared/utils/markdownCallout";
import { isLocalImageHref, resolveMarkdownImageSrc } from "@/shared/utils/markdownMedia";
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

function createReadRenderer(baseCwd: string, uploadsDir: string): InstanceType<typeof marked.Renderer> {
  const renderer = new marked.Renderer();
  renderer.blockquote = function (token) {
    const inner = this.parser.parse(token.tokens);
    return renderCalloutOrBlockquote(inner, true);
  };
  renderer.code = function (token) {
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
  renderer.image = function ({ href, title, text }) {
    const rawHref = (href || "").trim();
    const resolved = resolveMarkdownImageSrc(rawHref, baseCwd, uploadsDir);
    const localAttr = isLocalImageHref(rawHref)
      ? ` data-local-img-href="${escapeHtml(rawHref)}"`
      : "";
    const srcAttr = resolved ? ` src="${escapeHtml(resolved)}"` : "";
    const titleAttr = title ? ` title="${escapeHtml(title)}"` : "";
    return `<img class="md-inline-img"${srcAttr} alt="${escapeHtml(text || "")}"${titleAttr}${localAttr} data-lightbox-img="1" loading="lazy" />`;
  };
  renderer.link = function ({ href, title, text, tokens }) {
    const rawHref = (href || "").trim();
    const labelHtml = this.parser.parseInline(tokens);
    const titleAttr = title ? ` title="${escapeHtml(title)}"` : "";
    const anchorHtml = `<a href="${escapeHtml(rawHref)}"${titleAttr}>${labelHtml}</a>`;
    const hasNestedImage = tokens.some((tk) => tk.type === "image");
    if (!hasNestedImage && isLocalImageHref(rawHref)) {
      const resolved = resolveMarkdownImageSrc(rawHref, baseCwd, uploadsDir);
      const srcAttr = resolved ? ` src="${escapeHtml(resolved)}"` : "";
      const alt = escapeHtml((text || rawHref).trim());
      return (
        `${anchorHtml}` +
        `<span class="md-img-thumb-wrap">` +
        `<img class="md-img-thumb"${srcAttr} alt="${alt}" data-local-img-href="${escapeHtml(rawHref)}" data-lightbox-img="1" loading="lazy" />` +
        `</span>`
      );
    }
    return anchorHtml;
  };
  return renderer;
}

// Permit http(s)/ftp(s)/mailto/file/asset/blob URLs, Windows drive paths (`C:/...`, `C:\...`),
// root-level `file.ext:line(:col)` links (e.g. `pyproject.toml:39`), and relative/absolute local
// paths while blocking dangerous URI schemes (`javascript:`, `data:`, `vbscript:`).
const SAFE_MARKDOWN_URI_RE =
  /^(?:(?:(?:f|ht)tps?|mailto|file|asset|blob):|[a-z]:[\\/]|[a-z0-9_+.-]+\.[a-z0-9_+.-]+:\d+(?::\d+)?(?:$|[#?])|[^a-z]|[a-z+.-]+(?:[^a-z+.\-:]|$))/i;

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

const LOCAL_IMG_CACHE_MAX = 120;
const localImageDataUrlCache = new Map<string, string | null>();
const localImageInflight = new Map<string, Promise<string | null>>();

function fetchLocalImageDataUrl(rawHref: string, baseCwd: string): Promise<string | null> {
  const key = `${baseCwd}\0${rawHref}`;
  if (localImageDataUrlCache.has(key)) {
    return Promise.resolve(localImageDataUrlCache.get(key) ?? null);
  }
  const existing = localImageInflight.get(key);
  if (existing) return existing;

  const p = ipc
    .readLocalFilePreview(rawHref, baseCwd)
    .then((res) => {
      const dataUrl =
        res.kind === "image" && res.image_data_url?.trim() ? res.image_data_url.trim() : null;
      localImageDataUrlCache.set(key, dataUrl);
      if (localImageDataUrlCache.size > LOCAL_IMG_CACHE_MAX) {
        const oldest = localImageDataUrlCache.keys().next().value;
        if (oldest !== undefined) localImageDataUrlCache.delete(oldest);
      }
      return dataUrl;
    })
    .catch(() => {
      localImageDataUrlCache.set(key, null);
      return null;
    })
    .finally(() => {
      localImageInflight.delete(key);
    });

  localImageInflight.set(key, p);
  return p;
}

function hideBrokenThumb(img: HTMLImageElement): void {
  const wrap = img.closest<HTMLElement>(".md-img-thumb-wrap");
  if (wrap) {
    wrap.style.display = "none";
  } else {
    img.style.display = "none";
  }
}

function renderMarkdownCached(
  content: string,
  lang: string,
  baseCwd: string,
  uploadsDir: string
): string {
  const text = content || "";
  if (!text) return "";
  const key = `${lang}\0${baseCwd}\0${uploadsDir}\0${text}`;
  const hit = markdownHtmlCache.get(key);
  if (hit !== undefined) {
    markdownHtmlCache.delete(key);
    markdownHtmlCache.set(key, hit);
    return hit;
  }
  const renderer = createReadRenderer(baseCwd, uploadsDir);
  const raw = marked.parse(text, {
    async: false,
    gfm: true,
    breaks: true,
    renderer,
  }) as string;
  const clean = DOMPurify.sanitize(raw, {
    ADD_ATTR: ["data-callout", "data-copy-code", "data-local-img-href", "data-lightbox-img", "loading"],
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
  const uploadsDir = useAppStore((s) => s.uploadsDir);
  const containerRef = useRef<HTMLDivElement>(null);
  const effectiveCwd = baseCwd?.trim() || resolveFallbackBaseCwd();

  const html = useMemo(
    () => renderMarkdownCached(content || "", activeI18n.language, effectiveCwd, uploadsDir),
    [content, activeI18n.language, effectiveCwd, uploadsDir]
  );

  // Cross-platform local image fallback: when an `asset://` URL is outside Tauri's asset scope
  // (e.g. Windows D:\ drive, Linux /mnt) or when running in Remote Web/Mobile mode, transparently
  // hydrate from `cmd_read_local_file_preview`'s `image_data_url`, or cleanly hide missing files.
  useEffect(() => {
    const root = containerRef.current;
    if (!root) return;
    let cancelled = false;
    const cleanups: Array<() => void> = [];

    const imgs = root.querySelectorAll<HTMLImageElement>("img[data-local-img-href]");
    imgs.forEach((img) => {
      const rawHref = (img.getAttribute("data-local-img-href") || "").trim();
      if (!rawHref) return;

      const hydrateViaIpc = () => {
        if (img.dataset.ipcHydrated === "1") {
          hideBrokenThumb(img);
          return;
        }
        img.dataset.ipcHydrated = "1";
        void fetchLocalImageDataUrl(rawHref, effectiveCwd).then((dataUrl) => {
          if (cancelled) return;
          if (dataUrl) {
            img.src = dataUrl;
          } else {
            hideBrokenThumb(img);
          }
        });
      };

      const onErr = () => hydrateViaIpc();
      img.addEventListener("error", onErr);
      cleanups.push(() => img.removeEventListener("error", onErr));

      const hasSrc = Boolean((img.getAttribute("src") || "").trim());
      if (!hasSrc || (img.complete && img.naturalWidth === 0)) {
        hydrateViaIpc();
      }
    });

    return () => {
      cancelled = true;
      cleanups.forEach((fn) => fn());
    };
  }, [html, effectiveCwd]);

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

      const lightboxImg = target?.closest<HTMLImageElement>("img[data-lightbox-img]");
      if (lightboxImg) {
        const src = (lightboxImg.currentSrc || lightboxImg.getAttribute("src") || "").trim();
        if (src) {
          e.preventDefault();
          e.stopPropagation();
          useAppStore.getState().openLightbox(src);
          return;
        }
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

      const clickCwd = baseCwd?.trim() || resolveFallbackBaseCwd();
      useAppStore.getState().openLocalFileDock(rawHref, clickCwd, inFileDock);
    },
    [baseCwd, inFileDock]
  );

  return (
    <div
      ref={containerRef}
      className="md-body"
      onClick={handleClick}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
});
MarkdownView.displayName = "MarkdownView";
