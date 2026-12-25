use serde::{Deserialize, Serialize};

use crate::domain::project_doc::{deserialize_double_option, normalize_doc_category};

pub fn normalize_room_doc_relation(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "review" | "audit" | "qa" | "test" | "评审" | "审查" | "复审" | "验收" | "测试" => "review",
        "reference" | "ref" | "based_on" | "参考" | "依据" | "调研" => "reference",
        _ => "derived",
    }
}

pub fn infer_room_doc_relation(raw: &str, title: &str, author_role_key: &str) -> &'static str {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        return normalize_room_doc_relation(trimmed);
    }
    let t_low = title.to_ascii_lowercase();
    if author_role_key == "review"
        || title.contains("评审")
        || title.contains("审查")
        || title.contains("复审")
        || title.contains("验收")
        || title.contains("测试报告")
        || t_low.contains("review")
        || t_low.contains("audit")
    {
        "review"
    } else {
        "derived"
    }
}

/// Room-scoped collaborative document created during group discussions (like an Artifact / spec).
/// Strictly isolated to its `room_id` and invisible to Project Space, other rooms, `@` project
/// doc mentions, and Workbench until the user explicitly promotes it via `promote_to_project_space`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomDoc {
    pub id: i64,
    pub room_id: String,
    pub title: String,
    pub category: String,
    pub summary: String,
    pub content: String,
    pub author_agent_id: String,
    pub author_name: String,
    pub source_msg_id: Option<i64>,
    pub parent_doc_id: Option<i64>,
    pub relation: String,
    pub version: i64,
    pub promoted_project_doc_id: Option<i64>,
    pub promoted_version: i64,
    pub created_at: f64,
    pub updated_at: f64,
}

impl RoomDoc {
    pub fn normalized_category(&self) -> &'static str {
        normalize_doc_category(&self.category)
    }

    pub fn has_unpromoted_updates(&self) -> bool {
        self.promoted_project_doc_id.is_some() && self.version > self.promoted_version
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateRoomDocInput {
    pub title: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub author_agent_id: String,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub source_msg_id: Option<i64>,
    #[serde(default)]
    pub parent_doc_id: Option<i64>,
    #[serde(default)]
    pub relation: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateRoomDocInput {
    pub title: Option<String>,
    pub category: Option<String>,
    pub summary: Option<String>,
    pub content: Option<String>,
    pub author_agent_id: Option<String>,
    pub author_name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub parent_doc_id: Option<Option<i64>>,
    pub relation: Option<String>,
    /// Optional version bump control (default `true` when substantive fields change).
    #[serde(default)]
    pub bump_version: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromoteRoomDocInput {
    /// Target workspace ID (root workspace is resolved automatically by backend).
    #[serde(default)]
    pub workspace_id: String,
    /// Optional target parent folder/doc inside the Project Space (when creating new).
    #[serde(default)]
    pub parent_id: Option<i64>,
    /// Optional existing Project Space doc ID to overwrite/sync instead of creating new.
    #[serde(default)]
    pub target_project_doc_id: Option<i64>,
    /// Optional override for title / category / summary / author on promotion.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub author_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromoteRoomDocResult {
    pub room_doc: RoomDoc,
    pub project_doc: crate::domain::project_doc::ProjectDoc,
}
