use serde::{Deserialize, Deserializer, Serialize};

pub const DOC_CATEGORIES: &[&str] = &["design", "contract", "decision", "experience", "note"];
pub const DOC_CONTEXT_WEIGHTS: &[&str] = &["core", "on_demand", "excluded"];
pub const DOC_PROPOSAL_STATUSES: &[&str] = &["pending", "accepted", "rejected"];

pub fn normalize_proposal_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "accepted" | "approved" => "accepted",
        "rejected" | "declined" => "rejected",
        _ => "pending",
    }
}

pub fn normalize_doc_context_weight(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "core" | "核心" | "核心上下文" => "core",
        "excluded" | "exclude" | "排除" | "排除检索" => "excluded",
        _ => "on_demand",
    }
}

pub fn normalize_doc_node_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "folder" | "group" | "dir" | "directory" | "目录" | "分组" => "folder",
        _ => "doc",
    }
}

pub fn normalize_doc_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" | "草稿" => "draft",
        _ => "published",
    }
}

pub fn normalize_doc_category(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "design" | "设计" | "设计文档" => "design",
        "contract" | "api" | "契约" | "接口契约" | "接口" => "contract",
        "decision" | "adr" | "决议" | "架构决议" => "decision",
        "experience" | "exp" | "经验" | "项目经验" => "experience",
        "note" | "笔记" | "其他" => "note",
        _ => "design",
    }
}

pub fn doc_category_label_zh(cat: &str) -> &'static str {
    match normalize_doc_category(cat) {
        "design" => "设计文档",
        "contract" => "接口契约",
        "decision" => "架构决议",
        "experience" => "项目经验",
        _ => "其他笔记",
    }
}

pub fn doc_category_label_en(cat: &str) -> &'static str {
    match normalize_doc_category(cat) {
        "design" => "Design",
        "contract" => "Contract",
        "decision" => "Decision",
        "experience" => "Experience",
        _ => "Note",
    }
}

pub(crate) fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Shared knowledge document or directory folder inside a Root Project's Project Space.
/// Supports Yuque-style multi-level nesting (both folders and documents can have child nodes).
/// Visible to all chats/agents under the same root workspace via on-demand `[READ_DOC: #id]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDoc {
    pub id: i64,
    pub root_workspace_id: String,
    pub parent_id: Option<i64>,
    pub node_type: String,
    pub sort_order: i64,
    pub title: String,
    pub category: String,
    pub context_weight: String,
    pub summary: String,
    pub content: String,
    pub source_workspace_id: String,
    pub source_workspace_name: String,
    pub source_room_id: String,
    pub source_room_name: String,
    pub source_msg_id: Option<i64>,
    pub author_name: String,
    pub version: i64,
    pub status: String,
    pub has_draft: bool,
    pub draft_parent_id: Option<i64>,
    pub draft_parent_set: bool,
    pub draft_title: String,
    pub draft_category: String,
    pub draft_summary: String,
    pub draft_content: String,
    pub draft_updated_at: f64,
    pub created_at: f64,
    pub updated_at: f64,
}

impl ProjectDoc {
    pub fn is_folder(&self) -> bool {
        normalize_doc_node_type(&self.node_type) == "folder"
    }

    pub fn is_published(&self) -> bool {
        self.is_folder() || normalize_doc_status(&self.status) == "published"
    }

    pub fn is_draft_only(&self) -> bool {
        !self.is_folder() && normalize_doc_status(&self.status) == "draft"
    }

    pub fn is_core_context(&self) -> bool {
        !self.is_folder()
            && self.is_published()
            && normalize_doc_context_weight(&self.context_weight) == "core"
    }

    pub fn is_excluded_from_agent(&self) -> bool {
        !self.is_folder()
            && normalize_doc_context_weight(&self.context_weight) == "excluded"
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectDocInput {
    /// Any workspace id in the hierarchy; backend automatically resolves its root project id.
    pub workspace_id: String,
    #[serde(default)]
    pub parent_id: Option<i64>,
    #[serde(default)]
    pub node_type: String,
    pub title: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub source_room_id: String,
    #[serde(default)]
    pub source_room_name: String,
    pub source_msg_id: Option<i64>,
    #[serde(default)]
    pub author_name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateProjectDocInput {
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub parent_id: Option<Option<i64>>,
    pub sort_order: Option<i64>,
    pub title: Option<String>,
    pub category: Option<String>,
    pub context_weight: Option<String>,
    pub summary: Option<String>,
    pub content: Option<String>,
    pub source_room_id: Option<String>,
    pub source_room_name: Option<String>,
    pub source_msg_id: Option<i64>,
    pub author_name: Option<String>,
    /// Controls version increment behavior:
    /// - `None` (default): bump version automatically when substantive doc content changes.
    /// - `Some(false)`: persist silently without bumping version (used by inline auto-save).
    /// - `Some(true)`: explicitly bump version once when finalizing an edit session.
    #[serde(default)]
    pub bump_version: Option<bool>,
}

/// Agent-submitted revision proposal against a formal published `ProjectDoc`.
/// Strictly isolated from the document's published content AND from the user's manual
/// `draft_*` shadow columns until a human explicitly accepts it (`vN -> vN+1`) or rejects it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDocProposal {
    pub id: i64,
    pub doc_id: i64,
    pub root_workspace_id: String,
    pub base_version: i64,
    pub author_agent_id: String,
    pub author_name: String,
    pub source_room_id: String,
    pub source_work_order_id: String,
    pub reason: String,
    pub proposed_title: String,
    pub proposed_summary: String,
    pub proposed_content: String,
    pub status: String,
    pub created_at: f64,
    pub resolved_at: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateProjectDocProposalInput {
    pub doc_id: i64,
    pub root_workspace_id: String,
    pub base_version: i64,
    #[serde(default)]
    pub author_agent_id: String,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub source_room_id: String,
    #[serde(default)]
    pub source_work_order_id: String,
    pub reason: String,
    #[serde(default)]
    pub proposed_title: String,
    #[serde(default)]
    pub proposed_summary: String,
    pub proposed_content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcceptProjectDocProposalResult {
    pub doc: ProjectDoc,
    pub proposal: ProjectDocProposal,
}
