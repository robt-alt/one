export type AutomationSubView = "workflows" | "schedules" | "runs";

export type WorkflowEditorMode = "edit" | "partial_run";

export type WorkflowLifecycleState = "draft" | "ready";

export type WorkflowStepKind =
  | "tool"
  | "dynamic_agent"
  | "condition"
  | "parallel"
  | "human_confirm";

export type WorkflowConditionMode = "ai_semantic" | "fixed_rule";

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
  steps: WorkflowStep[];
  lastRunSummary?: string;
  lastRunTone?: "ok" | "warn" | "muted";
  updatedAt: number;
}

export type WorkflowRunStatus =
  | "running"
  | "awaiting_confirm"
  | "interrupted"
  | "completed"
  | "cancelled";

export type WorkflowRunNodeStatus =
  | "done"
  | "branch_matched"
  | "awaiting_confirm"
  | "pending"
  | "interrupted"
  | "skipped";

export interface WorkflowRunStepProgress {
  stepId: string;
  title: string;
  status: WorkflowRunNodeStatus;
  meta?: string;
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

export type ScheduleActionKind = "workflow" | "chief_instruction" | "create_task";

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
  actionKind: ScheduleActionKind;
  workflowId?: string;
  workflowName?: string;
  instructionText?: string;
  taskTitle?: string;
  taskProjectName?: string;
  deliveryNote: string;
  missPolicy: ScheduleMissPolicy;
  lastRunStatus: "ok" | "missed_sleep" | "paused" | "never";
  lastRunLabel: string;
  createdBy: "manual" | "chat";
  updatedAt: number;
}

export interface PartialRunSelection {
  startStepId: string | null;
  endStepId: string | null;
  replacementFileName: string;
  replacementFileSize: string;
}
