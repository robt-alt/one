import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useAppStore } from "@/app/store";
import { ipc, remoteApi } from "@/shared/api/ipcClient";
import {
  getActiveTransportMode,
  isTauriRuntime,
  loadRemoteConfig,
  requiresRemotePairing,
  setConnectionStatus,
  toWebSocketBaseUrl,
} from "@/shared/api/runtimeEnv";
import type { DomainEventPayload } from "@/shared/types/domain";

let activeTeardown: (() => void) | null = null;
let attachGeneration = 0;

const WS_INITIAL_RETRY_MS = 1000;
const WS_MAX_RETRY_MS = 15000;

/** Catch up any persisted messages missed while the mobile/web WebSocket was offline. */
async function syncActiveRoomAfterReconnect(): Promise<void> {
  const s = useAppStore.getState();
  if (!s.ready || !s.activeRoomId) return;
  const roomId = s.activeRoomId;
  const lastId = s.messages.length ? s.messages[s.messages.length - 1].id : 0;
  try {
    const delta = await ipc.listMessages(roomId, lastId, 200);
    if (!delta.length) return;
    for (const message of delta) {
      await useAppStore.getState().handleDomainEvent({
        event: "message_created",
        data: { message },
      });
    }
  } catch {
    // Non-fatal; next user action or manual refresh will hydrate.
  }
}

function attachRemoteWebSocket(gen: number): () => void {
  let disposed = false;
  let socket: WebSocket | null = null;
  let retryTimer = 0;
  let retryDelay = WS_INITIAL_RETRY_MS;
  let hadConnectedOnce = false;

  const clearRetryTimer = () => {
    if (retryTimer) {
      window.clearTimeout(retryTimer);
      retryTimer = 0;
    }
  };

  const closeSocket = () => {
    if (socket) {
      try {
        socket.onopen = null;
        socket.onmessage = null;
        socket.onerror = null;
        socket.onclose = null;
        socket.close();
      } catch {
        // ignore close error
      }
      socket = null;
    }
  };

  const scheduleReconnect = () => {
    if (disposed || gen !== attachGeneration) return;
    if (requiresRemotePairing()) {
      setConnectionStatus("auth_required");
      return;
    }
    clearRetryTimer();
    const delay = retryDelay;
    retryDelay = Math.min(WS_MAX_RETRY_MS, retryDelay * 2);
    setConnectionStatus(navigator.onLine ? "reconnecting" : "offline");
    retryTimer = window.setTimeout(() => {
      retryTimer = 0;
      void connect();
    }, delay);
  };

  const connect = async () => {
    if (disposed || gen !== attachGeneration) return;
    const cfg = loadRemoteConfig();
    if (!cfg.serverUrl || !cfg.deviceToken) {
      setConnectionStatus("auth_required");
      return;
    }
    if (typeof navigator !== "undefined" && !navigator.onLine) {
      setConnectionStatus("offline");
      return;
    }

    clearRetryTimer();
    closeSocket();
    setConnectionStatus(hadConnectedOnce ? "reconnecting" : "connecting");

    let wsUrl = "";
    try {
      const wsBase = toWebSocketBaseUrl(cfg.serverUrl);
      const ticket = await remoteApi.fetchWsTicket();
      wsUrl = `${wsBase}/api/ws/events?ticket=${encodeURIComponent(ticket)}`;
    } catch (err) {
      if (disposed || gen !== attachGeneration) return;
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes("401") || msg.toLowerCase().includes("unauthorized")) {
        setConnectionStatus("auth_required", msg);
        return;
      }
      setConnectionStatus("reconnecting", msg);
      scheduleReconnect();
      return;
    }

    if (disposed || gen !== attachGeneration) return;
    try {
      const ws = new WebSocket(wsUrl);
      socket = ws;

      ws.onopen = () => {
        if (disposed || gen !== attachGeneration) {
          ws.close();
          return;
        }
        const wasReconnect = hadConnectedOnce;
        hadConnectedOnce = true;
        retryDelay = WS_INITIAL_RETRY_MS;
        setConnectionStatus("connected");
        if (wasReconnect) {
          void syncActiveRoomAfterReconnect();
        }
      };

      ws.onmessage = (ev) => {
        if (disposed || gen !== attachGeneration) return;
        if (typeof ev.data !== "string" || !ev.data) return;
        try {
          const parsed = JSON.parse(ev.data) as DomainEventPayload | { event?: string };
          if (parsed && typeof parsed.event === "string" && parsed.event !== "pong") {
            void useAppStore.getState().handleDomainEvent(parsed as DomainEventPayload);
          }
        } catch {
          // ignore malformed non-event frames
        }
      };

      ws.onerror = () => {
        // onclose always follows and triggers backoff reconnect
      };

      ws.onclose = (ev) => {
        if (socket === ws) {
          socket = null;
        }
        if (disposed || gen !== attachGeneration) return;
        if (ev.code === 4401 || ev.code === 4403) {
          setConnectionStatus("auth_required");
          return;
        }
        scheduleReconnect();
      };
    } catch (err) {
      setConnectionStatus("reconnecting", err instanceof Error ? err.message : String(err));
      scheduleReconnect();
    }
  };

  const onOnline = () => {
    if (disposed || gen !== attachGeneration) return;
    retryDelay = WS_INITIAL_RETRY_MS;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      void connect();
    }
  };

  const onOffline = () => {
    if (disposed || gen !== attachGeneration) return;
    setConnectionStatus("offline");
  };

  const onForeground = () => {
    if (disposed || gen !== attachGeneration || document.hidden) return;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      retryDelay = WS_INITIAL_RETRY_MS;
      void connect();
    } else {
      void syncActiveRoomAfterReconnect();
    }
  };

  window.addEventListener("online", onOnline);
  window.addEventListener("offline", onOffline);
  document.addEventListener("visibilitychange", onForeground);

  void connect();

  return () => {
    disposed = true;
    clearRetryTimer();
    closeSocket();
    window.removeEventListener("online", onOnline);
    window.removeEventListener("offline", onOffline);
    document.removeEventListener("visibilitychange", onForeground);
  };
}

/**
 * Single centralized event bridge routing all Rust `DomainEvent`s into Zustand.
 * Automatically selects Tauri native IPC events on desktop or authenticated WebSocket
 * streaming (with backoff reconnect + incremental message catch-up) in Web/Mobile/Remote mode.
 */
export async function attachEventBridge(): Promise<() => void> {
  const gen = ++attachGeneration;
  activeTeardown?.();
  activeTeardown = null;

  const mode = getActiveTransportMode();
  let unlisten: UnlistenFn | (() => void) = () => {};

  if (mode === "tauri" && isTauriRuntime()) {
    setConnectionStatus("connected");
    const tauriUnlisten = await listen<DomainEventPayload>("domain-event", (ev) => {
      void useAppStore.getState().handleDomainEvent(ev.payload);
    });
    if (gen !== attachGeneration) {
      tauriUnlisten();
      return () => {};
    }
    unlisten = tauriUnlisten;
  } else {
    unlisten = attachRemoteWebSocket(gen);
  }

  const triggerStaleUpdateCatchup = () => {
    if (mode !== "tauri" || !isTauriRuntime()) return;
    // Wall-clock-gated on Rust side (no-op if checked within 30 min or 60s cooldown);
    // ensures macOS sleep / App Nap never leaves scheduled checks stuck in idle.
    void ipc.checkAppUpdate(true).catch(() => {});
  };

  const onVisibilityChange = () => {
    if (!document.hidden) {
      const s = useAppStore.getState();
      if (s.tab === "messages" && s.activeRoomId) {
        const active = s.rooms.find((r) => r.id === s.activeRoomId);
        if (active && active.unread_count > 0) {
          void s.markRoomRead(active.id);
        }
      }
      triggerStaleUpdateCatchup();
    }
  };
  const onWindowFocus = () => {
    triggerStaleUpdateCatchup();
  };
  document.addEventListener("visibilitychange", onVisibilityChange);
  window.addEventListener("focus", onWindowFocus);

  let disposed = false;
  const teardown = () => {
    if (disposed) return;
    disposed = true;
    unlisten();
    document.removeEventListener("visibilitychange", onVisibilityChange);
    window.removeEventListener("focus", onWindowFocus);
    if (activeTeardown === teardown) {
      activeTeardown = null;
    }
  };
  activeTeardown = teardown;
  return teardown;
}

if (import.meta.hot) {
  import.meta.hot.dispose(() => {
    activeTeardown?.();
    activeTeardown = null;
  });
}
