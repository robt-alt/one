import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import csharp from "highlight.js/lib/languages/csharp";
import css from "highlight.js/lib/languages/css";
import diff from "highlight.js/lib/languages/diff";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import makefile from "highlight.js/lib/languages/makefile";
import markdown from "highlight.js/lib/languages/markdown";
import php from "highlight.js/lib/languages/php";
import python from "highlight.js/lib/languages/python";
import ruby from "highlight.js/lib/languages/ruby";
import rust from "highlight.js/lib/languages/rust";
import scss from "highlight.js/lib/languages/scss";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";

hljs.registerLanguage("bash", bash);
hljs.registerLanguage("c", c);
hljs.registerLanguage("cpp", cpp);
hljs.registerLanguage("csharp", csharp);
hljs.registerLanguage("css", css);
hljs.registerLanguage("diff", diff);
hljs.registerLanguage("dockerfile", dockerfile);
hljs.registerLanguage("go", go);
hljs.registerLanguage("ini", ini);
hljs.registerLanguage("java", java);
hljs.registerLanguage("javascript", javascript);
hljs.registerLanguage("json", json);
hljs.registerLanguage("kotlin", kotlin);
hljs.registerLanguage("makefile", makefile);
hljs.registerLanguage("markdown", markdown);
hljs.registerLanguage("php", php);
hljs.registerLanguage("python", python);
hljs.registerLanguage("ruby", ruby);
hljs.registerLanguage("rust", rust);
hljs.registerLanguage("scss", scss);
hljs.registerLanguage("sql", sql);
hljs.registerLanguage("swift", swift);
hljs.registerLanguage("typescript", typescript);
hljs.registerLanguage("xml", xml);
hljs.registerLanguage("yaml", yaml);

const MAX_HIGHLIGHT_CHARS = 120_000;

const LANG_ALIAS_MAP: Record<string, string> = {
  sh: "bash",
  zsh: "bash",
  shell: "bash",
  console: "bash",
  bash: "bash",
  py: "python",
  python: "python",
  python3: "python",
  ts: "typescript",
  tsx: "typescript",
  mts: "typescript",
  cts: "typescript",
  typescript: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  javascript: "javascript",
  rs: "rust",
  rust: "rust",
  go: "go",
  golang: "go",
  java: "java",
  kt: "kotlin",
  kts: "kotlin",
  kotlin: "kotlin",
  swift: "swift",
  c: "c",
  h: "c",
  cc: "cpp",
  cxx: "cpp",
  cpp: "cpp",
  hpp: "cpp",
  cs: "csharp",
  csharp: "csharp",
  rb: "ruby",
  ruby: "ruby",
  php: "php",
  sql: "sql",
  css: "css",
  scss: "scss",
  less: "scss",
  html: "xml",
  htm: "xml",
  xml: "xml",
  svg: "xml",
  vue: "xml",
  svelte: "xml",
  json: "json",
  jsonc: "json",
  json5: "json",
  yml: "yaml",
  yaml: "yaml",
  toml: "ini",
  ini: "ini",
  cfg: "ini",
  conf: "ini",
  env: "ini",
  md: "markdown",
  mdx: "markdown",
  markdown: "markdown",
  diff: "diff",
  patch: "diff",
  dockerfile: "dockerfile",
  docker: "dockerfile",
  makefile: "makefile",
  make: "makefile",
  mk: "makefile",
};

const LANG_DISPLAY_LABELS: Record<string, string> = {
  bash: "Bash",
  sh: "Shell",
  zsh: "Zsh",
  shell: "Shell",
  py: "Python",
  python: "Python",
  ts: "TypeScript",
  tsx: "TSX",
  typescript: "TypeScript",
  js: "JavaScript",
  jsx: "JSX",
  javascript: "JavaScript",
  rs: "Rust",
  rust: "Rust",
  go: "Go",
  java: "Java",
  kt: "Kotlin",
  kotlin: "Kotlin",
  swift: "Swift",
  c: "C",
  cpp: "C++",
  cs: "C#",
  csharp: "C#",
  rb: "Ruby",
  ruby: "Ruby",
  php: "PHP",
  sql: "SQL",
  css: "CSS",
  scss: "SCSS",
  html: "HTML",
  xml: "XML",
  svg: "SVG",
  vue: "Vue",
  svelte: "Svelte",
  json: "JSON",
  jsonc: "JSONC",
  yml: "YAML",
  yaml: "YAML",
  toml: "TOML",
  ini: "INI",
  md: "Markdown",
  mdx: "MDX",
  markdown: "Markdown",
  diff: "Diff",
  dockerfile: "Dockerfile",
  makefile: "Makefile",
  txt: "Text",
  text: "Text",
  plaintext: "Text",
};

export function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function cleanLangToken(raw?: string): string {
  if (!raw) return "";
  return raw.trim().split(/\s+/)[0].replace(/^\./, "").toLowerCase();
}

/** Resolve a file extension or Markdown fence tag to a registered highlight.js grammar ID. */
export function resolveGrammar(langOrExt?: string): string {
  const token = cleanLangToken(langOrExt);
  if (!token) return "";
  return LANG_ALIAS_MAP[token] || (hljs.getLanguage(token) ? token : "");
}

/** Resolve a file path (e.g. `src/cli.py`, `Dockerfile`) to a registered grammar ID. */
export function resolveGrammarFromPath(pathOrName?: string): string {
  const clean = (pathOrName || "").trim();
  if (!clean) return "";
  const base = clean.split(/[/\\]/).pop()?.toLowerCase() || "";
  if (base === "dockerfile") return "dockerfile";
  if (base === "makefile" || base === "gnumakefile") return "makefile";
  const dot = base.lastIndexOf(".");
  if (dot <= 0) return "";
  return resolveGrammar(base.slice(dot + 1));
}

/** Human-readable display badge for a Markdown code fence language token. */
export function formatLanguageLabel(lang?: string): string {
  const token = cleanLangToken(lang);
  if (!token) return "";
  return LANG_DISPLAY_LABELS[token] || token.toUpperCase();
}

/** Highlight a full code snippet into safe HTML containing `hljs-*` spans. */
export function highlightCodeHtml(
  code: string,
  langOrExt?: string
): { html: string; grammar: string } {
  const text = code || "";
  if (!text) return { html: "", grammar: "" };
  if (text.length > MAX_HIGHLIGHT_CHARS) {
    return { html: escapeHtml(text), grammar: resolveGrammar(langOrExt) };
  }

  const grammar = resolveGrammar(langOrExt);
  try {
    if (grammar) {
      return {
        html: hljs.highlight(text, { language: grammar, ignoreIllegals: true }).value,
        grammar,
      };
    }
    return { html: escapeHtml(text), grammar: "" };
  } catch {
    return { html: escapeHtml(text), grammar: "" };
  }
}

/**
 * Split highlighted HTML across `\n` while cleanly closing and re-opening any
 * multi-line `<span class="hljs-...">` tags so each line renders independently.
 */
function splitBalancedHtmlLines(highlightedHtml: string): string[] {
  const rawLines = highlightedHtml.split(/\r?\n/);
  const result: string[] = [];
  const openTags: string[] = [];
  const tagRe = /<\/?span\b[^>]*>/g;

  for (const rawLine of rawLines) {
    const prefix = openTags.join("");
    let match: RegExpExecArray | null;
    tagRe.lastIndex = 0;
    while ((match = tagRe.exec(rawLine)) !== null) {
      const token = match[0];
      if (token.startsWith("</")) {
        openTags.pop();
      } else {
        openTags.push(token);
      }
    }
    const suffix = "</span>".repeat(openTags.length);
    result.push(`${prefix}${rawLine}${suffix}`);
  }
  return result;
}

/** Highlight a multi-line source file into balanced per-line HTML strings. */
export function highlightCodeLinesHtml(code: string, langOrExt?: string): string[] {
  const { html } = highlightCodeHtml(code, langOrExt);
  return splitBalancedHtmlLines(html);
}

/** Highlight a single line (e.g. inside unified git diffs) without altering prefix markers. */
export function highlightSingleLineHtml(line: string, grammar: string): string {
  if (!line) return " ";
  if (!grammar || line.length > 2000) return escapeHtml(line);
  try {
    return hljs.highlight(line, { language: grammar, ignoreIllegals: true }).value;
  } catch {
    return escapeHtml(line);
  }
}
