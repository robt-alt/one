use rusqlite::{params, OptionalExtension, Row};

use crate::domain::journal::AgentJournal;
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct JournalRepo {
    db: Database,
}

#[derive(Debug, Clone)]
pub struct NewJournalRecord {
    pub room_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub role_key: String,
    pub kind: String,
    pub period_key: String,
    pub start_msg_id: i64,
    pub end_msg_id: i64,
    pub milestone_id: String,
    pub milestone_seq: i32,
    pub summary: String,
    pub responsibilities: String,
    pub deliverables: Vec<String>,
    pub open_items: String,
    pub source_stage_ids: Vec<String>,
    pub author_mode: String,
    pub author_agent_name: String,
}

impl JournalRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn decode(row: &Row<'_>) -> rusqlite::Result<AgentJournal> {
        let deliv_raw: String = row.get("deliverables_json")?;
        let src_raw: String = row.get("source_stage_ids_json")?;
        Ok(AgentJournal {
            id: row.get("id")?,
            room_id: row.get("room_id")?,
            agent_id: row.get("agent_id")?,
            agent_name: row.get("agent_name")?,
            role_key: row.get("role_key")?,
            kind: row.get("kind")?,
            period_key: row.get("period_key")?,
            start_msg_id: row.get("start_msg_id")?,
            end_msg_id: row.get("end_msg_id")?,
            milestone_id: row.get("milestone_id")?,
            milestone_seq: row.get("milestone_seq")?,
            summary: row.get("summary")?,
            responsibilities: row.get("responsibilities")?,
            deliverables: serde_json::from_str(&deliv_raw).unwrap_or_default(),
            open_items: row.get("open_items")?,
            source_stage_ids: serde_json::from_str(&src_raw).unwrap_or_default(),
            author_mode: row.get("author_mode")?,
            author_agent_name: row.get("author_agent_name")?,
            access_count: row.get("access_count")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    pub fn list_by_room(
        &self,
        room_id: &str,
        agent_id: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> AppResult<Vec<AgentJournal>> {
        let conn = self.db.lock();
        let aid = agent_id.map(str::trim).unwrap_or("");
        let k = kind.map(str::trim).unwrap_or("");
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM agent_journals
            WHERE room_id = ?1
              AND (?2 = '' OR agent_id = ?2)
              AND (?3 = '' OR kind = ?3)
            ORDER BY created_at DESC, end_msg_id DESC
            LIMIT ?4
            "#,
        )?;
        let rows = stmt
            .query_map(
                params![room_id, aid, k, limit.clamp(1, 100) as i64],
                Self::decode,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, id: &str) -> AppResult<Option<AgentJournal>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM agent_journals WHERE id = ?1",
                params![id],
                Self::decode,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_latest_stage_for_member(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> AppResult<Option<AgentJournal>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                r#"
                SELECT * FROM agent_journals
                WHERE room_id = ?1 AND agent_id = ?2 AND kind = 'stage'
                ORDER BY end_msg_id DESC, created_at DESC
                LIMIT 1
                "#,
                params![room_id, agent_id],
                Self::decode,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_recent_for_member(
        &self,
        room_id: &str,
        agent_id: &str,
        limit: usize,
    ) -> AppResult<Vec<AgentJournal>> {
        self.list_by_room(room_id, Some(agent_id), None, limit)
    }

    pub fn list_stages_for_member_in_days(
        &self,
        room_id: &str,
        agent_id: &str,
        day_keys: &[String],
    ) -> AppResult<Vec<AgentJournal>> {
        let all = self.list_by_room(room_id, Some(agent_id), Some("stage"), 60)?;
        let mut matched: Vec<AgentJournal> = all
            .into_iter()
            .filter(|j| day_keys.is_empty() || day_keys.contains(&j.period_key))
            .collect();
        matched.sort_by_key(|j| (j.start_msg_id, j.end_msg_id));
        Ok(matched)
    }

    pub fn create(&self, rec: &NewJournalRecord) -> AppResult<AgentJournal> {
        let id = uid("jrn");
        let ts = now_epoch();
        let deliv_json =
            serde_json::to_string(&rec.deliverables).unwrap_or_else(|_| "[]".to_string());
        let src_json =
            serde_json::to_string(&rec.source_stage_ids).unwrap_or_else(|_| "[]".to_string());
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO agent_journals (
                id, room_id, agent_id, agent_name, role_key, kind, period_key,
                start_msg_id, end_msg_id, milestone_id, milestone_seq,
                summary, responsibilities, deliverables_json, open_items,
                source_stage_ids_json, author_mode, author_agent_name,
                access_count, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15,
                ?16, ?17, ?18,
                0, ?19, ?19
            )
            "#,
            params![
                id,
                rec.room_id,
                rec.agent_id,
                rec.agent_name,
                rec.role_key,
                rec.kind,
                rec.period_key,
                rec.start_msg_id,
                rec.end_msg_id,
                rec.milestone_id,
                rec.milestone_seq,
                rec.summary,
                rec.responsibilities,
                deliv_json,
                rec.open_items,
                src_json,
                rec.author_mode,
                rec.author_agent_name,
                ts,
            ],
        )?;
        Ok(AgentJournal {
            id,
            room_id: rec.room_id.clone(),
            agent_id: rec.agent_id.clone(),
            agent_name: rec.agent_name.clone(),
            role_key: rec.role_key.clone(),
            kind: rec.kind.clone(),
            period_key: rec.period_key.clone(),
            start_msg_id: rec.start_msg_id,
            end_msg_id: rec.end_msg_id,
            milestone_id: rec.milestone_id.clone(),
            milestone_seq: rec.milestone_seq,
            summary: rec.summary.clone(),
            responsibilities: rec.responsibilities.clone(),
            deliverables: rec.deliverables.clone(),
            open_items: rec.open_items.clone(),
            source_stage_ids: rec.source_stage_ids.clone(),
            author_mode: rec.author_mode.clone(),
            author_agent_name: rec.author_agent_name.clone(),
            access_count: 0,
            created_at: ts,
            updated_at: ts,
        })
    }

    /// Extend an existing Stage Report's `[start..end]` message range in-place when zero-LLM
    /// similarity pre-check confirms the follow-up window continues the same topic.
    pub fn extend_range(&self, id: &str, new_end_msg_id: i64) -> AppResult<Option<AgentJournal>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE agent_journals SET end_msg_id = MAX(end_msg_id, ?1), updated_at = ?2 WHERE id = ?3",
                params![new_end_msg_id, ts, id],
            )?;
        }
        self.get(id)
    }

    /// Create or refresh a Weekly Rollup for `(room_id, agent_id, period_key)` atomically.
    pub fn upsert_weekly(&self, rec: &NewJournalRecord) -> AppResult<AgentJournal> {
        let existing_id: Option<String> = {
            let conn = self.db.lock();
            conn.query_row(
                "SELECT id FROM agent_journals WHERE room_id = ?1 AND agent_id = ?2 AND kind = 'weekly' AND period_key = ?3 LIMIT 1",
                params![rec.room_id, rec.agent_id, rec.period_key],
                |r| r.get(0),
            )
            .optional()?
        };
        if let Some(id) = existing_id {
            let ts = now_epoch();
            let deliv_json =
                serde_json::to_string(&rec.deliverables).unwrap_or_else(|_| "[]".to_string());
            let src_json =
                serde_json::to_string(&rec.source_stage_ids).unwrap_or_else(|_| "[]".to_string());
            {
                let conn = self.db.lock();
                conn.execute(
                    r#"
                    UPDATE agent_journals
                    SET start_msg_id = ?1,
                        end_msg_id = ?2,
                        milestone_id = ?3,
                        milestone_seq = ?4,
                        summary = ?5,
                        responsibilities = ?6,
                        deliverables_json = ?7,
                        open_items = ?8,
                        source_stage_ids_json = ?9,
                        updated_at = ?10
                    WHERE id = ?11
                    "#,
                    params![
                        rec.start_msg_id,
                        rec.end_msg_id,
                        rec.milestone_id,
                        rec.milestone_seq,
                        rec.summary,
                        rec.responsibilities,
                        deliv_json,
                        rec.open_items,
                        src_json,
                        ts,
                        id,
                    ],
                )?;
            }
            if let Some(updated) = self.get(&id)? {
                return Ok(updated);
            }
        }
        self.create(rec)
    }

    pub fn delete(&self, id: &str) -> AppResult<Option<String>> {
        let Some(existing) = self.get(id)? else {
            return Ok(None);
        };
        let conn = self.db.lock();
        conn.execute("DELETE FROM agent_journals WHERE id = ?1", params![id])?;
        Ok(Some(existing.room_id))
    }

    pub fn increment_access_count(&self, id: &str) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "UPDATE agent_journals SET access_count = access_count + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

    #[test]
    fn journal_repo_crud_extend_range_and_weekly_upsert_work() {
        let dir = std::env::temp_dir().join(format!("one-jrn-repo-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let room_repo = RoomRepo::new(db.clone());
        let repo = JournalRepo::new(db);

        let room = room_repo
            .create(&NewRoomRecord {
                name: "Journal Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();

        let created = repo
            .create(&NewJournalRecord {
                room_id: room.id.clone(),
                agent_id: "dev".to_string(),
                agent_name: "开发工程师".to_string(),
                role_key: "execution".to_string(),
                kind: "stage".to_string(),
                period_key: "2026-12-23".to_string(),
                start_msg_id: 10,
                end_msg_id: 20,
                milestone_id: String::new(),
                milestone_seq: 1,
                summary: "完成登录鉴权".to_string(),
                responsibilities: "后端编码".to_string(),
                deliverables: vec!["auth.rs".to_string()],
                open_items: String::new(),
                source_stage_ids: vec![],
                author_mode: "self_fork".to_string(),
                author_agent_name: "开发工程师".to_string(),
            })
            .unwrap();

        // Range extension updates end_msg_id in place
        let extended = repo.extend_range(&created.id, 28).unwrap().unwrap();
        assert_eq!(extended.start_msg_id, 10);
        assert_eq!(extended.end_msg_id, 28);

        // ACT-R access count bump
        repo.increment_access_count(&created.id).unwrap();
        assert_eq!(repo.get(&created.id).unwrap().unwrap().access_count, 1);

        // Weekly upsert updates same (room, agent, week) in place without duplicates
        let w1 = repo
            .upsert_weekly(&NewJournalRecord {
                room_id: room.id.clone(),
                agent_id: "dev".to_string(),
                agent_name: "开发工程师".to_string(),
                role_key: "execution".to_string(),
                kind: "weekly".to_string(),
                period_key: "2026-W52".to_string(),
                start_msg_id: 10,
                end_msg_id: 28,
                milestone_id: String::new(),
                milestone_seq: 1,
                summary: "周报 v1".to_string(),
                responsibilities: "后端编码".to_string(),
                deliverables: vec!["auth.rs".to_string()],
                open_items: String::new(),
                source_stage_ids: vec![created.id.clone()],
                author_mode: "rule_fallback".to_string(),
                author_agent_name: "One".to_string(),
            })
            .unwrap();
        let w2 = repo
            .upsert_weekly(&NewJournalRecord {
                room_id: room.id.clone(),
                agent_id: "dev".to_string(),
                agent_name: "开发工程师".to_string(),
                role_key: "execution".to_string(),
                kind: "weekly".to_string(),
                period_key: "2026-W52".to_string(),
                start_msg_id: 10,
                end_msg_id: 40,
                milestone_id: String::new(),
                milestone_seq: 1,
                summary: "周报 v2".to_string(),
                responsibilities: "后端编码".to_string(),
                deliverables: vec!["auth.rs".to_string(), "test.rs".to_string()],
                open_items: String::new(),
                source_stage_ids: vec![created.id.clone()],
                author_mode: "rule_fallback".to_string(),
                author_agent_name: "One".to_string(),
            })
            .unwrap();
        assert_eq!(w1.id, w2.id);
        assert_eq!(w2.end_msg_id, 40);
        assert_eq!(repo.list_by_room(&room.id, None, Some("weekly"), 10).unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
