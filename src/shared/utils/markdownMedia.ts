import { resolveMediaSrc } from "@/shared/utils/media";

const IMAGE_EXT_RE = /\.(?:png|jpe?g|gif|webp|svg|bmp|avif|ico)$/i;
const EXTERNAL_OR_NON_LOCAL_RE = /^(?:https?|mailto|ftp|javascript|vbscript|data|blob):/i;

function stripQueryAndHash(raw: string): string {
  const qIdx = raw.indexOf("?");
  const hIdx = raw.indexOf("#");
  let end = raw.length;
  if (qIdx >= 0 && qIdx < end) end = qIdx;
  if (hIdx >= 0 && hIdx < end) end = hIdx;
  return raw.slice(0, end);
}

/**
 * Return true when a Markdown href points to a local raster/vector image file
 * (`file:///.../foo.png`, `/tmp/.../foo.png`, `C:\...\foo.png`, `exports/foo.png`),
 * excluding web URLs, anchor jumps, and dangerous URI schemes.
 */
export function isLocalImageHref(rawHref: string): boolean {
  const trimmed = (rawHref || "").trim();
  if (!trimmed || trimmed.startsWith("#") || EXTERNAL_OR_NON_LOCAL_RE.test(trimmed)) {
    return false;
  }
  const clean = stripQueryAndHash(trimmed);
  return IMAGE_EXT_RE.test(clean);
}

/**
 * Decode a local Markdown href (`file://...`, POSIX absolute, Windows drive path, or relative path)
 * into a concrete OS filesystem path ready for `resolveMediaSrc` / `convertFileSrc`.
 */
export function decodeLocalHrefToPath(rawHref: string, baseCwd: string): string {
  const trimmed = stripQueryAndHash((rawHref || "").trim());
  if (!trimmed) return "";

  let pathStr = trimmed;
  if (/^file:/i.test(pathStr)) {
    pathStr = pathStr.replace(/^file:\/\//i, "");
    if (/^localhost\//i.test(pathStr)) {
      pathStr = pathStr.slice("localhost".length);
    }
    try {
      pathStr = decodeURIComponent(pathStr);
    } catch {
      // Keep raw string if malformed percent-escape
    }
    // Windows `file:///C:/...` -> `C:/...`
    if (/^\/[a-z]:[\\/]/i.test(pathStr)) {
      pathStr = pathStr.slice(1);
    }
    return pathStr;
  }

  try {
    pathStr = decodeURIComponent(pathStr);
  } catch {
    // Keep raw string if malformed percent-escape
  }

  // Already absolute (POSIX `/...`, UNC `\\...`, or Windows `C:\...` / `C:/...`)
  if (
    pathStr.startsWith("/") ||
    pathStr.startsWith("\\\\") ||
    /^[a-z]:[\\/]/i.test(pathStr)
  ) {
    return pathStr;
  }

  const cwd = (baseCwd || "").trim().replace(/[/\\]+$/, "");
  if (!cwd) return pathStr;
  const sep = cwd.includes("\\") ? "\\" : "/";
  const rel = pathStr.replace(/^\.[\\/]/, "");
  return `${cwd}${sep}${rel}`;
}

/**
 * Resolve any Markdown image `href` (web URL, upload path, or local filesystem path)
 * into a displayable `<img src>` URL on desktop Tauri or remote Web/Mobile.
 */
export function resolveMarkdownImageSrc(
  rawHref: string,
  baseCwd: string,
  uploadsDir: string
): string {
  const trimmed = (rawHref || "").trim();
  if (!trimmed) return "";
  if (
    /^(?:https?|data|blob|asset):/i.test(trimmed) ||
    trimmed.startsWith("/api/uploads/") ||
    trimmed.startsWith("uploads/")
  ) {
    return resolveMediaSrc(trimmed, uploadsDir);
  }
  const localPath = decodeLocalHrefToPath(trimmed, baseCwd);
  if (!localPath) return "";
  return resolveMediaSrc(localPath, uploadsDir);
}
