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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitWorkflowConfirmInput {
    pub draft_title: String,
    pub draft_body: String,
    #[serde(default)]
    pub actions: Vec<WorkflowRunConfirmAction>,
}
