use serde::{Deserialize, Serialize};

use crate::shared::error::AppResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRule {
    pub id: String,
    pub space_id: String,
    pub enabled: bool,
    /// `"daily"` | `"weekdays"` | `"weekly"` | `"monthly"`
    pub cycle: String,
    /// 1 = Mon .. 7 = Sun (used when `cycle == "weekly"`)
    #[serde(default)]
    pub weekdays: Vec<u32>,
    /// 1..=28 (used when `cycle == "monthly"`)
    #[serde(default = "default_day_of_month")]
    pub day_of_month: u32,
    /// `"HH:mm"` 24-hour local time
    pub time: String,
    /// Persisted timezone label (e.g. `"Asia/Shanghai"` or `"local"`; `A49` / `04#schedule`).
    #[serde(default = "default_timezone")]
    pub timezone: String,
    /// Canonical `"workflow"` | `"agent_instruction"` | `"create_task"`
    /// (legacy `"chief_instruction"` is normalized to `"agent_instruction"` on save/load).
    pub action_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    /// Target Agent ID when `action_kind == "agent_instruction"` (`A46`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Cached display name of the target Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// True when a migrated legacy `chief_instruction` or deleted Agent requires user re-selection.
    #[serde(default)]
    pub needs_target_rebind: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    /// Real workspace/project ID in `space_id` when `action_kind == "create_task"` (`A48`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_project_name: Option<String>,
    /// Optional delegated assignee Agent ID when `action_kind == "create_task"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_assignee_id: Option<String>,
    /// Optional dynamic period/input prompt template passed to workflow or task (`A28`, `A44`, `A50`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_input_template: Option<String>,
    #[serde(default)]
    pub delivery_note: String,
    /// `"skip_and_notify"` | `"catch_up_once"`
    #[serde(default = "default_miss_policy")]
    pub miss_policy: String,
    /// `"ok"` | `"missed_sleep"` | `"paused"` | `"never"` | `"failed"`
    #[serde(default = "default_last_status")]
    pub last_run_status: String,
    #[serde(default)]
    pub last_run_label: String,
    /// Count of consolidated missed occurrences from the latest offline window (`A269`).
    #[serde(default)]
    pub missed_count: u32,
    /// `"manual"` | `"chat"`
    #[serde(default = "default_created_by")]
    pub created_by: String,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_day_of_month() -> u32 {
    1
}

pub fn default_timezone() -> String {
    "local".to_string()
}

fn default_miss_policy() -> String {
    "skip_and_notify".to_string()
}

fn default_last_status() -> String {
    "never".to_string()
}

fn default_created_by() -> String {
    "manual".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveScheduleRuleInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    /// When `None` on edit, preserves `existing.enabled` (`04#schedule` — NEVER silently re-enables!).
    /// When `None` on create, defaults to `true`.
    #[serde(default)]
    pub enabled: Option<bool>,
    pub cycle: String,
    #[serde(default)]
    pub weekdays: Vec<u32>,
    #[serde(default = "default_day_of_month")]
    pub day_of_month: u32,
    pub time: String,
    #[serde(default)]
    pub timezone: Option<String>,
    pub action_kind: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub instruction_text: Option<String>,
    #[serde(default)]
    pub task_title: Option<String>,
    #[serde(default)]
    pub task_project_id: Option<String>,
    #[serde(default)]
    pub task_project_name: Option<String>,
    #[serde(default)]
    pub task_assignee_id: Option<String>,
    #[serde(default)]
    pub initial_input_template: Option<String>,
    #[serde(default)]
    pub delivery_note: String,
    #[serde(default = "default_miss_policy")]
    pub miss_policy: String,
    #[serde(default)]
    pub created_by: Option<String>,
    /// Optional caller idempotency key (`A50` / `A53`): duplicate create requests return the same rule!
    #[serde(default)]
    pub request_id: Option<String>,
}

/// Persisted execution history row for a single scheduled trigger slot (`A46`–`A48`, `A269`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleTriggerRecord {
    pub trigger_id: String,
    pub schedule_id: String,
    pub space_id: String,
    pub fire_key: String,
    /// `"firing"` | `"fired"` | `"missed_sleep"` | `"skipped_superseded"` | `"failed"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub fired_at: f64,
}

/// Deduplicated notification emitted for consolidated missed runs or schedule delivery (`A269`, `A275`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleNotificationRecord {
    pub notification_id: String,
    pub space_id: String,
    pub schedule_id: String,
    pub summary_key: String,
    /// `"missed_summary"` | `"fired"` | `"failed"`
    pub kind: String,
    pub missed_count: u32,
    pub missed_fire_keys: Vec<String>,
    pub latest_fire_key: String,
    pub target_destination: String,
    pub message: String,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerOnceResult {
    pub schedule: ScheduleRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_summary: Option<String>,
    pub message: String,
}

/// Request delivered to [`ScheduleDispatchPort::dispatch_agent_instruction`] (`A46`).
#[derive(Debug, Clone)]
pub struct ScheduledAgentInstructionRequest {
    pub space_id: String,
    pub schedule_id: String,
    pub fire_key: String,
    pub agent_id: String,
    pub agent_name: String,
    pub instruction: String,
    pub period_input: String,
    pub delivery_note: String,
}

#[derive(Debug, Clone)]
pub struct ScheduledAgentInstructionOutcome {
    pub turn_id: String,
    pub reply_summary: String,
}

/// Request delivered to [`ScheduleDispatchPort::dispatch_create_task`] (`A48`).
#[derive(Debug, Clone)]
pub struct ScheduledCreateTaskRequest {
    pub space_id: String,
    pub schedule_id: String,
    pub fire_key: String,
    pub idempotency_key: String,
    pub title: String,
    pub brief: String,
    pub project_id: String,
    pub project_name: String,
    pub assignee_agent_id: Option<String>,
    pub period_input: String,
}

#[derive(Debug, Clone)]
pub struct ScheduledCreateTaskOutcome {
    pub order_id: String,
    pub run_id: Option<String>,
}

/// SRP inversion port allowing Core/tests to plug real Agent turn execution & WorkService task
/// creation into `TriggerService` without introducing circular crate dependencies.
pub trait ScheduleDispatchPort: Send + Sync {
    fn dispatch_agent_instruction(
        &self,
        req: ScheduledAgentInstructionRequest,
    ) -> AppResult<ScheduledAgentInstructionOutcome>;

    fn dispatch_create_task(
        &self,
        req: ScheduledCreateTaskRequest,
    ) -> AppResult<ScheduledCreateTaskOutcome>;
}
