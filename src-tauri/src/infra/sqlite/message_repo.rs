use rusqlite::{params, OptionalExtension};
use serde_json::{Map, Value};

use crate::domain::message::{Attachment, Message};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct MessageRepo {
    db: Database,
}

impl MessageRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        room_id: &str,
        sender_type: &str,
        sender_id: &str,
        sender_name: &str,
        content: &str,
        attachments: &[Attachment],
        mentions: &[String],
        meta: &Map<String, Value>,
        created_at: Option<f64>,
    ) -> AppResult<Message> {
        let ts = created_at.filter(|t| *t > 0.0).unwrap_or_else(now_epoch);
        let att_json = serde_json::to_string(attachments)?;
        let mentions_json = serde_json::to_string(mentions)?;
        let meta_json = serde_json::to_string(meta)?;
        let is_internal_routing = sender_type == "system"
            && meta
                .get("is_admin_routing")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        let is_imported = meta
            .get("imported")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let conn = self.db.lock();
        let dissolved_at: Option<f64> = conn
            .query_row(
                "SELECT dissolved_at FROM rooms WHERE id = ?1",
                params![room_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if dissolved_at.is_some() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        conn.execute(
            r#"
            INSERT INTO messages (
                room_id, sender_type, sender_id, sender_name, content,
                attachments_json, mentions_json, meta_json, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            "#,
            params![
                room_id,
                sender_type,
                sender_id,
                sender_name,
                content,
                att_json,
                mentions_json,
                meta_json,
                ts
            ],
        )?;
        let msg_id = conn.last_insert_rowid();
        if !is_internal_routing {
            if sender_type == "user" && !is_imported {
                conn.execute(
                    "UPDATE rooms SET updated_at = ?1, last_read_msg_id = MAX(last_read_msg_id, ?2) WHERE id = ?3",
                    params![ts, msg_id, room_id],
                )?;
            } else {
                conn.execute(
                    "UPDATE rooms SET updated_at = ?1 WHERE id = ?2",
                    params![ts, room_id],
                )?;
            }
        }
        let msg = conn.query_row(
            "SELECT * FROM messages WHERE id = ?1",
            params![msg_id],
            Database::decode_message,
        )?;
        Ok(msg)
    }

    /// Append the single read-only archive tombstone notice to a dissolved room and keep
    /// `last_read_msg_id` caught up so the notice never produces unread badges.
    pub fn add_dissolution_notice(
        &self,
        room_id: &str,
        content: &str,
        meta: &Map<String, Value>,
    ) -> AppResult<Message> {
        let ts = now_epoch();
        let meta_json = serde_json::to_string(meta)?;
        let conn = self.db.lock();
        let dissolved_at: Option<f64> = conn
            .query_row(
                "SELECT dissolved_at FROM rooms WHERE id = ?1",
                params![room_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if dissolved_at.is_none() {
            return Err(AppError::invalid("room.not_dissolved"));
        }
        conn.execute(
            r#"
            INSERT INTO messages (
                room_id, sender_type, sender_id, sender_name, content,
                attachments_json, mentions_json, meta_json, created_at
            ) VALUES (?1, 'system', 'system', '系统', ?2, '[]', '[]', ?3, ?4)
            "#,
            params![room_id, content, meta_json, ts],
        )?;
        let msg_id = conn.last_insert_rowid();
        conn.execute(
            "UPDATE rooms SET updated_at = ?1, last_read_msg_id = MAX(last_read_msg_id, ?2) WHERE id = ?3",
            params![ts, msg_id, room_id],
        )?;
        let msg = conn.query_row(
            "SELECT * FROM messages WHERE id = ?1",
            params![msg_id],
            Database::decode_message,
        )?;
        Ok(msg)
    }

    pub fn list(&self, room_id: &str, after_id: i64, limit: i64) -> AppResult<Vec<Message>> {
        let conn = self.db.lock();
        let rows = if after_id > 0 {
            let mut stmt = conn.prepare(
                "SELECT * FROM messages WHERE room_id = ?1 AND id > ?2 ORDER BY id ASC LIMIT ?3",
            )?;
            let out = stmt
                .query_map(params![room_id, after_id, limit], Database::decode_message)?
                .collect::<Result<Vec<_>, _>>()?;
            out
        } else {
            let mut stmt = conn.prepare(
                r#"
                SELECT * FROM (
                    SELECT * FROM messages WHERE room_id = ?1 ORDER BY id DESC LIMIT ?2
                ) ORDER BY id ASC
                "#,
            )?;
            let out = stmt
                .query_map(params![room_id, limit], Database::decode_message)?
                .collect::<Result<Vec<_>, _>>()?;
            out
        };
        Ok(rows)
    }

    pub fn get(&self, msg_id: i64) -> AppResult<Option<Message>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM messages WHERE id = ?1",
                params![msg_id],
                Database::decode_message,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_imported_recent(&self, room_id: &str, limit: i64) -> AppResult<Vec<Message>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM (
                SELECT * FROM messages
                WHERE room_id = ?1 AND sender_type != 'system'
                ORDER BY id DESC LIMIT ?2
            ) ORDER BY id ASC
            "#,
        )?;
        let rows = stmt
            .query_map(params![room_id, limit], Database::decode_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
