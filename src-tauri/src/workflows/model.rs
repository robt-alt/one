use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowBranchRoute {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub condition_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowParallelBranch {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowConfirmAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub default_checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowHarnessConfig {
    /// `"inherit"` (follow global `workflow_execution_defaults`) | `"fixed"` (pin explicit harness)
    #[serde(default = "default_inherit_mode")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

fn default_inherit_mode() -> String {
    "inherit".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowInvocationRestriction {
    pub allowed_parent_workflow_id: String,
    pub allowed_parent_node_id: String,
    #[serde(default)]
    pub require_preceding_human_confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentInvocationContext {
    pub parent_run_id: String,
    pub parent_source_kind: String,
    pub parent_source_id: String,
    pub parent_node_id: String,
    #[serde(default)]
    pub call_chain: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStep {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attached_skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<WorkflowBranchRoute>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_branches: Option<Vec<WorkflowParallelBranch>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_actions: Option<Vec<WorkflowConfirmAction>>,
    /// Sub-workflow instance ID when `kind == "workflow"` (`T-P2-03`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_workflow_id: Option<String>,
    /// Delegated agent ID when `kind == "task"` (`T-P2-03`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_agent_id: Option<String>,
    /// Target project ID when `kind == "task"` (`T-P2-03`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_project_id: Option<String>,
    /// D14 / A35 delegation creation mode: `"auto"` (default) | `"ask_at_runtime"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate_creation_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinition {
    pub id: String,
    pub space_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<String>,
    #[serde(default = "default_version")]
    pub version: i64,
    #[serde(default)]
    pub schedule_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_summary: Option<String>,
    #[serde(default = "default_true")]
    pub chat_callable: bool,
    #[serde(default = "default_harness_policy")]
    pub harness_policy: String,
    /// Structured execution harness override (`D36`); falls back to `harness_policy` / global defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_config: Option<WorkflowHarnessConfig>,
    /// D83 interruption recovery policy: `"inherit"` (default) | `"smart_auto"` | `"manual"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_policy: Option<String>,
    /// A41 restricted sub-workflow binding: when set, ONLY the bound parent workflow + node
    /// (with required preceding confirmation intact) may start this workflow!
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_restriction: Option<WorkflowInvocationRestriction>,
    /// A101 / A275 per-workflow plugin account bindings (`plugin_id -> account_profile_id`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub account_bindings: BTreeMap<String, String>,
    /// Optional source template/workflow ID when cloned (`A100` / `A275`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_template_id: Option<String>,
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_tone: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_icon() -> String {
    "flow".to_string()
}

fn default_version() -> i64 {
    1
}

fn default_true() -> bool {
    true
}

fn default_harness_policy() -> String {
    "follow_global".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunStepProgress {
    pub step_id: String,
    pub title: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_route_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunWaitView {
    pub wait_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<i64>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_set_id: Option<String>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_payload: Option<WorkflowRunConfirmPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunConfirmAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub hint: String,
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunConfirmPayload {
    pub eyebrow: String,
    pub source_note: String,
    pub draft_title: String,
    pub draft_body: String,
    pub actions: Vec<WorkflowRunConfirmAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRun {
    pub id: String,
    pub run_number: i64,
    pub space_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub status: String,
    #[serde(default)]
    pub definition_version: i64,
    #[serde(default)]
    pub plan_version: i64,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub snapshot_revision: i64,
    #[serde(default)]
    pub pause_sources: Vec<String>,
    #[serde(default)]
    pub waits: Vec<WorkflowRunWaitView>,
    pub trigger_label: String,
    pub harness_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_partial_test: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_range_label: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_at_step_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_branch_note: Option<String>,
    pub steps: Vec<WorkflowRunStepProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_payload: Option<WorkflowRunConfirmPayload>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialRunSelection {
    #[serde(default)]
    pub start_step_id: Option<String>,
    #[serde(default)]
    pub end_step_id: Option<String>,
    #[serde(default)]
    pub replacement_file_name: String,
    #[serde(default)]
    pub replacement_file_size: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartWorkflowRunInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub workflow_id: String,
    #[serde(default)]
    pub trigger_label: Option<String>,
    #[serde(default)]
    pub partial: Option<PartialRunSelection>,
    #[serde(default)]
    pub initial_input: Option<String>,
    /// Optional caller idempotency key (`A147`): duplicate submissions return the exact same `runId`.
    #[serde(default)]
    pub request_id: Option<String>,
    /// Optional delivered artifact ID to reuse as input (`D53` / `A156`).
    #[serde(default)]
    pub reuse_artifact_id: Option<String>,
    /// Optional parent invocation metadata when launched as a nested sub-workflow (`A41`, `A258`).
    #[serde(default)]
    pub parent_context: Option<ParentInvocationContext>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitWorkflowConfirmInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_set_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
    /// `"approve"` (default) | `"reject"` | `"rework"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    /// Specific upstream node IDs to reopen when rejecting/reworking (`D34` / `A71` / `A74`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework_target_node_ids: Option<Vec<String>>,
    pub draft_title: String,
    pub draft_body: String,
    #[serde(default)]
    pub actions: Vec<WorkflowRunConfirmAction>,
}

/// Persisted artifact metadata & lease count for D52 lifecycle management (`A142`–`A143`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowArtifactRecord {
    pub artifact_id: String,
    pub space_id: String,
    pub run_id: String,
    pub node_id: String,
    pub generation: i64,
    /// `"final_deliverable"` | `"intermediate"` | `"shared_temp"` | `"execution_record"`
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_path: Option<String>,
    /// `"active"` | `"promoted_final"` | `"purged"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<f64>,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purged_at: Option<f64>,
    #[serde(default)]
    pub active_ref_count: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewWorkflowPlanInput {
    #[serde(default)]
    pub space_id: Option<String>,
    pub workflow_id: String,
    #[serde(default)]
    pub partial: Option<PartialRunSelection>,
    #[serde(default)]
    pub initial_input: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewConditionRoute {
    pub route_id: String,
    pub label: String,
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewPlanNode {
    pub node_id: String,
    pub title: String,
    pub kind: String,
    pub in_scope: bool,
    #[serde(default)]
    pub prerequisites: Vec<String>,
    #[serde(default)]
    pub input_sources: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub route_guards: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<PreviewConditionRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPlanPreview {
    pub workflow_id: String,
    pub workflow_name: String,
    pub definition_version: i64,
    pub format_version: u32,
    pub node_count: usize,
    pub condition_node_count: usize,
    pub in_scope_node_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_range_label: Option<String>,
    pub required_output_keys: Vec<String>,
    pub nodes: Vec<PreviewPlanNode>,
}
