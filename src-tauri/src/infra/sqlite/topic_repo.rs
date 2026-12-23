use rusqlite::{params, OptionalExtension};
use std::collections::HashMap;

use crate::domain::message::{Message, TopicIndexItem};
use crate::domain::orchestration::topic_summarizer::build_topic_summary;
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct TopicRepo {
    db: Database,
}

impl TopicRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn upsert_summary(&self, room_id: &str, topic_id: i64, summary: &str) -> AppResult<()> {
        let clean = take_chars(summary.trim(), 120);
        if clean.is_empty() {
            return Ok(());
        }
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO room_topics (room_id, topic_id, summary, updated_at)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(room_id, topic_id)
            DO UPDATE SET summary = excluded.summary, updated_at = excluded.updated_at
            "#,
            params![room_id, topic_id, clean, ts],
        )?;
        Ok(())
    }

    fn group_room_topics(&self, room_id: &str, scan_limit: i64) -> AppResult<Vec<(i64, Vec<Message>)>> {
        let msgs = {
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
            let out = stmt
                .query_map(params![room_id, scan_limit], Database::decode_message)?
                .collect::<Result<Vec<_>, _>>()?;
            out
        };

        let mut buckets: HashMap<i64, Vec<Message>> = HashMap::new();
        let mut order: Vec<i64> = Vec::new();
        let mut last_user_id: Option<i64> = None;

        for m in msgs {
            let tid = if m.sender_type == "user" {
                last_user_id = Some(m.id);
                m.id
            } else {
                let meta_tid = m
                    .meta
                    .get("trace_id")
                    .and_then(|v| v.as_i64())
                    .filter(|id| *id > 0);
                meta_tid.or(last_user_id).unwrap_or(m.id)
            };
            if !buckets.contains_key(&tid) {
                order.push(tid);
            }
            buckets.entry(tid).or_default().push(m);
        }

        Ok(order
            .into_iter()
            .filter_map(|tid| buckets.remove(&tid).map(|v| (tid, v)))
            .collect())
    }

    pub fn list_room_topics(
        &self,
        room_id: &str,
        exclude_topic_id: Option<i64>,
        unread_after_id: i64,
        limit: usize,
    ) -> AppResult<Vec<TopicIndexItem>> {
        let grouped = self.group_room_topics(room_id, 240)?;
        if grouped.is_empty() {
            return Ok(Vec::new());
        }

        let saved_summaries: HashMap<i64, String> = {
            let conn = self.db.lock();
            let mut stmt = conn.prepare("SELECT topic_id, summary FROM room_topics WHERE room_id = ?1")?;
            let rows = stmt
                .query_map(params![room_id], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .filter(|(_, s)| !s.trim().is_empty())
                .collect()
        };

        let mut items = Vec::new();
        for (tid, tmsgs) in grouped {
            if exclude_topic_id == Some(tid) {
                continue;
            }
            let mut participants: Vec<String> = Vec::new();
            let mut latest_status = String::new();
            let mut max_id = 0i64;
            let mut has_self_summary = false;

            for m in &tmsgs {
                if m.id > max_id {
                    max_id = m.id;
                }
                let who = if !m.sender_name.trim().is_empty() {
                    m.sender_name.trim().to_string()
                } else if m.sender_type == "user" {
                    "我".to_string()
                } else {
                    "成员".to_string()
                };
                if !participants.contains(&who) {
                    participants.push(who);
                }
                if let Some(st) = m.meta.get("handoff_status").and_then(|v| v.as_str()) {
                    if !st.is_empty() {
                        latest_status = st.to_string();
                    }
                }
                if m.meta
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false)
                {
                    has_self_summary = true;
                }
            }

            let summary = if has_self_summary {
                build_topic_summary(&tmsgs)
            } else {
                saved_summaries
                    .get(&tid)
                    .cloned()
                    .unwrap_or_else(|| build_topic_summary(&tmsgs))
            };

            items.push(TopicIndexItem {
                topic_id: tid,
                unread: max_id > unread_after_id,
                msg_count: tmsgs.len(),
                participants,
                status: latest_status,
                summary,
                max_msg_id: max_id,
                created_at: tmsgs[0].created_at,
            });
        }

        if items.len() > limit {
            Ok(items.split_off(items.len() - limit))
        } else {
            Ok(items)
        }
    }

    pub fn get_topic_messages(&self, room_id: &str, topic_id: i64) -> AppResult<Vec<Message>> {
        let grouped = self.group_room_topics(room_id, 400)?;
        for (tid, tmsgs) in grouped {
            if tid == topic_id {
                return Ok(tmsgs);
            }
        }
        // Fallback single-message lookup strictly locked to room_id.
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM messages WHERE room_id = ?1 AND id = ?2 AND sender_type != 'system'",
                params![room_id, topic_id],
                Database::decode_message,
            )
            .optional()?;
        Ok(row.into_iter().collect())
    }

    pub fn list_current_topic_messages(
        &self,
        room_id: &str,
        topic_id: Option<i64>,
        after_id: i64,
    ) -> AppResult<Vec<Message>> {
        let Some(tid) = topic_id else {
            let conn = self.db.lock();
            let rows = if after_id > 0 {
                let mut stmt = conn.prepare(
                    "SELECT * FROM messages WHERE room_id = ?1 AND id > ?2 AND sender_type != 'system' ORDER BY id ASC LIMIT 15",
                )?;
                let out = stmt
                    .query_map(params![room_id, after_id], Database::decode_message)?
                    .collect::<Result<Vec<_>, _>>()?;
                out
            } else {
                let mut stmt = conn.prepare(
                    r#"
                    SELECT * FROM (
                        SELECT * FROM messages WHERE room_id = ?1 AND sender_type != 'system' ORDER BY id DESC LIMIT 8
                    ) ORDER BY id ASC
                    "#,
                )?;
                let out = stmt
                    .query_map(params![room_id], Database::decode_message)?
                    .collect::<Result<Vec<_>, _>>()?;
                out
            };
            return Ok(rows);
        };

        let tmsgs = self.get_topic_messages(room_id, tid)?;
        if tmsgs.is_empty() {
            return Ok(Vec::new());
        }
        if after_id > 0 {
            let unseen: Vec<Message> = tmsgs.iter().filter(|m| m.id > after_id).cloned().collect();
            if !unseen.is_empty() {
                return Ok(unseen);
            }
            let keep = tmsgs.len().saturating_sub(4);
            return Ok(tmsgs[keep..].to_vec());
        }
        Ok(tmsgs)
    }
}
