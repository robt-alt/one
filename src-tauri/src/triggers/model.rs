use serde::{Deserialize, Serialize};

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
    /// `"workflow"` | `"chief_instruction"` | `"create_task"`
    pub action_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_project_name: Option<String>,
    #[serde(default)]
    pub delivery_note: String,
    /// `"skip_and_notify"` | `"catch_up_once"`
    #[serde(default = "default_miss_policy")]
    pub miss_policy: String,
    /// `"ok"` | `"missed_sleep"` | `"paused"` | `"never"`
    #[serde(default = "default_last_status")]
    pub last_run_status: String,
    #[serde(default)]
    pub last_run_label: String,
    /// `"manual"` | `"chat"`
    #[serde(default = "default_created_by")]
    pub created_by: String,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_day_of_month() -> u32 {
    1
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveScheduleRuleInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub cycle: String,
    #[serde(default)]
    pub weekdays: Vec<u32>,
    #[serde(default = "default_day_of_month")]
    pub day_of_month: u32,
    pub time: String,
    pub action_kind: String,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub instruction_text: Option<String>,
    #[serde(default)]
    pub task_title: Option<String>,
    #[serde(default)]
    pub task_project_name: Option<String>,
    #[serde(default)]
    pub delivery_note: String,
    #[serde(default = "default_miss_policy")]
    pub miss_policy: String,
    #[serde(default)]
    pub created_by: Option<String>,
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerOnceResult {
    pub schedule: ScheduleRule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    pub message: String,
}
