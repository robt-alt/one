use rusqlite::{params, OptionalExtension};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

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

    /// Replace an existing message's content, mentions, and metadata in place (used by failed-turn
    /// retry regeneration so the original slot updates cleanly without leaving stale error bubbles).
    pub fn update_in_place(
        &self,
        room_id: &str,
        msg_id: i64,
        sender_name: &str,
        content: &str,
        mentions: &[String],
        meta: &Map<String, Value>,
    ) -> AppResult<Message> {
        let ts = now_epoch();
        let mentions_json = serde_json::to_string(mentions)?;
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
        if dissolved_at.is_some() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let changed = conn.execute(
            r#"
            UPDATE messages
            SET sender_name = ?1,
                content = ?2,
                mentions_json = ?3,
                meta_json = ?4,
                created_at = ?5
            WHERE id = ?6 AND room_id = ?7
            "#,
            params![sender_name, content, mentions_json, meta_json, ts, msg_id, room_id],
        )?;
        if changed == 0 {
            return Err(AppError::not_found("message.not_found"));
        }
        conn.execute(
            "UPDATE rooms SET updated_at = MAX(updated_at, ?1) WHERE id = ?2",
            params![ts, room_id],
        )?;
        let msg = conn.query_row(
            "SELECT * FROM messages WHERE id = ?1",
            params![msg_id],
            Database::decode_message,
        )?;
        Ok(msg)
    }

    /// Update only a message's metadata (and optionally its content) without altering its timestamp.
    pub fn update_meta_in_place(
        &self,
        room_id: &str,
        msg_id: i64,
        content: Option<&str>,
        meta: &Map<String, Value>,
    ) -> AppResult<Message> {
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
        if dissolved_at.is_some() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let changed = if let Some(new_content) = content {
            conn.execute(
                "UPDATE messages SET content = ?1, meta_json = ?2 WHERE id = ?3 AND room_id = ?4",
                params![new_content, meta_json, msg_id, room_id],
            )?
        } else {
            conn.execute(
                "UPDATE messages SET meta_json = ?1 WHERE id = ?2 AND room_id = ?3",
                params![meta_json, msg_id, room_id],
            )?
        };
        if changed == 0 {
            return Err(AppError::not_found("message.not_found"));
        }
        let msg = conn.query_row(
            "SELECT * FROM messages WHERE id = ?1",
            params![msg_id],
            Database::decode_message,
        )?;
        Ok(msg)
    }

    /// True when at least one substantive (non-reroute, non-error) agent reply has already been
    /// persisted for `trace_id` in `room_id`.
    pub fn has_substantive_agent_reply_for_trace(
        &self,
        room_id: &str,
        trace_id: i64,
    ) -> AppResult<bool> {
        let conn = self.db.lock();
        let count: i64 = conn.query_row(
            r#"
            SELECT COUNT(*) FROM messages
            WHERE room_id = ?1
              AND sender_type = 'agent'
              AND CAST(COALESCE(json_extract(meta_json, '$.trace_id'), 0) AS INTEGER) = ?2
              AND COALESCE(json_extract(meta_json, '$.is_reroute'), 0) = 0
              AND COALESCE(json_extract(meta_json, '$.is_error'), 0) = 0
            "#,
            params![room_id, trace_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    /// True when a goal-shift confirmation prompt has already been created for `trigger_msg_id`.
    pub fn has_goal_shift_prompt_for_trace(
        &self,
        room_id: &str,
        trigger_msg_id: i64,
    ) -> AppResult<bool> {
        let conn = self.db.lock();
        let count: i64 = conn.query_row(
            r#"
            SELECT COUNT(*) FROM messages
            WHERE room_id = ?1
              AND sender_type = 'system'
              AND COALESCE(json_extract(meta_json, '$.is_goal_shift_prompt'), 0) = 1
              AND CAST(COALESCE(json_extract(meta_json, '$.goal_shift.trigger_msg_id'), 0) AS INTEGER) = ?2
            "#,
            params![room_id, trigger_msg_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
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

    /// Merge JSON keys into an existing message's `meta_json` (e.g. updating live status on a
    /// parent-room Huddle Progress Card without inserting duplicate system lines).
    pub fn patch_meta(&self, msg_id: i64, patch: &Map<String, Value>) -> AppResult<Option<Message>> {
        let conn = self.db.lock();
        let existing = conn
            .query_row(
                "SELECT * FROM messages WHERE id = ?1",
                params![msg_id],
                Database::decode_message,
            )
            .optional()?;
        let Some(mut msg) = existing else {
            return Ok(None);
        };
        for (k, v) in patch {
            msg.meta.insert(k.clone(), v.clone());
        }
        let meta_json = serde_json::to_string(&msg.meta)?;
        conn.execute(
            "UPDATE messages SET meta_json = ?1 WHERE id = ?2",
            params![meta_json, msg_id],
        )?;
        let fresh = conn
            .query_row(
                "SELECT * FROM messages WHERE id = ?1",
                params![msg_id],
                Database::decode_message,
            )
            .optional()?;
        Ok(fresh)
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

    /// Fetch cross-topic unread visible messages strictly after `after_id` (chronological order),
    /// excluding internal admin-routing traces and optionally skipping messages already authored
    /// by `exclude_sender_id` (used when catching up after a concurrent parallel wave).
    pub fn list_unread_visible_for_member(
        &self,
        room_id: &str,
        after_id: i64,
        exclude_sender_id: Option<&str>,
        limit: i64,
    ) -> AppResult<Vec<Message>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM (
                SELECT * FROM messages
                WHERE room_id = ?1
                  AND id > ?2
                  AND sender_type != 'system'
                  AND (?3 = '' OR sender_id != ?3)
                ORDER BY id DESC LIMIT ?4
            ) ORDER BY id ASC
            "#,
        )?;
        let ex = exclude_sender_id.unwrap_or("");
        let rows = stmt
            .query_map(params![room_id, after_id, ex, limit.clamp(1, 200)], Database::decode_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Fetch the latest `limit` visible non-system messages in chronological order
    /// (used for brand-new members or freshly reset sessions).
    pub fn list_recent_visible(&self, room_id: &str, limit: i64) -> AppResult<Vec<Message>> {
        self.list_imported_recent(room_id, limit.clamp(1, 100))
    }

    /// Fetch the latest `limit` visible non-system messages strictly after `after_id` (chronological order),
    /// ensuring fresh/reset sessions stay scoped to the active milestone phase.
    pub fn list_recent_visible_after(
        &self,
        room_id: &str,
        after_id: i64,
        limit: i64,
    ) -> AppResult<Vec<Message>> {
        if after_id <= 0 {
            return self.list_recent_visible(room_id, limit);
        }
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM (
                SELECT * FROM messages
                WHERE room_id = ?1
                  AND id > ?2
                  AND sender_type != 'system'
                ORDER BY id DESC LIMIT ?3
            ) ORDER BY id ASC
            "#,
        )?;
        let rows = stmt
            .query_map(params![room_id, after_id, limit.clamp(1, 100)], Database::decode_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Return the latest message ID (visible or system) in `room_id`, or `0` if empty.
    pub fn latest_msg_id(&self, room_id: &str) -> AppResult<i64> {
        let conn = self.db.lock();
        let max_id: i64 = conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM messages WHERE room_id = ?1",
            params![room_id],
            |r| r.get(0),
        )?;
        Ok(max_id)
    }

    /// List messages (including work-delivery system notices, excluding admin routing traces)
    /// in `[start_msg_id..=end_msg_id]` for milestone closing summaries.
    pub fn list_range_for_milestone(
        &self,
        room_id: &str,
        start_msg_id: i64,
        end_msg_id: i64,
        max_items: i64,
    ) -> AppResult<Vec<Message>> {
        let (lo, hi) = if start_msg_id <= end_msg_id {
            (start_msg_id.max(1), end_msg_id.max(1))
        } else {
            (end_msg_id.max(1), start_msg_id.max(1))
        };
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM (
                SELECT * FROM messages
                WHERE room_id = ?1
                  AND id >= ?2
                  AND id <= ?3
                ORDER BY id DESC
                LIMIT ?4
            ) ORDER BY id ASC
            "#,
        )?;
        let rows = stmt
            .query_map(params![room_id, lo, hi, max_items.clamp(1, 120)], Database::decode_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Check whether another participant inserted any visible message in `(after_id, before_id)`
    /// while `self_agent_id` was thinking (prevents concurrent parallel waves from skipping teammate messages).
    pub fn has_intervening_visible_messages(
        &self,
        room_id: &str,
        after_id: i64,
        before_id: i64,
        self_agent_id: &str,
    ) -> AppResult<bool> {
        if before_id <= after_id + 1 {
            return Ok(false);
        }
        let conn = self.db.lock();
        let count: i64 = conn.query_row(
            r#"
            SELECT COUNT(*) FROM messages
            WHERE room_id = ?1
              AND id > ?2
              AND id < ?3
              AND sender_type != 'system'
              AND sender_id != ?4
            "#,
            params![room_id, after_id, before_id, self_agent_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    /// Fetch visible messages in `[start_msg_id, end_msg_id]` strictly locked to `room_id`.
    pub fn list_range(
        &self,
        room_id: &str,
        start_msg_id: i64,
        end_msg_id: i64,
        max_items: i64,
    ) -> AppResult<Vec<Message>> {
        let (lo, hi) = if start_msg_id <= end_msg_id {
            (start_msg_id.max(1), end_msg_id.max(1))
        } else {
            (end_msg_id.max(1), start_msg_id.max(1))
        };
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM messages
            WHERE room_id = ?1
              AND id >= ?2
              AND id <= ?3
              AND sender_type != 'system'
            ORDER BY id ASC
            LIMIT ?4
            "#,
        )?;
        let rows = stmt
            .query_map(params![room_id, lo, hi, max_items.clamp(1, 80)], Database::decode_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Search a room's full history via SQLite FTS5 (`trigram` + native Okapi `bm25()`),
    /// with automatic escaped `LIKE` fallback for short queries (`< 3` chars, e.g. 2-char Chinese words).
    pub fn search_room_history(
        &self,
        room_id: &str,
        query: &str,
        limit: usize,
    ) -> AppResult<Vec<Message>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 30);
        let terms = split_search_terms(trimmed);
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let long_terms: Vec<&str> = terms
            .iter()
            .map(String::as_str)
            .filter(|t| t.chars().count() >= 3)
            .collect();

        let conn = self.db.lock();
        let mut results: Vec<Message> = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();

        let mut fts_errored = false;
        if !long_terms.is_empty() {
            let fts_expr = long_terms
                .iter()
                .take(8)
                .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" OR ");
            match conn.prepare(
                r#"
                SELECT m.*
                FROM messages_fts
                JOIN messages m ON m.id = messages_fts.rowid
                WHERE messages_fts MATCH ?1
                  AND messages_fts.room_id = ?2
                  AND m.sender_type != 'system'
                ORDER BY bm25(messages_fts) ASC, m.id DESC
                LIMIT ?3
                "#,
            ) {
                Ok(mut stmt) => {
                    match stmt.query_map(
                        params![fts_expr, room_id, limit as i64],
                        Database::decode_message,
                    ) {
                        Ok(iter) => {
                            for msg in iter.flatten() {
                                if seen_ids.insert(msg.id) {
                                    results.push(msg);
                                }
                            }
                        }
                        Err(_) => fts_errored = true,
                    }
                }
                Err(_) => fts_errored = true,
            }
        }

        // Short-term (<3 chars) or error-fallback LIKE match strictly scoped to `room_id`.
        if results.len() < limit {
            let fallback_terms: Vec<&str> = if long_terms.is_empty() || fts_errored {
                terms.iter().map(String::as_str).take(6).collect()
            } else {
                terms
                    .iter()
                    .map(String::as_str)
                    .filter(|t| t.chars().count() < 3)
                    .take(4)
                    .collect()
            };
            for term in fallback_terms {
                if results.len() >= limit {
                    break;
                }
                let pat = format!("%{}%", escape_like(term));
                let rem = (limit - results.len()) as i64;
                let mut stmt = conn.prepare(
                    r#"
                    SELECT * FROM messages
                    WHERE room_id = ?1
                      AND sender_type != 'system'
                      AND (content LIKE ?2 ESCAPE '\' OR sender_name LIKE ?2 ESCAPE '\')
                    ORDER BY id DESC
                    LIMIT ?3
                    "#,
                )?;
                let rows = stmt
                    .query_map(params![room_id, pat, rem], Database::decode_message)?
                    .collect::<Result<Vec<_>, _>>()?;
                for msg in rows {
                    if seen_ids.insert(msg.id) {
                        results.push(msg);
                    }
                }
            }
        }

        Ok(results)
    }

    /// Return 1-based FTS5 BM25 ranks (`msg_id -> rank`) for a room query, consumed by `memory_scorer`.
    pub fn search_bm25_ranks(
        &self,
        room_id: &str,
        query: &str,
        limit: usize,
    ) -> AppResult<HashMap<i64, usize>> {
        let hits = self.search_room_history(room_id, query, limit)?;
        let mut ranks = HashMap::with_capacity(hits.len());
        for (idx, msg) in hits.into_iter().enumerate() {
            ranks.insert(msg.id, idx + 1);
        }
        Ok(ranks)
    }
}

fn split_search_terms(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in raw.split(|c: char| c.is_whitespace() || ",，。！？!?；;、()（）[]【】\"'`".contains(c)) {
        let clean = part.trim();
        if clean.chars().count() >= 2 {
            let key = clean.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(clean.to_string());
            }
        }
    }
    if out.is_empty() && !raw.trim().is_empty() {
        out.push(raw.trim().to_string());
    }
    out
}

fn escape_like(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

    fn setup_room_with_db() -> (Database, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("one-msg-fts-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let room_repo = RoomRepo::new(db.clone());
        let room = room_repo
            .create(&NewRoomRecord {
                name: "FTS Test Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();
        (db, room.id, dir)
    }

    #[test]
    fn fts5_trigram_bm25_and_short_query_and_range_and_concurrency_work() {
        let (db, room_id, dir) = setup_room_with_db();
        let repo = MessageRepo::new(db.clone());
        let room_repo = RoomRepo::new(db);
        let other_room = room_repo
            .create(&NewRoomRecord {
                name: "Other Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();

        let m1 = repo
            .add(&room_id, "user", "user", "老大", "请设计 token-meter 流式代理超时重试", &[], &[], &Map::new(), None)
            .unwrap();
        let m2 = repo
            .add(&room_id, "agent", "arch", "架构师", "已确认启用本地缓存并支持 SSE 透传", &[], &[], &Map::new(), None)
            .unwrap();
        let m3 = repo
            .add(&room_id, "agent", "rev", "审查官", "注意检查空指针边界", &[], &[], &Map::new(), None)
            .unwrap();
        // Insert matching text into another room to prove strict room isolation
        repo.add(&other_room.id, "user", "user", "老大", "token-meter 隔离校验", &[], &[], &Map::new(), None)
            .unwrap();

        // 1. FTS5 >=3 char search (English code identifier + Chinese phrase) strictly locked to room_id
        {
            let conn = repo.db.lock();
            let fts_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH '\"token-meter\"' AND room_id = ?1",
                    params![&room_id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(fts_count, 1, "FTS5 trigram MATCH must hit directly without LIKE fallback");
        }
        let hits = repo.search_room_history(&room_id, "token-meter 超时重试", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, m1.id);

        // 2. Short 2-char Chinese query falls back cleanly to LIKE
        let short_hits = repo.search_room_history(&room_id, "缓存", 10).unwrap();
        assert_eq!(short_hits.len(), 1);
        assert_eq!(short_hits[0].id, m2.id);

        // 3. Message range fetch strictly locked to room_id
        let range = repo.list_range(&room_id, m1.id, m3.id, 20).unwrap();
        assert_eq!(range.len(), 3);
        assert!(repo.list_range(&other_room.id, m1.id, m3.id, 20).unwrap().is_empty());

        // 4. Concurrent wave intervening message check
        assert!(repo.has_intervening_visible_messages(&room_id, m1.id, m3.id, "rev").unwrap());
        assert!(!repo.has_intervening_visible_messages(&room_id, m1.id, m3.id, "arch").unwrap());

        // 5. Unread catch-up excluding self-authored message `m3` still sees `m2`
        let unread_for_rev = repo
            .list_unread_visible_for_member(&room_id, m1.id, Some("rev"), 20)
            .unwrap();
        assert_eq!(unread_for_rev.len(), 1);
        assert_eq!(unread_for_rev[0].id, m2.id);

        // 6. In-place message update (failed-turn retry) refreshes content, meta, and FTS5 index cleanly
        let mut retry_meta = Map::new();
        retry_meta.insert("hop".to_string(), Value::from(1));
        let replaced = repo
            .update_in_place(
                &room_id,
                m3.id,
                "审查官",
                "已重试成功：补齐分页对账与防重放校验",
                &[],
                &retry_meta,
            )
            .unwrap();
        assert_eq!(replaced.id, m3.id);
        assert!(replaced.content.contains("分页对账"));
        let updated_hits = repo.search_room_history(&room_id, "分页对账", 10).unwrap();
        assert_eq!(updated_hits.len(), 1);
        assert_eq!(updated_hits[0].id, m3.id);
        assert!(
            repo.search_room_history(&room_id, "缓存未设置上限", 10)
                .unwrap()
                .is_empty(),
            "old replaced text must be purged from FTS5 index"
        );

        // 7. Deleting a room cleans up its FTS5 index rows via trg_rooms_fts_delete (no orphans on cascade)
        assert!(room_repo.delete(&other_room.id).unwrap());
        {
            let conn = repo.db.lock();
            let orphan_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM messages_fts WHERE room_id = ?1",
                    params![&other_room.id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(orphan_count, 0, "room delete must remove FTS5 rows cleanly");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
