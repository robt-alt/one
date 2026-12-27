use serde::{Deserialize, Serialize};

use crate::shared::text::take_chars;

/// Maximum length of a combined task summary when multiple handoffs are merged in a single turn.
pub const MAX_MERGED_HANDOFF_TASK_CHARS: usize = 320;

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

fn format_scoped_task(names: &[String], task: &str) -> String {
    let trimmed = task.trim();
    if trimmed.is_empty() || names.is_empty() {
        return trimmed.to_string();
    }
    if trimmed.starts_with('@') {
        return trimmed.to_string();
    }
    let prefix = names
        .iter()
        .map(|n| format!("@{n}"))
        .collect::<Vec<_>>()
        .join("、");
    format!("{prefix}：{trimmed}")
}

impl HandoffCard {
    pub fn is_valid(&self) -> bool {
        !self.to_agent_ids.is_empty() && !self.task.trim().is_empty()
    }

    pub fn targets_agent(&self, agent_id: &str) -> bool {
        self.to_agent_ids.iter().any(|id| id == agent_id)
    }

    /// Merge another handoff emitted in the same turn into this card without silently dropping
    /// earlier recipients, tasks, provided notes, or linked room documents.
    ///
    /// Fails atomically (leaving `self` untouched) if adding new recipients would exceed
    /// `max_targets`.
    pub fn merge(
        &mut self,
        incoming: HandoffCard,
        max_targets: usize,
        max_provided: usize,
        max_docs: usize,
    ) -> Result<(), String> {
        let mut new_targets: Vec<(String, String)> = Vec::new();
        for (idx, id) in incoming.to_agent_ids.iter().enumerate() {
            if !self.to_agent_ids.contains(id) && !new_targets.iter().any(|(nid, _)| nid == id) {
                let name = incoming
                    .to_names
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| id.clone());
                new_targets.push((id.clone(), name));
            }
        }
        if self.to_agent_ids.len() + new_targets.len() > max_targets {
            let current = self
                .to_names
                .iter()
                .map(|n| format!("@{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            let attempted = incoming
                .to_names
                .iter()
                .map(|n| format!("@{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "Cannot exceed {max_targets} handoff targets in a single turn (already targeting {current}; cannot also add {attempted})."
            ));
        }

        let same_target_set = new_targets.is_empty()
            && incoming.to_agent_ids.len() == self.to_agent_ids.len();
        let incoming_task = incoming.task.trim();
        if !incoming_task.is_empty() {
            if same_target_set {
                self.task = take_chars(incoming_task, MAX_MERGED_HANDOFF_TASK_CHARS);
            } else if !new_targets.is_empty() {
                let existing_part = format_scoped_task(&self.to_names, &self.task);
                let incoming_part = format_scoped_task(&incoming.to_names, incoming_task);
                let combined = if existing_part.is_empty() {
                    incoming_part
                } else if existing_part == incoming_part {
                    existing_part
                } else {
                    format!("{existing_part}；{incoming_part}")
                };
                self.task = take_chars(&combined, MAX_MERGED_HANDOFF_TASK_CHARS);
            } else if !self.task.contains(incoming_task) {
                let incoming_part = format_scoped_task(&incoming.to_names, incoming_task);
                let combined = format!("{}；{incoming_part}", self.task.trim());
                self.task = take_chars(&combined, MAX_MERGED_HANDOFF_TASK_CHARS);
            }
        }

        for (id, name) in new_targets {
            self.to_agent_ids.push(id);
            self.to_names.push(name);
        }

        for item in incoming.provided {
            if self.provided.len() >= max_provided {
                break;
            }
            let trimmed = item.trim();
            if !trimmed.is_empty() && !self.provided.iter().any(|p| p == trimmed) {
                self.provided.push(trimmed.to_string());
            }
        }

        for doc in incoming.room_docs {
            if let Some(existing_doc) = self.room_docs.iter_mut().find(|d| d.id == doc.id) {
                if doc.version >= existing_doc.version {
                    existing_doc.version = doc.version;
                    existing_doc.title = doc.title;
                }
            } else if self.room_docs.len() < max_docs {
                self.room_docs.push(doc);
            }
        }

        Ok(())
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
