use rusqlite::{params, OptionalExtension, Row};

use crate::domain::project_doc::{
    normalize_doc_category, normalize_doc_node_type, CreateProjectDocInput, ProjectDoc,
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
    Ok(ProjectDoc {
        id: row.get("id")?,
        root_workspace_id: row.get("root_workspace_id")?,
        parent_id: row.get("parent_id").unwrap_or(None),
        node_type: normalize_doc_node_type(&raw_node_type).to_string(),
        sort_order: row.get("sort_order").unwrap_or(0),
        title: row.get("title")?,
        category: row.get("category")?,
        summary: row.get("summary")?,
        content: row.get("content")?,
        source_workspace_id: row.get("source_workspace_id")?,
        source_workspace_name: row.get("source_workspace_name")?,
        source_room_id: row.get("source_room_id")?,
        source_room_name: row.get("source_room_name")?,
        source_msg_id: row.get("source_msg_id")?,
        author_name: row.get("author_name")?,
        version: row.get("version")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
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

    /// Strict root-project scoped lookup used by Agent `[READ_DOC: #id]` retrieval
    /// so cross-project access is structurally impossible.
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
        let category = if is_folder {
            "design"
        } else {
            normalize_doc_category(&input.category)
        };
        let title = truncate_chars(input.title.trim(), 120);
        let content = input.content.trim();
        let summary = derive_doc_summary(&input.summary, content, is_folder);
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
                    author_name, version, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 1, ?15, ?16)
                "#,
                params![
                    root_id,
                    validated_parent,
                    node_type,
                    sort_order,
                    title,
                    category,
                    summary,
                    content,
                    source_workspace_id.trim(),
                    source_workspace_name.trim(),
                    input.source_room_id.trim(),
                    input.source_room_name.trim(),
                    input.source_msg_id,
                    input.author_name.trim(),
                    ts,
                    ts
                ],
            )?;
            conn.last_insert_rowid()
        };
        Ok(self.get(doc_id)?.expect("project doc just inserted"))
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
            conn.execute(
                r#"
                UPDATE project_docs
                SET parent_id = ?1, sort_order = ?2,
                    title = ?3, category = ?4, summary = ?5, content = ?6,
                    source_room_id = ?7, source_room_name = ?8, source_msg_id = ?9,
                    author_name = ?10, version = ?11, updated_at = ?12
                WHERE id = ?13
                "#,
                params![
                    next_parent_id,
                    next_sort_order,
                    next_title,
                    next_category,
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
        }
        self.get(doc_id)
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
        Ok(n > 0)
    }
}
