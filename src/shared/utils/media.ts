import { convertFileSrc } from "@tauri-apps/api/core";
import { getActiveTransportMode, isTauriRuntime, loadRemoteConfig } from "@/shared/api/runtimeEnv";

/** Normalize path strings across macOS & Windows without exposing trailing slashes. */
export function normalizePath(raw?: string | null): string {
  const s = String(raw || "").trim();
  if (!s) return "";
  if (s === "/" || (s.length === 3 && s.endsWith(":\\"))) return s;
  return s.replace(/[/\\]+$/, "");
}

/** Extract clean folder name for UI display (never exposes raw parent path). */
export function folderBaseName(raw?: string | null): string {
  const norm = normalizePath(raw);
  if (!norm) return "";
  const parts = norm.split(/[/\\]+/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : norm;
}

function buildRemoteUploadUrl(file: string): string {
  const cfg = loadRemoteConfig();
  const base = cfg.serverUrl || "";
  const encoded = encodeURIComponent(file);
  const tokenQuery = cfg.deviceToken ? `?token=${encodeURIComponent(cfg.deviceToken)}` : "";
  return `${base}/api/uploads/${encoded}${tokenQuery}`;
}

/**
 * Resolve stored upload URLs or absolute local file paths into a displayable URL.
 * Uses Tauri `convertFileSrc` on desktop and authenticated HTTP URLs in Web/Mobile/Remote mode.
 */
export function resolveMediaSrc(urlOrPath: string, uploadsDir: string, fallbackPath?: string): string {
  const raw = (urlOrPath || "").trim();
  if (raw.startsWith("http://") || raw.startsWith("https://") || raw.startsWith("data:") || raw.startsWith("asset:") || raw.startsWith("blob:")) {
    return raw;
  }

  const useTauriLocal = getActiveTransportMode() === "tauri" && isTauriRuntime();

  if (raw.startsWith("/api/uploads/")) {
    const file = raw.slice("/api/uploads/".length);
    if (!file) return "";
    if (!useTauriLocal) return buildRemoteUploadUrl(file);
    const sep = uploadsDir.includes("\\") ? "\\" : "/";
    const baseUploads = normalizePath(uploadsDir);
    if (baseUploads) return convertFileSrc(`${baseUploads}${sep}${file}`);
  }
  if (raw.startsWith("uploads/")) {
    const file = raw.slice("uploads/".length);
    if (!file) return "";
    if (!useTauriLocal) return buildRemoteUploadUrl(file);
    const sep = uploadsDir.includes("\\") ? "\\" : "/";
    const baseUploads = normalizePath(uploadsDir);
    if (baseUploads) return convertFileSrc(`${baseUploads}${sep}${file}`);
  }

  if (!useTauriLocal) {
    return "";
  }

  const candidate = fallbackPath?.trim() || raw;
  if (candidate) {
    return convertFileSrc(candidate);
  }
  return "";
}

/** Read a browser `File` into base64 string (without data URL prefix) for IPC upload. */
export function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const str = String(reader.result || "");
      const idx = str.indexOf(",");
      resolve(idx >= 0 ? str.slice(idx + 1) : str);
    };
    reader.onerror = () => reject(reader.error || new Error("Failed to read file"));
    reader.readAsDataURL(file);
  });
}
