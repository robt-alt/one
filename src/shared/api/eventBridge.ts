import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useAppStore } from "@/app/store";
import { getClientActiveSpaceId, ipc, remoteApi } from "@/shared/api/ipcClient";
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
let activeRemoteSocket: WebSocket | null = null;
let resyncInFlight: Promise<void> | null = null;
let resyncPendingAgain = false;
const bufferedResyncEvents: DomainEventPayload[] = [];
const MAX_BUFFERED_RESYNC_EVENTS = 512;

const WS_INITIAL_RETRY_MS = 1000;
const WS_MAX_RETRY_MS = 15000;

/**
 * Notify an active remote WebSocket stream that this client switched to another space (D91).
 */
export function notifyWsSpaceChanged(spaceId: string): void {
  const clean = (spaceId || "").trim();
  if (!clean) return;
  if (activeRemoteSocket && activeRemoteSocket.readyState === WebSocket.OPEN) {
    try {
      activeRemoteSocket.send(JSON.stringify({ action: "subscribe_space", space_id: clean }));
    } catch {
      // Non-fatal; reconnect will resubscribe with ?space_id=
    }
  }
}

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

/**
 * Snapshot-gated resync triggered on WebSocket reconnect or server `resync_required` (A205/A267).
 * While fetching the authoritative work snapshot + pending interactions, incremental events are
 * buffered in order and flushed immediately after snapshot application.
 */
export function requestSpaceResync(_reason = "resync_required"): Promise<void> {
  if (resyncInFlight) {
    resyncPendingAgain = true;
    return resyncInFlight;
  }
  resyncInFlight = (async () => {
    try {
      const st = useAppStore.getState();
      if (!st.ready) return;
      const targetSpaceId = getClientActiveSpaceId() || st.activeSpaceId;
      const [workSnap, pendingInteractions] = await Promise.all([
        ipc.getWorkSnapshot(targetSpaceId).catch(() => null),
        ipc.listPendingInteractions().catch(() => null),
      ]);
      // Only apply snapshot if the user didn't switch to another space mid-flight.
      const latest = useAppStore.getState();
      if (!targetSpaceId || latest.activeSpaceId === targetSpaceId) {
        if (workSnap) {
          useAppStore.setState({ workOrders: workSnap.orders || [] });
        }
        if (pendingInteractions) {
          useAppStore.setState({ pendingInteractions });
        }
      }
      await syncActiveRoomAfterReconnect();
    } finally {
      const pending = bufferedResyncEvents.splice(0, bufferedResyncEvents.length);
      resyncInFlight = null;
      for (const ev of pending) {
        await useAppStore.getState().handleDomainEvent(ev);
      }
      if (resyncPendingAgain) {
        resyncPendingAgain = false;
        void requestSpaceResync("resync_followup");
      }
    }
  })();
  return resyncInFlight;
}

function routeIncomingDomainEvent(payload: DomainEventPayload): void {
  if (payload.event === "resync_required") {
    const activeSpace = getClientActiveSpaceId() || useAppStore.getState().activeSpaceId;
    const evSpace = payload.data?.space_id?.trim() || "";
    if (!evSpace || !activeSpace || evSpace === activeSpace) {
      void requestSpaceResync(payload.data?.reason || "resync_required");
    }
    return;
  }
  if (resyncInFlight) {
    if (bufferedResyncEvents.length < MAX_BUFFERED_RESYNC_EVENTS) {
      bufferedResyncEvents.push(payload);
    } else {
      resyncPendingAgain = true;
    }
    return;
  }
  void useAppStore.getState().handleDomainEvent(payload);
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
      if (activeRemoteSocket === socket) {
        activeRemoteSocket = null;
      }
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
      const spaceId = getClientActiveSpaceId() || useAppStore.getState().activeSpaceId || "";
      const spaceParam = spaceId ? `&space_id=${encodeURIComponent(spaceId)}` : "";
      wsUrl = `${wsBase}/api/ws/events?ticket=${encodeURIComponent(ticket)}${spaceParam}`;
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
      activeRemoteSocket = ws;

      ws.onopen = () => {
        if (disposed || gen !== attachGeneration) {
          ws.close();
          return;
        }
        const wasReconnect = hadConnectedOnce;
        hadConnectedOnce = true;
        retryDelay = WS_INITIAL_RETRY_MS;
        setConnectionStatus("connected");
        const curSpace = getClientActiveSpaceId() || useAppStore.getState().activeSpaceId || "";
        if (curSpace) {
          notifyWsSpaceChanged(curSpace);
        }
        if (wasReconnect) {
          void requestSpaceResync("ws_reconnect");
        }
      };

      ws.onmessage = (ev) => {
        if (disposed || gen !== attachGeneration) return;
        if (typeof ev.data !== "string" || !ev.data) return;
        try {
          const parsed = JSON.parse(ev.data) as DomainEventPayload | { event?: string };
          if (parsed && typeof parsed.event === "string" && parsed.event !== "pong") {
            routeIncomingDomainEvent(parsed as DomainEventPayload);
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
        if (activeRemoteSocket === ws) {
          activeRemoteSocket = null;
        }
        if (disposed || gen !== attachGeneration) return;
        if (ev.code === 4401) {
          setConnectionStatus("auth_required");
          return;
        }
        if (ev.code === 4403) {
          // 4403 means scope/origin rejection on an authenticated socket; preserve pairing.
          setConnectionStatus("reconnecting", "WS 4403 forbidden");
          scheduleReconnect();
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
      routeIncomingDomainEvent(ev.payload);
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
