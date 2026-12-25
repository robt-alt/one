use serde_json::{json, Map, Value};

use crate::domain::journal::{local_iso_week_key, select_tiered_journals_for_recall};
use crate::domain::message::Message;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::unread_minutes::format_message_header;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::infra::sqlite::{
    journal_repo::JournalRepo, message_repo::MessageRepo, milestone_repo::MilestoneRepo,
    project_doc_repo::ProjectDocRepo, room_doc_repo::RoomDocRepo, topic_repo::TopicRepo, Database,
};
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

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

    fn is_huddle_turn(scope: &McpTurnScope) -> bool {
        !scope.parent_room_id.trim().is_empty()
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
            "Proposed learning `{title}` for user review. It will be deduplicated into this project's pending experiences queue (never auto-activated until the user approves)."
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
            .list_published_by_root(&scope.root_workspace_id, limit)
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
            match repo.get_published_in_root(&scope.root_workspace_id, did) {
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
        if Self::is_huddle_turn(scope) {
            return Err("Prior main-group topics are not browsable inside a role huddle.".to_string());
        }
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
                    let body = format_mcp_message_lines(&msgs, MAX_TOPIC_MSG_CHARS);
                    blocks.push(format!("=== Room Topic #{tid} ===\n{body}"));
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

    fn handle_search_room_history(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        if Self::is_huddle_turn(scope) {
            return Err("Unbounded main-group history search is disabled inside a role huddle.".to_string());
        }
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if query.is_empty() {
            return Err("Provide a non-empty `query` string to search this room's history.".to_string());
        }
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 20))
            .unwrap_or(8);
        let repo = MessageRepo::new(self.db.clone());
        let hits = repo
            .search_room_history(&scope.room_id, query, limit)
            .map_err(|e| format!("Failed to search room history: {}", e.detail))?;
        if hits.is_empty() {
            return Ok(format!(
                "No messages matched `{query}` in the current room."
            ));
        }
        let body = format_mcp_message_lines(&hits, 900);
        Ok(format!(
            "=== Room History Search (`{query}`, {} hit(s)) ===\n{body}",
            hits.len()
        ))
    }

    fn handle_fetch_message_range(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        let start_id = args
            .get("start_msg_id")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
            .ok_or_else(|| "Provide positive integer `start_msg_id`.".to_string())?;
        let end_id = args
            .get("end_msg_id")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0)
            .unwrap_or(start_id);
        let (lo, hi) = if start_id <= end_id {
            (start_id, end_id)
        } else {
            (end_id, start_id)
        };
        let repo = MessageRepo::new(self.db.clone());
        if Self::is_huddle_turn(scope) {
            let allowed = scope
                .huddle_allowed_message_ranges
                .iter()
                .any(|&(a, b)| lo >= a && hi <= b);
            if !allowed {
                if scope.huddle_allowed_message_ranges.is_empty() {
                    return Err(
                        "No main-group message ranges were shared into this huddle by the Role Lead."
                            .to_string(),
                    );
                }
                let allowed_desc = scope
                    .huddle_allowed_message_ranges
                    .iter()
                    .map(|(a, b)| format!("#{a}..#{b}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "Requested range #{lo}..#{hi} is outside the main-group message ranges authorized by the Role Lead ({allowed_desc})."
                ));
            }
            let msgs = repo
                .list_range(&scope.parent_room_id, lo, hi, 40)
                .map_err(|e| format!("Failed to fetch authorized main-group message range: {}", e.detail))?;
            if msgs.is_empty() {
                return Ok(format!(
                    "No visible messages found in authorized main-group range #{lo}..#{hi}."
                ));
            }
            let body = format_mcp_message_lines(&msgs, MAX_TOPIC_MSG_CHARS);
            return Ok(format!(
                "=== Authorized Main-Group Messages #{lo}..#{hi} ({} msg(s)) ===\n{body}",
                msgs.len()
            ));
        }

        let msgs = repo
            .list_range(&scope.room_id, lo, hi, 40)
            .map_err(|e| format!("Failed to fetch message range: {}", e.detail))?;
        if msgs.is_empty() {
            return Ok(format!(
                "No visible messages found in range #{lo}..#{hi} for the current room."
            ));
        }
        // ACT-R reinforcement: inspecting verbatim messages inside a closed milestone boosts its recall stability.
        let _ = MilestoneRepo::new(self.db.clone())
            .increment_access_for_range(&scope.room_id, lo, hi);
        let body = format_mcp_message_lines(&msgs, MAX_TOPIC_MSG_CHARS);
        Ok(format!(
            "=== Room Messages #{lo}..#{hi} ({} msg(s)) ===\n{body}",
            msgs.len()
        ))
    }

    fn handle_list_journals(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        let kind = args
            .get("kind")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| matches!(*s, "stage" | "weekly"));
        let agent_filter = args
            .get("agent_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 30))
            .unwrap_or(12);

        let repo = JournalRepo::new(self.db.clone());
        let huddle_turn = Self::is_huddle_turn(scope);
        let mut items = if huddle_turn {
            if scope.huddle_allowed_journal_ids.is_empty() {
                return Err(
                    "No main-group stage reports were shared into this huddle by the Role Lead."
                        .to_string(),
                );
            }
            let mut allowed = Vec::new();
            for jid in &scope.huddle_allowed_journal_ids {
                if let Ok(Some(j)) = repo.get(jid) {
                    if j.room_id == scope.parent_room_id {
                        if let Some(k) = kind {
                            if j.kind != k {
                                continue;
                            }
                        }
                        allowed.push(j);
                    }
                }
            }
            allowed
        } else {
            repo.list_by_room(&scope.room_id, None, kind, 80)
                .map_err(|e| format!("Failed to list journals: {}", e.detail))?
        };
        if let Some(ref name_q) = agent_filter {
            items.retain(|j| {
                j.agent_name.to_ascii_lowercase().contains(name_q)
                    || j.agent_id.to_ascii_lowercase() == *name_q
            });
        }
        // In mixed recall (`kind` omitted), deduplicate hierarchically: prefer granular Stage
        // Reports for the current ISO week and distilled Weekly Rollups for completed past weeks.
        if !huddle_turn && kind.is_none() {
            let current_week = local_iso_week_key(now_epoch());
            items = select_tiered_journals_for_recall(&items, &current_week, limit);
        } else {
            items.truncate(limit);
        }
        let rows: Vec<Value> = items
            .into_iter()
            .map(|j| {
                let visible_doc_ids: Vec<i64> = if huddle_turn {
                    j.room_doc_ids
                        .into_iter()
                        .filter(|id| scope.huddle_allowed_room_doc_ids.contains(id))
                        .collect()
                } else {
                    j.room_doc_ids
                };
                json!({
                    "id": j.id,
                    "kind": j.kind,
                    "agent_name": j.agent_name,
                    "period_key": j.period_key,
                    "milestone_seq": j.milestone_seq,
                    "range": format!("#{}..#{}", j.start_msg_id, j.end_msg_id),
                    "summary": take_chars(&j.summary, 180),
                    "deliverables": j.deliverables,
                    "room_doc_ids": visible_doc_ids,
                })
            })
            .collect();
        Ok(serde_json::to_string_pretty(&json!({ "journals": rows }))
            .unwrap_or_else(|_| "[]".into()))
    }

    fn handle_read_journal(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        let jid = args
            .get("journal_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Provide non-empty `journal_id`.".to_string())?;
        let huddle_turn = Self::is_huddle_turn(scope);
        if huddle_turn && !scope.huddle_allowed_journal_ids.iter().any(|x| x == jid) {
            return Err(format!(
                "Journal `{jid}` is outside the read-only scope shared by the Role Lead for this huddle."
            ));
        }
        let repo = JournalRepo::new(self.db.clone());
        let Some(j) = repo
            .get(jid)
            .map_err(|e| format!("Failed to read journal: {}", e.detail))?
        else {
            return Err(format!("Journal `{jid}` not found in the current room."));
        };
        let expected_room_id = if huddle_turn {
            scope.parent_room_id.as_str()
        } else {
            scope.room_id.as_str()
        };
        if j.room_id != expected_room_id {
            return Err(format!("Journal `{jid}` not found in the current room."));
        }
        let _ = repo.increment_access_count(&j.id);
        let mut out = format!(
            "=== {} `{}` | @{} | {} | M{} | #{}..#{} ===\nSummary:\n{}",
            if j.kind == "weekly" { "Weekly Rollup" } else { "Stage Report" },
            j.id,
            j.agent_name,
            j.period_key,
            j.milestone_seq,
            j.start_msg_id,
            j.end_msg_id,
            j.summary
        );
        if !j.responsibilities.trim().is_empty() {
            out.push_str(&format!("\n\nResponsibilities:\n{}", j.responsibilities));
        }
        if !j.deliverables.is_empty() {
            out.push_str(&format!("\n\nDeliverables:\n- {}", j.deliverables.join("\n- ")));
        }
        if !j.open_items.trim().is_empty() {
            out.push_str(&format!("\n\nOpen Items:\n{}", j.open_items));
        }
        if !j.room_doc_ids.is_empty() {
            let rdoc_repo = RoomDocRepo::new(self.db.clone());
            let doc_lines: Vec<String> = j
                .room_doc_ids
                .iter()
                .filter(|did| !huddle_turn || scope.huddle_allowed_room_doc_ids.contains(did))
                .map(|&did| match rdoc_repo.get_in_room(expected_room_id, did) {
                    Ok(Some(d)) => format!(
                        "- Room Doc #{} \"{}\" (v{})",
                        d.id, d.title, d.version
                    ),
                    _ => format!("- Room Doc #{did}"),
                })
                .collect();
            if !doc_lines.is_empty() {
                out.push_str(&format!("\n\nLinked Room Docs:\n{}", doc_lines.join("\n")));
            }
        }
        if !j.source_stage_ids.is_empty() && !huddle_turn {
            out.push_str(&format!(
                "\n\nSource Stage Report IDs: {}",
                j.source_stage_ids.join(", ")
            ));
        }
        Ok(out)
    }
}

impl PlatformToolGroup for KnowledgeToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        let mut tools = Vec::new();
        if scope.allow_learnings {
            tools.push(McpToolSpec {
                name: "propose_learning",
                description: "Record a distilled project or general experience into One's Pending Experiences queue for the user to approve. ONLY call this tool when the user explicitly asks to capture/save lessons or experiences (never call unsolicited during normal discussion); when asked, call it once per distinct lesson (1-3 concise items) and briefly summarize them in chat.",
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
        let huddle_turn = Self::is_huddle_turn(scope);
        if scope.allow_room_topics && !huddle_turn {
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
            tools.push(McpToolSpec {
                name: "search_room_history",
                description: "Search this chat room's full historical messages by keywords or identifiers using SQLite FTS5 BM25 (strictly isolated to the current room).",
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "query": {
                            "type": "string",
                            "description": "Keywords, feature names, error codes, or filenames to search for."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Optional max matches to return (1-20, default 8)."
                        }
                    },
                    "required": ["query"]
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
        }
        if (scope.allow_room_topics && !huddle_turn)
            || (huddle_turn && !scope.huddle_allowed_message_ranges.is_empty())
        {
            tools.push(McpToolSpec {
                name: "fetch_message_range",
                description: if huddle_turn {
                    "Fetch verbatim messages strictly within the main-group message ID ranges explicitly authorized read-only by the Role Lead for this huddle."
                } else {
                    "Fetch verbatim messages in an inclusive ID range [start_msg_id..end_msg_id] strictly inside the current room (e.g. to inspect full text behind a meeting minute or report anchor)."
                },
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "start_msg_id": {
                            "type": "integer",
                            "description": "Inclusive starting message ID (positive integer)."
                        },
                        "end_msg_id": {
                            "type": "integer",
                            "description": "Optional inclusive ending message ID (defaults to start_msg_id; capped at 40 messages)."
                        }
                    },
                    "required": ["start_msg_id"]
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
        }
        if (scope.allow_room_topics && !huddle_turn)
            || (huddle_turn && !scope.huddle_allowed_journal_ids.is_empty())
        {
            tools.push(McpToolSpec {
                name: "list_journals",
                description: if huddle_turn {
                    "List the main-group Stage Reports or Weekly Rollups explicitly shared read-only by the Role Lead for this huddle."
                } else {
                    "List personal Stage Reports and Weekly Rollups strictly inside the current chat room (with message ID anchors for traceback)."
                },
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "kind": {
                            "type": "string",
                            "enum": ["stage", "weekly"],
                            "description": "Optional filter: 'stage' for Stage Reports or 'weekly' for Weekly Rollups."
                        },
                        "agent_name": {
                            "type": "string",
                            "description": "Optional member display name filter."
                        },
                        "limit": {
                            "type": "integer",
                            "description": "Optional max entries to return (1-30, default 12)."
                        }
                    }
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
            tools.push(McpToolSpec {
                name: "read_journal",
                description: if huddle_turn {
                    "Read full details of a main-group Stage Report or Weekly Rollup explicitly authorized read-only by the Role Lead for this huddle."
                } else {
                    "Read full details of a Stage Report or Weekly Rollup strictly inside the current room by journal_id (including source stage IDs and #start..#end anchors)."
                },
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "journal_id": {
                            "type": "string",
                            "description": "Journal ID returned by list_journals or handover prompt (e.g. 'jrn_...')."
                        }
                    },
                    "required": ["journal_id"]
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
            "search_room_history" => Some(self.handle_search_room_history(args, scope)),
            "fetch_message_range" => Some(self.handle_fetch_message_range(args, scope)),
            "list_journals" => Some(self.handle_list_journals(args, scope)),
            "read_journal" => Some(self.handle_read_journal(args, scope)),
            _ => None,
        }
    }
}

fn format_mcp_message_lines(msgs: &[Message], max_chars: usize) -> String {
    msgs.iter()
        .filter(|m| m.sender_type != "system")
        .map(|m| {
            let head = format_message_header(m, true, PromptLocale::EnUs);
            format!("{head}: {}", take_chars(m.content.trim(), max_chars))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

    #[test]
    fn mcp_search_room_history_and_fetch_message_range_are_room_isolated() {
        let dir = std::env::temp_dir().join(format!("one-mcp-hist-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let room_repo = RoomRepo::new(db.clone());
        let msg_repo = MessageRepo::new(db.clone());

        let r1 = room_repo
            .create(&NewRoomRecord {
                name: "Room 1".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();
        let r2 = room_repo
            .create(&NewRoomRecord {
                name: "Room 2".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();

        let m1 = msg_repo
            .add(&r1.id, "user", "user", "老大", "确认采用 FSRS 遗忘衰减模型", &[], &[], &Map::new(), None)
            .unwrap();
        let m2 = msg_repo
            .add(&r1.id, "agent", "arch", "架构师", "收到，配合 RRF 融合和 MMR 去重", &[], &[], &Map::new(), None)
            .unwrap();
        let m_other = msg_repo
            .add(&r2.id, "user", "user", "老大", "绝密：FSRS 跨群隔离校验", &[], &[], &Map::new(), None)
            .unwrap();

        let group = KnowledgeToolGroup::new(db.clone());
        let scope = McpTurnScope {
            room_id: r1.id.clone(),
            allow_room_topics: true,
            ..Default::default()
        };
        let mut effects = McpTurnEffects::default();

        // 1. Search hits only Room 1, never leaks Room 2
        let mut search_args = Map::new();
        search_args.insert("query".to_string(), json!("FSRS"));
        let search_out = group
            .call_tool("search_room_history", &search_args, &scope, &mut effects)
            .expect("tool exists")
            .expect("search succeeds");
        assert!(search_out.contains(&format!("#{}", m1.id)));
        assert!(!search_out.contains("绝密"));

        // 2. Range fetch returns Room 1 messages cleanly and blocks Room 2 IDs
        let mut range_args = Map::new();
        range_args.insert("start_msg_id".to_string(), json!(m1.id));
        range_args.insert("end_msg_id".to_string(), json!(m_other.id));
        let range_out = group
            .call_tool("fetch_message_range", &range_args, &scope, &mut effects)
            .expect("tool exists")
            .expect("range succeeds");
        assert!(range_out.contains(&format!("#{}", m1.id)));
        assert!(range_out.contains(&format!("#{}", m2.id)));
        assert!(!range_out.contains("绝密"));

        // 3. list_journals & read_journal are strictly isolated to scope.room_id and bump access_count
        let jrn_repo = JournalRepo::new(db.clone());
        let j1 = jrn_repo
            .create(&crate::infra::sqlite::journal_repo::NewJournalRecord {
                room_id: r1.id.clone(),
                agent_id: "arch".to_string(),
                agent_name: "架构师".to_string(),
                role_key: "planning".to_string(),
                kind: "stage".to_string(),
                period_key: "2026-12-23".to_string(),
                start_msg_id: m1.id,
                end_msg_id: m2.id,
                milestone_id: String::new(),
                milestone_ids: vec![],
                room_doc_ids: vec![],
                milestone_seq: 1,
                summary: "敲定 FSRS 与 RRF 方案".to_string(),
                responsibilities: "架构设计".to_string(),
                deliverables: vec!["Doc #1".to_string()],
                open_items: String::new(),
                source_stage_ids: vec![],
                author_mode: "self_fork".to_string(),
                author_agent_name: "架构师".to_string(),
            })
            .unwrap();
        let j_other = jrn_repo
            .create(&crate::infra::sqlite::journal_repo::NewJournalRecord {
                room_id: r2.id.clone(),
                agent_id: "arch".to_string(),
                agent_name: "架构师".to_string(),
                role_key: "planning".to_string(),
                kind: "stage".to_string(),
                period_key: "2026-12-23".to_string(),
                start_msg_id: m_other.id,
                end_msg_id: m_other.id,
                milestone_id: String::new(),
                milestone_ids: vec![],
                room_doc_ids: vec![],
                milestone_seq: 0,
                summary: "绝密跨群阶段报告".to_string(),
                responsibilities: String::new(),
                deliverables: vec![],
                open_items: String::new(),
                source_stage_ids: vec![],
                author_mode: "self_fork".to_string(),
                author_agent_name: "架构师".to_string(),
            })
            .unwrap();

        let list_out = group
            .call_tool("list_journals", &Map::new(), &scope, &mut effects)
            .expect("tool exists")
            .expect("list succeeds");
        assert!(list_out.contains(&j1.id));
        assert!(!list_out.contains(&j_other.id));

        let mut read_args = Map::new();
        read_args.insert("journal_id".to_string(), json!(j1.id));
        let read_out = group
            .call_tool("read_journal", &read_args, &scope, &mut effects)
            .expect("tool exists")
            .expect("read succeeds");
        assert!(read_out.contains("敲定 FSRS 与 RRF 方案"));
        assert_eq!(jrn_repo.get(&j1.id).unwrap().unwrap().access_count, 1);

        let mut read_other = Map::new();
        read_other.insert("journal_id".to_string(), json!(j_other.id));
        assert!(group
            .call_tool("read_journal", &read_other, &scope, &mut effects)
            .expect("tool exists")
            .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
