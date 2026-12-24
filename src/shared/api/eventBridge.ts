import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useAppStore } from "@/app/store";
import { ipc } from "@/shared/api/ipcClient";
import type { DomainEventPayload } from "@/shared/types/domain";

let activeTeardown: (() => void) | null = null;
let attachGeneration = 0;

/** Single centralized Tauri event bridge routing all Rust `DomainEvent`s into Zustand.
 * Enforces a strict single active subscription so React StrictMode double-mounts or HMR
 * can never leave a leaked duplicate `domain-event` listener behind. */
export async function attachEventBridge(): Promise<() => void> {
  const gen = ++attachGeneration;
  activeTeardown?.();
  activeTeardown = null;

  const unlisten: UnlistenFn = await listen<DomainEventPayload>("domain-event", (ev) => {
    void useAppStore.getState().handleDomainEvent(ev.payload);
  });

  // If a newer attach call superseded us while awaiting `listen`, immediately tear down.
  if (gen !== attachGeneration) {
    unlisten();
    return () => {};
  }

  const triggerStaleUpdateCatchup = () => {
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
