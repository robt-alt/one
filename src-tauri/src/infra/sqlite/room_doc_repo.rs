use rusqlite::{params, OptionalExtension, Row};

use crate::domain::doc_diff::DocRevision;
use crate::domain::project_doc::normalize_doc_category;
use crate::domain::room_doc::{
    normalize_room_doc_relation, CreateRoomDocInput, RoomDoc, UpdateRoomDocInput,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::text::{clean_short, truncate_chars};
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct RoomDocRepo {
    db: Database,
}

fn derive_room_doc_summary(raw_summary: &str, content: &str) -> String {
    let trimmed = raw_summary.trim();
    if !trimmed.is_empty() {
        return truncate_chars(trimmed, 96);
    }
    if content.trim().is_empty() {
        return String::new();
    }
    let first_line = content
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '>', ' ']).trim())
        .find(|l| !l.is_empty() && !l.starts_with("```"))
        .unwrap_or_else(|| content.trim());
    clean_short(first_line, 72, "[文档]")
}

fn decode_room_doc(row: &Row<'_>) -> rusqlite::Result<RoomDoc> {
    Ok(RoomDoc {
        id: row.get("id")?,
        room_id: row.get("room_id")?,
        title: row.get("title")?,
        category: row.get("category")?,
        summary: row.get("summary")?,
        content: row.get("content")?,
        author_agent_id: row.get("author_agent_id").unwrap_or_default(),
        author_name: row.get("author_name").unwrap_or_default(),
        source_msg_id: row.get("source_msg_id").unwrap_or(None),
        parent_doc_id: row.get("parent_doc_id").unwrap_or(None),
        relation: row.get("relation").unwrap_or_default(),
        version: row.get("version").unwrap_or(1),
        promoted_project_doc_id: row.get("promoted_project_doc_id").unwrap_or(None),
        promoted_version: row.get("promoted_version").unwrap_or(0),
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

impl RoomDocRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn list_by_room(&self, room_id: &str, limit: usize) -> AppResult<Vec<RoomDoc>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM room_docs WHERE room_id = ?1 ORDER BY updated_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![room_id, limit as i64], decode_room_doc)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, doc_id: i64) -> AppResult<Option<RoomDoc>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM room_docs WHERE id = ?1",
                params![doc_id],
                decode_room_doc,
            )
            .optional()?;
        Ok(row)
    }

    /// Strict room-scoped lookup reusing the caller's transaction/connection (P2-2).
    pub fn get_in_room_in_tx(
        conn: &rusqlite::Connection,
        room_id: &str,
        doc_id: i64,
    ) -> AppResult<Option<RoomDoc>> {
        let row = conn
            .query_row(
                "SELECT * FROM room_docs WHERE id = ?1 AND room_id = ?2",
                params![doc_id, room_id],
                decode_room_doc,
            )
            .optional()?;
        Ok(row)
    }

    /// Transactional create reusing the caller's connection so room docs, messages, and
    /// execution receipts commit atomically in a single `write_tx` (P2-2 / N-P0-07).
    pub fn create_in_tx(
        conn: &rusqlite::Connection,
        room_id: &str,
        input: &CreateRoomDocInput,
        ts: f64,
    ) -> AppResult<RoomDoc> {
        let rid = room_id.trim();
        let title = truncate_chars(input.title.trim(), 120);
        let category = normalize_doc_category(&input.category);
        let content = input.content.trim();
        let summary = derive_room_doc_summary(&input.summary, content);
        let valid_parent = match input.parent_doc_id.filter(|&pid| pid > 0) {
            Some(pid) if Self::is_valid_parent_in_room(conn, rid, None, pid)? => Some(pid),
            _ => None,
        };
        let relation = if valid_parent.is_some() {
            normalize_room_doc_relation(&input.relation).to_string()
        } else {
            String::new()
        };
        conn.execute(
            r#"
            INSERT INTO room_docs (
                room_id, title, category, summary, content,
                author_agent_id, author_name, source_msg_id,
                parent_doc_id, relation,
                version, promoted_project_doc_id, promoted_version,
                created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, NULL, 0, ?11, ?12)
            "#,
            params![
                rid,
                title,
                category,
                summary,
                content,
                input.author_agent_id.trim(),
                input.author_name.trim(),
                input.source_msg_id,
                valid_parent,
                relation,
                ts,
                ts
            ],
        )?;
        let inserted_id = conn.last_insert_rowid();
        conn.execute(
            r#"
            INSERT OR REPLACE INTO room_doc_revisions (
                doc_id, version, title, category, summary, content,
                author_agent_id, author_name, created_at
            ) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
            params![
                inserted_id,
                title,
                category,
                summary,
                content,
                input.author_agent_id.trim(),
                input.author_name.trim(),
                ts
            ],
        )?;
        Ok(Self::get_in_room_in_tx(conn, rid, inserted_id)?.expect("room doc just inserted"))
    }

    /// Transactional source_msg_id backfill preserving existing source links (P2-2).
    pub fn bind_source_msg_id_in_tx(
        conn: &rusqlite::Connection,
        room_id: &str,
        doc_id: i64,
        msg_id: i64,
    ) -> AppResult<()> {
        conn.execute(
            "UPDATE room_docs SET source_msg_id = ?1 WHERE id = ?2 AND room_id = ?3 AND source_msg_id IS NULL",
            params![msg_id, doc_id, room_id],
        )?;
        Ok(())
    }

    /// Strict room-scoped lookup so one room can never read or modify another room's documents.
    pub fn get_in_room(&self, room_id: &str, doc_id: i64) -> AppResult<Option<RoomDoc>> {
        let conn = self.db.lock();
        Self::get_in_room_in_tx(&conn, room_id, doc_id)
    }

    /// Verify that `parent_id` exists strictly within `room_id`, is not `self_id`, and does not
    /// form an ancestor cycle.
    fn is_valid_parent_in_room(
        conn: &rusqlite::Connection,
        room_id: &str,
        self_id: Option<i64>,
        parent_id: i64,
    ) -> AppResult<bool> {
        if parent_id <= 0 || self_id == Some(parent_id) {
            return Ok(false);
        }
        let mut cursor = Some(parent_id);
        let mut depth = 0usize;
        while let Some(cur) = cursor {
            if depth >= 32 {
                return Ok(false);
            }
            let row: Option<Option<i64>> = conn
                .query_row(
                    "SELECT parent_doc_id FROM room_docs WHERE id = ?1 AND room_id = ?2",
                    params![cur, room_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(next_parent) = row else {
                return Ok(false);
            };
            if self_id.is_some() && next_parent == self_id {
                return Ok(false);
            }
            if next_parent == Some(parent_id) {
                return Ok(false);
            }
            cursor = next_parent;
            depth += 1;
        }
        Ok(true)
    }

    pub fn create(&self, room_id: &str, input: &CreateRoomDocInput) -> AppResult<RoomDoc> {
        let ts = now_epoch();
        let rid = room_id.trim();
        let title = truncate_chars(input.title.trim(), 120);
        let category = normalize_doc_category(&input.category);
        let content = input.content.trim();
        let summary = derive_room_doc_summary(&input.summary, content);

        let doc_id = {
            let conn = self.db.lock();
            let valid_parent = match input.parent_doc_id.filter(|&pid| pid > 0) {
                Some(pid) if Self::is_valid_parent_in_room(&conn, rid, None, pid)? => Some(pid),
                _ => None,
            };
            let relation = if valid_parent.is_some() {
                normalize_room_doc_relation(&input.relation).to_string()
            } else {
                String::new()
            };
            conn.execute(
                r#"
                INSERT INTO room_docs (
                    room_id, title, category, summary, content,
                    author_agent_id, author_name, source_msg_id,
                    parent_doc_id, relation,
                    version, promoted_project_doc_id, promoted_version,
                    created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, NULL, 0, ?11, ?12)
                "#,
                params![
                    rid,
                    title,
                    category,
                    summary,
                    content,
                    input.author_agent_id.trim(),
                    input.author_name.trim(),
                    input.source_msg_id,
                    valid_parent,
                    relation,
                    ts,
                    ts
                ],
            )?;
            let inserted_id = conn.last_insert_rowid();
            conn.execute(
                r#"
                INSERT OR REPLACE INTO room_doc_revisions (
                    doc_id, version, title, category, summary, content,
                    author_agent_id, author_name, created_at
                ) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                "#,
                params![
                    inserted_id,
                    title,
                    category,
                    summary,
                    content,
                    input.author_agent_id.trim(),
                    input.author_name.trim(),
                    ts
                ],
            )?;
            inserted_id
        };
        Ok(self.get(doc_id)?.expect("room doc just inserted"))
    }

    pub fn update(
        &self,
        room_id: &str,
        doc_id: i64,
        patch: &UpdateRoomDocInput,
    ) -> AppResult<Option<RoomDoc>> {
        let Some(existing) = self.get_in_room(room_id, doc_id)? else {
            return Ok(None);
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
            Some(s) => derive_room_doc_summary(s, &next_content),
            None if next_content != existing.content && existing.summary.trim().is_empty() => {
                derive_room_doc_summary("", &next_content)
            }
            None => existing.summary.clone(),
        };
        let next_author_id = patch
            .author_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.author_agent_id);
        let next_author_name = patch
            .author_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.author_name);

        let content_changed = next_title != existing.title
            || next_category != existing.category
            || next_summary != existing.summary
            || next_content != existing.content;
        let next_version = match patch.bump_version {
            Some(false) => existing.version,
            Some(true) => existing.version + 1,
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
            let next_parent_doc_id = match patch.parent_doc_id {
                None => existing.parent_doc_id,
                Some(None) => None,
                Some(Some(pid)) => {
                    if !Self::is_valid_parent_in_room(&conn, room_id, Some(doc_id), pid)? {
                        return Err(AppError::invalid("room_doc.invalid_parent"));
                    }
                    Some(pid)
                }
            };
            let next_relation = if next_parent_doc_id.is_some() {
                match patch.relation.as_deref() {
                    Some(r) => normalize_room_doc_relation(r).to_string(),
                    None if existing.relation.trim().is_empty() => "derived".to_string(),
                    None => normalize_room_doc_relation(&existing.relation).to_string(),
                }
            } else {
                String::new()
            };
            // Preserve existing version snapshot before overwriting (defensive if DB pre-dated revisions)
            if existing.version > 0 {
                conn.execute(
                    r#"
                    INSERT OR IGNORE INTO room_doc_revisions (
                        doc_id, version, title, category, summary, content,
                        author_agent_id, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                    "#,
                    params![
                        doc_id,
                        existing.version,
                        existing.title,
                        existing.category,
                        existing.summary,
                        existing.content,
                        existing.author_agent_id,
                        existing.author_name,
                        existing.updated_at
                    ],
                )?;
            }
            conn.execute(
                r#"
                UPDATE room_docs
                SET title = ?1,
                    category = ?2,
                    summary = ?3,
                    content = ?4,
                    author_agent_id = ?5,
                    author_name = ?6,
                    parent_doc_id = ?7,
                    relation = ?8,
                    version = ?9,
                    updated_at = ?10
                WHERE id = ?11 AND room_id = ?12
                "#,
                params![
                    next_title,
                    next_category,
                    next_summary,
                    next_content,
                    next_author_id,
                    next_author_name,
                    next_parent_doc_id,
                    next_relation,
                    next_version,
                    ts,
                    doc_id,
                    room_id
                ],
            )?;
            if next_version > 0 {
                conn.execute(
                    r#"
                    INSERT OR REPLACE INTO room_doc_revisions (
                        doc_id, version, title, category, summary, content,
                        author_agent_id, author_name, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                    "#,
                    params![
                        doc_id,
                        next_version,
                        next_title,
                        next_category,
                        next_summary,
                        next_content,
                        next_author_id,
                        next_author_name,
                        ts
                    ],
                )?;
            }
        }
        self.get_in_room(room_id, doc_id)
    }

    /// Fetch a stored version snapshot strictly scoped to `room_id`.
    pub fn get_revision_in_room(
        &self,
        room_id: &str,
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
                FROM room_doc_revisions r
                INNER JOIN room_docs d ON d.id = r.doc_id
                WHERE r.doc_id = ?1 AND r.version = ?2 AND d.room_id = ?3
                "#,
                params![doc_id, version, room_id],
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

    /// List stored version snapshots for a room doc (newest first), strictly scoped to `room_id`.
    pub fn list_revisions_in_room(
        &self,
        room_id: &str,
        doc_id: i64,
        limit: usize,
    ) -> AppResult<Vec<DocRevision>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT r.doc_id, r.version, r.title, r.category, r.summary, r.content, r.author_name, r.created_at
            FROM room_doc_revisions r
            INNER JOIN room_docs d ON d.id = r.doc_id
            WHERE r.doc_id = ?1 AND d.room_id = ?2
            ORDER BY r.version DESC
            LIMIT ?3
            "#,
        )?;
        let rows = stmt
            .query_map(params![doc_id, room_id, limit as i64], |row| {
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

    pub fn bind_source_msg_id(&self, room_id: &str, doc_ids: &[i64], msg_id: i64) -> AppResult<()> {
        if doc_ids.is_empty() || msg_id <= 0 {
            return Ok(());
        }
        let conn = self.db.lock();
        for &doc_id in doc_ids {
            conn.execute(
                "UPDATE room_docs SET source_msg_id = COALESCE(source_msg_id, ?1) WHERE id = ?2 AND room_id = ?3",
                params![msg_id, doc_id, room_id],
            )?;
        }
        Ok(())
    }

    pub fn mark_promoted(
        &self,
        room_id: &str,
        doc_id: i64,
        project_doc_id: i64,
        promoted_version: i64,
    ) -> AppResult<Option<RoomDoc>> {
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE room_docs
                SET promoted_project_doc_id = ?1,
                    promoted_version = ?2
                WHERE id = ?3 AND room_id = ?4
                "#,
                params![project_doc_id, promoted_version, doc_id, room_id],
            )?;
        }
        self.get_in_room(room_id, doc_id)
    }

    /// Clear promotion link if the target formal Project Space doc is later deleted.
    /// Returns affected room IDs so callers can emit `RoomDocsChanged`.
    pub fn clear_promoted_project_doc(&self, project_doc_id: i64) -> AppResult<Vec<String>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT room_id FROM room_docs WHERE promoted_project_doc_id = ?1",
        )?;
        let rooms: Vec<String> = stmt
            .query_map(params![project_doc_id], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if !rooms.is_empty() {
            conn.execute(
                "UPDATE room_docs SET promoted_project_doc_id = NULL, promoted_version = 0 WHERE promoted_project_doc_id = ?1",
                params![project_doc_id],
            )?;
        }
        Ok(rooms)
    }

    pub fn delete(&self, room_id: &str, doc_id: i64) -> AppResult<bool> {
        let conn = self.db.lock();
        // Safely detach any child docs derived from this doc before deleting it.
        conn.execute(
            "UPDATE room_docs SET parent_doc_id = NULL, relation = '' WHERE room_id = ?1 AND parent_doc_id = ?2",
            params![room_id, doc_id],
        )?;
        let n = conn.execute(
            "DELETE FROM room_docs WHERE id = ?1 AND room_id = ?2",
            params![doc_id, room_id],
        )?;
        if n > 0 {
            let _ = conn.execute(
                "DELETE FROM room_doc_revisions WHERE doc_id = ?1",
                params![doc_id],
            );
        }
        Ok(n > 0)
    }
}
