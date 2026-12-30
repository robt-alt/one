use serde::{Deserialize, Serialize};

use crate::domain::{
    project_doc::{ProjectDoc, ProjectDocProposal},
    room::Room,
    runtime_interaction::RuntimeInteractionRequest,
    vault::Memory,
    work::WorkOrder,
    workspace::Workspace,
};

pub const DEFAULT_SPACE_ID: &str = "space_default";
pub const DEFAULT_SPACE_NAME: &str = "默认工作空间";
pub const DEFAULT_SPACE_COLOR: &str = "#111318";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Space {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default = "default_space_color")]
    pub color: String,
    #[serde(default)]
    pub description: String,
    pub is_default: bool,
    pub sort_order: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

fn default_space_color() -> String {
    DEFAULT_SPACE_COLOR.to_string()
}

/// Lightweight per-space activity & count summary shown in the Space Switcher popover
/// (including live unread/running indicators for background spaces).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpaceSummary {
    pub space_id: String,
    pub project_count: i64,
    pub room_count: i64,
    pub work_order_count: i64,
    pub doc_count: i64,
    pub unread_count: i64,
    pub active_work_count: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateSpaceInput {
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_cwd: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateSpaceInput {
    pub name: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub description: Option<String>,
}

/// Atomic space-scoped data snapshot returned on `switch_space` and `delete_space`.
#[derive(Debug, Clone, Serialize)]
pub struct SpaceSnapshot {
    pub active_space_id: String,
    pub spaces: Vec<Space>,
    pub space_summaries: Vec<SpaceSummary>,
    pub workspaces: Vec<Workspace>,
    pub rooms: Vec<Room>,
    pub project_docs: Vec<ProjectDoc>,
    pub project_doc_proposals: Vec<ProjectDocProposal>,
    pub memories: Vec<Memory>,
    pub work_orders: Vec<WorkOrder>,
    pub pending_interactions: Vec<RuntimeInteractionRequest>,
}
