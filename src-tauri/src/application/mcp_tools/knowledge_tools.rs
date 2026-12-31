use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::domain::doc_diff::{format_versioned_doc_read, DocReadMode, DocRevision};
use crate::domain::doc_outline::{
    count_doc_sections, format_doc_outline_read, format_doc_sections_read,
};
use crate::domain::journal::{local_iso_week_key, select_tiered_journals_for_recall};
use crate::domain::message::Message;
use crate::domain::orchestration::prompt_templates::PromptLocale;
use crate::domain::orchestration::unread_minutes::format_message_header;
use crate::domain::project_doc::{CreateProjectDocProposalInput, ProjectDoc};
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::infra::sqlite::{
    journal_repo::JournalRepo, message_repo::MessageRepo, milestone_repo::MilestoneRepo,
    project_doc_repo::ProjectDocRepo, room_doc_repo::RoomDocRepo, topic_repo::TopicRepo, Database,
};
use crate::shared::events::{DomainEvent, EventBus};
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
    events: Option<Arc<dyn EventBus>>,
}

impl KnowledgeToolGroup {
    pub fn new(db: Database) -> Self {
        Self { db, events: None }
    }

    pub fn with_events(mut self, events: Arc<dyn EventBus>) -> Self {
        self.events = Some(events);
        self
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
        effects: &McpTurnEffects,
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
        let mut docs: Vec<ProjectDoc> = repo
            .list_published_by_root(&scope.root_workspace_id, limit)
            .map_err(|e| format!("Failed to list project documents: {}", e.detail))?
            .into_iter()
            .filter(|d| !d.is_folder() && !d.is_excluded_from_agent())
            .collect();
        docs.sort_by_key(|d| (!d.is_core_context(), d.sort_order, d.id));
        let rows: Vec<Value> = docs
            .into_iter()
            .map(|d| {
                let read_ver = effective_project_doc_read_version(d.id, scope, effects);
                let mut row = json!({
                    "id": d.id,
                    "title": d.title,
                    "category": d.category,
                    "context_weight": d.context_weight,
                    "version": d.version,
                    "summary": d.summary,
                    "char_count": d.content.trim().chars().count(),
                    "section_count": count_doc_sections(&d.content),
                    "source_room_name": d.source_room_name,
                });
                attach_project_doc_read_status(&mut row, d.version, read_ver);
                row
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
        let read_mode = DocReadMode::from_str_lossy(args.get("mode").and_then(|v| v.as_str()));
        let explicit_since = args
            .get("since_version")
            .and_then(|v| v.as_i64())
            .filter(|&v| v > 0);
        let requested_sections = extract_section_selectors(args);
        let repo = ProjectDocRepo::new(self.db.clone());
        let mut sections = Vec::new();
        for did in doc_ids {
            match repo.get_published_in_root(&scope.root_workspace_id, did) {
                Ok(Some(doc)) if !doc.is_folder() => {
                    let latest = project_doc_to_revision(&doc);
                    if !requested_sections.is_empty() {
                        sections.push(format_doc_sections_read(
                            "Project Doc",
                            &latest,
                            &requested_sections,
                            MAX_DOC_CONTENT_CHARS,
                        ));
                    } else if read_mode == DocReadMode::Outline {
                        sections.push(format_doc_outline_read("Project Doc", &latest));
                    } else {
                        let prior_ver = effective_project_doc_read_version(doc.id, scope, effects);
                        effects.push_fetched_doc(doc.id, doc.title.clone(), doc.version);
                        sections.push(format_versioned_doc_read(
                            "Project Doc",
                            &latest,
                            prior_ver,
                            explicit_since,
                            read_mode,
                            MAX_DOC_CONTENT_CHARS,
                            |v| {
                                repo.get_revision_in_root(&scope.root_workspace_id, doc.id, v)
                                    .ok()
                                    .flatten()
                            },
                        ));
                    }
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

    fn handle_propose_project_doc_update(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
    ) -> Result<String, String> {
        if !scope.allow_project_docs || scope.root_workspace_id.trim().is_empty() {
            return Err("This turn does not have Project Space document access.".to_string());
        }
        let doc_id = args
            .get("doc_id")
            .and_then(|v| v.as_i64())
            .filter(|&id| id > 0)
            .ok_or_else(|| "Provide a positive integer `doc_id`.".to_string())?;
        let reason = take_chars(
            args.get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim(),
            400,
        );
        if reason.is_empty() {
            return Err("Provide a non-empty `reason` explaining why this update is proposed.".to_string());
        }
        let proposed_content = args
            .get("proposed_content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if proposed_content.is_empty() {
            return Err("Provide non-empty `proposed_content` with the full updated Markdown document.".to_string());
        }

        let repo = ProjectDocRepo::new(self.db.clone());
        let Some(doc) = repo
            .get_published_in_root(&scope.root_workspace_id, doc_id)
            .map_err(|e| format!("Failed to read project document: {}", e.detail))?
        else {
            return Err(format!(
                "Project Doc #{doc_id} was not found or is not accessible in this Project Space (drafts and excluded documents cannot be proposed against)."
            ));
        };
        if doc.is_folder() {
            return Err(format!(
                "Project Doc #{doc_id} is a folder node; revision proposals can only target documents."
            ));
        }

        let raw_title = args
            .get("proposed_title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let proposed_title = if raw_title.is_empty() || raw_title == doc.title.trim() {
            String::new()
        } else {
            take_chars(raw_title, 120)
        };

        let raw_summary = args
            .get("proposed_summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let proposed_summary = if raw_summary.is_empty() || raw_summary == doc.summary.trim() {
            String::new()
        } else {
            take_chars(raw_summary, 80)
        };

        if proposed_title.is_empty()
            && proposed_summary.is_empty()
            && proposed_content == doc.content.trim()
        {
            return Err(
                "Proposed revision is identical to the current formal document; no changes detected."
                    .to_string(),
            );
        }

        let proposal = repo
            .create_proposal(&CreateProjectDocProposalInput {
                doc_id: doc.id,
                root_workspace_id: scope.root_workspace_id.clone(),
                base_version: doc.version,
                author_agent_id: scope.agent_id.clone(),
                author_name: scope.agent_name.clone(),
                source_room_id: scope.room_id.clone(),
                source_work_order_id: scope.work_order_id.clone(),
                reason,
                proposed_title,
                proposed_summary,
                proposed_content,
            })
            .map_err(|e| format!("Failed to save revision proposal: {}", e.detail))?;

        if let Some(ref bus) = self.events {
            let target_space = if !scope.space_id.trim().is_empty() {
                scope.space_id.clone()
            } else {
                self.db.active_space_id()
            };
            if let Ok(proposals) = repo.list_proposals_in_space(&target_space, None, Some("pending"), 200) {
                bus.emit(DomainEvent::ProjectDocProposalsChanged { proposals });
            }
        }

        Ok(format!(
            "Submitted revision proposal #{} for Project Doc #{} («{}», base v{}). The formal published document remains unchanged until the human reviews and accepts it in the Knowledge Base.",
            proposal.id, doc.id, doc.title, doc.version
        ))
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
                name: "propose_learning".into(),
                description: "Record a distilled project or general experience into One's Pending Experiences queue for the user to approve. ONLY call this tool when the user explicitly asks to capture/save lessons or experiences (never call unsolicited during normal discussion); when asked, call it once per distinct lesson (1-3 concise items) and briefly summarize them in chat.".into(),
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
                name: "list_project_docs".into(),
                description: "List Project Space documents with your per-session read_status (read_latest / outdated / unread). Skip re-reading read_latest docs unless your memory was compacted.".into(),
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
                name: "read_project_doc".into(),
                description: "Read 1-5 Project Space documents by ID (for large docs, call mode='outline' first to inspect headings then pass sections=[...] to read only relevant chapters; previously read docs automatically return a compact version diff unless mode='full').".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "doc_ids": {
                            "type": "array",
                            "items": { "type": "integer" },
                            "description": "List of Project Space document IDs to read (1-5)."
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["auto", "outline", "diff", "full"],
                            "description": "Optional delivery mode: 'outline' returns only the Markdown heading TOC with S# IDs and char counts; 'auto' (default) returns full text if unread, compact diff if previously read at an older version, or brief unchanged notice if already at latest; 'full' reloads full text."
                        },
                        "sections": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional section selectors to read only specific chapters (e.g. [\"S2\", \"§2.1\", \"鉴权规则\"]). Partial section reads do not mark the whole document as read."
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
            tools.push(McpToolSpec {
                name: "propose_project_doc_update".into(),
                description: "Submit a reviewable revision proposal against an existing published Project Space document without modifying its formal content. The human inspects the diff in the Knowledge Base Revision Drawer and decides whether to accept (publishing vN+1) or reject. Always supply the complete updated Markdown document in `proposed_content` and a concise `reason`.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "doc_id": {
                            "type": "integer",
                            "description": "Positive integer ID of the published Project Space document to propose an update for."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Concise explanation of why this update is needed (<= 400 chars)."
                        },
                        "proposed_content": {
                            "type": "string",
                            "description": "Complete proposed Markdown body for the document."
                        },
                        "proposed_title": {
                            "type": "string",
                            "description": "Optional updated title (omit or leave empty to keep the existing title)."
                        },
                        "proposed_summary": {
                            "type": "string",
                            "description": "Optional updated short summary (omit or leave empty to keep the existing summary)."
                        }
                    },
                    "required": ["doc_id", "reason", "proposed_content"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        let huddle_turn = Self::is_huddle_turn(scope);
        if scope.allow_room_topics && !huddle_turn {
            tools.push(McpToolSpec {
                name: "fetch_room_topic".into(),
                description: "Fetch the full transcript of 1-5 prior conversation topics strictly inside the current chat room by topic ID.".into(),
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
                name: "search_room_history".into(),
                description: "Search this chat room's full historical messages by keywords or identifiers using SQLite FTS5 BM25 (strictly isolated to the current room).".into(),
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
                name: "fetch_message_range".into(),
                description: (if huddle_turn {
                    "Fetch verbatim messages strictly within the main-group message ID ranges explicitly authorized read-only by the Role Lead for this huddle."
                } else {
                    "Fetch verbatim messages in an inclusive ID range [start_msg_id..end_msg_id] strictly inside the current room (e.g. to inspect full text behind a meeting minute or report anchor)."
                }).into(),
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
                name: "list_journals".into(),
                description: (if huddle_turn {
                    "List the main-group Stage Reports or Weekly Rollups explicitly shared read-only by the Role Lead for this huddle."
                } else {
                    "List personal Stage Reports and Weekly Rollups strictly inside the current chat room (with message ID anchors for traceback)."
                }).into(),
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
                name: "read_journal".into(),
                description: (if huddle_turn {
                    "Read full details of a main-group Stage Report or Weekly Rollup explicitly authorized read-only by the Role Lead for this huddle."
                } else {
                    "Read full details of a Stage Report or Weekly Rollup strictly inside the current room by journal_id (including source stage IDs and #start..#end anchors)."
                }).into(),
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
            "list_project_docs" => Some(self.handle_list_project_docs(args, scope, effects)),
            "read_project_doc" => Some(self.handle_read_project_doc(args, scope, effects)),
            "propose_project_doc_update" => {
                Some(self.handle_propose_project_doc_update(args, scope))
            }
            "fetch_room_topic" => Some(self.handle_fetch_room_topic(args, scope, effects)),
            "search_room_history" => Some(self.handle_search_room_history(args, scope)),
            "fetch_message_range" => Some(self.handle_fetch_message_range(args, scope)),
            "list_journals" => Some(self.handle_list_journals(args, scope)),
            "read_journal" => Some(self.handle_read_journal(args, scope)),
            _ => None,
        }
    }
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

fn project_doc_to_revision(doc: &ProjectDoc) -> DocRevision {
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

fn effective_project_doc_read_version(
    doc_id: i64,
    scope: &McpTurnScope,
    effects: &McpTurnEffects,
) -> Option<i64> {
    let mut ver = scope.read_project_doc_versions.get(&doc_id).copied();
    for (fid, _, fver) in &effects.fetched_docs {
        if *fid == doc_id {
            ver = Some(ver.map_or(*fver, |v| v.max(*fver)));
        }
    }
    ver.filter(|&v| v > 0)
}

fn attach_project_doc_read_status(row: &mut Value, doc_version: i64, read_version: Option<i64>) {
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
#[path = "knowledge_tools_tests.rs"]
mod tests;
