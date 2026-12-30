use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    #[serde(default)]
    pub space_id: String,
    pub name: String,
    pub cwd: String,
    pub description: String,
    #[serde(default)]
    pub parent_id: String,
    #[serde(default)]
    pub setup_cmd: String,
    #[serde(default)]
    pub verify_cmd: String,
    pub is_default: bool,
    pub sort_order: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateWorkspaceInput {
    pub name: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parent_id: String,
    #[serde(default)]
    pub setup_cmd: String,
    #[serde(default)]
    pub verify_cmd: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateWorkspaceInput {
    pub name: Option<String>,
    pub cwd: Option<String>,
    pub description: Option<String>,
    pub parent_id: Option<String>,
    pub setup_cmd: Option<String>,
    pub verify_cmd: Option<String>,
}
