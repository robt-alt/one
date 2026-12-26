import type { ConnectionStatus, RemoteConnectionConfig, TransportMode } from "@/shared/types/domain";

const REMOTE_CONFIG_STORAGE_KEY = "one_remote_connection_v1";

export interface PairingUrlHint {
  serverUrl?: string;
  pairingCode?: string;
  token?: string;
}

export interface ConnectionSnapshot {
  mode: TransportMode;
  status: ConnectionStatus;
  serverUrl: string;
  deviceId: string;
  deviceName: string;
  hasToken: boolean;
  lastError: string;
}

type ConnectionListener = (snapshot: ConnectionSnapshot) => void;

const listeners = new Set<ConnectionListener>();
let currentStatus: ConnectionStatus = "idle";
let lastConnectionError = "";
let cachedPairingHint: PairingUrlHint | null | undefined = undefined;

/** Detect whether the frontend is running inside the native Tauri desktop WebView. */
export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") return false;
  return "__TAURI_INTERNALS__" in window || "__TAURI__" in window;
}

/** Normalize user-entered server URLs (strips trailing slash, infers protocol). */
export function normalizeServerUrl(raw: string): string {
  const trimmed = (raw || "").trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  if (/^https?:\/\//i.test(trimmed)) return trimmed;
  if (/^(localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(:\d+)?(\/|$)/i.test(trimmed)) {
    return `http://${trimmed}`;
  }
  return `https://${trimmed}`;
}

/** Convert an HTTP(S) base URL to its corresponding WS(S) base URL. */
export function toWebSocketBaseUrl(httpUrl: string): string {
  const normalized = normalizeServerUrl(httpUrl);
  if (!normalized) return "";
  if (normalized.startsWith("https://")) {
    return `wss://${normalized.slice("https://".length)}`;
  }
  if (normalized.startsWith("http://")) {
    return `ws://${normalized.slice("http://".length)}`;
  }
  return normalized;
}

/** Infer a friendly default device label from the current browser User-Agent. */
export function detectDefaultDeviceName(): string {
  if (typeof navigator === "undefined") return "Web Client";
  const ua = navigator.userAgent || "";
  if (/iPhone/i.test(ua)) return "iPhone Web";
  if (/iPad/i.test(ua)) return "iPad Web";
  if (/Android/i.test(ua)) return "Android Web";
  if (/Macintosh|Mac OS X/i.test(ua)) return "Mac Web";
  if (/Windows/i.test(ua)) return "Windows Web";
  if (/Linux/i.test(ua)) return "Linux Web";
  return "Web Client";
}

/** Default remote server URL when served directly from `one-daemon` (e.g. via Cloudflare Tunnel). */
export function getDefaultRemoteServerUrl(): string {
  if (typeof window === "undefined") return "";
  const { protocol, origin } = window.location;
  if (protocol === "http:" || protocol === "https:") {
    return normalizeServerUrl(origin);
  }
  return "";
}

/**
 * Extract optional QR-code pairing hints from `#pair=...` or `?pair=...` once,
 * then immediately scrub sensitive tokens from the browser address bar.
 */
export function consumeUrlPairingHint(): PairingUrlHint | null {
  if (cachedPairingHint !== undefined) return cachedPairingHint;
  cachedPairingHint = null;
  if (typeof window === "undefined") return null;

  try {
    const hashRaw = window.location.hash.startsWith("#")
      ? window.location.hash.slice(1)
      : window.location.hash;
    const hashParams = new URLSearchParams(hashRaw);
    const queryParams = new URLSearchParams(window.location.search);

    const server = hashParams.get("server") || queryParams.get("server") || undefined;
    const pair = hashParams.get("pair") || queryParams.get("pair") || undefined;
    const token = hashParams.get("token") || queryParams.get("token") || undefined;

    if (server || pair || token) {
      cachedPairingHint = {
        serverUrl: server ? normalizeServerUrl(server) : undefined,
        pairingCode: pair?.trim() || undefined,
        token: token?.trim() || undefined,
      };
      const cleanUrl = `${window.location.pathname}`;
      window.history.replaceState(null, "", cleanUrl);
    }
  } catch {
    // ignore malformed URL fragments
  }
  return cachedPairingHint;
}

export function clearConsumedPairingHint(): void {
  cachedPairingHint = null;
}

/** Re-inspect `window.location.hash` / `search` (e.g. after a live `hashchange` event). */
export function recheckUrlPairingHint(): PairingUrlHint | null {
  if (typeof window === "undefined") return null;
  if (!window.location.hash && !window.location.search) return null;
  cachedPairingHint = undefined;
  return consumeUrlPairingHint();
}

export function loadRemoteConfig(): RemoteConnectionConfig {
  const defaultMode: TransportMode = isTauriRuntime() ? "tauri" : "remote";
  const fallback: RemoteConnectionConfig = {
    mode: defaultMode,
    serverUrl: defaultMode === "remote" ? getDefaultRemoteServerUrl() : "",
    deviceToken: "",
    deviceId: "",
    deviceName: detectDefaultDeviceName(),
  };

  if (typeof window === "undefined") return fallback;
  try {
    const raw = localStorage.getItem(REMOTE_CONFIG_STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as Partial<RemoteConnectionConfig>;
    const mode: TransportMode =
      parsed.mode === "remote"
        ? "remote"
        : parsed.mode === "tauri" && isTauriRuntime()
          ? "tauri"
          : defaultMode;
    return {
      mode,
      serverUrl: normalizeServerUrl(parsed.serverUrl || fallback.serverUrl),
      deviceToken: typeof parsed.deviceToken === "string" ? parsed.deviceToken.trim() : "",
      deviceId: typeof parsed.deviceId === "string" ? parsed.deviceId.trim() : "",
      deviceName:
        typeof parsed.deviceName === "string" && parsed.deviceName.trim()
          ? parsed.deviceName.trim()
          : fallback.deviceName,
    };
  } catch {
    return fallback;
  }
}

export function saveRemoteConfig(patch: Partial<RemoteConnectionConfig>): RemoteConnectionConfig {
  const current = loadRemoteConfig();
  const nextMode: TransportMode =
    patch.mode === "tauri" && !isTauriRuntime()
      ? "remote"
      : (patch.mode ?? current.mode);
  const next: RemoteConnectionConfig = {
    mode: nextMode,
    serverUrl:
      patch.serverUrl !== undefined ? normalizeServerUrl(patch.serverUrl) : current.serverUrl,
    deviceToken:
      patch.deviceToken !== undefined ? patch.deviceToken.trim() : current.deviceToken,
    deviceId: patch.deviceId !== undefined ? patch.deviceId.trim() : current.deviceId,
    deviceName:
      patch.deviceName !== undefined && patch.deviceName.trim()
        ? patch.deviceName.trim()
        : current.deviceName,
  };
  try {
    localStorage.setItem(REMOTE_CONFIG_STORAGE_KEY, JSON.stringify(next));
  } catch {
    // ignore storage quota errors
  }
  emitSnapshot();
  return next;
}

export function clearRemoteCredentials(): RemoteConnectionConfig {
  return saveRemoteConfig({
    mode: isTauriRuntime() ? "tauri" : "remote",
    deviceToken: "",
    deviceId: "",
  });
}

export function getActiveTransportMode(): TransportMode {
  return loadRemoteConfig().mode;
}

/** Whether the app must show the remote pairing/login gate before attempting bootstrap. */
export function requiresRemotePairing(): boolean {
  const cfg = loadRemoteConfig();
  if (cfg.mode === "tauri") return false;
  return !cfg.serverUrl || !cfg.deviceToken;
}

export function getConnectionSnapshot(): ConnectionSnapshot {
  const cfg = loadRemoteConfig();
  const effectiveStatus: ConnectionStatus =
    cfg.mode === "tauri"
      ? "connected"
      : currentStatus === "idle" && requiresRemotePairing()
        ? "auth_required"
        : currentStatus;
  return {
    mode: cfg.mode,
    status: effectiveStatus,
    serverUrl: cfg.serverUrl,
    deviceId: cfg.deviceId,
    deviceName: cfg.deviceName,
    hasToken: Boolean(cfg.deviceToken),
    lastError: lastConnectionError,
  };
}

function emitSnapshot(): void {
  const snap = getConnectionSnapshot();
  for (const fn of listeners) {
    try {
      fn(snap);
    } catch {
      // isolate subscriber errors
    }
  }
}

export function setConnectionStatus(status: ConnectionStatus, errorDetail = ""): void {
  if (currentStatus === status && lastConnectionError === errorDetail) return;
  currentStatus = status;
  lastConnectionError = errorDetail;
  emitSnapshot();
}

export function subscribeConnection(listener: ConnectionListener): () => void {
  listeners.add(listener);
  listener(getConnectionSnapshot());
  return () => {
    listeners.delete(listener);
  };
}
