import type {
  AiWorkflowDraft,
  AppSettings,
  PartialRunSelection,
  ProviderInfo,
  ScheduleActionKind,
  ScheduleCycle,
  ScheduleRule,
  WorkflowBranchRoute,
  WorkflowDefinition,
  WorkflowLifecycleState,
  WorkflowRun,
  WorkflowStep,
  WorkflowStepKind,
} from "@/shared/types/domain";
import { DEFAULT_SPACE_ID } from "@/shared/types/domain";

export interface SpaceAutomationState {
  workflows: WorkflowDefinition[];
  runs: WorkflowRun[];
  schedules: ScheduleRule[];
  aiDrafts: AiWorkflowDraft[];
  nextRunSeq: number;
}

export interface StepLocationRef {
  step: WorkflowStep;
  displayCode: string;
  parentBranchLabel?: string;
  routeId?: string;
  containerKind: "trunk" | "route" | "parallel";
  parentStepId?: string;
  /** Map of ancestor conditionStepId -> routeId guarding this step. */
  conditionGuards: Record<string, string>;
}

export interface PartialValidationResult {
  valid: boolean;
  startIndex: number;
  endIndex: number;
  startRef: StepLocationRef | null;
  endRef: StepLocationRef | null;
  inScopeIds: Set<string>;
  errorCode?: "empty" | "missing_start" | "missing_end" | "reversed" | "mutually_exclusive" | "missing_material";
  errorMessage?: string;
}

export function makeId(prefix: string): string {
  return `${prefix}_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`;
}

/**
 * Resolves a workflow's lifecycle state (`Canvas #1`):
 * legacy stored definitions without an explicit `lifecycle` field default to `"draft"`.
 */
export function resolveWorkflowLifecycle(wf: WorkflowDefinition): WorkflowLifecycleState {
  if (wf.lifecycle === "draft" || wf.lifecycle === "ready") {
    return wf.lifecycle;
  }
  return "draft";
}

/**
 * Returns routes in stable display/evaluation order: all explicit conditions first,
 * `isDefault` fallback route last, without mutating stable route IDs (`Canvas #4`).
 */
export function sortConditionRoutesForDisplay(
  routes: WorkflowBranchRoute[] | undefined
): WorkflowBranchRoute[] {
  if (!routes || routes.length <= 1) return routes || [];
  const nonDefault = routes.filter((r) => !r.isDefault);
  const defaults = routes.filter((r) => r.isDefault);
  return [...nonDefault, ...defaults];
}

/**
 * True iff deleting `stepId` leaves the workflow with at least one remaining trunk step (`Canvas #5`).
 * Allows deleting nested steps inside condition routes or parallel lanes even when trunk has 1 step!
 */
export function canDeleteWorkflowStep(steps: WorkflowStep[], stepId: string | null): boolean {
  if (!stepId || steps.length === 0) return false;
  const isSoleTrunk = steps.length === 1 && steps[0].id === stepId;
  if (isSoleTrunk) return false;
  return Boolean(findStepById(steps, stepId));
}

/**
 * Content-equality helper ignoring volatile metadata (`version`, `updatedAt`, `lastRunSummary`, `lastRunTone`)
 * so `version` bumps strictly ONCE per real definition change (`Audit #5`).
 */
export function areWorkflowContentsEqual(
  a: WorkflowDefinition,
  b: WorkflowDefinition
): boolean {
  const project = (wf: WorkflowDefinition) => ({
    name: wf.name,
    description: wf.description,
    icon: wf.icon,
    tag: wf.tag,
    lifecycle: wf.lifecycle ?? null,
    scheduleEnabled: wf.scheduleEnabled,
    scheduleSummary: wf.scheduleSummary ?? null,
    chatCallable: wf.chatCallable,
    harnessPolicy: wf.harnessPolicy,
    harnessConfig: wf.harnessConfig ?? null,
    recoveryPolicy: wf.recoveryPolicy ?? null,
    steps: wf.steps,
  });
  return JSON.stringify(project(a)) === JSON.stringify(project(b));
}

/**
 * Resolves the live execution harness display label from workflow override + global settings + live providers
 * (`Audit #8`: zero hardcoded `"Claude Code"` assumptions).
 */
export function resolveWorkflowHarnessLabel(
  wf: WorkflowDefinition | null | undefined,
  settings: AppSettings,
  providers: ProviderInfo[]
): string {
  const lookupLabel = (id: string) => {
    const clean = id.trim();
    if (!clean) return "";
    const hit = providers.find((p) => p.id === clean);
    return hit?.label || clean;
  };
  if (wf?.harnessConfig?.mode === "fixed" && wf.harnessConfig.harness?.trim()) {
    return lookupLabel(wf.harnessConfig.harness);
  }
  const legacy = wf?.harnessPolicy?.trim() || "";
  if (legacy && legacy !== "follow_global" && legacy !== "inherit") {
    return lookupLabel(legacy);
  }
  const globalHarness =
    settings.workflow_execution_defaults?.harness?.trim() ||
    settings.default_admin_provider?.trim() ||
    providers.find((p) => p.available)?.id ||
    "";
  return globalHarness ? lookupLabel(globalHarness) : "One Core";
}

export function createDefaultStep(kind: WorkflowStepKind): WorkflowStep {
  if (kind === "tool") {
    return {
      id: makeId("step"),
      kind: "tool",
      title: "调用本地工具或知识库",
      subtitle: "读取或写入指定项目目录",
      toolSource: "agent-chat-desktop / 项目文档",
      inputHint: "AI 自动衔接上游产出",
    };
  }
  if (kind === "dynamic_agent") {
    return {
      id: makeId("step"),
      kind: "dynamic_agent",
      title: "AI 整理与分析",
      subtitle: "按自然语言目标自动生成临时角色处理",
      prompt: "结合上一步输入提炼核心结论、阻塞风险与下一步行动建议。",
      agentRole: "内容整理专家",
      attachedSkills: ["项目规范"],
      inputHint: "AI 自动衔接上游材料",
    };
  }
  if (kind === "condition") {
    return {
      id: makeId("step"),
      kind: "condition",
      title: "条件判断分流",
      subtitle: "AI 按内容自动分流 · 2 条路线",
      conditionMode: "ai_semantic",
      inputHint: "AI 自动衔接上一步结果",
      routes: [
        {
          id: makeId("route"),
          label: "命中条件",
          conditionText: "当结果中出现异常、阻塞风险或需要人工决策的事项时。",
          tone: "amber",
          steps: [
            {
              id: makeId("step"),
              kind: "human_confirm",
              title: "我来确认",
              subtitle: "暂停等你直接修改内容再放行",
              prompt: "展示关键风险和草稿供你编辑并确认后续操作。",
              confirmActions: [
                {
                  id: makeId("act"),
                  label: "保存为项目文档草稿",
                  hint: "写入项目文档",
                  defaultChecked: true,
                },
              ],
            },
          ],
        },
        {
          id: makeId("route"),
          label: "其他情况（默认）",
          conditionText: "",
          isDefault: true,
          tone: "neutral",
          steps: [
            {
              id: makeId("step"),
              kind: "tool",
              title: "自动保存结果",
              subtitle: "写入默认归档目录",
              toolSource: "项目文档 / 自动归档",
            },
          ],
        },
      ],
    };
  }
  if (kind === "parallel") {
    return {
      id: makeId("step"),
      kind: "parallel",
      title: "并行推进多路任务",
      subtitle: "同时执行两条路线，完成后自动汇总",
      inputHint: "AI 自动分发并汇总双路产出",
      parallelBranches: [
        {
          id: makeId("par"),
          label: "路线 A",
          steps: [
            {
              id: makeId("step"),
              kind: "dynamic_agent",
              title: "整理核心要点",
              subtitle: "提炼关键决定",
              agentRole: "要点提炼专家",
            },
          ],
        },
        {
          id: makeId("par"),
          label: "路线 B",
          steps: [
            {
              id: makeId("step"),
              kind: "dynamic_agent",
              title: "核对风险与待办",
              subtitle: "检查遗漏与延期项",
              agentRole: "风险核查专家",
            },
          ],
        },
      ],
    };
  }
  if (kind === "task") {
    return {
      id: makeId("step"),
      kind: "task",
      title: "委派协同任务",
      subtitle: "创建可执行任务并等待验收交付",
      prompt: "将上游整理好的目标下发为正式任务，完成后把交付物传回工作流。",
      inputHint: "AI 自动衔接上游目标与材料",
    };
  }
  if (kind === "workflow") {
    return {
      id: makeId("step"),
      kind: "workflow",
      title: "调用子工作流",
      subtitle: "复用同空间工作流并等待产出",
      prompt: "触发同空间内已有子工作流，等待完成后汇总结果。",
      inputHint: "AI 自动传入上游上下文",
    };
  }
  return {
    id: makeId("step"),
    kind: "human_confirm",
    title: "我来确认",
    subtitle: "暂停等你直接编辑审阅后再放行",
    prompt: "运行到此自动暂停，允许直接修改正文并勾选要执行的后续动作。",
    inputHint: "仅传入你确认后的最终版本",
    confirmActions: [
      {
        id: makeId("act"),
        label: "保存为项目文档草稿",
        hint: "写入项目文档",
        defaultChecked: true,
      },
      {
        id: makeId("act"),
        label: "回传摘要到原对话",
        hint: "原会话入口",
        defaultChecked: true,
      },
    ],
  };
}

export type WorkflowInsertTarget =
  | { scope: "trunk"; index: number }
  | { scope: "route"; conditionStepId: string; routeId: string; index: number }
  | { scope: "parallel_branch"; parallelStepId: string; branchId: string; index: number };

export function flattenStepRefs(steps: WorkflowStep[]): StepLocationRef[] {
  const out: StepLocationRef[] = [];
  const walkChildren = (
    children: WorkflowStep[],
    prefixCode: string,
    parentBranchLabel: string,
    routeId: string,
    containerKind: "route" | "parallel",
    parentStepId: string,
    guards: Record<string, string>
  ) => {
    children.forEach((child, cIdx) => {
      const code = `${prefixCode}${cIdx > 0 ? `.${cIdx + 1}` : ""}`;
      out.push({
        step: child,
        displayCode: code,
        parentBranchLabel,
        routeId,
        containerKind,
        parentStepId,
        conditionGuards: { ...guards },
      });
      if (child.kind === "condition" && child.routes) {
        sortConditionRoutesForDisplay(child.routes).forEach((r, rIdx) => {
          const suffix = String.fromCharCode(65 + rIdx);
          walkChildren(
            r.steps,
            `${code}-${suffix}`,
            r.label,
            r.id,
            "route",
            child.id,
            { ...guards, [child.id]: r.id }
          );
        });
      } else if (child.kind === "parallel" && child.parallelBranches) {
        child.parallelBranches.forEach((lane, lIdx) => {
          const suffix = String.fromCharCode(65 + lIdx);
          walkChildren(
            lane.steps,
            `${code}-${suffix}`,
            lane.label,
            lane.id,
            "parallel",
            child.id,
            guards
          );
        });
      }
    });
  };

  steps.forEach((step, idx) => {
    const num = String(idx + 1);
    out.push({
      step,
      displayCode: num,
      containerKind: "trunk",
      conditionGuards: {},
    });
    if (step.kind === "condition" && step.routes) {
      sortConditionRoutesForDisplay(step.routes).forEach((route, rIdx) => {
        const suffix = String.fromCharCode(65 + rIdx);
        const routeGuards = { [step.id]: route.id };
        route.steps.forEach((child, cIdx) => {
          const code = `${idx + 1 + cIdx}${suffix}`;
          out.push({
            step: child,
            displayCode: code,
            parentBranchLabel: route.label,
            routeId: route.id,
            containerKind: "route",
            parentStepId: step.id,
            conditionGuards: routeGuards,
          });
          if (child.kind === "condition" && child.routes) {
            sortConditionRoutesForDisplay(child.routes).forEach((subR, sIdx) => {
              walkChildren(
                subR.steps,
                `${code}-${String.fromCharCode(65 + sIdx)}`,
                subR.label,
                subR.id,
                "route",
                child.id,
                { ...routeGuards, [child.id]: subR.id }
              );
            });
          } else if (child.kind === "parallel" && child.parallelBranches) {
            child.parallelBranches.forEach((lane, lIdx) => {
              walkChildren(
                lane.steps,
                `${code}-${String.fromCharCode(65 + lIdx)}`,
                lane.label,
                lane.id,
                "parallel",
                child.id,
                routeGuards
              );
            });
          }
        });
      });
    } else if (step.kind === "parallel" && step.parallelBranches) {
      step.parallelBranches.forEach((lane, lIdx) => {
        const suffix = String.fromCharCode(65 + lIdx);
        lane.steps.forEach((child, cIdx) => {
          const code = `${idx + 1 + cIdx}${suffix}`;
          out.push({
            step: child,
            displayCode: code,
            parentBranchLabel: lane.label,
            routeId: lane.id,
            containerKind: "parallel",
            parentStepId: step.id,
            conditionGuards: {},
          });
          if (child.kind === "condition" && child.routes) {
            sortConditionRoutesForDisplay(child.routes).forEach((subR, sIdx) => {
              walkChildren(
                subR.steps,
                `${code}-${String.fromCharCode(65 + sIdx)}`,
                subR.label,
                subR.id,
                "route",
                child.id,
                { [child.id]: subR.id }
              );
            });
          } else if (child.kind === "parallel" && child.parallelBranches) {
            child.parallelBranches.forEach((subL, sIdx) => {
              walkChildren(
                subL.steps,
                `${code}-${String.fromCharCode(65 + sIdx)}`,
                subL.label,
                subL.id,
                "parallel",
                child.id,
                {}
              );
            });
          }
        });
      });
    }
  });
  return out;
}

/**
 * Validates partial test-run start/end range against DAG rules (`Audit #1`, `Canvas #2`):
 * - Rejects missing IDs, reversed ranges, mutually exclusive condition branches, and missing replacement input.
 */
export function validatePartialSelection(
  steps: WorkflowStep[],
  selection: PartialRunSelection
): PartialValidationResult {
  const flat = flattenStepRefs(steps);
  const emptyIds = new Set<string>();
  if (flat.length === 0) {
    return {
      valid: false,
      startIndex: 0,
      endIndex: -1,
      startRef: null,
      endRef: null,
      inScopeIds: emptyIds,
      errorCode: "empty",
      errorMessage: "工作流暂无可执行步骤",
    };
  }

  const startIndex = selection.startStepId
    ? flat.findIndex((r) => r.step.id === selection.startStepId)
    : 0;
  if (selection.startStepId && startIndex < 0) {
    return {
      valid: false,
      startIndex: 0,
      endIndex: flat.length - 1,
      startRef: null,
      endRef: null,
      inScopeIds: emptyIds,
      errorCode: "missing_start",
      errorMessage: "所选起点步骤已不存在，请重新点选起点",
    };
  }

  const endIndex = selection.endStepId
    ? flat.findIndex((r) => r.step.id === selection.endStepId)
    : flat.length - 1;
  if (selection.endStepId && endIndex < 0) {
    return {
      valid: false,
      startIndex,
      endIndex: flat.length - 1,
      startRef: flat[startIndex] || null,
      endRef: null,
      inScopeIds: emptyIds,
      errorCode: "missing_end",
      errorMessage: "所选终点步骤已不存在，请重新点选终点",
    };
  }

  const startRef = flat[startIndex] || null;
  const endRef = flat[endIndex] || null;

  if (endIndex < startIndex) {
    return {
      valid: false,
      startIndex,
      endIndex,
      startRef,
      endRef,
      inScopeIds: emptyIds,
      errorCode: "reversed",
      errorMessage: "终点步骤不能早于起点步骤，请调整起止范围",
    };
  }

  // Check mutually exclusive condition routes between startRef and endRef
  if (startRef && endRef) {
    for (const [condId, startRouteId] of Object.entries(startRef.conditionGuards)) {
      const endRouteId = endRef.conditionGuards[condId];
      if (endRouteId && endRouteId !== startRouteId) {
        return {
          valid: false,
          startIndex,
          endIndex,
          startRef,
          endRef,
          inScopeIds: emptyIds,
          errorCode: "mutually_exclusive",
          errorMessage: "起点与终点位于互斥条件分支中，单次试跑无法同时经过两条互斥路线",
        };
      }
    }
  }

  // Build exact in-scope step ID set excluding incompatible sibling condition routes
  const requiredGuards: Record<string, string> = {
    ...(startRef?.conditionGuards || {}),
    ...(endRef?.conditionGuards || {}),
  };
  const inScopeIds = new Set<string>();
  for (let i = startIndex; i <= endIndex; i++) {
    const candidate = flat[i];
    let compatible = true;
    for (const [cid, rid] of Object.entries(requiredGuards)) {
      const candRoute = candidate.conditionGuards[cid];
      if (candRoute && candRoute !== rid) {
        compatible = false;
        break;
      }
    }
    if (compatible) {
      inScopeIds.add(candidate.step.id);
    }
  }

  if (startIndex > 0 && !selection.replacementFileName.trim()) {
    return {
      valid: false,
      startIndex,
      endIndex,
      startRef,
      endRef,
      inScopeIds,
      errorCode: "missing_material",
      errorMessage: "从非首步开始试跑时，请先提供一份起点替代材料",
    };
  }

  return {
    valid: true,
    startIndex,
    endIndex,
    startRef,
    endRef,
    inScopeIds,
  };
}

export function findStepById(steps: WorkflowStep[], stepId: string | null): WorkflowStep | null {
  if (!stepId) return null;
  for (const step of steps) {
    if (step.id === stepId) return step;
    if (step.routes) {
      for (const route of step.routes) {
        const hit = findStepById(route.steps, stepId);
        if (hit) return hit;
      }
    }
    if (step.parallelBranches) {
      for (const lane of step.parallelBranches) {
        const hit = findStepById(lane.steps, stepId);
        if (hit) return hit;
      }
    }
  }
  return null;
}

export function updateStepById(
  steps: WorkflowStep[],
  stepId: string,
  updater: (step: WorkflowStep) => WorkflowStep
): WorkflowStep[] {
  return steps.map((step) => {
    if (step.id === stepId) {
      return updater(step);
    }
    let next = step;
    if (next.routes) {
      next = {
        ...next,
        routes: next.routes.map((route) => ({
          ...route,
          steps: updateStepById(route.steps, stepId, updater),
        })),
      };
    }
    if (next.parallelBranches) {
      next = {
        ...next,
        parallelBranches: next.parallelBranches.map((lane) => ({
          ...lane,
          steps: updateStepById(lane.steps, stepId, updater),
        })),
      };
    }
    return next;
  });
}

export function removeStepById(steps: WorkflowStep[], stepId: string): WorkflowStep[] {
  return steps
    .filter((s) => s.id !== stepId)
    .map((s) => {
      let next = s;
      if (next.routes) {
        next = {
          ...next,
          routes: next.routes.map((r) => ({
            ...r,
            steps: removeStepById(r.steps, stepId),
          })),
        };
      }
      if (next.parallelBranches) {
        next = {
          ...next,
          parallelBranches: next.parallelBranches.map((lane) => ({
            ...lane,
            steps: removeStepById(lane.steps, stepId),
          })),
        };
      }
      return next;
    });
}

export function insertStepAtTarget(
  steps: WorkflowStep[],
  target: WorkflowInsertTarget,
  newStep: WorkflowStep
): WorkflowStep[] {
  if (target.scope === "trunk") {
    const next = [...steps];
    const clamped = Math.max(0, Math.min(next.length, target.index));
    next.splice(clamped, 0, newStep);
    return next;
  }
  return steps.map((step) => {
    if (target.scope === "route" && step.id === target.conditionStepId && step.routes) {
      return {
        ...step,
        routes: step.routes.map((route) => {
          if (route.id !== target.routeId) return route;
          const nextSteps = [...route.steps];
          const clamped = Math.max(0, Math.min(nextSteps.length, target.index));
          nextSteps.splice(clamped, 0, newStep);
          return { ...route, steps: nextSteps };
        }),
      };
    }
    if (
      target.scope === "parallel_branch" &&
      step.id === target.parallelStepId &&
      step.parallelBranches
    ) {
      return {
        ...step,
        parallelBranches: step.parallelBranches.map((lane) => {
          if (lane.id !== target.branchId) return lane;
          const nextSteps = [...lane.steps];
          const clamped = Math.max(0, Math.min(nextSteps.length, target.index));
          nextSteps.splice(clamped, 0, newStep);
          return { ...lane, steps: nextSteps };
        }),
      };
    }
    let next = step;
    if (next.routes) {
      next = {
        ...next,
        routes: next.routes.map((r) => ({
          ...r,
          steps: insertStepAtTarget(r.steps, target, newStep),
        })),
      };
    }
    if (next.parallelBranches) {
      next = {
        ...next,
        parallelBranches: next.parallelBranches.map((l) => ({
          ...l,
          steps: insertStepAtTarget(l.steps, target, newStep),
        })),
      };
    }
    return next;
  });
}

export function reorderTrunkSteps(
  steps: WorkflowStep[],
  fromIndex: number,
  toIndex: number
): WorkflowStep[] {
  if (
    fromIndex === toIndex ||
    fromIndex < 0 ||
    toIndex < 0 ||
    fromIndex >= steps.length ||
    toIndex >= steps.length
  ) {
    return steps;
  }
  const next = [...steps];
  const [moved] = next.splice(fromIndex, 1);
  next.splice(toIndex, 0, moved);
  return next;
}

/**
 * Splits a trunk workflow at `afterIndex` into either a parallel fork (default when pulling sideways
 * from a normal step) or a conditional branch fork, preserving all existing downstream steps intact.
 */
export function splitTrunkIntoBranch(
  steps: WorkflowStep[],
  afterIndex: number,
  newStep: WorkflowStep,
  forkKind: "parallel" | "condition" = "parallel",
  labels?: {
    conditionTitle?: string;
    conditionSubtitle?: string;
    existingRouteLabel?: string;
    newRouteLabel?: string;
    parallelTitle?: string;
    parallelSubtitle?: string;
    parallelLaneA?: string;
    parallelLaneB?: string;
  }
): { steps: WorkflowStep[]; createdStepId: string } {
  const splitPos = Math.max(0, Math.min(steps.length - 1, afterIndex)) + 1;
  const prefix = steps.slice(0, splitPos);
  const existingTail = steps.slice(splitPos);

  if (
    existingTail.length === 0 ||
    (forkKind === "condition" && newStep.kind === "condition") ||
    (forkKind === "parallel" && newStep.kind === "parallel")
  ) {
    return {
      steps: [...prefix, newStep, ...existingTail],
      createdStepId: newStep.id,
    };
  }

  if (forkKind === "parallel") {
    const parallelNode: WorkflowStep = {
      id: makeId("step"),
      kind: "parallel",
      title: labels?.parallelTitle || "并行推进多路任务",
      subtitle: labels?.parallelSubtitle || "同时执行 2 条路线，完成后自动汇总",
      inputHint: "AI 自动分发并汇总多路产出",
      parallelBranches: [
        {
          id: makeId("par"),
          label: labels?.parallelLaneA || "并行路线 1",
          steps: existingTail,
        },
        {
          id: makeId("par"),
          label: labels?.parallelLaneB || "并行路线 2",
          steps: [newStep],
        },
      ],
    };
    return {
      steps: [...prefix, parallelNode],
      createdStepId: newStep.id,
    };
  }

  const branchNode: WorkflowStep = {
    id: makeId("step"),
    kind: "condition",
    title: labels?.conditionTitle || "判断分支条件",
    subtitle: labels?.conditionSubtitle || "按内容或规则自动走向不同路线",
    conditionMode: "ai_semantic",
    inputHint: "根据上一步结果分流",
    routes: [
      {
        id: makeId("route"),
        label: labels?.newRouteLabel || "新分支路线",
        conditionText: "满足分支条件时执行此路线",
        tone: "amber",
        steps: [newStep],
      },
      {
        id: makeId("route"),
        label: labels?.existingRouteLabel || "原有路线（默认）",
        conditionText: "常规情况继续原有后续步骤",
        isDefault: true,
        tone: "neutral",
        steps: existingTail,
      },
    ],
  };

  return {
    steps: [...prefix, branchNode],
    createdStepId: newStep.id,
  };
}

export type WorkflowSplitTarget =
  | { scope: "trunk"; afterIndex: number }
  | { scope: "route"; conditionStepId: string; routeId: string; afterIndex: number }
  | { scope: "parallel_branch"; parallelStepId: string; branchId: string; afterIndex: number };

/**
 * Splits ANY step sequence (trunk, condition route, or parallel lane) at `afterIndex`
 * into a parallel or conditional fork while preserving all existing downstream steps.
 */
export function splitSequenceIntoBranch(
  steps: WorkflowStep[],
  target: WorkflowSplitTarget,
  newStep: WorkflowStep,
  forkKind: "parallel" | "condition" = "parallel",
  labels?: Parameters<typeof splitTrunkIntoBranch>[4]
): { steps: WorkflowStep[]; createdStepId: string } {
  if (target.scope === "trunk") {
    return splitTrunkIntoBranch(steps, target.afterIndex, newStep, forkKind, labels);
  }
  let createdStepId = newStep.id;
  const walk = (list: WorkflowStep[]): WorkflowStep[] =>
    list.map((step) => {
      if (target.scope === "route" && step.id === target.conditionStepId && step.routes) {
        return {
          ...step,
          routes: step.routes.map((route) => {
            if (route.id !== target.routeId) return route;
            const res = splitTrunkIntoBranch(
              route.steps,
              target.afterIndex,
              newStep,
              forkKind,
              labels
            );
            createdStepId = res.createdStepId;
            return { ...route, steps: res.steps };
          }),
        };
      }
      if (
        target.scope === "parallel_branch" &&
        step.id === target.parallelStepId &&
        step.parallelBranches
      ) {
        return {
          ...step,
          parallelBranches: step.parallelBranches.map((lane) => {
            if (lane.id !== target.branchId) return lane;
            const res = splitTrunkIntoBranch(
              lane.steps,
              target.afterIndex,
              newStep,
              forkKind,
              labels
            );
            createdStepId = res.createdStepId;
            return { ...lane, steps: res.steps };
          }),
        };
      }
      let next = step;
      if (next.routes) {
        next = {
          ...next,
          routes: next.routes.map((r) => ({ ...r, steps: walk(r.steps) })),
        };
      }
      if (next.parallelBranches) {
        next = {
          ...next,
          parallelBranches: next.parallelBranches.map((l) => ({ ...l, steps: walk(l.steps) })),
        };
      }
      return next;
    });

  return { steps: walk(steps), createdStepId };
}

/**
 * Appends a new branch route containing `newStep` onto an existing condition node (supports nesting).
 */
export function appendRouteToCondition(
  steps: WorkflowStep[],
  conditionStepId: string,
  newStep: WorkflowStep,
  routeLabel?: string
): WorkflowStep[] {
  return updateStepById(steps, conditionStepId, (step) => {
    if (step.kind !== "condition") return step;
    const existingRoutes = step.routes || [];
    const nextRoute: WorkflowBranchRoute = {
      id: makeId("route"),
      label: routeLabel || `分支路线 ${existingRoutes.length + 1}`,
      conditionText: "满足新增分支条件时执行",
      tone: existingRoutes.length % 2 === 0 ? "amber" : "neutral",
      steps: [newStep],
    };
    const nonDefault = existingRoutes.filter((r) => !r.isDefault);
    const defaults = existingRoutes.filter((r) => r.isDefault);
    const routes = [...nonDefault, nextRoute, ...defaults];
    return {
      ...step,
      subtitle: `AI 按内容自动分流 · ${routes.length} 条路线`,
      routes,
    };
  });
}

/**
 * Appends a new parallel lane containing `newStep` onto an existing parallel node (supports nesting).
 */
export function appendLaneToParallel(
  steps: WorkflowStep[],
  parallelStepId: string,
  newStep: WorkflowStep,
  laneLabel?: string
): WorkflowStep[] {
  return updateStepById(steps, parallelStepId, (step) => {
    if (step.kind !== "parallel") return step;
    const existing = step.parallelBranches || [];
    const nextIdx = existing.length + 1;
    const nextLane = {
      id: makeId("par"),
      label: laneLabel ? `${laneLabel} ${nextIdx}` : `并行路线 ${nextIdx}`,
      steps: [newStep],
    };
    const parallelBranches = [...existing, nextLane];
    return {
      ...step,
      subtitle: `同时执行 ${parallelBranches.length} 条路线，完成后自动汇总`,
      parallelBranches,
    };
  });
}

/**
 * Converts a fork node cleanly between `parallel` and `condition` while preserving 100% of child steps.
 */
export function convertForkStepKind(
  steps: WorkflowStep[],
  stepId: string,
  targetKind: "parallel" | "condition"
): WorkflowStep[] {
  return updateStepById(steps, stepId, (step) => {
    if (step.kind === targetKind) return step;
    if (targetKind === "condition" && step.kind === "parallel") {
      const lanes = step.parallelBranches || [];
      const lastIdx = Math.max(0, lanes.length - 1);
      const routes: WorkflowBranchRoute[] = lanes.map((lane, idx) => {
        const isDefault = idx === lastIdx;
        return {
          id: lane.id || makeId("route"),
          label: lane.label || (isDefault ? "默认路线" : `条件路线 ${idx + 1}`),
          conditionText: isDefault ? "常规情况继续此路线" : "满足条件时执行此路线",
          isDefault,
          tone: isDefault ? "neutral" : "amber",
          steps: lane.steps,
        };
      });
      return {
        ...step,
        kind: "condition",
        title:
          step.title === "并行推进多路任务" ? "判断分支条件" : step.title,
        subtitle: `AI 按内容自动分流 · ${routes.length} 条路线`,
        conditionMode: step.conditionMode || "ai_semantic",
        routes,
        parallelBranches: undefined,
      };
    }
    if (targetKind === "parallel" && step.kind === "condition") {
      const routes = step.routes || [];
      const parallelBranches = routes.map((route, idx) => ({
        id: route.id || makeId("par"),
        label: route.label || `并行路线 ${idx + 1}`,
        steps: route.steps,
      }));
      return {
        ...step,
        kind: "parallel",
        title:
          step.title === "判断分支条件" ? "并行推进多路任务" : step.title,
        subtitle: `同时执行 ${parallelBranches.length} 条路线，完成后自动汇总`,
        parallelBranches,
        routes: undefined,
        conditionMode: undefined,
      };
    }
    return step;
  });
}

export function applyNaturalWorkflowPrompt(
  workflow: WorkflowDefinition,
  rawPrompt: string
): { workflow: WorkflowDefinition; selectedStepId: string | null } {
  const prompt = rawPrompt.trim();
  if (!prompt) return { workflow, selectedStepId: null };

  const wantsBranch = /如果|假如|若|有风险|故障|异常|分支|否则/.test(prompt);
  const wantsNotify = /飞书|钉钉|群|通知|抄送|提醒|值班/.test(prompt);
  const wantsConfirm = /确认|审阅|拍板|把关|问我/.test(prompt);

  const existingCondition = workflow.steps.find((s) => s.kind === "condition");

  // If user describes a new conditional scenario and a condition node already exists, add a crisp route
  if (wantsBranch && existingCondition && existingCondition.routes) {
    const label = /故障|报错|线上/.test(prompt)
      ? "命中线上故障"
      : /延期|逾期/.test(prompt)
        ? "存在延期风险"
        : "新增命中条件";
    const routeSteps: WorkflowStep[] = [];
    if (wantsConfirm) {
      routeSteps.push({
        id: makeId("step"),
        kind: "human_confirm",
        title: "我来确认",
        subtitle: "确认故障说明后再发送通知",
        prompt: `按你的要求暂停确认：${prompt}`,
        confirmActions: [
          {
            id: makeId("act"),
            label: wantsNotify ? "通知值班群并附摘要" : "保存结果到项目文档",
            hint: wantsNotify ? "外部发送 · 需手动勾选" : "写入项目文档",
            defaultChecked: !wantsNotify,
            external: wantsNotify,
          },
        ],
      });
    }
    if (wantsNotify) {
      routeSteps.push({
        id: makeId("step"),
        kind: "tool",
        title: /值班/.test(prompt) ? "通知值班群" : "发送群通知",
        subtitle: prompt.slice(0, 26),
        toolSource: "外部协作通知 · 白名单群",
      });
    }
    if (routeSteps.length === 0) {
      routeSteps.push({
        id: makeId("step"),
        kind: "dynamic_agent",
        title: "AI 专项处理",
        subtitle: prompt.slice(0, 28),
        prompt,
        agentRole: "异常处理专家",
        attachedSkills: ["流程规范"],
      });
    }

    const newRoute: WorkflowBranchRoute = {
      id: makeId("route"),
      label,
      conditionText: prompt,
      tone: "amber",
      steps: routeSteps,
    };

    const nextSteps = workflow.steps.map((s) => {
      if (s.id !== existingCondition.id || !s.routes) return s;
      const nonDefault = s.routes.filter((r) => !r.isDefault);
      const defaults = s.routes.filter((r) => r.isDefault);
      const routes = [...nonDefault, newRoute, ...defaults];
      return {
        ...s,
        subtitle: `AI 按内容自动分流 · ${routes.length} 条路线`,
        routes,
      };
    });

    return {
      workflow: {
        ...workflow,
        version: workflow.version + 1,
        steps: nextSteps,
        updatedAt: Date.now(),
      },
      selectedStepId: existingCondition.id,
    };
  }

  // Otherwise append a tailored step to the trunk
  const newStep: WorkflowStep = wantsBranch
    ? {
        ...createDefaultStep("condition"),
        title: "AI 判断分流",
        subtitle: `依据：${prompt.slice(0, 22)}`,
      }
    : wantsConfirm
      ? {
          ...createDefaultStep("human_confirm"),
          title: "我来确认",
          subtitle: prompt.slice(0, 28),
          prompt,
        }
      : wantsNotify
        ? {
            id: makeId("step"),
            kind: "tool",
            title: /飞书/.test(prompt) ? "发送至飞书群" : "发送协作通知",
            subtitle: prompt.slice(0, 28),
            toolSource: "外部通知通道 · 仅本次放行",
            inputHint: "AI 自动衔接上一步摘要",
          }
        : {
            id: makeId("step"),
            kind: "dynamic_agent",
            title: prompt.length > 14 ? `${prompt.slice(0, 14)}…` : prompt,
            subtitle: "按你的自然语言要求自动衔接上下游",
            prompt,
            agentRole: "动态执行专家",
            attachedSkills: ["自动衔接"],
            inputHint: "AI 自动衔接上一步输出",
          };

  return {
    workflow: {
      ...workflow,
      version: workflow.version + 1,
      steps: [...workflow.steps, newStep],
      updatedAt: Date.now(),
    },
    selectedStepId: newStep.id,
  };
}

export function generateWorkflowFromPrompt(
  spaceId: string,
  rawPrompt: string,
  explicitName?: string
): WorkflowDefinition {
  const prompt = rawPrompt.trim();
  const inferredName =
    explicitName?.trim() ||
    (prompt.length > 12 ? `${prompt.slice(0, 12)}` : prompt || "未命名工作流");
  const hasBranch = /如果|若|风险|异常|分支|否则/.test(prompt);
  const hasConfirm = /确认|审阅|拍板|问我/.test(prompt);
  const hasSchedule = /每天|每周|每月|工作日|定时/.test(prompt);

  const steps: WorkflowStep[] = [
    {
      id: makeId("step"),
      kind: "tool",
      title: "读取输入材料",
      subtitle: "自动获取关联项目文档或最新记录",
      toolSource: "当前工作空间 · 知识库",
      inputHint: "自动读取最新版本",
    },
    {
      id: makeId("step"),
      kind: "dynamic_agent",
      title: "AI 整理与生成",
      subtitle: prompt ? prompt.slice(0, 30) : "按你的目标自动生成结果草稿",
      prompt: prompt || "汇总关键信息，输出结构清晰的一页草稿。",
      agentRole: "流程处理专家",
      attachedSkills: ["通用输出规范"],
      inputHint: "AI 自动衔接步骤 1 输入",
    },
  ];

  if (hasBranch) {
    steps.push(createDefaultStep("condition"));
  } else {
    if (hasConfirm) {
      steps.push(createDefaultStep("human_confirm"));
    }
    steps.push({
      id: makeId("step"),
      kind: "tool",
      title: "保存结果到项目文档",
      subtitle: "归档最终版本并回传入口",
      toolSource: "当前工作空间 · 文档归档",
      inputHint: hasConfirm ? "仅传入你确认后的最终版本" : "AI 自动衔接草稿输出",
    });
  }

  return {
    id: makeId("wf"),
    spaceId,
    name: inferredName,
    description: prompt || "按步骤顺序推进，AI 自动衔接上下游数据。",
    icon: hasBranch ? "report" : "spark",
    tag: hasSchedule ? "定时触发" : "手动 / 对话",
    version: 1,
    scheduleEnabled: hasSchedule,
    scheduleSummary: hasSchedule ? "每周五 17:00" : undefined,
    chatCallable: true,
    harnessPolicy: "follow_global",
    steps,
    lastRunSummary: "尚未运行",
    lastRunTone: "muted",
    updatedAt: Date.now(),
  };
}

const WEEKDAY_CN = ["一", "二", "三", "四", "五", "六", "日"];

export function formatScheduleTimeLabel(
  rule: Pick<ScheduleRule, "cycle" | "weekdays" | "dayOfMonth" | "time">
): string {
  if (rule.cycle === "daily") return `每天 ${rule.time}`;
  if (rule.cycle === "weekdays") return `工作日 ${rule.time}`;
  if (rule.cycle === "monthly") return `每月 ${rule.dayOfMonth} 日 ${rule.time}`;
  const days = (rule.weekdays.length ? rule.weekdays : [5])
    .slice()
    .sort((a, b) => a - b)
    .map((d) => WEEKDAY_CN[Math.max(0, Math.min(6, d - 1))])
    .join("、");
  return `每周${days} ${rule.time}`;
}

export function computeNextRunHumanEcho(
  cycle: ScheduleCycle,
  weekdays: number[],
  dayOfMonth: number,
  time: string
): string {
  if (cycle === "daily") return `明天 ${time}（每日重复）`;
  if (cycle === "weekdays") return `下个工作日 ${time}（周一至周五重复）`;
  if (cycle === "monthly") return `下月 ${dayOfMonth} 日 ${time}（每月重复）`;
  const sorted = (weekdays.length ? weekdays : [5]).slice().sort((a, b) => a - b);
  const firstLabel = `周${WEEKDAY_CN[Math.max(0, Math.min(6, sorted[0] - 1))]}`;
  const repeatLabel = sorted.map((d) => `周${WEEKDAY_CN[Math.max(0, Math.min(6, d - 1))]}`).join("、");
  return `本${firstLabel} ${time}（每逢${repeatLabel}重复）`;
}

export function parseNaturalSchedule(
  text: string,
  workflows: WorkflowDefinition[]
): Partial<{
  cycle: ScheduleCycle;
  weekdays: number[];
  dayOfMonth: number;
  time: string;
  actionKind: ScheduleActionKind;
  workflowId: string;
  instructionText: string;
  taskTitle: string;
}> | null {
  const s = text.trim();
  if (!s) return null;

  const patch: Partial<{
    cycle: ScheduleCycle;
    weekdays: number[];
    dayOfMonth: number;
    time: string;
    actionKind: ScheduleActionKind;
    workflowId: string;
    instructionText: string;
    taskTitle: string;
  }> = {};

  if (/工作日|周一到周五|周一至周五/.test(s)) {
    patch.cycle = "weekdays";
  } else if (/每天|每日/.test(s)) {
    patch.cycle = "daily";
  } else if (/每月/.test(s)) {
    patch.cycle = "monthly";
    const mDay = s.match(/每月\s*(\d{1,2})\s*[日号]?/);
    if (mDay) {
      patch.dayOfMonth = Math.max(1, Math.min(28, Number(mDay[1])));
    }
  } else if (/周[一二三四五六日天]/.test(s)) {
    patch.cycle = "weekly";
    const found: number[] = [];
    const map: Record<string, number> = { 一: 1, 二: 2, 三: 3, 四: 4, 五: 5, 六: 6, 日: 7, 天: 7 };
    for (const [ch, idx] of Object.entries(map)) {
      if (s.includes(`周${ch}`) && !found.includes(idx)) found.push(idx);
    }
    if (found.length) patch.weekdays = found;
  }

  const hhmm = s.match(/(\d{1,2})\s*[:：点]\s*(\d{1,2}|半)?/);
  if (hhmm) {
    let hour = Number(hhmm[1]);
    const minRaw = hhmm[2];
    const min = minRaw === "半" ? 30 : minRaw ? Number(minRaw) : 0;
    if (/下午|晚上|傍晚/.test(s) && hour < 12) hour += 12;
    hour = Math.max(0, Math.min(23, hour));
    const clampedMin = Math.max(0, Math.min(59, min));
    patch.time = `${String(hour).padStart(2, "0")}:${String(clampedMin).padStart(2, "0")}`;
  }

  const matchedWf = workflows.find(
    (w) => s.includes(w.name) || (w.name.includes("周报") && s.includes("周报"))
  );
  if (matchedWf) {
    patch.actionKind = "workflow";
    patch.workflowId = matchedWf.id;
  } else if (/新建任务|创建任务|建一个任务|建任务/.test(s)) {
    patch.actionKind = "create_task";
    patch.taskTitle = s.replace(/.*(新建任务|创建任务|建一个任务|建任务)[：:\s]*/, "").trim() || s;
  } else if (/主管|秘书|总结|汇总|检查|汇报/.test(s)) {
    patch.actionKind = "agent_instruction";
    patch.instructionText = s;
  }

  return Object.keys(patch).length > 0 ? patch : null;
}

export function buildSeedAutomationData(spaceId: string): SpaceAutomationState {
  const now = Date.now();
  if (spaceId !== DEFAULT_SPACE_ID) {
    return {
      workflows: [],
      runs: [],
      schedules: [],
      aiDrafts: [],
      nextRunSeq: 1,
    };
  }

  const wfWeeklyId = "wf_weekly_report";
  const wf3dId = "wf_character_turnaround";
  const wfReleaseId = "wf_release_sandbox";

  const weeklyWorkflow: WorkflowDefinition = {
    id: wfWeeklyId,
    spaceId,
    name: "每周项目周报",
    description: "汇总本周会议纪要并整理周报，有阻塞风险时交你确认，无风险自动归档。",
    icon: "report",
    tag: "每周五 17:00",
    version: 2,
    scheduleEnabled: true,
    scheduleSummary: "每周五 17:00",
    chatCallable: true,
    harnessPolicy: "follow_global",
    lastRunSummary: "运行 #24 待你确认",
    lastRunTone: "warn",
    updatedAt: now - 1000 * 60 * 18,
    steps: [
      {
        id: "step_read_notes",
        kind: "tool",
        title: "读取项目会议纪要",
        subtitle: "agent-chat-desktop · 最近 7 天",
        toolSource: "agent-chat-desktop / 会议纪要（最近 7 天）",
        inputHint: "自动读取本周已保存纪要",
      },
      {
        id: "step_draft_report",
        kind: "dynamic_agent",
        title: "整理成一页周报",
        subtitle: "提炼关键决定、阻塞风险与下周待办",
        prompt: "重点列出本周关键决定、阻塞风险与下周待办，标题突出最重要的决定，篇幅控制在一页内。",
        agentRole: "周报整理专家",
        attachedSkills: ["周报规范"],
        inputHint: "步骤 1 会议纪要",
      },
      {
        id: "step_branch_risk",
        kind: "condition",
        title: "判断是否有阻塞风险",
        subtitle: "AI 按周报内容自动分流 · 2 条路线",
        conditionMode: "ai_semantic",
        inputHint: "步骤 2 周报草稿",
        routes: [
          {
            id: "route_risk",
            label: "有阻塞风险",
            conditionText: "周报内容提到项目延期、线上阻塞问题，或需要我拍板的事项。",
            tone: "amber",
            steps: [
              {
                id: "step_confirm_risk",
                kind: "human_confirm",
                title: "我来确认",
                subtitle: "审阅风险并决定是否抄送",
                prompt: "运行到此自动暂停，直接编辑标题与周报正文，并勾选本次要执行的后续动作。",
                confirmActions: [
                  {
                    id: "act_save_doc",
                    label: "保存为项目文档草稿",
                    hint: "写入 周报归档",
                    defaultChecked: true,
                  },
                  {
                    id: "act_reply_chat",
                    label: "回传摘要到原对话",
                    hint: "产品与架构对齐群",
                    defaultChecked: true,
                  },
                  {
                    id: "act_feishu",
                    label: "同步抄送至外部飞书项目群",
                    hint: "外部发送 · 默认不勾选",
                    defaultChecked: false,
                    external: true,
                  },
                ],
              },
              {
                id: "step_save_and_notify",
                kind: "tool",
                title: "保存并抄送飞书",
                subtitle: "归档周报并提醒负责人",
                toolSource: "周报归档 · 外部白名单群（按确认勾选执行）",
                inputHint: "仅读取你确认后的最终版本",
              },
            ],
          },
          {
            id: "route_normal",
            label: "无风险（默认）",
            conditionText: "",
            isDefault: true,
            tone: "neutral",
            steps: [
              {
                id: "step_save_direct",
                kind: "tool",
                title: "直接保存周报草稿",
                subtitle: "写入 周报归档 目录",
                toolSource: "agent-chat-desktop / 周报归档",
                inputHint: "AI 自动衔接周报草稿",
              },
            ],
          },
        ],
      },
    ],
  };

  const turnaroundWorkflow: WorkflowDefinition = {
    id: wf3dId,
    spaceId,
    name: "角色三视图导出",
    description: "读取已确认的角色设定图，自动生成正侧背三视图并核对导出成品。",
    icon: "3d",
    tag: "Blender",
    version: 1,
    scheduleEnabled: false,
    chatCallable: true,
    harnessPolicy: "follow_global",
    lastRunSummary: "昨天 18:40 已完成",
    lastRunTone: "ok",
    updatedAt: now - 1000 * 60 * 60 * 20,
    steps: [
      {
        id: "step_3d_read",
        kind: "tool",
        title: "读取角色确认设定稿",
        subtitle: "项目素材目录 · 最新定稿",
        toolSource: "本地素材目录 / concepts",
      },
      {
        id: "step_3d_render",
        kind: "dynamic_agent",
        title: "生成正侧背三视图",
        subtitle: "Blender MCP 自动对齐比例与光照",
        prompt: "保持正侧背轮廓比例一致，导出 2048px 透明背景三视图。",
        agentRole: "3D 资产质检师",
        attachedSkills: ["Blender 资产质检"],
        inputHint: "步骤 1 角色设定稿",
      },
      {
        id: "step_3d_confirm",
        kind: "human_confirm",
        title: "我来确认",
        subtitle: "核对三视图轮廓与比例后导出",
        confirmActions: [
          {
            id: "act_3d_export",
            label: "导出三视图成品包",
            hint: "写入 exports/turnaround",
            defaultChecked: true,
          },
        ],
      },
    ],
  };

  const releaseWorkflow: WorkflowDefinition = {
    id: wfReleaseId,
    spaceId,
    name: "发版前沙箱校验",
    description: "在隔离沙箱中自动跑完单元测试与安全检查，通过后再交给你放行。",
    icon: "git",
    tag: "Git 工作区",
    version: 3,
    scheduleEnabled: false,
    chatCallable: true,
    harnessPolicy: "follow_global",
    lastRunSummary: "2 天前 已完成",
    lastRunTone: "ok",
    updatedAt: now - 1000 * 60 * 60 * 46,
    steps: [
      {
        id: "step_rel_diff",
        kind: "tool",
        title: "拉取待发布变更",
        subtitle: "Git 隔离 Worktree 沙箱",
        toolSource: "Git 工作区沙箱",
      },
      {
        id: "step_rel_test",
        kind: "tool",
        title: "运行全量单测与构建校验",
        subtitle: "cargo test + tsc + vite build",
        toolSource: "本地沙箱命令执行器",
        inputHint: "步骤 1 隔离 Worktree",
      },
      {
        id: "step_rel_confirm",
        kind: "human_confirm",
        title: "我来确认",
        subtitle: "核对检查报告后放行发布",
        confirmActions: [
          {
            id: "act_rel_tag",
            label: "生成发版说明草稿",
            hint: "写入 CHANGELOG 草稿",
            defaultChecked: true,
          },
        ],
      },
    ],
  };

  const run24: WorkflowRun = {
    id: "run_24",
    runNumber: 24,
    spaceId,
    workflowId: wfWeeklyId,
    workflowName: "每周项目周报",
    status: "awaiting_confirm",
    triggerLabel: "由群聊触发",
    harnessLabel: "Claude Code",
    startedAt: now - 1000 * 60 * 14,
    updatedAt: now - 1000 * 60 * 12,
    skippedBranchNote: "未命中已跳过：无风险分支",
    steps: [
      { stepId: "step_read_notes", title: "读取会议纪要", status: "done", meta: "0.4s" },
      { stepId: "step_draft_report", title: "整理成一页周报", status: "done", meta: "14s" },
      { stepId: "step_branch_risk", title: "判断阻塞风险", status: "branch_matched", meta: "有风险" },
      { stepId: "step_confirm_risk", title: "我来确认", status: "awaiting_confirm", meta: "等待中" },
      { stepId: "step_save_and_notify", title: "保存并抄送飞书", status: "pending" },
    ],
    confirmPayload: {
      eyebrow: "分支 3A · 我来确认（命中：有阻塞风险）",
      sourceNote: "基于本周 3 份项目会议纪要生成 · 执行角色：周报整理专家",
      draftTitle: "2026-W52 项目周报：插件与共用执行引擎一期方案",
      draftBody:
        "一、本周关键决定\n确定任务与工作流共用执行引擎，所有记忆、技能与计划由 One 托管，切换底层模型不丢经验。\n工作流支持顺序清单与自然语言条件分支，免去传统工具繁琐的参数映射。\n\n二、阻塞风险（触发本次人工确认）\n外部飞书项目群回推权限尚未确认，需你决定是否在本周周报中同步抄送。",
      actions: [
        {
          id: "act_save_doc",
          label: "保存为项目文档草稿",
          hint: "写入 周报归档",
          checked: true,
        },
        {
          id: "act_reply_chat",
          label: "回传摘要到原对话",
          hint: "产品与架构对齐群",
          checked: true,
        },
        {
          id: "act_feishu",
          label: "同步抄送至外部飞书项目群",
          hint: "外部发送 · 默认不勾选",
          checked: false,
          external: true,
        },
      ],
    },
  };

  const run23: WorkflowRun = {
    id: "run_23",
    runNumber: 23,
    spaceId,
    workflowId: wfWeeklyId,
    workflowName: "每周项目周报",
    status: "interrupted",
    triggerLabel: "每周五 17:00 定时",
    harnessLabel: "Claude Code",
    startedAt: now - 1000 * 60 * 60 * 3,
    updatedAt: now - 1000 * 60 * 60 * 3 + 9000,
    interruptedAtStepTitle: "第 2 步",
    interruptedSummary: "上次退出时中断于步骤 2，步骤 1 产物与检查点已保留。",
    steps: [
      { stepId: "step_read_notes", title: "读取会议纪要", status: "done", meta: "0.5s" },
      { stepId: "step_draft_report", title: "整理成一页周报", status: "interrupted", meta: "已中断" },
      { stepId: "step_branch_risk", title: "判断阻塞风险", status: "pending" },
      { stepId: "step_confirm_risk", title: "我来确认", status: "pending" },
    ],
  };

  const run22: WorkflowRun = {
    id: "run_22",
    runNumber: 22,
    spaceId,
    workflowId: wf3dId,
    workflowName: "角色三视图导出",
    status: "completed",
    triggerLabel: "手动运行",
    harnessLabel: "Claude Code",
    startedAt: now - 1000 * 60 * 60 * 20,
    updatedAt: now - 1000 * 60 * 60 * 20 + 36000,
    steps: [
      { stepId: "step_3d_read", title: "读取角色确认设定稿", status: "done", meta: "0.3s" },
      { stepId: "step_3d_render", title: "生成正侧背三视图", status: "done", meta: "28s" },
      { stepId: "step_3d_confirm", title: "我来确认", status: "done", meta: "已放行" },
    ],
  };

  const schedules: ScheduleRule[] = [
    {
      id: "sched_weekly_report",
      spaceId,
      enabled: true,
      cycle: "weekly",
      weekdays: [5],
      dayOfMonth: 1,
      time: "17:00",
      actionKind: "workflow",
      workflowId: wfWeeklyId,
      workflowName: "每周项目周报",
      deliveryNote: "回传原对话与通知中心",
      missPolicy: "skip_and_notify",
      lastRunStatus: "ok",
      lastRunLabel: "上周五成功 · 下次：后天 17:00",
      createdBy: "manual",
      updatedAt: now - 1000 * 60 * 60 * 48,
    },
    {
      id: "sched_daily_chief",
      spaceId,
      enabled: true,
      cycle: "weekdays",
      weekdays: [1, 2, 3, 4, 5],
      dayOfMonth: 1,
      time: "09:30",
      actionKind: "agent_instruction",
      agentName: "我的主管",
      instructionText: "汇总昨日代码变更与待办",
      deliveryNote: "回传主管对话与通知中心",
      missPolicy: "skip_and_notify",
      lastRunStatus: "missed_sleep",
      lastRunLabel: "今早 09:30 因设备休眠跳过（未自动补跑）",
      createdBy: "chat",
      updatedAt: now - 1000 * 60 * 60 * 6,
    },
    {
      id: "sched_monthly_retro",
      spaceId,
      enabled: false,
      cycle: "monthly",
      weekdays: [1],
      dayOfMonth: 1,
      time: "10:00",
      actionKind: "create_task",
      taskTitle: "创建月度复盘任务",
      taskProjectName: "agent-chat-desktop",
      deliveryNote: "任务看板与通知中心",
      missPolicy: "skip_and_notify",
      lastRunStatus: "paused",
      lastRunLabel: "已暂停 · 来自对话创建",
      createdBy: "chat",
      updatedAt: now - 1000 * 60 * 60 * 96,
    },
  ];

  const aiDrafts: AiWorkflowDraft[] = [
    {
      id: "draft_quarterly_research",
      spaceId,
      name: "季度调研汇总流程",
      sourceSummary: "来自 2 次已完成的季度调研任务 · 共 4 步 · 已自动去掉临时数据",
      description: "自动读取本期月报、核算销量并核对季报更正，经你确认后输出汇报。",
      stepCount: 4,
      steps: [
        {
          id: "draft_s1",
          kind: "tool",
          title: "读取本期月报数据",
          subtitle: "项目文档 · 月度报表目录",
          toolSource: "项目文档 / 销售月报",
        },
        {
          id: "draft_s2",
          kind: "dynamic_agent",
          title: "核算销量与核对季报更正",
          subtitle: "比对历史口径并标注异常波动",
          prompt: "核算本季度分渠道销量，自动比对季报更正项并列出差异原因。",
          agentRole: "数据核对分析师",
          attachedSkills: ["季报口径核对"],
          inputHint: "步骤 1 月报原文",
        },
        {
          id: "draft_s3",
          kind: "human_confirm",
          title: "我来确认",
          subtitle: "核对关键数据与图表结论后放行",
          confirmActions: [
            {
              id: "draft_act1",
              label: "保存季度汇报文档",
              hint: "写入 季度汇报",
              defaultChecked: true,
            },
          ],
        },
        {
          id: "draft_s4",
          kind: "tool",
          title: "归档季度汇报",
          subtitle: "写入 季度汇报 目录",
          toolSource: "项目文档 / 季度汇报",
          inputHint: "仅读取确认后的最终版本",
        },
      ],
    },
  ];

  return {
    workflows: [weeklyWorkflow, turnaroundWorkflow, releaseWorkflow],
    runs: [run24, run23, run22],
    schedules,
    aiDrafts,
    nextRunSeq: 25,
  };
}
