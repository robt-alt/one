use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessSourceMeta {
    pub source: String,
    pub label: String,
    pub provider: String,
    pub supports_native_fork: bool,
    pub clone_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessConversation {
    pub source: String,
    pub label: String,
    pub provider: String,
    pub supports_native_fork: bool,
    pub clone_mode: String,
    pub session_id: String,
    pub title: String,
    pub cwd: String,
    pub project_name: String,
    pub updated_at: f64,
    pub preview: String,
    pub already_imported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessMessage {
    pub role: String,
    pub content: String,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessPreview {
    pub source: String,
    pub label: String,
    pub provider: String,
    pub supports_native_fork: bool,
    pub clone_mode: String,
    pub session_id: String,
    pub title: String,
    pub cwd: String,
    pub project_name: String,
    pub total_messages: usize,
    pub messages: Vec<HarnessMessage>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HarnessImportInput {
    pub source: String,
    pub session_id: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub room_name: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_cwd: String,
}
