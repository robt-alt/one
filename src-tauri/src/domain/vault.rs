use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub scope: String,
    pub agent_id: Option<String>,
    pub title: String,
    pub content: String,
    pub source_room_id: Option<String>,
    pub source_msg_id: Option<i64>,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateMemoryInput {
    pub title: String,
    pub content: String,
    #[serde(default = "default_global_scope")]
    pub scope: String,
    pub agent_id: Option<String>,
    pub source_room_id: Option<String>,
    pub source_msg_id: Option<i64>,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_global_scope() -> String {
    "global".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateMemoryInput {
    pub title: Option<String>,
    pub content: Option<String>,
    pub scope: Option<String>,
    pub agent_id: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateSkillInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateSkillInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub enabled: Option<bool>,
}
