use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::domain::handoff::HandoffCard;
use crate::domain::work::WritePermissionRequest;

/// Canonical MCP server name mounted into downstream CLI / ACP harnesses.
pub const ONE_MCP_SERVER_NAME: &str = "one";

/// Standard MCP 2025-03-26 `ToolAnnotations` hints emitted in `tools/list`.
/// Lets downstream CLI/ACP harnesses distinguish strictly read-only platform lookups
/// from non-destructive One-internal control-plane actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

impl McpToolAnnotations {
    /// Strictly read-only platform lookup (`list_project_docs`, `read_project_doc`, `fetch_room_topic`).
    pub const READ_ONLY: Self = Self {
        read_only_hint: true,
        destructive_hint: false,
        idempotent_hint: true,
        open_world_hint: false,
    };

    /// Non-destructive One-internal platform action gated server-side by `McpTurnScope`
    /// and One's own permission flow (`launch_work_order`, `rework_work_order`, etc.).
    pub const PLATFORM_ACTION: Self = Self {
        read_only_hint: false,
        destructive_hint: false,
        idempotent_hint: false,
        open_world_hint: false,
    };
}

/// Typed MCP tool definition emitted by `tools/list`.
#[derive(Debug, Clone)]
pub struct McpToolSpec {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub input_schema: Value,
    pub annotations: McpToolAnnotations,
}

impl McpToolSpec {
    pub fn borrowed(
        name: &'static str,
        description: &'static str,
        input_schema: Value,
        annotations: McpToolAnnotations,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            description: Cow::Borrowed(description),
            input_schema,
            annotations,
        }
    }

    pub fn dynamic(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        annotations: McpToolAnnotations,
    ) -> Self {
        Self {
            name: Cow::Owned(name.into()),
            description: Cow::Owned(description.into()),
            input_schema,
            annotations,
        }
    }
    /// Extract a compact 1-line summary from `self.description` so the runtime can auto-generate
    /// a turn-scoped MCP tool manifest straight from registered `PlatformToolGroup` specs without
    /// duplicating tool names or usage rules in static prompt templates.
    pub fn one_line_summary(&self) -> String {
        let trimmed = self.description.trim();
        let first_sentence = trimmed
            .split_once(". ")
            .map(|(head, _)| head)
            .or_else(|| trimmed.split_once('。').map(|(head, _)| head))
            .unwrap_or(trimmed)
            .trim()
            .trim_end_matches('.');
        let max_chars = 260;
        if first_sentence.chars().count() <= max_chars {
            first_sentence.to_string()
        } else {
            let cut: String = first_sentence.chars().take(max_chars.saturating_sub(1)).collect();
            format!("{cut}…")
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": {
                "readOnlyHint": self.annotations.read_only_hint,
                "destructiveHint": self.annotations.destructive_hint,
                "idempotentHint": self.annotations.idempotent_hint,
                "openWorldHint": self.annotations.open_world_hint,
            },
        })
    }
}

/// Server-side capability scope bound to a single agent turn.
/// Controls BOTH which tools appear in `tools/list` AND which tools `tools/call` accepts,
/// enforcing room/agent/project isolation in Rust rather than relying on prompt compliance.
#[derive(Debug, Clone, Default)]
pub struct McpTurnScope {
    pub turn_key: String,
    /// P0 principal & per-turn authorization proof fields (P1-4 / D84 / T-P0-06).
    pub owner_instance: String,
    pub space_id: String,
    pub slot_key: String,
    pub turn_id: String,
    pub fence: i64,
    pub grant_revision: i64,
    pub run_id: String,
    pub node_id: String,
    pub attempt_id: String,
    pub generation: i64,
    pub room_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub root_workspace_id: String,
    /// Work Order ID when the turn executes inside a Workbench Work Unit (`""` in chat rooms).
    pub work_order_id: String,
    pub is_group_chat: bool,
    pub allow_workbench: bool,
    pub allow_profile: bool,
    pub allow_room_nickname: bool,
    pub allow_learnings: bool,
    pub allow_project_docs: bool,
    pub allow_room_docs: bool,
    /// Optional explicit permission gate for mutating schedule rules via MCP (`A51`).
    /// When `Some(false)` (or during read-only doc turns without room/workbench), schedule
    /// creation/mutation tools are hidden from `tools/list` and rejected on direct call.
    pub allow_schedule_mutations: Option<bool>,
    /// True inside an active Role Huddle: enables pass-by-reference huddle-local working docs
    /// (`write_room_doc` strictly scoped to the huddle's own `room_id`, while parent main-group
    /// docs remain strictly read-only and gated by `huddle_allowed_room_doc_ids`).
    pub allow_huddle_working_docs: bool,
    pub allow_handoff: bool,
    pub allow_room_topics: bool,
    pub allow_review_verdict: bool,
    pub review_valid_unit_ids: Vec<String>,
    pub allow_open_huddle: bool,
    pub huddle_peer_names: Vec<String>,
    pub huddle_peer_summary: String,
    pub huddle_cross_role_leads_summary: String,
    pub allow_conclude_huddle: bool,
    /// Parent main group ID when the current turn runs inside a child Role Huddle (`""` otherwise).
    pub parent_room_id: String,
    /// Main-group room document IDs explicitly shared read-only by the Role Lead for this huddle.
    pub huddle_allowed_room_doc_ids: Vec<i64>,
    /// Main-group stage report / journal IDs explicitly shared read-only by the Role Lead for this huddle.
    pub huddle_allowed_journal_ids: Vec<String>,
    /// Inclusive main-group message ID ranges `(start, end)` explicitly shared read-only by the Role Lead.
    pub huddle_allowed_message_ranges: Vec<(i64, i64)>,
    /// Canonicalizable local project directory exposed strictly read-only via `WorkspaceReadToolGroup`
    /// (`list_workspace_files`, `search_workspace_text`). Empty string disables workspace exploration tools.
    pub workspace_read_root: String,
    /// Room document versions already read or authored by this agent in its current live session
    /// (`doc_id -> version`), surfaced in `list_room_docs` so agents avoid re-reading cached docs.
    pub read_room_doc_versions: HashMap<i64, i64>,
    /// Project Space document versions already read by this agent in its current live session
    /// (`doc_id -> version`), enabling `list_project_docs` read status and `read_project_doc` diffs.
    pub read_project_doc_versions: HashMap<i64, i64>,
}

/// User-confirmable memory suggestion proposed via `propose_learning` (never auto-persisted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLearningSuggestion {
    pub title: String,
    pub content: String,
}

/// Structured review verdict submitted by a Workbench Review/QA agent via `submit_review_verdict`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpReviewVerdict {
    pub verdict: String,
    pub summary: String,
    pub target_unit_ids: Vec<String>,
    pub checks_run: Vec<String>,
    /// Optional canonical upstream role responsible for fixing a `blocked_upstream` prerequisite.
    pub blocker_role: String,
}

/// Room-scoped collaborative document created or revised during a turn via `write_room_doc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpWrittenRoomDoc {
    pub id: i64,
    pub title: String,
    pub category: String,
    pub summary: String,
    pub version: i64,
    pub action: String, // "created" | "updated"
}

/// Structured request from a Role Lead to open an internal same-role discussion huddle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpHuddleOpenRequest {
    pub title: String,
    pub brief: String,
    pub member_names: Vec<String>,
    /// Main-group room document IDs explicitly shared read-only with huddle peers.
    pub room_doc_ids: Vec<i64>,
    /// Main-group stage report / weekly rollup journal IDs explicitly shared read-only with huddle peers.
    pub journal_ids: Vec<String>,
    /// Inclusive main-group message ID windows `(start_msg_id, end_msg_id)` explicitly shared read-only.
    pub message_ranges: Vec<(i64, i64)>,
}

/// Structured side-effect ledger recorded during a single turn's MCP tool calls,
/// merged back into message metadata and orchestrator control flow when the turn completes.
#[derive(Debug, Clone, Default)]
pub struct McpTurnEffects {
    pub launched_work_order_id: Option<String>,
    pub write_permission_request: Option<WritePermissionRequest>,
    pub review_verdict: Option<McpReviewVerdict>,
    pub opened_huddle: Option<McpHuddleOpenRequest>,
    pub concluded_huddle: Option<String>,
    pub self_updates: Vec<String>,
    pub profile_changed: bool,
    pub room_nick_changed: bool,
    pub suggested_learnings: Vec<McpLearningSuggestion>,
    pub fetched_docs: Vec<(i64, String, i64)>,
    pub fetched_room_docs: Vec<(i64, String, i64)>,
    pub written_room_docs: Vec<McpWrittenRoomDoc>,
    pub handoff_card: Option<HandoffCard>,
    pub fetched_topics: Vec<i64>,
}

impl McpTurnEffects {
    pub fn push_self_update(&mut self, label: impl Into<String>) {
        let label = label.into();
        if !label.is_empty() && !self.self_updates.contains(&label) {
            self.self_updates.push(label);
        }
    }

    pub fn push_learning(&mut self, title: String, content: String) {
        let exists = self
            .suggested_learnings
            .iter()
            .any(|item| item.title == title && item.content == content);
        if !exists {
            self.suggested_learnings
                .push(McpLearningSuggestion { title, content });
        }
    }

    pub fn push_fetched_doc(&mut self, id: i64, title: String, version: i64) {
        if let Some(existing) = self
            .fetched_docs
            .iter_mut()
            .find(|(existing, _, _)| *existing == id)
        {
            if version >= existing.2 {
                existing.1 = title;
                existing.2 = version;
            }
        } else {
            self.fetched_docs.push((id, title, version));
        }
    }

    pub fn push_fetched_room_doc(&mut self, id: i64, title: String, version: i64) {
        if let Some(existing) = self
            .fetched_room_docs
            .iter_mut()
            .find(|(existing, _, _)| *existing == id)
        {
            if version >= existing.2 {
                existing.1 = title;
                existing.2 = version;
            }
        } else {
            self.fetched_room_docs.push((id, title, version));
        }
    }

    pub fn push_written_room_doc(&mut self, doc: McpWrittenRoomDoc) {
        if let Some(existing) = self
            .written_room_docs
            .iter_mut()
            .find(|item| item.id == doc.id)
        {
            existing.title = doc.title;
            existing.category = doc.category;
            existing.summary = doc.summary;
            existing.version = doc.version;
            // Preserve `"created"` if the doc was first created and then revised in the same turn.
            if existing.action != "created" {
                existing.action = doc.action;
            }
        } else {
            self.written_room_docs.push(doc);
        }
    }

    pub fn push_fetched_topic(&mut self, topic_id: i64) {
        if !self.fetched_topics.contains(&topic_id) {
            self.fetched_topics.push(topic_id);
        }
    }
}

/// Adapter-facing mount descriptor injected into `LocalProviderContext` for one turn.
#[derive(Debug, Clone)]
pub struct PlatformMcpMount {
    pub server_name: String,
    pub url: String,
    pub allowed_tools: Vec<String>,
}

/// Extensible SRP tool module registered on [`super::OnePlatformMcpServer`].
/// Adding a new One platform capability only requires implementing this trait and registering it.
pub trait PlatformToolGroup: Send + Sync {
    /// Return tools permitted for `scope` (emitted verbatim in `tools/list` and enforced on call).
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec>;

    /// Handle `tool_name` if owned by this group; return `None` to pass to the next group.
    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>>;
}
