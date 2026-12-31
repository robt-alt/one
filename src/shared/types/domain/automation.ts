export type AutomationSubView = "workflows" | "schedules" | "runs";

export type WorkflowEditorMode = "edit" | "partial_run";

export type WorkflowLifecycleState = "draft" | "ready";

export type WorkflowStepKind =
  | "tool"
  | "dynamic_agent"
  | "condition"
  | "parallel"
  | "human_confirm"
  | "task"
  | "workflow";

export type WorkflowConditionMode = "ai_semantic" | "fixed_rule";

export type WorkflowRecoveryPolicy = "inherit" | "smart_auto" | "manual";

export type WorkflowDelegateCreationMode = "auto" | "ask_at_runtime";

export interface WorkflowInvocationRestriction {
  allowedParentWorkflowId: string;
  allowedParentNodeId: string;
  requirePrecedingHumanConfirm?: boolean;
}

export interface WorkflowHarnessConfig {
  mode: "inherit" | "fixed";
  harness?: string;
  model?: string;
  reasoningEffort?: string;
}

export type WorkflowIconKind = "report" | "3d" | "git" | "spark" | "flow";

export interface WorkflowBranchRoute {
  id: string;
  label: string;
  conditionText: string;
  isDefault?: boolean;
  tone?: "amber" | "neutral" | "blue";
  steps: WorkflowStep[];
}

export interface WorkflowStep {
  id: string;
  kind: WorkflowStepKind;
  title: string;
  subtitle: string;
  /** Plain-language goal / instruction (used by dynamic_agent, tool, human_confirm). */
  prompt?: string;
  /** Tool / plugin source label (e.g. "agent-chat-desktop / 会议纪要", "Git 工作区沙箱"). */
  toolSource?: string;
  /** Dynamic Agent auto-generated role name. */
  agentRole?: string;
  /** Attached skill names (decoupled from underlying CLI harness). */
  attachedSkills?: string[];
  /** Human-readable upstream auto-wiring hint shown subtly on connector & inspector. */
  inputHint?: string;
  /** Condition branch configuration when kind === "condition". */
  conditionMode?: WorkflowConditionMode;
  routes?: WorkflowBranchRoute[];
  /** Parallel lanes when kind === "parallel". */
  parallelBranches?: Array<{
    id: string;
    label: string;
    steps: WorkflowStep[];
  }>;
  /** Default confirmation action checklist when kind === "human_confirm". */
  confirmActions?: Array<{
    id: string;
    label: string;
    hint: string;
    defaultChecked: boolean;
    external?: boolean;
  }>;
  /** Target sub-workflow ID when kind === "workflow". */
  targetWorkflowId?: string;
  /** Delegated agent ID when kind === "task". */
  delegateAgentId?: string;
  /** Target project/workspace ID when kind === "task". */
  delegateProjectId?: string;
  /** D14 / A35 delegation creation mode: "auto" (default) | "ask_at_runtime". */
  delegateCreationMode?: WorkflowDelegateCreationMode;
}

export interface WorkflowDefinition {
  id: string;
  spaceId: string;
  name: string;
  description: string;
  icon: WorkflowIconKind;
  tag: string;
  /** Lifecycle status: "draft" (new/editing) vs "ready" (published & reusable). */
  lifecycle?: WorkflowLifecycleState;
  version: number;
  scheduleEnabled: boolean;
  scheduleSummary?: string;
  chatCallable: boolean;
  /** Decoupled execution harness preference (e.g. "follow_global"). */
  harnessPolicy: "follow_global" | string;
  /** Structured execution harness override (D36). */
  harnessConfig?: WorkflowHarnessConfig;
  /** D83 interruption recovery policy override. */
  recoveryPolicy?: WorkflowRecoveryPolicy;
  /** A41 restricted sub-workflow invocation binding. */
  invocationRestriction?: WorkflowInvocationRestriction;
  /** A101 / A275 per-workflow plugin account bindings (`pluginId -> accountProfileId`). */
  accountBindings?: Record<string, string>;
  /** Source template ID when cloned (`A100` / `A275`). */
  sourceTemplateId?: string;
  steps: WorkflowStep[];
  lastRunSummary?: string;
  lastRunTone?: "ok" | "warn" | "muted";
  updatedAt: number;
}

export type WorkflowRunStatus =
  | "queued"
  | "running"
  | "waiting"
  | "paused"
  | "awaiting_confirm"
  | "interrupted"
  | "completed"
  | "failed"
  | "cancelled";

export type WorkflowRunNodeStatus =
  | "done"
  | "running"
  | "branch_matched"
  | "awaiting_confirm"
  | "pending"
  | "interrupted"
  | "failed"
  | "skipped";

export interface WorkflowRunStepProgress {
  stepId: string;
  title: string;
  status: WorkflowRunNodeStatus;
  meta?: string;
  nodeKind?: string;
  generation?: number;
  selectedRouteLabel?: string;
  failureReason?: string;
}

export interface WorkflowRunWaitView {
  waitId: string;
  nodeId?: string;
  generation?: number;
  reason: string;
  purpose?: string;
  materialSetId?: string;
  actions: string[];
  confirmPayload?: WorkflowRunConfirmPayload;
}

export interface WorkflowRunConfirmAction {
  id: string;
  label: string;
  hint: string;
  checked: boolean;
  external?: boolean;
}

export interface WorkflowRunConfirmPayload {
  eyebrow: string;
  sourceNote: string;
  draftTitle: string;
  draftBody: string;
  actions: WorkflowRunConfirmAction[];
}

export interface WorkflowRun {
  id: string;
  runNumber: number;
  spaceId: string;
  workflowId: string;
  workflowName: string;
  status: WorkflowRunStatus;
  definitionVersion?: number;
  planVersion?: number;
  revision?: number;
  snapshotRevision?: number;
  pauseSources?: string[];
  waits?: WorkflowRunWaitView[];
  triggerLabel: string;
  harnessLabel: string;
  isPartialTest?: boolean;
  partialRangeLabel?: string;
  startedAt: number;
  updatedAt: number;
  interruptedAtStepTitle?: string;
  interruptedSummary?: string;
  skippedBranchNote?: string;
  steps: WorkflowRunStepProgress[];
  confirmPayload?: WorkflowRunConfirmPayload;
}

export interface WorkflowPatch {
  baseVersion: number;
  observedIntentFacts: string[];
  summary: string;
  ops: Array<Record<string, unknown>>;
}

export interface ApplyWorkflowNlPatchInput {
  spaceId?: string | null;
  workflowId: string;
  prompt: string;
  expectedDefinitionVersion?: number | null;
  previewOnly?: boolean;
}

export interface ApplyWorkflowNlPatchResult {
  workflow: WorkflowDefinition;
  patch: WorkflowPatch;
  appliedOpCount: number;
  previewOnly: boolean;
  selectedStepId?: string | null;
  usedLlm: boolean;
}

export interface AiWorkflowDraft {
  id: string;
  spaceId: string;
  name: string;
  sourceSummary: string;
  description: string;
  stepCount: number;
  steps: WorkflowStep[];
}

export type ScheduleCycle = "daily" | "weekdays" | "weekly" | "monthly";

export type ScheduleActionKind =
  | "workflow"
  | "agent_instruction"
  | "chief_instruction"
  | "create_task";

export type ScheduleMissPolicy = "skip_and_notify" | "catch_up_once";

export interface ScheduleRule {
  id: string;
  spaceId: string;
  enabled: boolean;
  cycle: ScheduleCycle;
  /** 1 = Mon ... 7 = Sun (used when cycle === "weekly"). */
  weekdays: number[];
  /** 1..28 (used when cycle === "monthly"). */
  dayOfMonth: number;
  /** "HH:mm" 24-hour local time. */
  time: string;
  /** Persisted IANA timezone (e.g. "Asia/Shanghai") or "local". */
  timezone?: string;
  actionKind: ScheduleActionKind;
  workflowId?: string;
  workflowName?: string;
  /** Stable target Agent ID when actionKind === "agent_instruction" (`A46`). */
  agentId?: string;
  agentName?: string;
  /** True when migrated legacy chief_instruction or deleted agent needs re-selection. */
  needsTargetRebind?: boolean;
  instructionText?: string;
  taskTitle?: string;
  /** Real workspace/project ID in current space when actionKind === "create_task" (`A48`). */
  taskProjectId?: string;
  taskProjectName?: string;
  taskAssigneeId?: string;
  initialInputTemplate?: string;
  deliveryNote: string;
  missPolicy: ScheduleMissPolicy;
  lastRunStatus: "ok" | "missed_sleep" | "paused" | "never" | "failed";
  lastRunLabel: string;
  missedCount?: number;
  createdBy: "manual" | "chat";
  updatedAt: number;
}

export interface PartialRunSelection {
  startStepId: string | null;
  endStepId: string | null;
  replacementFileName: string;
  replacementFileSize: string;
}

export interface PreviewConditionRoute {
  routeId: string;
  label: string;
  isDefault: boolean;
  ruleSummary?: string;
}

export interface PreviewPlanNode {
  nodeId: string;
  title: string;
  kind: string;
  inScope: boolean;
  prerequisites: string[];
  inputSources: Record<string, string>;
  routeGuards: string[];
  conditionMode?: string;
  routes?: PreviewConditionRoute[];
}

export interface WorkflowPlanPreview {
  workflowId: string;
  workflowName: string;
  definitionVersion: number;
  formatVersion: number;
  nodeCount: number;
  conditionNodeCount: number;
  inScopeNodeIds: string[];
  partialRangeLabel?: string;
  requiredOutputKeys: string[];
  nodes: PreviewPlanNode[];
}

export interface WorkflowArtifactRecord {
  artifactId: string;
  spaceId: string;
  runId: string;
  nodeId: string;
  generation: number;
  kind: "final_deliverable" | "intermediate" | "shared_temp" | "execution_record";
  label: string;
  contentText?: string;
  storagePath?: string;
  status: "active" | "promoted_final" | "purged";
  expiresAt?: number;
  createdAt: number;
  updatedAt: number;
  purgedAt?: number;
  activeRefCount: number;
}

export interface WorkflowRecoveryBudgetStatus {
  rootRunId: string;
  baseLimit: number;
  extraGranted: number;
  effectiveLimit: number;
  usedRounds: number;
  remainingRounds: number;
}
