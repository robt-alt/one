import { useCallback, useEffect, useRef, useState } from "react";
import { ipc } from "@/shared/api/ipcClient";
import type { ProviderCatalog } from "@/shared/types/domain";

const catalogCache = new Map<string, ProviderCatalog>();

/** Unified model & reasoning-effort catalog loader shared across AgentModal and Onboarding. */
export function useModelCatalog(provider: string, cacheable = true) {
  const [catalog, setCatalog] = useState<ProviderCatalog | null>(() =>
    cacheable ? (catalogCache.get(provider) ?? null) : null
  );
  const [loading, setLoading] = useState(false);
  const reqSeqRef = useRef(0);

  const load = useCallback(
    async (refresh = false) => {
      if (!provider) {
        setCatalog(null);
        return;
      }

      const cached = cacheable ? catalogCache.get(provider) : undefined;
      if (!refresh && cached) {
        setCatalog(cached);
        setLoading(false);
        return;
      }

      // Immediately clear stale catalog from a previous provider before fetching the new one.
      setCatalog((cur) => (cur?.provider === provider ? cur : null));
      const reqId = ++reqSeqRef.current;
      setLoading(true);
      try {
        const res = await ipc.getProviderModels(provider, refresh);
        if (reqSeqRef.current !== reqId) return;
        if (cacheable) {
          catalogCache.set(provider, res);
        }
        setCatalog(res);
      } catch {
        if (reqSeqRef.current !== reqId) return;
        setCatalog(null);
      } finally {
        if (reqSeqRef.current === reqId) {
          setLoading(false);
        }
      }
    },
    [provider, cacheable]
  );

  useEffect(() => {
    void load(false);
  }, [load]);

  const matchedCatalog = catalog && catalog.provider === provider ? catalog : null;
  return { catalog: matchedCatalog, loading, refresh: () => load(true) };
}
