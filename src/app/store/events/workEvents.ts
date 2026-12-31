import { upsertExecutionStep } from "@/app/store/persistence";
import type { StoreGet, StoreSet } from "@/app/store/types";
import type {
  DomainEventPayload,
  LiveWorkActivityEntry,
  LiveWorkUnitState,
} from "@/shared/types/domain";

export type WorkDomainEvent = Extract<
  DomainEventPayload,
  {
    event:
      | "work_orders_changed"
      | "work_order_updated"
      | "work_unit_progress"
      | "runtime_interaction_opened"
      | "runtime_interaction_resolved";
  }
>;

export function handleWorkDomainEvent(
  payload: WorkDomainEvent,
  set: StoreSet,
  get: StoreGet
): void {
  switch (payload.event) {
    case "work_orders_changed": {
      const orders = payload.data.orders;
      const activeSpaceId = get().activeSpaceId;
      if (
        orders.length > 0 &&
        activeSpaceId &&
        orders.every((w) => w.space_id && w.space_id !== activeSpaceId)
      ) {
        void get().refreshSpaceSummaries();
        break;
      }
      void get().refreshSpaceSummaries();
      set((s) => {
        const alive = new Set(orders.map((w) => w.id));
        const allUnitIds = new Set<string>();
        const activeUnitIds = new Set<string>();
        for (const w of orders) {
          for (const st of w.stages) {
            for (const u of st.units) {
              allUnitIds.add(u.id);
              if (
                w.status === "running" &&
                (u.status === "pending" ||
                  u.status === "preparing" ||
                  u.status === "running" ||
                  u.status === "verifying")
              ) {
                activeUnitIds.add(u.id);
              }
            }
          }
        }
        const nextStarted: Record<string, number> = {};
        for (const [id, ts] of Object.entries(s.workOrderStartedAt)) {
          if (alive.has(id)) nextStarted[id] = ts;
        }
        const nextLive: Record<string, LiveWorkUnitState> = {};
        const nextLogs: Record<string, LiveWorkUnitState> = {};
        for (const [uid, log] of Object.entries(s.workUnitLogs)) {
          if (allUnitIds.has(uid)) nextLogs[uid] = log;
        }
        for (const [uid, prog] of Object.entries(s.liveWorkProgress)) {
          if (activeUnitIds.has(uid)) {
            nextLive[uid] = prog;
          } else if (allUnitIds.has(uid)) {
            nextLogs[uid] = prog;
          }
        }
        return {
          workOrders: orders,
          workOrderStartedAt: nextStarted,
          liveWorkProgress: nextLive,
          workUnitLogs: nextLogs,
        };
      });
      break;
    }
    case "work_order_updated": {
      const ord = payload.data.order;
      const activeSpaceId = get().activeSpaceId;
      if (ord.space_id && activeSpaceId && ord.space_id !== activeSpaceId) {
        void get().refreshSpaceSummaries();
        break;
      }
      void get().refreshSpaceSummaries();
      set((s) => {
        const exists = s.workOrders.some((w) => w.id === ord.id);
        const nextOrders = exists
          ? s.workOrders.map((w) => (w.id === ord.id ? ord : w))
          : [ord, ...s.workOrders];
        const nextStarted = { ...s.workOrderStartedAt };
        const now = Date.now();
        if (ord.status === "running") {
          if (!nextStarted[ord.id]) nextStarted[ord.id] = now;
        } else {
          delete nextStarted[ord.id];
        }
        let liveChanged = false;
        let logsChanged = false;
        const nextLive = { ...s.liveWorkProgress };
        const nextLogs = { ...s.workUnitLogs };
        for (const st of ord.stages) {
          for (const u of st.units) {
            const isUnitActive =
              ord.status === "running" &&
              (u.status === "preparing" || u.status === "running" || u.status === "verifying");
            const isUnitPotentiallyLive =
              isUnitActive || (ord.status === "running" && u.status === "pending");
            if (!isUnitPotentiallyLive && u.id in nextLive) {
              const rawSteps =
                Array.isArray(u.activity_steps) && u.activity_steps.length > 0
                  ? u.activity_steps
                  : nextLive[u.id].steps || [];
              const persistedSteps = rawSteps.map((step) =>
                step.status === "running"
                  ? { ...step, status: "error" as const, finished_at_ms: step.finished_at_ms ?? now }
                  : step
              );
              nextLogs[u.id] = {
                ...nextLive[u.id],
                status: u.status,
                updated_at: now,
                steps: persistedSteps,
              };
              logsChanged = true;
              delete nextLive[u.id];
              liveChanged = true;
            } else if (
              !isUnitPotentiallyLive &&
              u.id in nextLogs &&
              Array.isArray(u.activity_steps) &&
              u.activity_steps.length > 0
            ) {
              // Reconcile settled logs with the authoritative SQLite snapshot so failed/cancelled
              // steps marked `error` on disk always overwrite any stale pre-snapshot `running` state.
              nextLogs[u.id] = {
                ...nextLogs[u.id],
                status: u.status,
                updated_at: now,
                steps: u.activity_steps,
              };
              logsChanged = true;
            } else if (isUnitActive && !(u.id in nextLive)) {
              nextLive[u.id] = {
                order_id: ord.id,
                unit_id: u.id,
                status: u.status,
                activity: "",
                stream_text: "",
                thinking_text: "",
                started_at: now,
                updated_at: now,
                activities: [],
                steps: Array.isArray(u.activity_steps) ? [...u.activity_steps] : [],
              };
              liveChanged = true;
            }
          }
        }
        return {
          workOrders: nextOrders,
          workOrderStartedAt: nextStarted,
          liveWorkProgress: liveChanged ? nextLive : s.liveWorkProgress,
          workUnitLogs: logsChanged ? nextLogs : s.workUnitLogs,
        };
      });
      break;
    }
    case "work_unit_progress": {
      const p = payload.data;
      if (!get().workOrders.some((w) => w.id === p.order_id)) {
        break;
      }
      set((s) => {
        const now = Date.now();
        const next = { ...s.liveWorkProgress };
        const nextLogs = { ...s.workUnitLogs };
        if (p.status === "completed" || p.status === "failed" || p.status === "cancelled") {
          const prev = next[p.unit_id];
          if (prev) {
            const finalSteps = p.step_update
              ? upsertExecutionStep(prev.steps, p.step_update)
              : prev.steps || [];
            nextLogs[p.unit_id] = {
              ...prev,
              status: p.status,
              updated_at: now,
              steps: finalSteps,
            };
          }
          delete next[p.unit_id];
          return { liveWorkProgress: next, workUnitLogs: nextLogs };
        }
        const prev = next[p.unit_id];
        const samePhase = Boolean(prev && prev.status === p.status);
        const preservedStream =
          !p.stream_text && samePhase && prev ? prev.stream_text : p.stream_text || "";
        const preservedThinking =
          !p.thinking_text && samePhase && prev ? prev.thinking_text : p.thinking_text || "";
        const activityText = (p.activity || "").trim();
        const prevActs: LiveWorkActivityEntry[] = prev ? prev.activities : [];
        let nextActs = prevActs;
        const lastAct = prevActs[prevActs.length - 1];
        if (
          activityText &&
          (!lastAct || lastAct.text !== activityText || lastAct.status !== p.status)
        ) {
          nextActs = [...prevActs, { ts: now, status: p.status, text: activityText }].slice(-60);
        } else if (!activityText && prev && prev.status !== p.status) {
          nextActs = [...prevActs, { ts: now, status: p.status, text: p.status }].slice(-60);
        }
        const nextSteps = p.step_update
          ? upsertExecutionStep(prev?.steps, p.step_update)
          : prev?.steps || [];
        next[p.unit_id] = {
          order_id: p.order_id,
          unit_id: p.unit_id,
          status: p.status,
          activity: activityText || (samePhase && prev ? prev.activity : ""),
          stream_text: preservedStream,
          thinking_text: preservedThinking,
          started_at: prev ? prev.started_at : now,
          updated_at: now,
          activities: nextActs,
          steps: nextSteps,
        };
        return { liveWorkProgress: next };
      });
      break;
    }
    case "runtime_interaction_opened": {
      const item = payload.data.interaction;
      if (!item?.request_id) break;
      const st = get();
      const hasOrder = Boolean(item.order_id?.trim());
      const hasRoom = Boolean(item.room_id?.trim());
      const inActiveSpace =
        (hasOrder && st.workOrders.some((w) => w.id === item.order_id)) ||
        (hasRoom && st.rooms.some((r) => r.id === item.room_id)) ||
        (!hasOrder && !hasRoom);
      if (!inActiveSpace) {
        void st.refreshSpaceSummaries();
        break;
      }
      set((s) => {
        const exists = s.pendingInteractions.some((x) => x.request_id === item.request_id);
        const next = exists
          ? s.pendingInteractions.map((x) => (x.request_id === item.request_id ? item : x))
          : [...s.pendingInteractions, item];
        next.sort((a, b) => a.created_at_ms - b.created_at_ms);
        return { pendingInteractions: next };
      });
      break;
    }
    case "runtime_interaction_resolved": {
      const reqId = payload.data.request_id;
      if (!reqId) break;
      set((s) => {
        if (!s.pendingInteractions.some((x) => x.request_id === reqId)) return s;
        return {
          pendingInteractions: s.pendingInteractions.filter((x) => x.request_id !== reqId),
        };
      });
      break;
    }
  }
}
