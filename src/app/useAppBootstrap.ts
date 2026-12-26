import { useEffect } from "react";
import { useAppStore } from "@/app/store";
import { attachEventBridge } from "@/shared/api/eventBridge";
import {
  clearConsumedPairingHint,
  consumeUrlPairingHint,
  getDefaultRemoteServerUrl,
  loadRemoteConfig,
  normalizeServerUrl,
  recheckUrlPairingHint,
  requiresRemotePairing,
  subscribeConnection,
} from "@/shared/api/runtimeEnv";

/**
 * Coordinates the transport event bridge (Tauri IPC on desktop or authenticated WebSocket
 * in Web/Mobile/Remote mode), remote pairing gate, and initial store hydration.
 */
export function useAppBootstrap(): void {
  const ready = useAppStore((s) => s.ready);
  const bootstrapping = useAppStore((s) => s.bootstrapping);
  const bootstrapError = useAppStore((s) => s.bootstrapError);
  const transportMode = useAppStore((s) => s.transportMode);
  const remoteServerUrl = useAppStore((s) => s.remoteServerUrl);
  const connectionStatus = useAppStore((s) => s.connectionStatus);
  const remoteSetupOpen = useAppStore((s) => s.remoteSetupOpen);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const syncConnectionState = useAppStore((s) => s.syncConnectionState);
  const openRemoteSetup = useAppStore((s) => s.openRemoteSetup);
  const toast = useAppStore((s) => s.toast);

  // 0. Scrub and cache any `#pair=...` QR pairing hint from the URL before routing,
  //    listen for live `hashchange` (e.g. pasting a pairing link into an open tab),
  //    and keep Zustand synchronized with the live transport/WebSocket connection status.
  useEffect(() => {
    const hint = consumeUrlPairingHint();
    if (hint && (hint.pairingCode || hint.token || hint.serverUrl)) {
      openRemoteSetup();
    }
    const onHashChange = () => {
      const nextHint = recheckUrlPairingHint();
      if (!nextHint || !(nextHint.pairingCode || nextHint.token || nextHint.serverUrl)) {
        return;
      }
      // If this already-connected tab receives a re-scanned `#pair=...` link for the same Hub,
      // stay seamlessly in the active session without flashing the pairing gate.
      const cfg = loadRemoteConfig();
      const targetUrl = normalizeServerUrl(
        nextHint.serverUrl || cfg.serverUrl || getDefaultRemoteServerUrl()
      );
      const st = useAppStore.getState();
      if (
        nextHint.pairingCode &&
        !nextHint.token &&
        st.ready &&
        st.connectionStatus === "connected" &&
        cfg.deviceToken &&
        normalizeServerUrl(cfg.serverUrl) === targetUrl
      ) {
        clearConsumedPairingHint();
        return;
      }
      openRemoteSetup();
    };
    window.addEventListener("hashchange", onHashChange);
    const unsubConn = subscribeConnection((snap) => {
      syncConnectionState({
        transportMode: snap.mode,
        connectionStatus: snap.status,
        remoteServerUrl: snap.serverUrl,
        remoteConnectionError: snap.lastError,
      });
    });
    return () => {
      window.removeEventListener("hashchange", onHashChange);
      unsubConn();
    };
  }, [syncConnectionState, openRemoteSetup]);

  const waitingForPairing =
    transportMode === "remote" && (requiresRemotePairing() || remoteSetupOpen);

  // 1. Subscribe to Rust domain events (Tauri IPC or remote WS) whenever transport is configured.
  useEffect(() => {
    if (waitingForPairing) return;

    let cleanup: (() => void) | undefined;
    let active = true;

    (async () => {
      try {
        const detach = await attachEventBridge();
        if (!active) {
          detach();
          return;
        }
        cleanup = detach;
      } catch (e) {
        if (active) {
          toast((e as Error).message);
        }
      }
    })();

    return () => {
      active = false;
      cleanup?.();
    };
  }, [waitingForPairing, transportMode, remoteServerUrl, toast]);

  // 2. Hydrate store once transport is ready (skipped while awaiting remote pairing credentials).
  useEffect(() => {
    if (waitingForPairing || connectionStatus === "auth_required") return;
    if (ready || bootstrapping || bootstrapError) return;
    void bootstrap().catch(() => {
      // Error state and toast are already recorded inside `store.bootstrap()`.
    });
  }, [waitingForPairing, connectionStatus, ready, bootstrapping, bootstrapError, bootstrap]);
}
