use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Open-ended structured `@` reference attached to a chat message.
///
/// Designed for Open-Closed extensibility: `kind` is an open string key (e.g. `"doc"`,
/// `"doc_folder"`, `"skill"`, and future `"mcp"`, `"file"`, `"memory"`) dispatched to a
/// matching `ReferenceResolver` in `application::references::registry`. Adding a new
/// reference capability requires zero changes to core message storage or prompt builders.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MessageReference {
    pub kind: String,
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub meta: Value,
}

impl MessageReference {
    pub fn normalized(mut self) -> Option<Self> {
        self.kind = self.kind.trim().to_ascii_lowercase();
        self.id = self.id.trim().to_string();
        self.label = self.label.trim().to_string();
        self.subtitle = self.subtitle.trim().to_string();
        if self.kind.is_empty() || self.id.is_empty() {
            return None;
        }
        if self.label.is_empty() {
            self.label = self.id.clone();
        }
        Some(self)
    }
}

/// Authoritative context block resolved from a `MessageReference` for prompt injection.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedReferenceBlock {
    pub kind: String,
    pub id: String,
    pub label: String,
    /// Human-readable category tag shown in the prompt header (e.g. "项目文档", "技能指令").
    pub section_tag: String,
    /// Resolved body injected directly into the agent's turn prompt.
    pub body: String,
}

/// Extract structured `MessageReference` items stored on `message.meta["references"]`.
pub fn extract_message_references(meta: &Map<String, Value>) -> Vec<MessageReference> {
    let Some(raw) = meta.get("references") else {
        return Vec::new();
    };
    serde_json::from_value::<Vec<MessageReference>>(raw.clone())
        .unwrap_or_default()
        .into_iter()
        .filter_map(MessageReference::normalized)
        .collect()
}
