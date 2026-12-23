use serde_json::{json, Map, Value};

use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::infra::sqlite::{project_doc_repo::ProjectDocRepo, topic_repo::TopicRepo, Database};
use crate::shared::text::take_chars;

const MAX_READ_DOCS_PER_CALL: usize = 5;
const MAX_FETCH_TOPICS_PER_CALL: usize = 5;
const MAX_DOC_CONTENT_CHARS: usize = 16_000;
const MAX_TOPIC_MSG_CHARS: usize = 2_400;

/// Upper-layer Knowledge, Project Space Docs, and Room Topic tools.
/// All reads are strictly isolated to `scope.root_workspace_id` or `scope.room_id`,
/// and `propose_learning` strictly produces user-confirmed suggestion chips (never silent writes).
pub struct KnowledgeToolGroup {
    db: Database,
}

impl KnowledgeToolGroup {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn handle_propose_learning(
        &self,
        args: &Map<String, Value>,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let title = take_chars(
            args.get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim(),
            80,
        );
        let content = take_chars(
            args.get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim(),
            500,
        );
        if title.is_empty() || content.is_empty() {
            return Err("Both `title` and `content` must be non-empty.".to_string());
        }
        effects.push_learning(title.clone(), content);
        Ok(format!(
            "Proposed learning `{title}` for user confirmation. A suggestion card will be attached to your reply (not auto-saved until the user approves)."
        ))
    }

    fn handle_list_project_docs(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        if scope.root_workspace_id.trim().is_empty() {
            return Err("This chat is not bound to a Project Space.".to_string());
        }
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 50))
            .unwrap_or(24);
        let repo = ProjectDocRepo::new(self.db.clone());
        let docs = repo
            .list_by_root(&scope.root_workspace_id, limit)
            .map_err(|e| format!("Failed to list project documents: {}", e.detail))?;
        let rows: Vec<Value> = docs
            .into_iter()
            .filter(|d| !d.is_folder())
            .map(|d| {
                json!({
                    "id": d.id,
                    "title": d.title,
                    "category": d.category,
                    "version": d.version,
                    "summary": d.summary,
                    "source_room_name": d.source_room_name,
                })
            })
            .collect();
        Ok(serde_json::to_string_pretty(&json!({ "docs": rows })).unwrap_or_else(|_| "[]".into()))
    }

    fn handle_read_project_doc(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if scope.root_workspace_id.trim().is_empty() {
            return Err("This chat is not bound to a Project Space.".to_string());
        }
        let doc_ids = extract_positive_ids(args, "doc_ids", "doc_id", MAX_READ_DOCS_PER_CALL);
        if doc_ids.is_empty() {
            return Err("Provide `doc_ids` (array of positive integer document IDs).".to_string());
        }
        let repo = ProjectDocRepo::new(self.db.clone());
        let mut sections = Vec::new();
        for did in doc_ids {
            match repo.get_in_root(&scope.root_workspace_id, did) {
                Ok(Some(doc)) if !doc.is_folder() => {
                    effects.push_fetched_doc(doc.id, doc.title.clone(), doc.version);
                    let body = take_chars(doc.content.trim(), MAX_DOC_CONTENT_CHARS);
                    sections.push(format!(
                        "=== Project Doc #{} (v{} · {}) : {} ===\n{}",
                        doc.id, doc.version, doc.category, doc.title, body
                    ));
                }
                _ => {
                    sections.push(format!(
                        "=== Project Doc #{did} ===\n(Not found in the current Project Space)"
                    ));
                }
            }
        }
        Ok(sections.join("\n\n"))
    }

    fn handle_fetch_room_topic(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let topic_ids =
            extract_positive_ids(args, "topic_ids", "topic_id", MAX_FETCH_TOPICS_PER_CALL);
        if topic_ids.is_empty() {
            return Err("Provide `topic_ids` (array of positive integer topic IDs).".to_string());
        }
        let repo = TopicRepo::new(self.db.clone());
        let mut blocks = Vec::new();
        for tid in topic_ids {
            match repo.get_topic_messages(&scope.room_id, tid) {
                Ok(msgs) if !msgs.is_empty() => {
                    effects.push_fetched_topic(tid);
                    let lines: Vec<String> = msgs
                        .iter()
                        .filter(|m| m.sender_type != "system")
                        .map(|m| {
                            let speaker = if m.sender_type == "user" {
                                m.sender_name.clone()
                            } else {
                                format!("@{}", m.sender_name)
                            };
                            format!("{speaker}: {}", take_chars(m.content.trim(), MAX_TOPIC_MSG_CHARS))
                        })
                        .collect();
                    blocks.push(format!("=== Room Topic #{tid} ===\n{}", lines.join("\n\n")));
                }
                _ => {
                    blocks.push(format!(
                        "=== Room Topic #{tid} ===\n(Not found in the current room)"
                    ));
                }
            }
        }
        Ok(blocks.join("\n\n"))
    }
}

impl PlatformToolGroup for KnowledgeToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        let mut tools = Vec::new();
        if scope.allow_learnings {
            tools.push(McpToolSpec {
                name: "propose_learning",
                description: "Propose a reusable cross-project lesson or best practice for the user to approve and save into One's Knowledge Vault. Never auto-saves without user confirmation.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "description": "Short memorable title for the lesson (<= 80 chars)."
                        },
                        "content": {
                            "type": "string",
                            "description": "Concise actionable takeaway or pitfall rule (<= 500 chars)."
                        }
                    },
                    "required": ["title", "content"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        if scope.allow_project_docs && !scope.root_workspace_id.trim().is_empty() {
            tools.push(McpToolSpec {
                name: "list_project_docs",
                description: "List design documents, contracts, and notes stored in the current Project Space.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "limit": {
                            "type": "integer",
                            "description": "Optional max number of documents to return (1-50, default 24)."
                        }
                    }
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
            tools.push(McpToolSpec {
                name: "read_project_doc",
                description: "Read the full markdown content of 1-5 documents from the current Project Space by document ID.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "doc_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "List of Project Space document IDs to read (1-5)."
                        }
                    },
                    "required": ["doc_ids"]
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
        }
        if scope.allow_room_topics {
            tools.push(McpToolSpec {
                name: "fetch_room_topic",
                description: "Fetch the full transcript of 1-5 prior conversation topics strictly inside the current chat room by topic ID.",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "topic_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "List of prior room topic IDs to read (1-5)."
                        }
                    },
                    "required": ["topic_ids"]
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
        }
        tools
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "propose_learning" => Some(self.handle_propose_learning(args, effects)),
            "list_project_docs" => Some(self.handle_list_project_docs(args, scope)),
            "read_project_doc" => Some(self.handle_read_project_doc(args, scope, effects)),
            "fetch_room_topic" => Some(self.handle_fetch_room_topic(args, scope, effects)),
            _ => None,
        }
    }
}

fn extract_positive_ids(
    args: &Map<String, Value>,
    array_key: &str,
    single_key: &str,
    max_items: usize,
) -> Vec<i64> {
    let mut ids = Vec::new();
    if let Some(arr) = args.get(array_key).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.as_i64().filter(|&n| n > 0) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
                if ids.len() >= max_items {
                    break;
                }
            }
        }
    }
    if ids.is_empty() {
        if let Some(id) = args
            .get(single_key)
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
        {
            ids.push(id);
        }
    }
    ids
}
