import { useEffect } from "react";
import { useAppStore } from "@/app/store";
import { attachEventBridge } from "@/shared/api/eventBridge";

/**
 * Coordinates the Tauri domain-event bridge and initial store hydration.
 * Kept inside the React component tree (rather than `main.tsx`) so Vite HMR
 * updates to `store.ts` automatically re-hydrate the recreated store without
 * ever re-invoking `ReactDOM.createRoot()`.
 */
export function useAppBootstrap(): void {
  const ready = useAppStore((s) => s.ready);
  const bootstrapping = useAppStore((s) => s.bootstrapping);
  const bootstrapError = useAppStore((s) => s.bootstrapError);
  const bootstrap = useAppStore((s) => s.bootstrap);
  const toast = useAppStore((s) => s.toast);

  // 1. Subscribe to Rust domain events independently so event-bridge setup
  //    never blocks initial data loading.
  useEffect(() => {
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
  }, [toast]);

  // 2. Hydrate store on initial boot and whenever Vite HMR recreates `store.ts`.
  useEffect(() => {
    if (ready || bootstrapping || bootstrapError) return;
    void bootstrap().catch(() => {
      // Error state and toast are already recorded inside `store.bootstrap()`.
    });
  }, [ready, bootstrapping, bootstrapError, bootstrap]);
}
