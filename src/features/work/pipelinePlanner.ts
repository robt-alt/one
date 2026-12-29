import type { TFunction } from "i18next";
import type {
  Agent,
  CreateWorkStageInput,
  RoomMember,
  WorkStageKind,
} from "@/shared/types/domain";
import {
  getAgentRoleLabel,
  normalizeAgentRoleKey,
  type AgentRoleKey,
} from "@/shared/utils/agentRoles";
import { folderBaseName } from "@/shared/utils/media";

export interface DraftDynamicSpawn {
  name: string;
  roleKey: AgentRoleKey;
  specialty: string;
  provider?: string;
}

export interface DraftUnit {
  key: string;
  title: string;
  briefOverride: string;
  workspaceId: string;
  targetCwd: string;
  targetSubdir?: string;
  agentId: string;
  dynamicSpawn?: DraftDynamicSpawn;
  borrowedOfferId?: string;
  borrowedMemberName?: string;
  borrowedMode?: "clone" | "full";
}

export type StageExecutionMode = "read_only" | "edit_files";

export interface DraftStage {
  key: string;
  title: string;
  titleCustomized: boolean;
  roleKey: AgentRoleKey;
  stageKind: WorkStageKind;
  executionMode: StageExecutionMode;
  units: DraftUnit[];
}

export interface RosterAgentLike {
  id: string;
  name: string;
  display_name?: string;
  title: string;
  avatar_emoji: string;
  default_cwd?: string;
}

export interface DerivedPipelineResult {
  stages: DraftStage[];
  skippedPlanningMembers: RosterAgentLike[];
  usedRoomRoster: boolean;
}

/** Natural upstream-to-downstream ordering for multi-role work pipelines. */
export const ROLE_STAGE_ORDER: readonly AgentRoleKey[] = [
  "research",
  "planning",
  "creative",
  "execution",
  "general",
  "review",
] as const;

const NON_PIPELINE_ROLES = new Set<AgentRoleKey>(["coordination", "companion"]);

let draftKeySeq = 1;
function nextDraftKey(prefix: string): string {
  draftKeySeq += 1;
  return `${prefix}_${Date.now()}_${draftKeySeq}`;
}

export function defaultStageKindForRole(roleKey: AgentRoleKey): WorkStageKind {
  return roleKey === "review" ? "review" : "produce";
}

/**
 * Default execution mode decoupled from role identity:
 * - `research` / `planning` default to zero-copy read-only analysis & reporting;
 * - other produce roles default to isolated directory editing (can be toggled freely per stage).
 */
export function defaultExecutionModeForRole(roleKey: AgentRoleKey): StageExecutionMode {
  return roleKey === "research" || roleKey === "planning" || roleKey === "review"
    ? "read_only"
    : "edit_files";
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyTFunction = TFunction<any, any>;

export function defaultStageTitleForRole(
  roleKey: AgentRoleKey,
  t: AnyTFunction
): string {
  return getAgentRoleLabel(roleKey, t);
}

export function createDraftUnit(params: {
  title: string;
  workspaceId: string;
  targetCwd: string;
  targetSubdir?: string;
  agentId: string;
  briefOverride?: string;
  dynamicSpawn?: DraftDynamicSpawn;
  borrowedOfferId?: string;
  borrowedMemberName?: string;
  borrowedMode?: "clone" | "full";
}): DraftUnit {
  return {
    key: nextDraftKey("wu"),
    title: params.title,
    briefOverride: params.briefOverride || "",
    workspaceId: params.workspaceId,
    targetCwd: params.targetCwd,
    targetSubdir: params.targetSubdir || "",
    agentId: params.agentId,
    dynamicSpawn: params.dynamicSpawn,
    borrowedOfferId: params.borrowedOfferId,
    borrowedMemberName: params.borrowedMemberName,
    borrowedMode: params.borrowedMode,
  };
}

export function createDraftStage(params: {
  roleKey: AgentRoleKey;
  stageKind?: WorkStageKind;
  executionMode?: StageExecutionMode;
  title?: string;
  titleCustomized?: boolean;
  units: DraftUnit[];
  t: AnyTFunction;
}): DraftStage {
  const stageKind = params.stageKind ?? defaultStageKindForRole(params.roleKey);
  const executionMode =
    stageKind === "review"
      ? "read_only"
      : (params.executionMode ?? defaultExecutionModeForRole(params.roleKey));
  return {
    key: nextDraftKey("ws"),
    title: params.title || defaultStageTitleForRole(params.roleKey, params.t),
    titleCustomized: Boolean(params.titleCustomized),
    roleKey: params.roleKey,
    stageKind,
    executionMode,
    units: params.units,
  };
}

function effectiveMemberName(member: RosterAgentLike): string {
  return (member.display_name || member.name || "").trim();
}

function buildUnitsForRoleMembers(
  members: RosterAgentLike[],
  roleKey: AgentRoleKey,
  defaultWorkspaceId: string,
  defaultWorkspaceName: string,
  defaultCwd: string,
  t: AnyTFunction
): DraftUnit[] {
  const isReview = roleKey === "review";
  return members.map((m, idx) => {
    const unitTitle = isReview
      ? members.length > 1
        ? effectiveMemberName(m) || t("work:create.defaultReviewUnit")
        : t("work:create.defaultReviewUnit")
      : members.length > 1
        ? effectiveMemberName(m) ||
          t("work:create.defaultParallelUnitTitle", { index: idx + 1 })
        : defaultWorkspaceName || t("work:create.defaultUnitTitle");
    return createDraftUnit({
      title: unitTitle,
      workspaceId: defaultWorkspaceId,
      targetCwd: defaultCwd,
      agentId: m.id,
    });
  });
}

/**
 * Derive an initial multi-stage pipeline dynamically from the originating chat room's
 * actual member roles (filtering out `coordination` admin & `companion` vibe roles).
 *
 * - Different roles become serial stages ordered upstream -> downstream.
 * - Multiple members sharing the same role become parallel units inside that stage.
 * - When launched from a chat proposal (`fromChatProposal=true`), `planning` is skipped
 *   by default whenever downstream produce roles already exist, and returned in
 *   `skippedPlanningMembers` so the user can opt back in with a single click.
 */
export function deriveStagesFromRoster(params: {
  roomMembers?: RoomMember[];
  adminAgentId?: string;
  allAgents: Agent[];
  defaultWorkspaceId: string;
  defaultWorkspaceName: string;
  defaultCwd: string;
  fromChatProposal: boolean;
  suggestedRoles?: string[];
  t: AnyTFunction;
}): DerivedPipelineResult {
  const {
    roomMembers,
    adminAgentId,
    allAgents,
    defaultWorkspaceId,
    defaultWorkspaceName,
    defaultCwd,
    fromChatProposal,
    suggestedRoles,
    t,
  } = params;

  const trimmedAdmin = (adminAgentId || "").trim();
  const eligibleRoomMembers: RosterAgentLike[] = (roomMembers || []).filter((m) => {
    if (trimmedAdmin && m.id === trimmedAdmin) return false;
    const rk = normalizeAgentRoleKey(m.title);
    return !NON_PIPELINE_ROLES.has(rk);
  });

  const usedRoomRoster = eligibleRoomMembers.length > 0;
  const sourcePool: RosterAgentLike[] = usedRoomRoster
    ? eligibleRoomMembers
    : allAgents.filter((a) => !NON_PIPELINE_ROLES.has(normalizeAgentRoleKey(a.title)));

  // Group members by canonical role key.
  const byRole = new Map<AgentRoleKey, RosterAgentLike[]>();
  for (const member of sourcePool) {
    const rk = normalizeAgentRoleKey(member.title);
    const list = byRole.get(rk) || [];
    list.push(member);
    byRole.set(rk, list);
  }

  // If no originating room, keep a clean minimal default (1 execution/produce + optional 1 review)
  // rather than dumping every global agent into a giant pipeline.
  if (!usedRoomRoster) {
    const firstProduceRole =
      (["execution", "creative", "research", "general", "planning"] as const).find(
        (rk) => (byRole.get(rk)?.length || 0) > 0
      ) || "execution";
    const execMember = byRole.get(firstProduceRole)?.[0] || allAgents[0];
    const stages: DraftStage[] = [
      createDraftStage({
        roleKey: firstProduceRole,
        stageKind: "produce",
        units: [
          createDraftUnit({
            title: defaultWorkspaceName || t("work:create.defaultUnitTitle"),
            workspaceId: defaultWorkspaceId,
            targetCwd: defaultCwd,
            agentId: execMember?.id || "",
          }),
        ],
        t,
      }),
    ];
    const reviewer = byRole.get("review")?.[0];
    if (reviewer && reviewer.id !== execMember?.id) {
      stages.push(
        createDraftStage({
          roleKey: "review",
          stageKind: "review",
          units: [
            createDraftUnit({
              title: t("work:create.defaultReviewUnit"),
              workspaceId: defaultWorkspaceId,
              targetCwd: defaultCwd,
              agentId: reviewer.id,
            }),
          ],
          t,
        })
      );
    }
    return { stages, skippedPlanningMembers: [], usedRoomRoster: false };
  }

  const normalizedSuggested = Array.from(
    new Set(
      (suggestedRoles || [])
        .map((r) => normalizeAgentRoleKey(r))
        .filter((rk) => !NON_PIPELINE_ROLES.has(rk))
    )
  );

  let skippedPlanningMembers: RosterAgentLike[] = [];
  const stages: DraftStage[] = [];

  if (normalizedSuggested.length > 0) {
    for (const rk of ROLE_STAGE_ORDER) {
      if (!normalizedSuggested.includes(rk)) continue;
      const exact = byRole.get(rk);
      let assigned: RosterAgentLike[];
      if (exact && exact.length > 0) {
        assigned = exact;
      } else if (rk === "review") {
        const alt =
          sourcePool.find((m) => normalizeAgentRoleKey(m.title) !== "execution") || sourcePool[0];
        assigned = alt ? [alt] : [];
      } else {
        const nonRev = sourcePool.filter((m) => normalizeAgentRoleKey(m.title) !== "review");
        assigned = nonRev.length > 0 ? nonRev : sourcePool;
      }
      if (assigned.length === 0) continue;
      stages.push(
        createDraftStage({
          roleKey: rk,
          stageKind: defaultStageKindForRole(rk),
          units: buildUnitsForRoleMembers(
            assigned,
            rk,
            defaultWorkspaceId,
            defaultWorkspaceName,
            defaultCwd,
            t
          ),
          t,
        })
      );
    }
  } else {
    const hasDownstreamProduce = (
      ["research", "creative", "execution", "general"] as const
    ).some((rk) => (byRole.get(rk)?.length || 0) > 0);

    for (const rk of ROLE_STAGE_ORDER) {
      const members = byRole.get(rk);
      if (!members || members.length === 0) continue;

      if (rk === "planning" && fromChatProposal && hasDownstreamProduce) {
        skippedPlanningMembers = members;
        continue;
      }

      stages.push(
        createDraftStage({
          roleKey: rk,
          stageKind: defaultStageKindForRole(rk),
          units: buildUnitsForRoleMembers(
            members,
            rk,
            defaultWorkspaceId,
            defaultWorkspaceName,
            defaultCwd,
            t
          ),
          t,
        })
      );
    }
  }

  // Invariant guard: if only Review stages exist, prepend a produce stage avoiding reviewer duplication when possible.
  const hasProduceStage = stages.some((s) => s.stageKind === "produce");
  if (!hasProduceStage) {
    const assignedReviewerIds = new Set(stages.flatMap((s) => s.units.map((u) => u.agentId)));
    const fallbackAgent =
      sourcePool.find((m) => !assignedReviewerIds.has(m.id)) ||
      allAgents.find((a) => normalizeAgentRoleKey(a.title) === "execution") ||
      allAgents.find((a) => !NON_PIPELINE_ROLES.has(normalizeAgentRoleKey(a.title))) ||
      allAgents[0];
    const fallbackRole: AgentRoleKey = normalizedSuggested.includes("review")
      ? "research"
      : "execution";
    stages.unshift(
      createDraftStage({
        roleKey: fallbackRole,
        stageKind: "produce",
        units: [
          createDraftUnit({
            title: defaultWorkspaceName || t("work:create.defaultUnitTitle"),
            workspaceId: defaultWorkspaceId,
            targetCwd: defaultCwd,
            agentId: fallbackAgent?.id || "",
          }),
        ],
        t,
      })
    );
  }

  return { stages, skippedPlanningMembers, usedRoomRoster: true };
}

/** Suggest the most helpful next stage role when clicking "+ Add Stage". */
export function suggestNextStageRole(
  existingStages: DraftStage[],
  preferredMembers: RosterAgentLike[]
): AgentRoleKey {
  const existingRoles = new Set(existingStages.map((s) => s.roleKey));
  const hasProduce = existingStages.some((s) => s.stageKind === "produce");

  // If there is already a Produce stage and no Review stage yet, suggest Review first.
  if (hasProduce && !existingRoles.has("review")) {
    return "review";
  }
  // Otherwise prefer an unused role actually present in this chat room.
  for (const rk of ROLE_STAGE_ORDER) {
    if (existingRoles.has(rk)) continue;
    if (preferredMembers.some((m) => normalizeAgentRoleKey(m.title) === rk)) {
      return rk;
    }
  }
  return "execution";
}

/** Pick the best default agent ID for a newly added stage or parallel unit. */
export function pickDefaultAgentForRole(
  roleKey: AgentRoleKey,
  roomMembers: RosterAgentLike[],
  allAgents: Agent[],
  excludeAgentIds: string[] = []
): string {
  const excluded = new Set(excludeAgentIds);
  const findIn = (pool: RosterAgentLike[], exactRole: boolean, respectExclude: boolean) =>
    pool.find((a) => {
      if (respectExclude && excluded.has(a.id)) return false;
      const rk = normalizeAgentRoleKey(a.title);
      if (exactRole) return rk === roleKey;
      return !NON_PIPELINE_ROLES.has(rk);
    });

  return (
    findIn(roomMembers, true, true)?.id ||
    findIn(roomMembers, true, false)?.id ||
    findIn(allAgents, true, true)?.id ||
    findIn(allAgents, true, false)?.id ||
    findIn(roomMembers, false, true)?.id ||
    findIn(roomMembers, false, false)?.id ||
    findIn(allAgents, false, true)?.id ||
    allAgents[0]?.id ||
    ""
  );
}

/** Validate draft stages against the same invariants enforced by backend `decider.rs`. */
export function validateDraftStages(
  stages: DraftStage[],
  t: AnyTFunction
): string | null {
  if (stages.length === 0) {
    return t("work:create.needStages");
  }
  let seenProduce = false;
  for (const st of stages) {
    if (st.units.length === 0) {
      return t("work:create.needStageUnit");
    }
    if (st.stageKind === "produce") {
      seenProduce = true;
    } else if (!seenProduce) {
      return t("work:create.reviewRequiresProduce");
    }
    for (const u of st.units) {
      if (!u.agentId && !u.dynamicSpawn) {
        return t("work:create.needAgent");
      }
      if (st.stageKind === "produce" && st.executionMode === "edit_files" && !u.targetCwd.trim()) {
        return t("work:create.needDir");
      }
    }
  }
  return null;
}

/** Convert UI draft stages into backend `CreateWorkStageInput[]`. */
export function serializeDraftStages(
  stages: DraftStage[],
  fallbackTitle: string,
  fallbackWorkspaceId: string,
  fallbackAgentId = ""
): CreateWorkStageInput[] {
  let lastProduceCwd = "";
  let lastProduceWsId = fallbackWorkspaceId;

  return stages.map((st) => {
    if (st.stageKind === "produce") {
      const firstCwd = st.units.find((u) => u.targetCwd.trim())?.targetCwd.trim() || "";
      if (firstCwd) lastProduceCwd = firstCwd;
      const firstWs = st.units.find((u) => u.workspaceId.trim())?.workspaceId.trim() || "";
      if (firstWs) lastProduceWsId = firstWs;
    }
    return {
      title: st.title.trim() || st.roleKey,
      role_key: st.roleKey,
      stage_kind: st.stageKind,
      units: st.units.map((u) => {
        const isReadOnlyStage = st.stageKind === "review" || st.executionMode === "read_only";
        const effectiveCwd =
          st.stageKind === "review"
            ? u.targetCwd.trim() || lastProduceCwd
            : u.targetCwd.trim();
        const effectiveWs =
          st.stageKind === "review"
            ? u.workspaceId || lastProduceWsId
            : u.workspaceId || fallbackWorkspaceId;
        const extraBriefParts: string[] = [];
        if (u.briefOverride.trim()) extraBriefParts.push(u.briefOverride.trim());
        if (u.targetSubdir?.trim()) {
          extraBriefParts.push(`Target scope directory: ${u.targetSubdir.trim()}`);
        }
        if (u.dynamicSpawn) {
          extraBriefParts.push(
            `Specialist role: ${u.dynamicSpawn.name}${u.dynamicSpawn.specialty ? ` — ${u.dynamicSpawn.specialty}` : ""}`
          );
        }
        return {
          title:
            u.title.trim() ||
            (effectiveCwd && !isReadOnlyStage ? folderBaseName(effectiveCwd) : "") ||
            st.title.trim() ||
            fallbackTitle,
          brief_override: extraBriefParts.length > 0 ? extraBriefParts.join("\n") : undefined,
          workspace_id: effectiveWs,
          target_cwd: effectiveCwd,
          driver_id: st.stageKind === "produce" && st.executionMode === "read_only" ? "knowledge_doc" : undefined,
          agent_id: u.agentId || fallbackAgentId,
        };
      }),
    };
  });
}
