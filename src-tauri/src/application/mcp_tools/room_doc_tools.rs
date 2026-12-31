use serde_json::{json, Map, Value};
use std::sync::Arc;

use crate::domain::agent::normalize_role_key;
use crate::domain::doc_diff::{format_versioned_doc_read, DocReadMode, DocRevision};
use crate::domain::doc_outline::{
    count_doc_sections, format_doc_outline_read, format_doc_sections_read,
};
use crate::domain::room_doc::{
    infer_room_doc_relation, normalize_room_doc_relation, CreateRoomDocInput, RoomDoc,
    UpdateRoomDocInput,
};
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, McpWrittenRoomDoc,
    PlatformToolGroup,
};
use crate::infra::sqlite::{room_doc_repo::RoomDocRepo, room_repo::RoomRepo, Database};
use crate::shared::events::{DomainEvent, EventBus};

const MAX_READ_ROOM_DOCS_PER_CALL: usize = 5;
const MAX_ROOM_DOC_CONTENT_CHARS: usize = 16_000;

/// Room-scoped collaborative document tools (`list_room_docs`, `read_room_doc`, `write_room_doc`).
/// All operations are strictly isolated to `scope.room_id` and NEVER write into Project Space;
/// promotion to Project Space is exclusively user-confirmed in the UI.
pub struct RoomDocToolGroup {
    db: Database,
    events: Arc<dyn EventBus>,
}

impl RoomDocToolGroup {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self { db, events }
    }

    fn resolve_author_name(&self, scope: &McpTurnScope) -> String {
        let trimmed = scope.agent_name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        if let Ok(Some(room)) = RoomRepo::new(self.db.clone()).get(&scope.room_id) {
            if let Some(m) = room.members.iter().find(|m| m.agent.id == scope.agent_id) {
                let eff = m.effective_name().trim();
                if !eff.is_empty() {
                    return eff.to_string();
                }
            }
        }
        scope.agent_id.clone()
    }

    fn emit_room_docs_changed(&self, room_id: &str) {
        if let Ok(docs) = RoomDocRepo::new(self.db.clone()).list_by_room(room_id, 100) {
            self.events.emit(DomainEvent::RoomDocsChanged {
                room_id: room_id.to_string(),
                docs,
            });
        }
    }

    fn is_huddle_turn(scope: &McpTurnScope) -> bool {
        !scope.parent_room_id.trim().is_empty()
    }

    fn can_read_room_docs(scope: &McpTurnScope) -> bool {
        scope.allow_room_docs
            || scope.allow_huddle_working_docs
            || (Self::is_huddle_turn(scope) && !scope.huddle_allowed_room_doc_ids.is_empty())
    }

    fn can_write_room_docs(scope: &McpTurnScope) -> bool {
        scope.allow_room_docs || scope.allow_huddle_working_docs
    }

    fn handle_list_room_docs(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &McpTurnEffects,
    ) -> Result<String, String> {
        if !Self::can_read_room_docs(scope) {
            return Err("Room documents are not available in this turn.".to_string());
        }
        if scope.room_id.trim().is_empty() {
            return Err("Room documents are only available inside a chat room.".to_string());
        }
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 50))
            .unwrap_or(24);
        let repo = RoomDocRepo::new(self.db.clone());
        let huddle_turn = Self::is_huddle_turn(scope);
        let mut rows: Vec<Value> = Vec::new();
        if huddle_turn {
            // 1. Huddle-local working drafts (read/write inside this huddle only).
            if scope.allow_huddle_working_docs {
                let local_docs = repo
                    .list_by_room(&scope.room_id, limit)
                    .map_err(|e| format!("Failed to list huddle working documents: {}", e.detail))?;
                for d in local_docs {
                    let read_ver = effective_read_version(d.id, scope, effects);
                    let mut row = json!({
                        "id": d.id,
                        "title": d.title,
                        "category": d.category,
                        "version": d.version,
                        "summary": d.summary,
                        "char_count": d.content.trim().chars().count(),
                        "section_count": count_doc_sections(&d.content),
                        "author_name": d.author_name,
                        "parent_doc_id": d.parent_doc_id,
                        "relation": d.relation,
                        "origin": "huddle",
                        "read_only": false,
                    });
                    attach_read_status(&mut row, d.version, read_ver);
                    rows.push(row);
                }
            }
            // 2. Main-group documents explicitly authorized read-only by the Role Lead.
            for &did in scope.huddle_allowed_room_doc_ids.iter().take(limit) {
                if let Ok(Some(d)) = repo.get_in_room(&scope.parent_room_id, did) {
                    let read_ver = effective_read_version(d.id, scope, effects);
                    let mut row = json!({
                        "id": d.id,
                        "title": d.title,
                        "category": d.category,
                        "version": d.version,
                        "summary": d.summary,
                        "char_count": d.content.trim().chars().count(),
                        "section_count": count_doc_sections(&d.content),
                        "author_name": d.author_name,
                        "parent_doc_id": d.parent_doc_id,
                        "relation": d.relation,
                        "origin": "main_group",
                        "read_only": true,
                    });
                    attach_read_status(&mut row, d.version, read_ver);
                    rows.push(row);
                }
            }
        } else {
            let docs = repo
                .list_by_room(&scope.room_id, limit)
                .map_err(|e| format!("Failed to list room documents: {}", e.detail))?;
            for d in docs {
                let has_unpromoted_updates = d.has_unpromoted_updates();
                let read_ver = effective_read_version(d.id, scope, effects);
                let mut row = json!({
                    "id": d.id,
                    "title": d.title,
                    "category": d.category,
                    "version": d.version,
                    "summary": d.summary,
                    "char_count": d.content.trim().chars().count(),
                    "section_count": count_doc_sections(&d.content),
                    "author_name": d.author_name,
                    "parent_doc_id": d.parent_doc_id,
                    "relation": d.relation,
                    "promoted_project_doc_id": d.promoted_project_doc_id,
                    "has_unpromoted_updates": has_unpromoted_updates,
                    "read_only": false,
                });
                attach_read_status(&mut row, d.version, read_ver);
                rows.push(row);
            }
        }
        Ok(serde_json::to_string_pretty(&json!({ "docs": rows })).unwrap_or_else(|_| "[]".into()))
    }

    fn handle_read_room_doc(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if !Self::can_read_room_docs(scope) {
            return Err("Room documents are not available in this turn.".to_string());
        }
        if scope.room_id.trim().is_empty() {
            return Err("Room documents are only available inside a chat room.".to_string());
        }
        let doc_ids = extract_positive_ids(args, "doc_ids", "doc_id", MAX_READ_ROOM_DOCS_PER_CALL);
        if doc_ids.is_empty() {
            return Err(
                "Provide `doc_ids` (array of positive integer room document IDs).".to_string(),
            );
        }
        let read_mode = DocReadMode::from_str_lossy(args.get("mode").and_then(|v| v.as_str()));
        let explicit_since = args
            .get("since_version")
            .and_then(|v| v.as_i64())
            .filter(|&v| v > 0);
        let requested_sections = extract_section_selectors(args);
        let huddle_turn = Self::is_huddle_turn(scope);
        let repo = RoomDocRepo::new(self.db.clone());
        let mut sections = Vec::new();
        for did in doc_ids {
            if huddle_turn {
                // First check huddle-local working drafts (strictly owned by this huddle).
                if scope.allow_huddle_working_docs {
                    if let Ok(Some(doc)) = repo.get_in_room(&scope.room_id, did) {
                        let latest = room_doc_to_revision(&doc);
                        sections.push(render_room_doc_read_item(
                            "Huddle Working Doc",
                            &latest,
                            &requested_sections,
                            read_mode,
                            explicit_since,
                            scope,
                            effects,
                            |v| repo.get_revision_in_room(&scope.room_id, doc.id, v).ok().flatten(),
                        ));
                        continue;
                    }
                }
                // Otherwise allow ONLY Lead-authorized main-group documents (strictly read-only).
                if !scope.huddle_allowed_room_doc_ids.contains(&did) {
                    sections.push(format!(
                        "=== Room Doc #{did} ===\n(Access denied: outside the read-only document scope shared by the Role Lead for this huddle)"
                    ));
                    continue;
                }
                match repo.get_in_room(&scope.parent_room_id, did) {
                    Ok(Some(doc)) => {
                        let latest = room_doc_to_revision(&doc);
                        sections.push(render_room_doc_read_item(
                            "Main-Group Doc (Read-Only)",
                            &latest,
                            &requested_sections,
                            read_mode,
                            explicit_since,
                            scope,
                            effects,
                            |v| {
                                repo.get_revision_in_room(&scope.parent_room_id, doc.id, v)
                                    .ok()
                                    .flatten()
                            },
                        ));
                    }
                    _ => {
                        sections.push(format!(
                            "=== Room Doc #{did} ===\n(Not found in the main group)"
                        ));
                    }
                }
            } else {
                match repo.get_in_room(&scope.room_id, did) {
                    Ok(Some(doc)) => {
                        let latest = room_doc_to_revision(&doc);
                        sections.push(render_room_doc_read_item(
                            "Room Doc",
                            &latest,
                            &requested_sections,
                            read_mode,
                            explicit_since,
                            scope,
                            effects,
                            |v| repo.get_revision_in_room(&scope.room_id, doc.id, v).ok().flatten(),
                        ));
                    }
                    _ => {
                        sections.push(format!(
                            "=== Room Doc #{did} ===\n(Not found in the current room)"
                        ));
                    }
                }
            }
        }
        Ok(sections.join("\n\n"))
    }

    fn handle_write_room_doc(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        if !Self::can_write_room_docs(scope) {
            return Err("Writing room documents is disabled in this turn (read-only scope).".to_string());
        }
        if scope.room_id.trim().is_empty() {
            return Err("Room documents are only available inside a chat room.".to_string());
        }
        let room_opt = RoomRepo::new(self.db.clone()).get(&scope.room_id).ok().flatten();
        if let Some(ref room) = room_opt {
            if room.is_dissolved() {
                return Err("Cannot write room documents in a dissolved room.".to_string());
            }
        }
        let caller_role_key = room_opt
            .as_ref()
            .and_then(|r| r.members.iter().find(|m| m.agent.id == scope.agent_id))
            .map(|m| normalize_role_key(&m.agent.title))
            .unwrap_or("general");

        let doc_id = args
            .get("doc_id")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0);
        let explicit_parent_doc_id = args
            .get("parent_doc_id")
            .or_else(|| args.get("source_doc_id"))
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0);
        let explicit_relation = args
            .get("relation")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let category = args
            .get("category")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let summary = args
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim);
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");

        if content.is_empty() {
            return Err("`content` must be non-empty Markdown.".to_string());
        }

        let author_name = self.resolve_author_name(scope);
        let repo = RoomDocRepo::new(self.db.clone());

        let (saved, action) = if let Some(did) = doc_id {
            if Self::is_huddle_turn(scope)
                && repo.get_in_room(&scope.room_id, did).ok().flatten().is_none()
            {
                return Err(format!(
                    "Cannot modify main-group or external document #{did} from inside a huddle (main-group docs are read-only). Omit `doc_id` to create a huddle-local working draft."
                ));
            }
            // Preserve existing parent linkage on in-place revisions unless explicitly specified
            // (and ignore invalid/cyclic parent IDs gracefully rather than failing the write).
            let valid_explicit_parent = explicit_parent_doc_id
                .filter(|&pid| pid != did)
                .filter(|&pid| repo.get_in_room(&scope.room_id, pid).ok().flatten().is_some());
            let patch = UpdateRoomDocInput {
                title: (!title.is_empty()).then(|| title.to_string()),
                category: category.map(str::to_string),
                summary: summary.map(str::to_string),
                content: Some(content.to_string()),
                author_agent_id: Some(scope.agent_id.clone()),
                author_name: Some(author_name),
                parent_doc_id: valid_explicit_parent.map(Some),
                relation: explicit_relation.map(|r| normalize_room_doc_relation(r).to_string()),
                bump_version: None,
            };
            let updated = match repo.update(&scope.room_id, did, &patch) {
                Ok(Some(doc)) => doc,
                Ok(None) => {
                    return Err(format!(
                        "Room document #{did} not found in the current room. Omit `doc_id` to create a new room document."
                    ));
                }
                Err(e) if e.code == "room_doc.invalid_parent" => {
                    let mut fallback_patch = patch;
                    fallback_patch.parent_doc_id = None;
                    fallback_patch.relation = None;
                    repo.update(&scope.room_id, did, &fallback_patch)
                        .map_err(|e2| format!("Failed to update room document: {}", e2.detail))?
                        .ok_or_else(|| format!("Room document #{did} not found in the current room."))?
                }
                Err(e) => return Err(format!("Failed to update room document: {}", e.detail)),
            };
            (updated, "updated")
        } else {
            if title.is_empty() {
                return Err("`title` is required when creating a new room document.".to_string());
            }
            // Deterministic single-source lineage fallback: strictly restricted to docs inside
            // `scope.room_id` so reading a main-group doc in a huddle never violates same-room lineage.
            let inferred_parent_doc_id = explicit_parent_doc_id
                .or_else(|| {
                    if effects.fetched_room_docs.len() == 1 {
                        Some(effects.fetched_room_docs[0].0)
                    } else {
                        None
                    }
                })
                .filter(|&pid| repo.get_in_room(&scope.room_id, pid).ok().flatten().is_some());
            let resolved_relation = if inferred_parent_doc_id.is_some() {
                infer_room_doc_relation(
                    explicit_relation.unwrap_or(""),
                    title,
                    caller_role_key,
                )
                .to_string()
            } else {
                String::new()
            };
            let created = repo
                .create(
                    &scope.room_id,
                    &CreateRoomDocInput {
                        title: title.to_string(),
                        category: category.unwrap_or("design").to_string(),
                        summary: summary.unwrap_or("").to_string(),
                        content: content.to_string(),
                        author_agent_id: scope.agent_id.clone(),
                        author_name,
                        source_msg_id: None,
                        parent_doc_id: inferred_parent_doc_id,
                        relation: resolved_relation,
                    },
                )
                .map_err(|e| format!("Failed to create room document: {}", e.detail))?;
            (created, "created")
        };

        effects.push_written_room_doc(McpWrittenRoomDoc {
            id: saved.id,
            title: saved.title.clone(),
            category: saved.category.clone(),
            summary: saved.summary.clone(),
            version: saved.version,
            action: action.to_string(),
        });
        self.emit_room_docs_changed(&scope.room_id);

        tracing::info!(
            "[mcp:write_room_doc] room={} agent={} action={} doc_id={} version={} title=\"{}\"",
            scope.room_id,
            scope.agent_id,
            action,
            saved.id,
            saved.version,
            saved.title
        );

        let verb = if action == "created" {
            "Created"
        } else {
            "Updated"
        };
        let parent_note = saved
            .parent_doc_id
            .map(|pid| format!(" (linked to Room Doc #{pid}, relation={})", saved.relation))
            .unwrap_or_default();
        Ok(format!(
            "{verb} Room Document #{} \"{}\" (v{}, {}){parent_note}. It is attached as an interactive card to this reply (strictly room-scoped, NOT yet promoted to Project Space). Keep your chat reply concise (3-5 lines of key conclusions or changes) instead of repeating the full document text.",
            saved.id, saved.title, saved.version, saved.category
        ))
    }
}

impl PlatformToolGroup for RoomDocToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        let can_read = Self::can_read_room_docs(scope);
        let can_write = Self::can_write_room_docs(scope);
        if (!can_read && !can_write) || scope.room_id.trim().is_empty() {
            return Vec::new();
        }
        let huddle_turn = Self::is_huddle_turn(scope);
        let mut tools = Vec::new();
        if can_read {
            tools.push(McpToolSpec {
                name: "list_room_docs".into(),
                description: (if huddle_turn {
                    "List huddle-local working drafts (read/write) and Lead-authorized main-group documents (read-only) with your per-session read_status (read_latest / outdated / unread). Skip calling read_room_doc on read_latest docs unless your memory was compacted."
                } else {
                    "List room-scoped collaborative documents with your per-session read_status (read_latest / outdated / unread). Skip calling read_room_doc on read_latest docs unless you need to refresh after memory compaction."
                }).into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "limit": {
                            "type": "integer",
                            "description": "Optional max number of room documents to return (1-50, default 24)."
                        }
                    }
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
            tools.push(McpToolSpec {
                name: "read_room_doc".into(),
                description: (if huddle_turn {
                    "Read 1-5 huddle working drafts or Lead-authorized main-group docs (supports mode='outline' + sections=[...] for targeted chapter reads on large docs, and automatic version diffs for previously read docs)."
                } else {
                    "Read 1-5 room-scoped documents by ID (for large docs, call mode='outline' first to inspect headings then pass sections=[...] to read only relevant chapters; previously read docs automatically return a compact version diff unless mode='full')."
                }).into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "doc_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "List of authorized document IDs to read (1-5)."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["auto", "outline", "diff", "full"],
                            "description": "Optional delivery mode: 'outline' returns only the Markdown heading TOC with S# IDs and char counts; 'auto' (default) returns full text if unread, compact diff if previously read at an older version, or brief unchanged notice if already at latest; 'full' forces complete content."
                        },
                        "sections": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional section selectors to read only specific chapters (e.g. [\"S3\", \"§3.1\", \"出处标防伪\"]). Partial section reads do not mark the whole document as read."
                        },
                        "since_version": {
                            "type": "integer",
                            "description": "Optional base version number to diff against (defaults to your last-read version in this session)."
                        }
                    },
                    "required": ["doc_ids"]
                }),
                annotations: McpToolAnnotations::READ_ONLY,
            });
        }
        if can_write {
            tools.push(McpToolSpec {
                name: "write_room_doc".into(),
                description: (if huddle_turn {
                    "Offload detailed analysis, matrices, or multi-section drafts into a huddle-local working document (pass-by-reference) so huddle chat stays ultra-compact; main-group docs remain read-only."
                } else {
                    "Create a new room-scoped Markdown document (omit doc_id) or revise an existing room document in place (pass doc_id to bump its version). Strictly scoped to the current group chat and invisible to Project Space until the user explicitly promotes it."
                }).into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "doc_id": {
                            "type": "integer",
                            "description": "Optional existing room document ID in the current room to update in place (v1 -> v2). Omit to create a new document."
                        },
                        "title": {
                            "type": "string",
                            "description": "Concise document title (<= 120 chars; required when creating a new document)."
                        },
                        "category": {
                            "type": "string",
                            "enum": ["design", "contract", "decision", "experience", "note"],
                            "description": "Optional document category (default 'design')."
                        },
                        "summary": {
                            "type": "string",
                            "description": "Optional 1-line summary (<= 96 chars) shown on the chat card and teammates' index."
                        },
                        "parent_doc_id": {
                            "type": "integer",
                            "description": "Optional upstream document ID in the current room that this document is derived from, reviews, or builds upon."
                        },
                        "relation": {
                            "type": "string",
                            "enum": ["derived", "review", "reference"],
                            "description": "Optional relationship to `parent_doc_id`: `derived` (follow-up/sub-spec), `review` (review/audit/QA report), or `reference` (supporting research)."
                        },
                        "content": {
                            "type": "string",
                            "description": "Full structured content of the document."
                        }
                    },
                    "required": ["content"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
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
            "list_room_docs" => Some(self.handle_list_room_docs(args, scope, effects)),
            "read_room_doc" => Some(self.handle_read_room_doc(args, scope, effects)),
            "write_room_doc" => Some(self.handle_write_room_doc(args, scope, effects)),
            _ => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_room_doc_read_item<F>(
    label: &str,
    latest: &DocRevision,
    requested_sections: &[String],
    read_mode: DocReadMode,
    explicit_since: Option<i64>,
    scope: &McpTurnScope,
    effects: &mut McpTurnEffects,
    load_revision: F,
) -> String
where
    F: FnOnce(i64) -> Option<DocRevision>,
{
    // Outline-only or partial section reads deliberately do NOT call `push_fetched_room_doc`
    // so unread chapters are never misclassified as `read_latest` on future version diffs.
    if !requested_sections.is_empty() {
        return format_doc_sections_read(label, latest, requested_sections, MAX_ROOM_DOC_CONTENT_CHARS);
    }
    if read_mode == DocReadMode::Outline {
        return format_doc_outline_read(label, latest);
    }
    let prior_ver = effective_read_version(latest.doc_id, scope, effects);
    effects.push_fetched_room_doc(latest.doc_id, latest.title.clone(), latest.version);
    format_versioned_doc_read(
        label,
        latest,
        prior_ver,
        explicit_since,
        read_mode,
        MAX_ROOM_DOC_CONTENT_CHARS,
        load_revision,
    )
}

fn extract_section_selectors(args: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = args.get("sections").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !out.iter().any(|existing| existing == s) {
                    out.push(s.to_string());
                }
                if out.len() >= 12 {
                    break;
                }
            }
        }
    }
    if out.is_empty() {
        if let Some(s) = args
            .get("section")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(s.to_string());
        }
    }
    out
}

fn room_doc_to_revision(doc: &RoomDoc) -> DocRevision {
    DocRevision {
        doc_id: doc.id,
        version: doc.version,
        title: doc.title.clone(),
        category: doc.category.clone(),
        summary: doc.summary.clone(),
        content: doc.content.clone(),
        author_name: doc.author_name.clone(),
        created_at: doc.updated_at,
    }
}

fn effective_read_version(
    doc_id: i64,
    scope: &McpTurnScope,
    effects: &McpTurnEffects,
) -> Option<i64> {
    let mut ver = scope.read_room_doc_versions.get(&doc_id).copied();
    for (fid, _, fver) in &effects.fetched_room_docs {
        if *fid == doc_id {
            ver = Some(ver.map_or(*fver, |v| v.max(*fver)));
        }
    }
    for wd in &effects.written_room_docs {
        if wd.id == doc_id {
            ver = Some(ver.map_or(wd.version, |v| v.max(wd.version)));
        }
    }
    ver.filter(|&v| v > 0)
}

fn attach_read_status(row: &mut Value, doc_version: i64, read_version: Option<i64>) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    let status = match read_version {
        Some(rv) if rv >= doc_version => "read_latest",
        Some(_) => "outdated",
        None => "unread",
    };
    obj.insert("read_status".to_string(), json!(status));
    if let Some(rv) = read_version {
        obj.insert("your_read_version".to_string(), json!(rv));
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

#[cfg(test)]
#[path = "room_doc_tools_tests.rs"]
mod tests;
