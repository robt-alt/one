use rusqlite::{params, OptionalExtension, Row};

use crate::domain::doc_diff::DocRevision;
use crate::domain::project_doc::{
    normalize_doc_category, normalize_doc_context_weight, normalize_doc_node_type,
    normalize_doc_status, normalize_proposal_status, AcceptProjectDocProposalResult,
    CreateProjectDocInput, CreateProjectDocProposalInput, ProjectDoc, ProjectDocProposal,
    UpdateProjectDocInput,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::text::{clean_short, truncate_chars};
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct ProjectDocRepo {
    db: Database,
}

fn derive_doc_summary(raw_summary: &str, content: &str, is_folder: bool) -> String {
    let trimmed = raw_summary.trim();
    if !trimmed.is_empty() {
        return truncate_chars(trimmed, 80);
    }
    if is_folder || content.trim().is_empty() {
        return String::new();
    }
    let first_line = content
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '>', ' ']).trim())
        .find(|l| !l.is_empty() && !l.starts_with("```"))
        .unwrap_or_else(|| content.trim());
    clean_short(first_line, 64, "[代码]")
}

fn decode_project_doc(row: &Row<'_>) -> rusqlite::Result<ProjectDoc> {
    let raw_node_type: String = row.get("node_type").unwrap_or_else(|_| "doc".to_string());
    let raw_status: String = row
        .get("status")
        .unwrap_or_else(|_| "published".to_string());
    let raw_weight: String = row
        .get("context_weight")
        .unwrap_or_else(|_| "on_demand".to_string());
    let has_draft_int: i64 = row.get("has_draft").unwrap_or(0);
    let draft_parent_set_int: i64 = row.get("draft_parent_set").unwrap_or(0);
    Ok(ProjectDoc {
        id: row.get("id")?,
        root_workspace_id: row.get("root_workspace_id")?,
        parent_id: row.get("parent_id").unwrap_or(None),
        node_type: normalize_doc_node_type(&raw_node_type).to_string(),
        sort_order: row.get("sort_order").unwrap_or(0),
        title: row.get("title")?,
        category: row.get("category")?,
        context_weight: normalize_doc_context_weight(&raw_weight).to_string(),
        summary: row.get("summary")?,
        content: row.get("content")?,
        source_workspace_id: row.get("source_workspace_id")?,
        source_workspace_name: row.get("source_workspace_name")?,
        source_room_id: row.get("source_room_id")?,
        source_room_name: row.get("source_room_name")?,
        source_msg_id: row.get("source_msg_id")?,
        author_name: row.get("author_name")?,
        version: row.get("version")?,
        status: normalize_doc_status(&raw_status).to_string(),
        has_draft: has_draft_int != 0,
        draft_parent_id: row.get("draft_parent_id").unwrap_or(None),
        draft_parent_set: draft_parent_set_int != 0,
        draft_title: row.get("draft_title").unwrap_or_default(),
        draft_category: row.get("draft_category").unwrap_or_default(),
        draft_summary: row.get("draft_summary").unwrap_or_default(),
        draft_content: row.get("draft_content").unwrap_or_default(),
        draft_updated_at: row.get("draft_updated_at").unwrap_or(0.0),
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn decode_project_doc_proposal(row: &Row<'_>) -> rusqlite::Result<ProjectDocProposal> {
    let raw_status: String = row.get("status").unwrap_or_else(|_| "pending".to_string());
    Ok(ProjectDocProposal {
        id: row.get("id")?,
        doc_id: row.get("doc_id")?,
        root_workspace_id: row.get("root_workspace_id").unwrap_or_default(),
        base_version: row.get("base_version").unwrap_or(1),
        author_agent_id: row.get("author_agent_id").unwrap_or_default(),
        author_name: row.get("author_name").unwrap_or_default(),
        source_room_id: row.get("source_room_id").unwrap_or_default(),
        source_work_order_id: row.get("source_work_order_id").unwrap_or_default(),
        reason: row.get("reason").unwrap_or_default(),
        proposed_title: row.get("proposed_title").unwrap_or_default(),
        proposed_summary: row.get("proposed_summary").unwrap_or_default(),
        proposed_content: row.get("proposed_content").unwrap_or_default(),
        status: normalize_proposal_status(&raw_status).to_string(),
        created_at: row.get("created_at")?,
        resolved_at: row.get("resolved_at").unwrap_or(0.0),
    })
}

impl ProjectDocRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn list_all(&self) -> AppResult<Vec<ProjectDoc>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM project_docs ORDER BY sort_order ASC, created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map([], decode_project_doc)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_all_in_space(&self, space_id: &str) -> AppResult<Vec<ProjectDoc>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT d.* FROM project_docs d
            JOIN workspaces w ON w.id = d.root_workspace_id
            WHERE w.space_id = ?1
            ORDER BY d.sort_order ASC, d.created_at ASC, d.id ASC
            "#,
        )?;
        let rows = stmt
            .query_map(params![space_id.trim()], decode_project_doc)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_all_active_space(&self) -> AppResult<Vec<ProjectDoc>> {
        let active_space = self.db.active_space_id();
        self.list_all_in_space(&active_space)
    }

    pub fn list_by_root(&self, root_workspace_id: &str, limit: usize) -> AppResult<Vec<ProjectDoc>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM project_docs WHERE root_workspace_id = ?1 ORDER BY sort_order ASC, created_at ASC, id ASC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![root_workspace_id, limit as i64], decode_project_doc)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Formal root-project listing for Agents, MCP tools, `@` mentions, and Work Orders:
    /// excludes unpublished `status = 'draft'` documents and `context_weight = 'excluded'` docs
    /// so unconfirmed drafts & human-only excluded docs stay invisible to Agent readers.
    pub fn list_published_by_root(
        &self,
        root_workspace_id: &str,
        limit: usize,
    ) -> AppResult<Vec<ProjectDoc>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM project_docs
            WHERE root_workspace_id = ?1
              AND (node_type = 'folder' OR (status = 'published' AND context_weight != 'excluded'))
            ORDER BY sort_order ASC, created_at ASC, id ASC
            LIMIT ?2
            "#,
        )?;
        let rows = stmt
            .query_map(params![root_workspace_id, limit as i64], decode_project_doc)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Priority Core Context documents (`context_weight = 'core'`) for Chief planning,
    /// WorkUnit execution, and high-priority chat context injection.
    pub fn list_core_by_root(
        &self,
        root_workspace_id: &str,
        limit: usize,
    ) -> AppResult<Vec<ProjectDoc>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM project_docs
            WHERE root_workspace_id = ?1
              AND node_type != 'folder'
              AND status = 'published'
              AND context_weight = 'core'
            ORDER BY sort_order ASC, updated_at DESC, id ASC
            LIMIT ?2
            "#,
        )?;
        let rows = stmt
            .query_map(params![root_workspace_id, limit as i64], decode_project_doc)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, doc_id: i64) -> AppResult<Option<ProjectDoc>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM project_docs WHERE id = ?1",
                params![doc_id],
                decode_project_doc,
            )
            .optional()?;
        Ok(row)
    }

    /// Strict root-project scoped lookup used by internal management operations.
    pub fn get_in_root(&self, root_workspace_id: &str, doc_id: i64) -> AppResult<Option<ProjectDoc>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM project_docs WHERE id = ?1 AND root_workspace_id = ?2",
                params![doc_id, root_workspace_id],
                decode_project_doc,
            )
            .optional()?;
        Ok(row)
    }

    /// Strict root-project scoped formal lookup used by Agent `[READ_DOC]`, MCP `read_project_doc`,
    /// `@` reference resolution, and Work Orders: rejects unpublished drafts (`status = 'draft'`)
    /// and `context_weight = 'excluded'` human-only documents.
    pub fn get_published_in_root(
        &self,
        root_workspace_id: &str,
        doc_id: i64,
    ) -> AppResult<Option<ProjectDoc>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                r#"
                SELECT * FROM project_docs
                WHERE id = ?1 AND root_workspace_id = ?2
                  AND (node_type = 'folder' OR (status = 'published' AND context_weight != 'excluded'))
                "#,
                params![doc_id, root_workspace_id],
                decode_project_doc,
            )
            .optional()?;
        Ok(row)
    }

    fn is_descendant_of(&self, candidate_id: i64, ancestor_id: i64) -> AppResult<bool> {
        let mut cursor = Some(candidate_id);
        let mut hops = 0;
        while let Some(cur_id) = cursor {
            if hops >= 64 {
                break;
            }
            if cur_id == ancestor_id {
                return Ok(true);
            }
            let Some(node) = self.get(cur_id)? else {
                break;
            };
            cursor = node.parent_id;
            hops += 1;
        }
        Ok(false)
    }

    fn next_sort_order(&self, root_workspace_id: &str, parent_id: Option<i64>) -> AppResult<i64> {
        let conn = self.db.lock();
        let max_order: i64 = match parent_id {
            Some(pid) => conn.query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM project_docs WHERE root_workspace_id = ?1 AND parent_id = ?2",
                params![root_workspace_id, pid],
                |row| row.get(0),
            )?,
            None => conn.query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM project_docs WHERE root_workspace_id = ?1 AND parent_id IS NULL",
                params![root_workspace_id],
                |row| row.get(0),
            )?,
        };
        Ok(max_order + 1)
    }

    pub fn create(
        &self,
        root_workspace_id: &str,
        source_workspace_id: &str,
        source_workspace_name: &str,
        input: &CreateProjectDocInput,
    ) -> AppResult<ProjectDoc> {
        self.create_with_status(
            root_workspace_id,
            source_workspace_id,
            source_workspace_name,
            input,
            "published",
        )
    }

    pub fn create_with_status(
        &self,
        root_workspace_id: &str,
        source_workspace_id: &str,
        source_workspace_name: &str,
        input: &CreateProjectDocInput,
        raw_status: &str,
    ) -> AppResult<ProjectDoc> {
        let root_id = root_workspace_id.trim();
        let validated_parent = match input.parent_id {
            Some(pid) if pid > 0 => {
                let Some(parent) = self.get(pid)? else {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                };
                if parent.root_workspace_id != root_id {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                }
                Some(pid)
            }
            _ => None,
        };

        let ts = now_epoch();
        let node_type = normalize_doc_node_type(&input.node_type);
        let is_folder = node_type == "folder";
        let status = if is_folder {
            "published"
        } else {
            normalize_doc_status(raw_status)
        };
        let is_draft_create = status == "draft";
        let category = if is_folder {
            "design"
        } else {
            normalize_doc_category(&input.category)
        };
        let title = truncate_chars(input.title.trim(), 120);
        let content = input.content.trim();
        let summary = if is_draft_create {
            String::new()
        } else {
            derive_doc_summary(&input.summary, content, is_folder)
        };
        let published_content = if is_draft_create { "" } else { content };
        let initial_version: i64 = if is_draft_create { 0 } else { 1 };
        let has_draft: i64 = if is_draft_create { 1 } else { 0 };
        let draft_title = if is_draft_create { title.as_str() } else { "" };
        let draft_category = if is_draft_create { category } else { "" };
        let draft_summary = if is_draft_create {
            input.summary.trim()
        } else {
            ""
        };
        let draft_content = if is_draft_create { content } else { "" };
        let draft_updated_at = if is_draft_create { ts } else { 0.0 };
        let sort_order = self.next_sort_order(root_id, validated_parent)?;

        let doc_id = {
            let conn = self.db.lock();
            conn.execute(
                r#"
                INSERT INTO project_docs (
                    root_workspace_id, parent_id, node_type, sort_order,
                    title, category, summary, content,
                    source_workspace_id, source_workspace_name,
                    source_room_id, source_room_name, source_msg_id,
                    author_name, version,
                    status, has_draft, draft_parent_id, draft_parent_set,
                    draft_title, draft_category, draft_summary, draft_content, draft_updated_at,
                    created_at, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                    ?16, ?17, NULL, 0, ?18, ?19, ?20, ?21, ?22, ?23, ?24
                )
                "#,
                params![
                    root_id,
                    validated_parent,
                    node_type,
                    sort_order,
                    title,
                    category,
                    summary,
                    published_content,
                    source_workspace_id.trim(),
                    source_workspace_name.trim(),
                    input.source_room_id.trim(),
                    input.source_room_name.trim(),
                    input.source_msg_id,
                    input.author_name.trim(),
                    initial_version,
                    status,
                    has_draft,
                    draft_title,
                    draft_category,
                    draft_summary,
                    draft_content,
                    draft_updated_at,
                    ts,
                    ts
                ],
            )?;
            let inserted_id = conn.last_insert_rowid();
            if !is_folder && !is_draft_create && initial_version > 0 {
                conn.execute(
                    r#"
                    INSERT OR REPLACE INTO project_doc_revisions (
                        doc_id, version, title, category, summary, content, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    "#,
                    params![
                        inserted_id,
                        initial_version,
                        title,
                        category,
                        summary,
                        published_content,
                        input.author_name.trim(),
                        ts
                    ],
                )?;
            }
            inserted_id
        };
        Ok(self.get(doc_id)?.expect("project doc just inserted"))
    }

    /// Persist auto-saved draft edits strictly into the draft shadow columns without touching
    /// formal published fields (`title`, `category`, `summary`, `content`, `parent_id`, `version`).
    pub fn save_draft(
        &self,
        doc_id: i64,
        patch: &UpdateProjectDocInput,
    ) -> AppResult<Option<ProjectDoc>> {
        let Some(existing) = self.get(doc_id)? else {
            return Ok(None);
        };
        if existing.is_folder() {
            return self.update(doc_id, patch);
        }

        let base_parent = if existing.draft_parent_set {
            existing.draft_parent_id
        } else {
            existing.parent_id
        };
        let (next_draft_parent_id, next_draft_parent_set) = match patch.parent_id {
            Some(Some(pid)) if pid > 0 => {
                if pid == doc_id || self.is_descendant_of(pid, doc_id)? {
                    return Err(AppError::invalid("project_doc.cycle_detected"));
                }
                let Some(parent) = self.get(pid)? else {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                };
                if parent.root_workspace_id != existing.root_workspace_id {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                }
                (Some(pid), true)
            }
            Some(_) => (None, true),
            None => (base_parent, existing.draft_parent_set),
        };

        let base_title = if existing.has_draft && !existing.draft_title.is_empty() {
            existing.draft_title.as_str()
        } else {
            existing.title.as_str()
        };
        let next_draft_title = patch
            .title
            .as_deref()
            .map(|s| truncate_chars(s.trim(), 120))
            .unwrap_or_else(|| base_title.to_string());

        let base_cat = if existing.has_draft && !existing.draft_category.is_empty() {
            existing.draft_category.as_str()
        } else {
            existing.category.as_str()
        };
        let next_draft_category = patch
            .category
            .as_deref()
            .map(normalize_doc_category)
            .unwrap_or_else(|| normalize_doc_category(base_cat))
            .to_string();

        let base_summary = if existing.has_draft {
            existing.draft_summary.as_str()
        } else {
            existing.summary.as_str()
        };
        let next_draft_summary = patch
            .summary
            .as_deref()
            .map(|s| truncate_chars(s.trim(), 80))
            .unwrap_or_else(|| base_summary.to_string());

        let base_content = if existing.has_draft {
            existing.draft_content.as_str()
        } else {
            existing.content.as_str()
        };
        let next_draft_content = patch
            .content
            .as_deref()
            .map(str::trim)
            .unwrap_or(base_content)
            .to_string();

        let effective_draft_parent = if next_draft_parent_set {
            next_draft_parent_id
        } else {
            existing.parent_id
        };
        let matches_published = !existing.is_draft_only()
            && effective_draft_parent == existing.parent_id
            && next_draft_title == existing.title
            && next_draft_category == existing.category
            && next_draft_summary == existing.summary
            && next_draft_content == existing.content;
        if matches_published {
            return self.discard_draft(doc_id);
        }

        // For brand-new unpublished drafts, if parent changed in the editor popover, also relocate
        // the draft row in the outline tree immediately so it shows under its chosen parent.
        let (next_tree_parent_id, next_sort_order) = if existing.is_draft_only()
            && next_draft_parent_set
            && next_draft_parent_id != existing.parent_id
        {
            (
                next_draft_parent_id,
                self.next_sort_order(&existing.root_workspace_id, next_draft_parent_id)?,
            )
        } else {
            (existing.parent_id, existing.sort_order)
        };

        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE project_docs
                SET parent_id = ?1,
                    sort_order = ?2,
                    has_draft = 1,
                    draft_parent_id = ?3,
                    draft_parent_set = ?4,
                    draft_title = ?5,
                    draft_category = ?6,
                    draft_summary = ?7,
                    draft_content = ?8,
                    draft_updated_at = ?9
                WHERE id = ?10
                "#,
                params![
                    next_tree_parent_id,
                    next_sort_order,
                    next_draft_parent_id,
                    if next_draft_parent_set { 1_i64 } else { 0_i64 },
                    next_draft_title,
                    next_draft_category,
                    next_draft_summary,
                    next_draft_content,
                    ts,
                    doc_id
                ],
            )?;
        }
        self.get(doc_id)
    }

    /// Atomically confirm & publish a draft (either a brand-new `status = 'draft'` document or
    /// pending draft edits on a published document) into formal published fields.
    pub fn publish(
        &self,
        doc_id: i64,
        patch: &UpdateProjectDocInput,
    ) -> AppResult<Option<ProjectDoc>> {
        let Some(existing) = self.get(doc_id)? else {
            return Ok(None);
        };
        if existing.is_folder() {
            return self.update(doc_id, patch);
        }

        let effective_parent_patch = match patch.parent_id {
            Some(p) => Some(p),
            None if existing.draft_parent_set => Some(existing.draft_parent_id),
            None => None,
        };
        let (next_parent_id, parent_changed) = match effective_parent_patch {
            Some(Some(pid)) if pid > 0 => {
                if pid == doc_id || self.is_descendant_of(pid, doc_id)? {
                    return Err(AppError::invalid("project_doc.cycle_detected"));
                }
                let Some(parent) = self.get(pid)? else {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                };
                if parent.root_workspace_id != existing.root_workspace_id {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                }
                (Some(pid), existing.parent_id != Some(pid))
            }
            Some(_) => (None, existing.parent_id.is_some()),
            None => (existing.parent_id, false),
        };
        let next_sort_order = if parent_changed {
            self.next_sort_order(&existing.root_workspace_id, next_parent_id)?
        } else {
            existing.sort_order
        };

        let raw_title = patch
            .title
            .as_deref()
            .or_else(|| {
                if existing.has_draft && !existing.draft_title.trim().is_empty() {
                    Some(existing.draft_title.as_str())
                } else {
                    None
                }
            })
            .unwrap_or(&existing.title)
            .trim();
        if raw_title.is_empty() {
            return Err(AppError::invalid("project_doc.title_required"));
        }
        let next_title = truncate_chars(raw_title, 120);

        let raw_category = patch
            .category
            .as_deref()
            .or_else(|| {
                if existing.has_draft && !existing.draft_category.trim().is_empty() {
                    Some(existing.draft_category.as_str())
                } else {
                    None
                }
            })
            .unwrap_or(&existing.category);
        let next_category = normalize_doc_category(raw_category).to_string();

        let next_content = patch
            .content
            .as_deref()
            .or_else(|| {
                if existing.has_draft {
                    Some(existing.draft_content.as_str())
                } else {
                    None
                }
            })
            .unwrap_or(&existing.content)
            .trim()
            .to_string();

        let raw_summary = patch
            .summary
            .as_deref()
            .or_else(|| {
                if existing.has_draft {
                    Some(existing.draft_summary.as_str())
                } else {
                    None
                }
            })
            .unwrap_or(&existing.summary);
        let next_summary = derive_doc_summary(raw_summary, &next_content, false);

        let was_draft_only = existing.is_draft_only();
        let content_changed = next_title != existing.title
            || next_category != existing.category
            || next_summary != existing.summary
            || next_content != existing.content;
        let next_version = if was_draft_only {
            1
        } else if content_changed {
            existing.version.max(1) + 1
        } else {
            existing.version.max(1)
        };

        let ts = now_epoch();
        {
            let conn = self.db.lock();
            if !was_draft_only && existing.version > 0 {
                conn.execute(
                    r#"
                    INSERT OR IGNORE INTO project_doc_revisions (
                        doc_id, version, title, category, summary, content, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    "#,
                    params![
                        doc_id,
                        existing.version,
                        existing.title,
                        existing.category,
                        existing.summary,
                        existing.content,
                        existing.author_name,
                        existing.updated_at
                    ],
                )?;
            }
            conn.execute(
                r#"
                UPDATE project_docs
                SET parent_id = ?1,
                    sort_order = ?2,
                    title = ?3,
                    category = ?4,
                    summary = ?5,
                    content = ?6,
                    version = ?7,
                    status = 'published',
                    has_draft = 0,
                    draft_parent_id = NULL,
                    draft_parent_set = 0,
                    draft_title = '',
                    draft_category = '',
                    draft_summary = '',
                    draft_content = '',
                    draft_updated_at = 0,
                    updated_at = ?8
                WHERE id = ?9
                "#,
                params![
                    next_parent_id,
                    next_sort_order,
                    next_title,
                    next_category,
                    next_summary,
                    next_content,
                    next_version,
                    ts,
                    doc_id
                ],
            )?;
            if next_version > 0 {
                conn.execute(
                    r#"
                    INSERT OR REPLACE INTO project_doc_revisions (
                        doc_id, version, title, category, summary, content, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    "#,
                    params![
                        doc_id,
                        next_version,
                        next_title,
                        next_category,
                        next_summary,
                        next_content,
                        existing.author_name,
                        ts
                    ],
                )?;
            }
        }
        self.get(doc_id)
    }

    /// Discard pending draft state:
    /// - For a never-published draft (`status = 'draft'`), deletes the row and returns `Ok(None)`.
    /// - For an already-published doc, clears all `draft_*` shadow columns and keeps formal `vN` untouched.
    pub fn discard_draft(&self, doc_id: i64) -> AppResult<Option<ProjectDoc>> {
        let Some(existing) = self.get(doc_id)? else {
            return Ok(None);
        };
        if existing.is_draft_only() {
            self.delete(doc_id)?;
            return Ok(None);
        }
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE project_docs
                SET has_draft = 0,
                    draft_parent_id = NULL,
                    draft_parent_set = 0,
                    draft_title = '',
                    draft_category = '',
                    draft_summary = '',
                    draft_content = '',
                    draft_updated_at = 0
                WHERE id = ?1
                "#,
                params![doc_id],
            )?;
        }
        self.get(doc_id)
    }

    pub fn update(
        &self,
        doc_id: i64,
        patch: &UpdateProjectDocInput,
    ) -> AppResult<Option<ProjectDoc>> {
        let Some(existing) = self.get(doc_id)? else {
            return Ok(None);
        };
        let is_folder = existing.is_folder();

        let (next_parent_id, parent_changed) = match patch.parent_id {
            Some(Some(pid)) if pid > 0 => {
                if pid == doc_id || self.is_descendant_of(pid, doc_id)? {
                    return Err(AppError::invalid("project_doc.cycle_detected"));
                }
                let Some(parent) = self.get(pid)? else {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                };
                if parent.root_workspace_id != existing.root_workspace_id {
                    return Err(AppError::invalid("project_doc.parent_invalid"));
                }
                (Some(pid), existing.parent_id != Some(pid))
            }
            Some(_) => (None, existing.parent_id.is_some()),
            None => (existing.parent_id, false),
        };

        let next_sort_order = match patch.sort_order {
            Some(ord) => ord,
            None if parent_changed => {
                self.next_sort_order(&existing.root_workspace_id, next_parent_id)?
            }
            None => existing.sort_order,
        };

        let next_title = patch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 120))
            .unwrap_or_else(|| existing.title.clone());
        let next_category = patch
            .category
            .as_deref()
            .map(normalize_doc_category)
            .unwrap_or_else(|| normalize_doc_category(&existing.category))
            .to_string();
        let next_context_weight = if is_folder {
            "on_demand".to_string()
        } else {
            patch
                .context_weight
                .as_deref()
                .map(normalize_doc_context_weight)
                .unwrap_or_else(|| normalize_doc_context_weight(&existing.context_weight))
                .to_string()
        };
        let next_content = patch
            .content
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.content)
            .to_string();
        let next_summary = match patch.summary.as_deref() {
            Some(s) => derive_doc_summary(s, &next_content, is_folder),
            None => existing.summary.clone(),
        };
        let next_room_id = patch
            .source_room_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.source_room_id);
        let next_room_name = patch
            .source_room_name
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.source_room_name);
        let next_msg_id = patch.source_msg_id.or(existing.source_msg_id);
        let next_author = patch
            .author_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.author_name);

        let content_changed = !is_folder
            && (next_title != existing.title
                || next_category != existing.category
                || next_summary != existing.summary
                || next_content != existing.content);
        let next_version = match patch.bump_version {
            Some(false) => existing.version,
            Some(true) if !is_folder => existing.version + 1,
            Some(true) => existing.version,
            None => {
                if content_changed {
                    existing.version + 1
                } else {
                    existing.version
                }
            }
        };
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            if !is_folder && !existing.is_draft_only() && existing.version > 0 {
                conn.execute(
                    r#"
                    INSERT OR IGNORE INTO project_doc_revisions (
                        doc_id, version, title, category, summary, content, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    "#,
                    params![
                        doc_id,
                        existing.version,
                        existing.title,
                        existing.category,
                        existing.summary,
                        existing.content,
                        existing.author_name,
                        existing.updated_at
                    ],
                )?;
            }
            conn.execute(
                r#"
                UPDATE project_docs
                SET parent_id = ?1, sort_order = ?2,
                    title = ?3, category = ?4, context_weight = ?5, summary = ?6, content = ?7,
                    source_room_id = ?8, source_room_name = ?9, source_msg_id = ?10,
                    author_name = ?11, version = ?12, updated_at = ?13
                WHERE id = ?14
                "#,
                params![
                    next_parent_id,
                    next_sort_order,
                    next_title,
                    next_category,
                    next_context_weight,
                    next_summary,
                    next_content,
                    next_room_id,
                    next_room_name,
                    next_msg_id,
                    next_author,
                    next_version,
                    ts,
                    doc_id
                ],
            )?;
            if !is_folder && !existing.is_draft_only() && next_version > 0 {
                conn.execute(
                    r#"
                    INSERT OR REPLACE INTO project_doc_revisions (
                        doc_id, version, title, category, summary, content, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    "#,
                    params![
                        doc_id,
                        next_version,
                        next_title,
                        next_category,
                        next_summary,
                        next_content,
                        next_author,
                        ts
                    ],
                )?;
            }
        }
        self.get(doc_id)
    }

    /// Fetch a stored version snapshot strictly scoped to `root_workspace_id` and published docs.
    pub fn get_revision_in_root(
        &self,
        root_workspace_id: &str,
        doc_id: i64,
        version: i64,
    ) -> AppResult<Option<DocRevision>> {
        if doc_id <= 0 || version <= 0 {
            return Ok(None);
        }
        let conn = self.db.lock();
        let row = conn
            .query_row(
                r#"
                SELECT r.doc_id, r.version, r.title, r.category, r.summary, r.content, r.author_name, r.created_at
                FROM project_doc_revisions r
                INNER JOIN project_docs d ON d.id = r.doc_id
                WHERE r.doc_id = ?1 AND r.version = ?2
                  AND d.root_workspace_id = ?3
                  AND d.node_type != 'folder'
                  AND d.status = 'published'
                "#,
                params![doc_id, version, root_workspace_id],
                |row| {
                    Ok(DocRevision {
                        doc_id: row.get("doc_id")?,
                        version: row.get("version")?,
                        title: row.get("title")?,
                        category: row.get("category")?,
                        summary: row.get("summary")?,
                        content: row.get("content")?,
                        author_name: row.get("author_name").unwrap_or_default(),
                        created_at: row.get("created_at")?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// List stored version snapshots for a published Project Space doc (newest first).
    pub fn list_revisions_in_root(
        &self,
        root_workspace_id: &str,
        doc_id: i64,
        limit: usize,
    ) -> AppResult<Vec<DocRevision>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT r.doc_id, r.version, r.title, r.category, r.summary, r.content, r.author_name, r.created_at
            FROM project_doc_revisions r
            INNER JOIN project_docs d ON d.id = r.doc_id
            WHERE r.doc_id = ?1
              AND d.root_workspace_id = ?2
              AND d.node_type != 'folder'
              AND d.status = 'published'
            ORDER BY r.version DESC
            LIMIT ?3
            "#,
        )?;
        let rows = stmt
            .query_map(params![doc_id, root_workspace_id, limit as i64], |row| {
                Ok(DocRevision {
                    doc_id: row.get("doc_id")?,
                    version: row.get("version")?,
                    title: row.get("title")?,
                    category: row.get("category")?,
                    summary: row.get("summary")?,
                    content: row.get("content")?,
                    author_name: row.get("author_name").unwrap_or_default(),
                    created_at: row.get("created_at")?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete(&self, doc_id: i64) -> AppResult<bool> {
        let Some(existing) = self.get(doc_id)? else {
            return Ok(false);
        };
        let ts = now_epoch();
        let conn = self.db.lock();
        // Safely promote direct children to the deleted node's parent so deleting a folder
        // or parent document never silently destroys nested documents.
        conn.execute(
            "UPDATE project_docs SET parent_id = ?1, updated_at = ?2 WHERE parent_id = ?3",
            params![existing.parent_id, ts, doc_id],
        )?;
        let n = conn.execute("DELETE FROM project_docs WHERE id = ?1", params![doc_id])?;
        if n > 0 {
            let _ = conn.execute(
                "DELETE FROM project_doc_revisions WHERE doc_id = ?1",
                params![doc_id],
            );
            let _ = conn.execute(
                "DELETE FROM project_doc_proposals WHERE doc_id = ?1",
                params![doc_id],
            );
        }
        Ok(n > 0)
    }

    pub fn create_proposal(
        &self,
        input: &CreateProjectDocProposalInput,
    ) -> AppResult<ProjectDocProposal> {
        let ts = now_epoch();
        let title = truncate_chars(input.proposed_title.trim(), 120);
        let summary = truncate_chars(input.proposed_summary.trim(), 80);
        let reason = truncate_chars(input.reason.trim(), 400);
        let content = input.proposed_content.trim();
        let proposal_id = {
            let conn = self.db.lock();
            conn.execute(
                r#"
                INSERT INTO project_doc_proposals (
                    doc_id, root_workspace_id, base_version,
                    author_agent_id, author_name, source_room_id, source_work_order_id,
                    reason, proposed_title, proposed_summary, proposed_content,
                    status, created_at, resolved_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'pending', ?12, 0
                )
                "#,
                params![
                    input.doc_id,
                    input.root_workspace_id.trim(),
                    input.base_version.max(1),
                    input.author_agent_id.trim(),
                    input.author_name.trim(),
                    input.source_room_id.trim(),
                    input.source_work_order_id.trim(),
                    reason,
                    title,
                    summary,
                    content,
                    ts
                ],
            )?;
            conn.last_insert_rowid()
        };
        Ok(self
            .get_proposal(proposal_id)?
            .expect("project doc proposal just inserted"))
    }

    pub fn get_proposal(&self, proposal_id: i64) -> AppResult<Option<ProjectDocProposal>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM project_doc_proposals WHERE id = ?1",
                params![proposal_id],
                decode_project_doc_proposal,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_proposals_in_space(
        &self,
        space_id: &str,
        doc_id: Option<i64>,
        status: Option<&str>,
        limit: usize,
    ) -> AppResult<Vec<ProjectDocProposal>> {
        let conn = self.db.lock();
        let lim = limit.clamp(1, 500) as i64;
        let sid = space_id.trim();
        let normalized_status = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_proposal_status);
        let rows = match (doc_id.filter(|&id| id > 0), normalized_status) {
            (Some(did), Some(st)) => {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT p.* FROM project_doc_proposals p
                    JOIN workspaces w ON w.id = p.root_workspace_id
                    WHERE w.space_id = ?1 AND p.doc_id = ?2 AND p.status = ?3
                    ORDER BY p.created_at DESC, p.id DESC LIMIT ?4
                    "#,
                )?;
                let collected = stmt
                    .query_map(params![sid, did, st, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
            (Some(did), None) => {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT p.* FROM project_doc_proposals p
                    JOIN workspaces w ON w.id = p.root_workspace_id
                    WHERE w.space_id = ?1 AND p.doc_id = ?2
                    ORDER BY p.created_at DESC, p.id DESC LIMIT ?3
                    "#,
                )?;
                let collected = stmt
                    .query_map(params![sid, did, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
            (None, Some(st)) => {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT p.* FROM project_doc_proposals p
                    JOIN workspaces w ON w.id = p.root_workspace_id
                    WHERE w.space_id = ?1 AND p.status = ?2
                    ORDER BY p.created_at DESC, p.id DESC LIMIT ?3
                    "#,
                )?;
                let collected = stmt
                    .query_map(params![sid, st, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT p.* FROM project_doc_proposals p
                    JOIN workspaces w ON w.id = p.root_workspace_id
                    WHERE w.space_id = ?1
                    ORDER BY p.created_at DESC, p.id DESC LIMIT ?2
                    "#,
                )?;
                let collected = stmt
                    .query_map(params![sid, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
        };
        Ok(rows)
    }

    pub fn list_proposals_active_space(
        &self,
        doc_id: Option<i64>,
        status: Option<&str>,
        limit: usize,
    ) -> AppResult<Vec<ProjectDocProposal>> {
        let active_space = self.db.active_space_id();
        self.list_proposals_in_space(&active_space, doc_id, status, limit)
    }

    pub fn list_proposals(
        &self,
        doc_id: Option<i64>,
        status: Option<&str>,
        limit: usize,
    ) -> AppResult<Vec<ProjectDocProposal>> {
        let conn = self.db.lock();
        let lim = limit.clamp(1, 500) as i64;
        let normalized_status = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_proposal_status);
        let rows = match (doc_id.filter(|&id| id > 0), normalized_status) {
            (Some(did), Some(st)) => {
                let mut stmt = conn.prepare(
                    "SELECT * FROM project_doc_proposals WHERE doc_id = ?1 AND status = ?2 ORDER BY created_at DESC, id DESC LIMIT ?3",
                )?;
                let collected = stmt
                    .query_map(params![did, st, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
            (Some(did), None) => {
                let mut stmt = conn.prepare(
                    "SELECT * FROM project_doc_proposals WHERE doc_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2",
                )?;
                let collected = stmt
                    .query_map(params![did, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
            (None, Some(st)) => {
                let mut stmt = conn.prepare(
                    "SELECT * FROM project_doc_proposals WHERE status = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2",
                )?;
                let collected = stmt
                    .query_map(params![st, lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT * FROM project_doc_proposals ORDER BY created_at DESC, id DESC LIMIT ?1",
                )?;
                let collected = stmt
                    .query_map(params![lim], decode_project_doc_proposal)?
                    .collect::<Result<Vec<_>, _>>()?;
                collected
            }
        };
        Ok(rows)
    }

    /// Atomically accept a pending proposal: bump the target formal doc to `vN+1`,
    /// write old & new snapshots into `project_doc_revisions`, and mark the proposal `accepted`
    /// inside a single SQLite transaction without touching manual `draft_*` shadow columns.
    pub fn accept_proposal(&self, proposal_id: i64) -> AppResult<AcceptProjectDocProposalResult> {
        let Some(proposal) = self.get_proposal(proposal_id)? else {
            return Err(AppError::not_found("project_doc.proposal_not_found"));
        };
        if proposal.status != "pending" {
            return Err(AppError::invalid("project_doc.proposal_already_resolved"));
        }
        let Some(existing) = self.get(proposal.doc_id)? else {
            return Err(AppError::not_found("project_doc.not_found"));
        };
        if existing.is_folder() || existing.is_draft_only() {
            return Err(AppError::invalid("project_doc.proposal_target_invalid"));
        }

        let next_title = if !proposal.proposed_title.trim().is_empty() {
            truncate_chars(proposal.proposed_title.trim(), 120)
        } else {
            existing.title.clone()
        };
        let next_content = proposal.proposed_content.trim().to_string();
        let next_summary = if !proposal.proposed_summary.trim().is_empty() {
            derive_doc_summary(&proposal.proposed_summary, &next_content, false)
        } else if existing.summary.trim().is_empty() {
            derive_doc_summary("", &next_content, false)
        } else {
            existing.summary.clone()
        };
        let next_author = if !proposal.author_name.trim().is_empty() {
            proposal.author_name.trim().to_string()
        } else {
            existing.author_name.clone()
        };
        let next_version = existing.version.max(1) + 1;
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            let tx = conn.unchecked_transaction()?;
            let updated_rows = tx.execute(
                "UPDATE project_doc_proposals SET status = 'accepted', resolved_at = ?1 WHERE id = ?2 AND status = 'pending'",
                params![ts, proposal_id],
            )?;
            if updated_rows == 0 {
                return Err(AppError::invalid("project_doc.proposal_already_resolved"));
            }
            if existing.version > 0 {
                tx.execute(
                    r#"
                    INSERT OR IGNORE INTO project_doc_revisions (
                        doc_id, version, title, category, summary, content, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                    "#,
                    params![
                        existing.id,
                        existing.version,
                        existing.title,
                        existing.category,
                        existing.summary,
                        existing.content,
                        existing.author_name,
                        existing.updated_at
                    ],
                )?;
            }
            tx.execute(
                r#"
                UPDATE project_docs
                SET title = ?1,
                    summary = ?2,
                    content = ?3,
                    author_name = ?4,
                    version = ?5,
                    updated_at = ?6
                WHERE id = ?7
                "#,
                params![
                    next_title,
                    next_summary,
                    next_content,
                    next_author,
                    next_version,
                    ts,
                    existing.id
                ],
            )?;
            tx.execute(
                r#"
                INSERT OR REPLACE INTO project_doc_revisions (
                    doc_id, version, title, category, summary, content, author_name, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                "#,
                params![
                    existing.id,
                    next_version,
                    next_title,
                    existing.category,
                    next_summary,
                    next_content,
                    next_author,
                    ts
                ],
            )?;
            tx.commit()?;
        }

        let updated_doc = self
            .get(existing.id)?
            .ok_or_else(|| AppError::not_found("project_doc.not_found"))?;
        let resolved_proposal = self
            .get_proposal(proposal_id)?
            .ok_or_else(|| AppError::not_found("project_doc.proposal_not_found"))?;
        Ok(AcceptProjectDocProposalResult {
            doc: updated_doc,
            proposal: resolved_proposal,
        })
    }

    pub fn reject_proposal(&self, proposal_id: i64) -> AppResult<ProjectDocProposal> {
        let Some(proposal) = self.get_proposal(proposal_id)? else {
            return Err(AppError::not_found("project_doc.proposal_not_found"));
        };
        if proposal.status != "pending" {
            return Err(AppError::invalid("project_doc.proposal_already_resolved"));
        }
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            let updated_rows = conn.execute(
                "UPDATE project_doc_proposals SET status = 'rejected', resolved_at = ?1 WHERE id = ?2 AND status = 'pending'",
                params![ts, proposal_id],
            )?;
            if updated_rows == 0 {
                return Err(AppError::invalid("project_doc.proposal_already_resolved"));
            }
        }
        self.get_proposal(proposal_id)?
            .ok_or_else(|| AppError::not_found("project_doc.proposal_not_found"))
    }
}
