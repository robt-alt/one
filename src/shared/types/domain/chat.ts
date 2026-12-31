import type { ExecutionStep } from "@/shared/types/domain/work";

export type NavTab =
  | "messages"
  | "contacts"
  | "vault"
  | "projectSpace"
  | "work"
  | "automation"
  | "apps"
  | "settings";
export type VaultSubTab = "memories" | "skills";

export interface Agent {
  id: string;
  name: string;
  title: string;
  personality: string;
  avatar_emoji: string;
  avatar_color: string;
  provider: string;
  model: string;
  reasoning_effort: string;
  role_prompt: string;
  default_cwd: string;
  sandbox_mode: string;
  enabled_skills: string[];
  node_id?: string;
  ephemeral_order_id?: string;
  max_parallel_tasks?: number | null;
  created_at: number;
  updated_at: number;
}

export interface AgentIdentityTemplate {
  id: string;
  category: "productContent" | "engineeringDesign" | string;
  role_key: string;
  avatar_emoji: string;
  avatar_color: string;
  name: string;
  tag: string;
  specialty: string;
  prompt: string;
}

export interface SessionUsage {
  model?: string;
  turns: number;
  calls: number;
  input_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  output_tokens: number;
  reasoning_tokens: number;
  latest_input_tokens: number;
  latest_cache_read_tokens: number;
  latest_cache_write_tokens: number;
  latest_output_tokens: number;
  latest_reasoning_tokens: number;
  context_window?: number | null;
  context_usage_ratio?: number | null;
  cost_usd: number;
  credits: number;
  updated_at: number;
}

export interface TurnUsage {
  provider?: string;
  model?: string;
  calls: number;
  latest_input_tokens: number;
  latest_cache_read_tokens: number;
  latest_cache_write_tokens: number;
  latest_output_tokens: number;
  latest_reasoning_tokens: number;
  input_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  output_tokens: number;
  reasoning_tokens: number;
  context_window?: number | null;
  context_usage_ratio?: number | null;
  duration_ms: number;
  ttft_ms?: number | null;
  cost_usd?: number | null;
  credits?: number | null;
  session?: SessionUsage | null;
}

export interface RoomSession {
  provider_session_id: string;
  fork_from_session_id: string;
  turn_count: number;
  status: string;
  last_error: string;
  session_usage?: SessionUsage | null;
}

export interface RoomMember extends Agent {
  room_nickname: string;
  display_name: string;
  is_role_lead?: boolean;
  last_seen_msg_id: number;
  session: RoomSession;
}

export interface Attachment {
  name: string;
  path: string;
  url: string;
  mime: string;
  size: number;
}

/**
 * Open-ended structured `@` reference attached to a chat message.
 * Mirrors Rust `domain::reference::MessageReference` so new reference kinds
 * (e.g. "mcp", "file", "memory") work end-to-end without editing core code.
 */
export interface MessageReference {
  kind: string;
  id: string;
  label: string;
  subtitle?: string;
  meta?: Record<string, unknown>;
}

export interface Message {
  id: number;
  room_id: string;
  sender_type: "user" | "agent" | "system";
  sender_id: string;
  sender_name: string;
  content: string;
  attachments: Attachment[];
  mentions: string[];
  meta: Record<string, unknown>;
  created_at: number;
}

export type RoomChatMode = "chief" | "group";

export interface Room {
  id: string;
  name: string;
  kind: "group" | "dm" | "self";
  chat_mode?: RoomChatMode;
  cwd: string;
  auto_relay: boolean;
  max_hops: number;
  blackboard: string;
  active_goal?: string;
  active_goal_since_msg_id?: number;
  user_nickname: string;
  avatar_emoji: string;
  avatar_color: string;
  avatar_url: string;
  admin_enabled: boolean;
  admin_agent_id: string;
  admin_agent: Agent | null;
  admin_provider: string;
  admin_model: string;
  admin_effort: string;
  source_kind: string;
  source_session_id: string;
  space_id?: string;
  workspace_id: string;
  pinned: boolean;
  paused: boolean;
  last_read_msg_id: number;
  unread_count: number;
  dissolved_at?: number | null;
  parent_room_id?: string;
  parent_msg_id?: number | null;
  huddle_role_key?: string;
  huddle_lead_agent_id?: string;
  huddle_status?: "active" | "awaiting_human" | "concluded" | "terminated" | string;
  huddle_context_scope?: {
    room_doc_ids?: number[];
    journal_ids?: string[];
    message_ranges?: [number, number][];
  };
  created_at: number;
  updated_at: number;
  members: RoomMember[];
  message_count: number;
  last_message: Message | null;
}

export interface DissolveRoomResult {
  room: Room;
  cleaned_sessions: number;
  cancelled_tasks: number;
}

export interface TopicIndexItem {
  topic_id: number;
  unread: boolean;
  msg_count: number;
  participants: string[];
  status: string;
  summary: string;
  max_msg_id: number;
  created_at: number;
}

export type RoomMemoryTab = "milestones" | "docs" | "journals" | "huddles" | "experiences";

export interface MilestonePrefill {
  title?: string;
  endMsgId?: number;
}

export interface GoalShiftMeta {
  status: "pending" | "switched" | "kept" | string;
  old_goal: string;
  new_goal: string;
  reason?: string;
  trigger_msg_id: number;
  target_agent_id?: string;
  detected_by_name?: string;
  milestone_created?: boolean;
  milestone_seq?: number;
}

export interface HandoffDocRef {
  id: number;
  title: string;
  version: number;
}

export interface HandoffCard {
  to_agent_ids: string[];
  to_names: string[];
  task: string;
  provided: string[];
  room_docs: HandoffDocRef[];
}

export interface RoomMilestone {
  id: string;
  room_id: string;
  seq: number;
  title: string;
  start_msg_id: number;
  end_msg_id: number;
  summary: string;
  deliverables: string[];
  status: string;
  access_count: number;
  created_at: number;
  closed_at: number;
}

export interface CreateMilestoneInput {
  title: string;
  summary?: string;
  end_msg_id?: number;
  reset_member_sessions?: boolean;
}

export interface UpdateMilestoneInput {
  title?: string;
  summary?: string;
  deliverables?: string[];
}

export interface AgentJournal {
  id: string;
  room_id: string;
  agent_id: string;
  agent_name: string;
  role_key: string;
  kind: "stage" | "weekly" | string;
  period_key: string;
  start_msg_id: number;
  end_msg_id: number;
  milestone_id: string;
  milestone_ids?: string[];
  room_doc_ids?: number[];
  milestone_seq: number;
  summary: string;
  responsibilities: string;
  deliverables: string[];
  open_items: string;
  source_stage_ids: string[];
  author_mode: string;
  author_agent_name: string;
  access_count: number;
  created_at: number;
  updated_at: number;
}

export type MemoryScope = "global" | "project" | "agent";
export type MemoryStatus = "pending" | "approved" | "dismissed";
export type MemoryReviewAction = "approve_agent" | "approve_project" | "approve_global" | "dismiss";

export type VaultSelection =
  | { kind: "global" }
  | { kind: "project"; rootWorkspaceId: string }
  | { kind: "skills" };

export interface MemoryEvidenceRef {
  room_id: string;
  room_name: string;
  msg_id: number | null;
  work_order_id: string | null;
  snippet: string;
  recorded_at: number;
}

export interface Memory {
  id: string;
  scope: MemoryScope;
  agent_id: string | null;
  space_id?: string;
  root_workspace_id: string;
  status: MemoryStatus;
  source_kind: "manual" | "critique" | "agent_proposal" | string;
  evidence_count: number;
  evidence_refs: MemoryEvidenceRef[];
  title: string;
  content: string;
  source_room_id: string | null;
  source_msg_id: number | null;
  tags: string[];
  linked_skill_id?: string;
  linked_skill_name?: string;
  enabled: boolean;
  created_at: number;
  updated_at: number;
}

export interface AdoptMemoryToSkillInput {
  mem_id: string;
  review_action?: "approve_agent" | "approve_project" | "approve_global" | null;
  root_workspace_id?: string | null;
  skill_id?: string | null;
  new_skill_name?: string | null;
  new_skill_description?: string | null;
  rule_markdown?: string | null;
  bind_agent?: boolean;
}

export interface AdoptMemoryToSkillResult {
  memory: Memory;
  skill: Skill;
  agent_updated: boolean;
}

export interface Skill {
  id: string;
  name: string;
  description: string;
  instructions: string;
  enabled: boolean;
  revision?: number;
  created_at: number;
  updated_at: number;
}

export interface DraftEvidenceRef {
  report_id: string;
  harness_id: string;
  room_id: string;
  work_order_id?: string | null;
  snippet: string;
  recorded_at: number;
}

export interface SkillEvolutionDraft {
  draft_id: string;
  space_id: string;
  root_workspace_id: string;
  method_fingerprint: string;
  draft_kind: "create_skill" | "upgrade_skill";
  target_skill_id: string;
  base_revision: number;
  proposed_name: string;
  proposed_description: string;
  proposed_rule_markdown: string;
  status: "draft" | "adopted" | "dismissed";
  evidence_count: number;
  evidence_refs: DraftEvidenceRef[];
  source_harnesses: string[];
  source_memory_ids: string[];
  cooldown_until: number;
  adopted_skill_id: string;
  adopted_revision: number;
  operation_key: string;
  created_at: number;
  updated_at: number;
}

export interface SkillDiffLine {
  kind: "context" | "removed" | "added";
  line_before: number | null;
  line_after: number | null;
  text: string;
}

export interface SkillDraftDiffPreview {
  draft: SkillEvolutionDraft;
  target_skill_name: string;
  before_instructions: string;
  after_instructions: string;
  diff_lines: SkillDiffLine[];
  base_revision: number;
  current_revision: number;
  has_version_conflict: boolean;
  affected_agent_ids: string[];
  affected_workflow_ids: string[];
}

export interface AdoptSkillDraftInput {
  draft_id: string;
  request_id?: string | null;
  edited_name?: string | null;
  edited_description?: string | null;
  edited_rule_markdown?: string | null;
  expected_revision?: number | null;
  bind_agent_ids?: string[];
}

export interface AdoptSkillDraftResult {
  draft: SkillEvolutionDraft;
  skill: Skill;
  idempotent_replay: boolean;
  linked_memory_count: number;
  updated_agent_ids: string[];
}

export interface ExplicitSkillSaveInput {
  operation_key?: string | null;
  target_skill_id?: string | null;
  expected_revision?: number | null;
  name: string;
  description?: string;
  rule_markdown: string;
  source_memory_ids?: string[];
}

export interface ExplicitSkillSaveResult {
  skill: Skill;
  created_new: boolean;
  idempotent_replay: boolean;
}

export interface LiveThinkingEntry {
  room_id: string;
  agent_id: string;
  agent_name: string;
  avatar_emoji: string;
  avatar_color: string;
  hop: number;
  parent_msg_id?: number;
  replace_msg_id?: number;
  triggered_by_name: string;
  status_code?: string;
  status_params?: Record<string, unknown>;
  stream_text?: string;
  thinking_text?: string;
  activity?: string;
  started_at?: number;
  steps?: ExecutionStep[];
}

export interface LiveAdminRoutingEntry {
  room_id: string;
  trace_id: number;
  hop: number;
  agent_name: string;
  avatar_emoji: string;
  avatar_color: string;
}
