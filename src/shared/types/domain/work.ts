export type EffectLevel = "read" | "additive" | "action" | "mutate";
export type IsolationMode = "sandbox" | "in_place";
export type ApprovalPolicy =
  | "gate_start_and_deliver"
  | "per_stage"
  | "supervised"
  | "sandbox_auto"
  | "full_auto";
export type WorkOrderStatus =
  | "pending_approval"
  | "running"
  | "paused"
  | "awaiting_stage_gate"
  | "awaiting_review"
  | "awaiting_rework"
  | "ready_to_deliver"
  | "delivered"
  | "cancelled"
  | "failed";
export type WorkStageKind = "produce" | "review";
export type WorkStageStatus =
  | "pending"
  | "running"
  | "synthesizing"
  | "awaiting_gate"
  | "completed"
  | "changes_requested"
  | "failed";
export type WorkUnitStatus =
  | "pending"
  | "preparing"
  | "running"
  | "verifying"
  | "completed"
  | "changes_requested"
  | "failed"
  | "cancelled"
  | "delivered";

export interface WorkArtifact {
  id: number;
  unit_id: string;
  checkpoint_id: string;
  relative_path: string;
  change_kind: "added" | "modified" | "deleted" | string;
  artifact_kind: "code" | "image" | "markdown" | "binary" | "other" | string;
  size_bytes: number;
  meta: Record<string, unknown>;
}

export interface WorkCheckpoint {
  id: string;
  unit_id: string;
  round: number;
  ref_token: string;
  summary: string;
  artifact_count: number;
  created_at: number;
}

export interface WorkVerification {
  id: number;
  unit_id: string;
  checkpoint_id: string;
  verifier_id: string;
  command_label: string;
  passed: boolean;
  exit_code: number;
  summary: string;
  log_tail: string;
  evidence_paths: string[];
  duration_ms: number;
  created_at: number;
}

export interface WorkReview {
  id: number;
  stage_id: string;
  order_id: string;
  reviewer_agent_id: string;
  reviewer_name: string;
  verdict: "approved" | "changes_requested" | "blocked_upstream" | "uncertain" | string;
  summary: string;
  target_unit_ids: string[];
  created_at: number;
}

export type StepKind =
  | "phase"
  | "thinking"
  | "read"
  | "search"
  | "edit"
  | "command"
  | "mcp"
  | "web"
  | "tool";

export type StepStatus = "running" | "done" | "error";

export interface ExecutionStep {
  id: string;
  kind: StepKind;
  status: StepStatus;
  title: string;
  file_path?: string;
  line_range?: string;
  added_lines?: number | null;
  removed_lines?: number | null;
  exit_code?: number | null;
  command?: string;
  detail?: string;
  started_at_ms: number;
  finished_at_ms?: number | null;
}

export interface WorkUnit {
  id: string;
  order_id: string;
  stage_id: string;
  title: string;
  brief_override: string;
  workspace_id: string;
  target_cwd: string;
  driver_id: string;
  agent_id: string;
  provider_session_id: string;
  sandbox_path: string;
  sandbox_meta: Record<string, unknown>;
  status: WorkUnitStatus;
  current_round: number;
  retry_count: number;
  summary: string;
  error: string;
  created_at: number;
  updated_at: number;
  checkpoints: WorkCheckpoint[];
  latest_artifacts: WorkArtifact[];
  latest_verification: WorkVerification | null;
  activity_steps?: ExecutionStep[];
}

export interface WorkStage {
  id: string;
  order_id: string;
  stage_index: number;
  title: string;
  role_key: string;
  stage_kind: WorkStageKind;
  status: WorkStageStatus;
  join_summary: string;
  created_at: number;
  updated_at: number;
  units: WorkUnit[];
  reviews: WorkReview[];
}

export interface WorkCommandContext {
  spaceId: string;
  requestId: string;
  runId?: string;
  planVersion?: number;
  expectedRevision?: number;
  action?: "start" | "resume" | "answer" | "pause" | "escalate";
  pauseId?: string;
  pauseMode?: "graceful" | "immediate";
  waitId?: string;
  answer?: string;
  materialSetId?: string;
}

export interface WorkPauseSummary {
  pause_id: string;
  target: { kind: "order"; order_id: string } | { kind: "run"; run_id: string };
  mode: "graceful" | "immediate";
}

export interface WorkWaitSummary {
  wait_id: string;
  reason: string;
  actions: string[];
  node_id?: string;
  source_order_id?: string;
  material_set_id?: string;
  missing_output?: string;
}

export interface WorkExecutionSummary {
  run_id?: string;
  plan_version?: number;
  revision: number;
  snapshot_revision: number;
  order_revision: number;
  status?: "queued" | "running" | "waiting" | "paused" | "completed" | "failed" | "cancelled";
  active_count: number;
  recovery?: {
    mode: "smart_auto" | "manual";
    source: "global" | "workflow" | "fallback";
  };
  pause_sources: WorkPauseSummary[];
  waits: WorkWaitSummary[];
  available_actions: string[];
}

export interface WorkSnapshotPayload {
  space_id: string;
  snapshot_revision: number;
  orders: WorkOrder[];
}

export interface WorkOrder {
  id: string;
  space_id?: string;
  title: string;
  brief: string;
  root_workspace_id: string;
  source_room_id: string;
  source_msg_id: number | null;
  card_msg_id: number | null;
  source_doc_ids: number[];
  isolation_mode: IsolationMode;
  approval_policy: ApprovalPolicy;
  effect_level?: EffectLevel;
  status: WorkOrderStatus;
  current_stage_index: number;
  max_rework_rounds: number;
  rework_count: number;
  delivery_summary: string;
  parent_agent_id?: string;
  next_role?: string;
  parent_summary?: string;
  target_order_id?: string;
  parent_order_id?: string;
  depends_on_order_ids?: string[];
  execution_mode?: string;
  raw_input?: string;
  task_meta?: Record<string, unknown>;
  created_at: number;
  updated_at: number;
  stages: WorkStage[];
  execution?: WorkExecutionSummary;
}

export interface ArtifactPreview {
  relative_path: string;
  artifact_kind: string;
  change_kind: string;
  diff_text: string;
  text_content: string;
  image_data_url: string;
  before_image_data_url: string;
  size_bytes: number;
  truncated: boolean;
}

export interface DriverDetectionInfo {
  driver_id: string;
  is_git_repo: boolean;
  current_branch: string;
  supported_delivery_modes: string[];
}

export interface CreateWorkUnitInput {
  title: string;
  brief_override?: string;
  workspace_id?: string;
  target_cwd?: string;
  driver_id?: string;
  agent_id?: string;
  target_subdir?: string;
  spawn_spec?: DynamicSpawnSpec | null;
}

export interface CreateWorkStageInput {
  title?: string;
  role_key?: string;
  stage_kind?: WorkStageKind;
  units: CreateWorkUnitInput[];
}

export interface CreateWorkOrderInput {
  title: string;
  brief?: string;
  root_workspace_id?: string;
  source_room_id?: string;
  source_msg_id?: number | null;
  source_doc_ids?: number[];
  isolation_mode?: IsolationMode;
  approval_policy?: ApprovalPolicy;
  effect_level?: EffectLevel;
  max_rework_rounds?: number;
  parent_order_id?: string;
  depends_on_order_ids?: string[];
  execution_mode?: string;
  raw_input?: string;
  task_meta?: Record<string, unknown>;
  stages: CreateWorkStageInput[];
}

export interface UpdateWorkOrderMetaInput {
  parent_order_id?: string;
  depends_on_order_ids?: string[];
  execution_mode?: string;
  raw_input?: string;
  task_meta_patch?: Record<string, unknown>;
}

export interface RosterMemberEntry {
  agent_id: string;
  name: string;
  role_key: string;
  specialty: string;
  skills: string[];
  node_id: string;
  recent_subdirs: string[];
}

export interface WorkRosterSnapshot {
  workspace_id: string;
  workspace_path: string;
  scope: "squad" | "global" | string;
  workspace_top_dirs: string[];
  members: RosterMemberEntry[];
}

export interface DynamicSpawnSpec {
  name: string;
  role_key: string;
  specialty: string;
  template_id?: string;
  extra_prompt?: string;
  skills: string[];
}

export interface PlannedUnitSpec {
  title: string;
  brief: string;
  target_subdir: string;
  role_key: string;
  match_reason: string;
  assignee_id: string;
  spawn_spec: DynamicSpawnSpec | null;
  depends_on_indices: number[];
}

export interface WorkPlanDraft {
  goal_summary: string;
  complexity: "single" | "multi" | string;
  units: PlannedUnitSpec[];
}

export interface WorkPlanState {
  status: "planning" | "ready" | "failed" | string;
  plannerAgentId: string;
  plannerProvider: string;
  updatedAt: number;
  error?: string;
  rosterCount: number;
  warnings?: string[];
  draft?: WorkPlanDraft | null;
}

export interface WorkSubtaskSpec {
  title: string;
  brief: string;
  assignee_id?: string;
  target_subdir?: string;
  spawn_spec?: DynamicSpawnSpec | null;
}

export interface WritePermissionRequestMeta {
  title: string;
  brief: string;
  applicant_agent_id: string;
  applicant_name: string;
  role: string;
  next_role: string;
  target_cwd: string;
  driver_id: string;
  effect_level?: EffectLevel;
  doc_ids?: number[];
  subtasks?: WorkSubtaskSpec[];
  target_subdir?: string;
}

export interface QuickLaunchWorkOrderInput {
  room_id: string;
  source_msg_id?: number | null;
  title?: string;
  brief?: string;
  suggested_roles?: string[];
  policy_override?: ApprovalPolicy | null;
  effect_level?: EffectLevel | null;
  applicant_agent_id?: string;
  next_role?: string;
  doc_ids?: number[];
  subtasks?: WorkSubtaskSpec[];
  target_subdir?: string;
}

export interface DeliverWorkOrderInput {
  mode?: string;
  commit_message?: string;
  apply_deletes?: boolean;
  cleanup_sandboxes?: boolean;
  target_subdir?: string;
}

export interface ReworkWorkOrderInput {
  feedback: string;
  target_unit_ids?: string[];
}

export interface WorkDeliveryResult {
  order: WorkOrder;
  unit_summaries: string[];
}

export interface AskWorkOrderAgentInput {
  order_id: string;
  question_id?: string;
  target_agent_id?: string;
  prompt: string;
  evidence_ref?: string;
}

export interface AskWorkOrderAgentResult {
  order: WorkOrder;
  replyAgentId: string;
  replyAgentName: string;
  replyContent: string;
}

export interface LiveWorkUnitProgress {
  order_id: string;
  unit_id: string;
  status: string;
  activity: string;
  stream_text: string;
  thinking_text?: string;
  step_update?: ExecutionStep | null;
}

export interface LiveWorkActivityEntry {
  ts: number;
  status: string;
  text: string;
}

export interface LiveWorkUnitState extends LiveWorkUnitProgress {
  thinking_text: string;
  started_at: number;
  updated_at: number;
  activities: LiveWorkActivityEntry[];
  steps: ExecutionStep[];
}

export type RuntimeInteractionKind = "approval" | "user_input";

export type ApprovalCategory = "command" | "file_change" | "permissions" | "mcp" | "other";

export interface RuntimeInteractionOption {
  label: string;
  description?: string;
}

export interface RuntimeInteractionQuestion {
  id: string;
  header?: string;
  question: string;
  options: RuntimeInteractionOption[];
  allow_other?: boolean;
  is_secret?: boolean;
  required?: boolean;
  multi_select?: boolean;
}

export interface RuntimeInteractionRequest {
  request_id: string;
  provider_id: string;
  agent_id: string;
  agent_name: string;
  room_id: string;
  order_id: string;
  unit_id: string;
  kind: RuntimeInteractionKind;
  category: ApprovalCategory;
  title: string;
  summary: string;
  command: string;
  file_paths: string[];
  diff_preview: string;
  allow_session_option: boolean;
  questions: RuntimeInteractionQuestion[];
  created_at_ms: number;
}

export type ApprovalDecision = "allow_once" | "allow_session" | "deny";

export interface RuntimeInteractionResponse {
  decision: ApprovalDecision;
  answers?: Record<string, string[]>;
  note?: string;
}
