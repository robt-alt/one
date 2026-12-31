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

const authenticatedBlobCache = new Map<string, string>();

function buildRemoteUploadUrl(file: string, spaceId?: string): string {
  const cfg = loadRemoteConfig();
  const base = cfg.serverUrl || "";
  const encoded = encodeURIComponent(file);
  const params = new URLSearchParams();
  if (cfg.deviceToken) params.set("token", cfg.deviceToken);
  if (spaceId) params.set("space_id", spaceId);
  const qs = params.toString();
  return `${base}/api/uploads/${encoded}${qs ? `?${qs}` : ""}`;
}

/**
 * Fetch a remote upload using `Authorization: Bearer` header (never leaking token in query string)
 * and cache an ephemeral object URL that is revoked on auth change / logout.
 */
export async function fetchAuthenticatedUploadObjectUrl(
  file: string,
  spaceId?: string,
): Promise<string> {
  const cfg = loadRemoteConfig();
  if (!cfg.serverUrl || !cfg.deviceToken || !file) return "";
  const key = `${cfg.serverUrl}|${cfg.deviceToken}|${spaceId || ""}|${file}`;
  const cached = authenticatedBlobCache.get(key);
  if (cached) return cached;

  const headers: Record<string, string> = {
    Authorization: `Bearer ${cfg.deviceToken}`,
  };
  if (spaceId) headers["X-One-Space-Id"] = spaceId;
  const res = await fetch(`${cfg.serverUrl}/api/uploads/${encodeURIComponent(file)}`, { headers });
  if (!res.ok) return "";
  const blob = await res.blob();
  const objectUrl = URL.createObjectURL(blob);
  authenticatedBlobCache.set(key, objectUrl);
  return objectUrl;
}

/** Revoke all cached authenticated upload object URLs (call on logout, device revocation, or space switch). */
export function revokeAuthenticatedUploadCache(): void {
  for (const url of authenticatedBlobCache.values()) {
    try {
      URL.revokeObjectURL(url);
    } catch {
      // ignore
    }
  }
  authenticatedBlobCache.clear();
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

/** Check whether an avatar field holds an uploaded/remote image URL rather than an emoji or monogram. */
export function isAvatarImageUrl(value?: string | null): boolean {
  const s = (value || "").trim();
  return (
    s.startsWith("/api/uploads/") ||
    s.startsWith("uploads/") ||
    s.startsWith("http://") ||
    s.startsWith("https://") ||
    s.startsWith("data:image/") ||
    s.startsWith("blob:")
  );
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

/**
 * Center-crop and downscale an uploaded avatar image into a compact square `data:image/*` URL
 * suitable for lightweight local persistence (e.g. localStorage-backed squads).
 */
export function readAvatarFileAsDataUrl(file: File, targetSize = 160): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error || new Error("Failed to read image"));
    reader.onload = () => {
      const rawUrl = String(reader.result || "");
      if (!rawUrl.startsWith("data:image/")) {
        reject(new Error("Invalid image file"));
        return;
      }
      const img = new Image();
      img.onerror = () => {
        if (rawUrl.length <= 256 * 1024) {
          resolve(rawUrl);
        } else {
          reject(new Error("Unsupported image format"));
        }
      };
      img.onload = () => {
        try {
          const canvas = document.createElement("canvas");
          canvas.width = targetSize;
          canvas.height = targetSize;
          const ctx = canvas.getContext("2d");
          if (!ctx) {
            resolve(rawUrl);
            return;
          }
          const side = Math.min(img.naturalWidth || targetSize, img.naturalHeight || targetSize);
          const sx = Math.max(0, Math.floor(((img.naturalWidth || side) - side) / 2));
          const sy = Math.max(0, Math.floor(((img.naturalHeight || side) - side) / 2));
          ctx.imageSmoothingEnabled = true;
          ctx.imageSmoothingQuality = "high";
          ctx.drawImage(img, sx, sy, side, side, 0, 0, targetSize, targetSize);
          const webp = canvas.toDataURL("image/webp", 0.86);
          if (webp.startsWith("data:image/webp")) {
            resolve(webp);
            return;
          }
          resolve(canvas.toDataURL("image/png"));
        } catch (err) {
          reject(err instanceof Error ? err : new Error("Failed to process image"));
        }
      };
      img.src = rawUrl;
    };
    reader.readAsDataURL(file);
  });
}
