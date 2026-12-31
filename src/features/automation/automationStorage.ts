import {
  buildSeedAutomationData,
  type SpaceAutomationState,
} from "@/features/automation/automationHelpers";

const AUTOMATION_STORAGE_PREFIX = "one_automation_space_v1:";

export function loadSpaceAutomationState(spaceId: string): SpaceAutomationState {
  const safeId = spaceId?.trim() || "space_default";
  try {
    const raw = localStorage.getItem(`${AUTOMATION_STORAGE_PREFIX}${safeId}`);
    if (raw) {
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
    }
  } catch {
    // Fallback to clean seed state if localStorage is unavailable or corrupt.
  }
  return buildSeedAutomationData(safeId);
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
