import {
  buildSeedAutomationData,
  type SpaceAutomationState,
} from "@/features/automation/automationHelpers";

const AUTOMATION_STORAGE_PREFIX = "one_automation_space_v1:";

export function emptySpaceAutomationState(): SpaceAutomationState {
  return {
    workflows: [],
    runs: [],
    schedules: [],
    aiDrafts: [],
    nextRunSeq: 1,
  };
}

/**
 * Loads cached space automation state (`04#automation-audit #10`):
 * - Never fabricates demo workflows/runs/schedules automatically for a new or empty space.
 * - Preserves corrupt raw payloads under `:corrupt_backup` instead of silently overwriting them.
 */
export function loadSpaceAutomationState(spaceId: string): SpaceAutomationState {
  const safeId = spaceId?.trim() || "space_default";
  const key = `${AUTOMATION_STORAGE_PREFIX}${safeId}`;
  try {
    const raw = localStorage.getItem(key);
    if (!raw) {
      return emptySpaceAutomationState();
    }
    const parsed = JSON.parse(raw) as Partial<SpaceAutomationState>;
    if (
      parsed &&
      typeof parsed === "object" &&
      Array.isArray(parsed.workflows) &&
      Array.isArray(parsed.runs) &&
      Array.isArray(parsed.schedules) &&
      Array.isArray(parsed.aiDrafts)
    ) {
      return {
        workflows: parsed.workflows,
        runs: parsed.runs,
        schedules: parsed.schedules,
        aiDrafts: parsed.aiDrafts,
        nextRunSeq:
          typeof parsed.nextRunSeq === "number" && parsed.nextRunSeq > 0
            ? parsed.nextRunSeq
            : parsed.runs.reduce((m, r) => Math.max(m, r.runNumber), 0) + 1,
      };
    }
    // Preserve unexpected payload structure without silently replacing with demo fixtures
    localStorage.setItem(`${key}:corrupt_backup`, raw);
    return emptySpaceAutomationState();
  } catch {
    try {
      const raw = localStorage.getItem(key);
      if (raw) {
        localStorage.setItem(`${key}:corrupt_backup`, raw);
      }
    } catch {
      // Ignore storage access errors
    }
    return emptySpaceAutomationState();
  }
}

export function saveSpaceAutomationState(spaceId: string, state: SpaceAutomationState): void {
  const safeId = spaceId?.trim() || "space_default";
  try {
    localStorage.setItem(`${AUTOMATION_STORAGE_PREFIX}${safeId}`, JSON.stringify(state));
  } catch {
    // Ignore storage quota errors in frontend-only mode.
  }
}

export function clearSpaceAutomationState(spaceId: string): void {
  const safeId = spaceId?.trim();
  if (!safeId) return;
  try {
    localStorage.removeItem(`${AUTOMATION_STORAGE_PREFIX}${safeId}`);
  } catch {
    // Ignore storage errors if unavailable.
  }
}

export function hasCorruptAutomationBackup(spaceId: string): boolean {
  const safeId = spaceId?.trim() || "space_default";
  try {
    return Boolean(localStorage.getItem(`${AUTOMATION_STORAGE_PREFIX}${safeId}:corrupt_backup`));
  } catch {
    return false;
  }
}

/** Explicit opt-in demo workflow bundle invoked ONLY when the user clicks "导入示例". */
export function buildExplicitDemoSeed(spaceId: string): SpaceAutomationState {
  const safeId = spaceId?.trim() || "space_default";
  const seeded = buildSeedAutomationData(safeId);
  if (seeded.workflows.length > 0) {
    return {
      ...seeded,
      // Do NOT inject fabricated runs into real history — import example workflow definitions only!
      runs: [],
      nextRunSeq: 1,
    };
  }
  const base = buildSeedAutomationData("space_default");
  return {
    workflows: base.workflows.map((wf) => ({
      ...wf,
      id: `${wf.id}_${Date.now().toString(36)}`,
      spaceId: safeId,
      lastRunSummary: undefined,
      lastRunTone: "muted",
    })),
    runs: [],
    schedules: [],
    aiDrafts: base.aiDrafts.map((d) => ({ ...d, spaceId: safeId })),
    nextRunSeq: 1,
  };
}
