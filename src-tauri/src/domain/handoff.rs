use serde::{Deserialize, Serialize};

/// Compact reference to a room-scoped document attached to a Handoff Card.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandoffDocRef {
    pub id: i64,
    pub title: String,
    #[serde(default = "default_doc_version")]
    pub version: i64,
}

fn default_doc_version() -> i64 {
    1
}

/// Lightweight structured task handoff card passed from one agent to the next in group chat.
/// Intentionally minimal: only captures who takes over, what to do next, what was provided,
/// and auto-linked room documents so the receiving agent can combine the card + linked docs
/// + chat context and start working immediately.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct HandoffCard {
    #[serde(default)]
    pub to_agent_ids: Vec<String>,
    #[serde(default)]
    pub to_names: Vec<String>,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub provided: Vec<String>,
    #[serde(default)]
    pub room_docs: Vec<HandoffDocRef>,
}

impl HandoffCard {
    pub fn is_valid(&self) -> bool {
        !self.to_agent_ids.is_empty() && !self.task.trim().is_empty()
    }

    pub fn targets_agent(&self, agent_id: &str) -> bool {
        self.to_agent_ids.iter().any(|id| id == agent_id)
    }
}
