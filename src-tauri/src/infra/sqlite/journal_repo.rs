use rusqlite::{params, OptionalExtension, Row};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::domain::journal::{day_key_to_iso_week, AgentJournal};
use crate::domain::milestone::RoomMilestone;
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWeeklyRollupCandidate {
    pub room_id: String,
    pub agent_id: String,
    pub provider: String,
    pub week_key: String,
}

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
    pub milestone_ids: Vec<String>,
    pub room_doc_ids: Vec<i64>,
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

    fn normalize_milestone_ids(primary: &str, list: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in list {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        let p = primary.trim();
        if !p.is_empty() && !out.iter().any(|x| x == p) {
            out.push(p.to_string());
        }
        out
    }

    fn normalize_room_doc_ids(list: &[i64]) -> Vec<i64> {
        let mut out: Vec<i64> = Vec::new();
        for &id in list {
            if id > 0 && !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    fn decode(row: &Row<'_>) -> rusqlite::Result<AgentJournal> {
        let deliv_raw: String = row.get("deliverables_json")?;
        let src_raw: String = row.get("source_stage_ids_json")?;
        let ms_id: String = row.get("milestone_id")?;
        let ms_ids_raw: String = row.get("milestone_ids_json").unwrap_or_else(|_| "[]".to_string());
        let parsed_ms_ids: Vec<String> = serde_json::from_str(&ms_ids_raw).unwrap_or_default();
        let milestone_ids = Self::normalize_milestone_ids(&ms_id, &parsed_ms_ids);
        let rdoc_ids_raw: String = row.get("room_doc_ids_json").unwrap_or_else(|_| "[]".to_string());
        let parsed_rdoc_ids: Vec<i64> = serde_json::from_str(&rdoc_ids_raw).unwrap_or_default();
        let room_doc_ids = Self::normalize_room_doc_ids(&parsed_rdoc_ids);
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
            milestone_id: ms_id,
            milestone_ids,
            room_doc_ids,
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

    pub fn get_weekly_for_member_week(
        &self,
        room_id: &str,
        agent_id: &str,
        week_key: &str,
    ) -> AppResult<Option<AgentJournal>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                r#"
                SELECT * FROM agent_journals
                WHERE room_id = ?1 AND agent_id = ?2 AND kind = 'weekly' AND period_key = ?3
                LIMIT 1
                "#,
                params![room_id, agent_id, week_key],
                Self::decode,
            )
            .optional()?;
        Ok(row)
    }

    /// Find all `(room_id, agent_id, provider, week_key)` buckets for **strictly completed past ISO
    /// weeks** (`week_key < current_week_key`) that have `>= 2` Stage Reports and either have no
    /// Weekly Rollup yet or are missing newly added stage reports in `source_stage_ids`.
    /// Never selects the in-progress `current_week_key` (zero mid-week token waste).
    pub fn list_pending_past_week_rollups(
        &self,
        current_week_key: &str,
    ) -> AppResult<Vec<PendingWeeklyRollupCandidate>> {
        let conn = self.db.lock();
        let mut stage_stmt = conn.prepare(
            r#"
            SELECT j.id, j.room_id, j.agent_id, a.provider, j.period_key
            FROM agent_journals j
            JOIN rooms r ON r.id = j.room_id
            JOIN room_members rm ON rm.room_id = j.room_id AND rm.agent_id = j.agent_id
            JOIN agents a ON a.id = j.agent_id
            WHERE j.kind = 'stage'
              AND r.kind = 'group'
              AND r.dissolved_at IS NULL
              AND COALESCE(r.admin_agent_id, '') != j.agent_id
            "#,
        )?;
        let stage_rows: Vec<(String, String, String, String, String)> = stage_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<Result<Vec<_>, _>>()?;

        // Group strictly past-week stages by `(room_id, agent_id, week_key)`
        let mut buckets: BTreeMap<(String, String, String), (String, Vec<String>)> = BTreeMap::new();
        for (stage_id, room_id, agent_id, provider, period_key) in stage_rows {
            let Some(week_key) = day_key_to_iso_week(&period_key) else {
                continue;
            };
            if week_key.as_str() >= current_week_key {
                continue;
            }
            buckets
                .entry((room_id, agent_id, week_key))
                .or_insert_with(|| (provider, Vec::new()))
                .1
                .push(stage_id);
        }

        let mut weekly_stmt = conn.prepare(
            r#"
            SELECT room_id, agent_id, period_key, source_stage_ids_json
            FROM agent_journals
            WHERE kind = 'weekly' AND period_key < ?1
            "#,
        )?;
        let mut existing_weekly: HashMap<(String, String, String), HashSet<String>> = HashMap::new();
        let w_rows = weekly_stmt.query_map(params![current_week_key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in w_rows.flatten() {
            let src_ids: Vec<String> = serde_json::from_str(&row.3).unwrap_or_default();
            existing_weekly.insert((row.0, row.1, row.2), src_ids.into_iter().collect());
        }

        let mut pending = Vec::new();
        for ((room_id, agent_id, week_key), (provider, stage_ids)) in buckets {
            if stage_ids.len() < 2 {
                continue;
            }
            let already_settled = existing_weekly
                .get(&(room_id.clone(), agent_id.clone(), week_key.clone()))
                .map(|covered| stage_ids.iter().all(|sid| covered.contains(sid)))
                .unwrap_or(false);
            if !already_settled {
                pending.push(PendingWeeklyRollupCandidate {
                    room_id,
                    agent_id,
                    provider,
                    week_key,
                });
            }
        }
        // Settle the most recent completed week first
        pending.sort_by(|a, b| {
            b.week_key
                .cmp(&a.week_key)
                .then_with(|| a.room_id.cmp(&b.room_id))
                .then_with(|| a.agent_id.cmp(&b.agent_id))
        });
        Ok(pending)
    }

    pub fn create(&self, rec: &NewJournalRecord) -> AppResult<AgentJournal> {
        let id = uid("jrn");
        let ts = now_epoch();
        let milestone_ids = Self::normalize_milestone_ids(&rec.milestone_id, &rec.milestone_ids);
        let ms_ids_json =
            serde_json::to_string(&milestone_ids).unwrap_or_else(|_| "[]".to_string());
        let primary_ms_id = if !rec.milestone_id.trim().is_empty() {
            rec.milestone_id.trim().to_string()
        } else {
            milestone_ids.last().cloned().unwrap_or_default()
        };
        let deliv_json =
            serde_json::to_string(&rec.deliverables).unwrap_or_else(|_| "[]".to_string());
        let src_json =
            serde_json::to_string(&rec.source_stage_ids).unwrap_or_else(|_| "[]".to_string());
        let room_doc_ids = Self::normalize_room_doc_ids(&rec.room_doc_ids);
        let rdoc_ids_json =
            serde_json::to_string(&room_doc_ids).unwrap_or_else(|_| "[]".to_string());
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO agent_journals (
                id, room_id, agent_id, agent_name, role_key, kind, period_key,
                start_msg_id, end_msg_id, milestone_id, milestone_ids_json, room_doc_ids_json, milestone_seq,
                summary, responsibilities, deliverables_json, open_items,
                source_stage_ids_json, author_mode, author_agent_name,
                access_count, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12, ?13,
                ?14, ?15, ?16, ?17,
                ?18, ?19, ?20,
                0, ?21, ?21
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
                primary_ms_id,
                ms_ids_json,
                rdoc_ids_json,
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
            milestone_id: primary_ms_id,
            milestone_ids,
            room_doc_ids,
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
        self.extend_range_with_milestones(id, new_end_msg_id, &[], None, None)
    }

    /// Extend an existing Stage Report's range AND union any newly touched task/milestone IDs.
    pub fn extend_range_with_milestones(
        &self,
        id: &str,
        new_end_msg_id: i64,
        extra_milestone_ids: &[String],
        latest_milestone_id: Option<&str>,
        latest_milestone_seq: Option<i32>,
    ) -> AppResult<Option<AgentJournal>> {
        let Some(existing) = self.get(id)? else {
            return Ok(None);
        };
        let mut merged = existing.effective_milestone_ids();
        for mid in extra_milestone_ids {
            let t = mid.trim();
            if !t.is_empty() && !merged.iter().any(|x| x == t) {
                merged.push(t.to_string());
            }
        }
        let next_primary = latest_milestone_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if !existing.milestone_id.trim().is_empty() {
                    existing.milestone_id.clone()
                } else {
                    merged.last().cloned().unwrap_or_default()
                }
            });
        let next_seq = latest_milestone_seq
            .filter(|&s| s > 0)
            .unwrap_or(existing.milestone_seq);
        let ms_ids_json = serde_json::to_string(&merged).unwrap_or_else(|_| "[]".to_string());
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE agent_journals
                SET end_msg_id = MAX(end_msg_id, ?1),
                    milestone_id = ?2,
                    milestone_ids_json = ?3,
                    milestone_seq = ?4,
                    updated_at = ?5
                WHERE id = ?6
                "#,
                params![new_end_msg_id, next_primary, ms_ids_json, next_seq, ts, id],
            )?;
        }
        self.get(id)
    }

    /// Ensure any existing Stage Reports (and their Weekly Rollups) whose message span overlaps
    /// a newly sealed task `ms` include `ms.id` in `milestone_ids_json`.
    pub fn link_overlapping_journals_to_milestone(
        &self,
        room_id: &str,
        ms: &RoomMilestone,
    ) -> AppResult<usize> {
        let lo = ms.start_msg_id.max(1);
        let hi = ms.end_msg_id;
        if hi < lo {
            return Ok(0);
        }
        let all = self.list_by_room(room_id, None, None, 100)?;
        let mut updated_stage_ids: HashSet<String> = HashSet::new();
        let mut updated_count = 0usize;

        {
            let conn = self.db.lock();
            for j in all.iter().filter(|j| j.kind == "stage") {
                if j.start_msg_id <= hi && j.end_msg_id >= lo {
                    let mut ids = j.effective_milestone_ids();
                    if !ids.iter().any(|x| x == &ms.id) {
                        ids.push(ms.id.clone());
                        let next_primary = if j.milestone_id.trim().is_empty() {
                            ms.id.clone()
                        } else {
                            j.milestone_id.clone()
                        };
                        let next_seq = if j.milestone_seq <= 0 {
                            ms.seq
                        } else {
                            j.milestone_seq
                        };
                        let json_str =
                            serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string());
                        conn.execute(
                            "UPDATE agent_journals SET milestone_id = ?1, milestone_ids_json = ?2, milestone_seq = ?3 WHERE id = ?4",
                            params![next_primary, json_str, next_seq, j.id],
                        )?;
                        updated_stage_ids.insert(j.id.clone());
                        updated_count += 1;
                    }
                }
            }

            if !updated_stage_ids.is_empty() {
                for w in all.iter().filter(|j| j.kind == "weekly") {
                    if w.source_stage_ids.iter().any(|sid| updated_stage_ids.contains(sid)) {
                        let mut ids = w.effective_milestone_ids();
                        if !ids.iter().any(|x| x == &ms.id) {
                            ids.push(ms.id.clone());
                            let next_primary = if w.milestone_id.trim().is_empty() {
                                ms.id.clone()
                            } else {
                                w.milestone_id.clone()
                            };
                            let next_seq = if w.milestone_seq <= 0 {
                                ms.seq
                            } else {
                                w.milestone_seq
                            };
                            let json_str =
                                serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string());
                            conn.execute(
                                "UPDATE agent_journals SET milestone_id = ?1, milestone_ids_json = ?2, milestone_seq = ?3 WHERE id = ?4",
                                params![next_primary, json_str, next_seq, w.id],
                            )?;
                            updated_count += 1;
                        }
                    }
                }
            }
        }
        Ok(updated_count)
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
            let milestone_ids = Self::normalize_milestone_ids(&rec.milestone_id, &rec.milestone_ids);
            let ms_ids_json =
                serde_json::to_string(&milestone_ids).unwrap_or_else(|_| "[]".to_string());
            let room_doc_ids = Self::normalize_room_doc_ids(&rec.room_doc_ids);
            let rdoc_ids_json =
                serde_json::to_string(&room_doc_ids).unwrap_or_else(|_| "[]".to_string());
            let primary_ms_id = if !rec.milestone_id.trim().is_empty() {
                rec.milestone_id.trim().to_string()
            } else {
                milestone_ids.last().cloned().unwrap_or_default()
            };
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
                        milestone_ids_json = ?4,
                        room_doc_ids_json = ?5,
                        milestone_seq = ?6,
                        summary = ?7,
                        responsibilities = ?8,
                        deliverables_json = ?9,
                        open_items = ?10,
                        source_stage_ids_json = ?11,
                        author_mode = ?12,
                        author_agent_name = ?13,
                        updated_at = ?14
                    WHERE id = ?15
                    "#,
                    params![
                        rec.start_msg_id,
                        rec.end_msg_id,
                        primary_ms_id,
                        ms_ids_json,
                        rdoc_ids_json,
                        rec.milestone_seq,
                        rec.summary,
                        rec.responsibilities,
                        deliv_json,
                        rec.open_items,
                        src_json,
                        rec.author_mode,
                        rec.author_agent_name,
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

    /// Replace the explicit `room_doc_ids` linked to a journal report.
    pub fn update_room_doc_ids(
        &self,
        journal_id: &str,
        room_doc_ids: &[i64],
    ) -> AppResult<Option<AgentJournal>> {
        if self.get(journal_id)?.is_none() {
            return Ok(None);
        }
        let cleaned = Self::normalize_room_doc_ids(room_doc_ids);
        let json_str = serde_json::to_string(&cleaned).unwrap_or_else(|_| "[]".to_string());
        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE agent_journals SET room_doc_ids_json = ?1, updated_at = ?2 WHERE id = ?3",
                params![json_str, now_epoch(), journal_id],
            )?;
        }
        self.get(journal_id)
    }

    /// Remove a deleted room document ID from all journals in `room_id`.
    /// Returns how many journal rows were updated.
    pub fn unlink_room_doc(&self, room_id: &str, doc_id: i64) -> AppResult<usize> {
        if doc_id <= 0 {
            return Ok(0);
        }
        let all = self.list_by_room(room_id, None, None, 100)?;
        let mut updated = 0usize;
        let conn = self.db.lock();
        for j in all {
            if j.room_doc_ids.contains(&doc_id) {
                let next: Vec<i64> = j.room_doc_ids.into_iter().filter(|&id| id != doc_id).collect();
                let json_str = serde_json::to_string(&next).unwrap_or_else(|_| "[]".to_string());
                conn.execute(
                    "UPDATE agent_journals SET room_doc_ids_json = ?1 WHERE id = ?2",
                    params![json_str, j.id],
                )?;
                updated += 1;
            }
        }
        Ok(updated)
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
                milestone_ids: vec![],
                room_doc_ids: vec![],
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
                milestone_ids: vec![],
                room_doc_ids: vec![],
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
                milestone_ids: vec![],
                room_doc_ids: vec![],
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

    #[test]
    fn pending_past_week_rollups_skips_current_week_and_solo_past_week() {
        use crate::domain::agent::CreateAgentInput;
        use crate::infra::sqlite::agent_repo::AgentRepo;

        let dir = std::env::temp_dir().join(format!("one-jrn-past-week-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let agent_repo = AgentRepo::new(db.clone());
        let room_repo = RoomRepo::new(db.clone());
        let repo = JournalRepo::new(db);

        let dev = agent_repo
            .create(&CreateAgentInput {
                name: "开发老王".to_string(),
                provider: "codex".to_string(),
                title: "execution".to_string(),
                personality: String::new(),
                avatar_emoji: "🛠️".to_string(),
                avatar_color: "#2563eb".to_string(),
                model: String::new(),
                reasoning_effort: String::new(),
                role_prompt: String::new(),
                default_cwd: String::new(),
                sandbox_mode: "readonly".to_string(),
                enabled_skills: vec![],
                node_id: String::new(),
            })
            .unwrap();
        let room = room_repo
            .create(&NewRoomRecord {
                name: "Weekly Rollup Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                member_ids: vec![dev.id.clone()],
                ..Default::default()
            })
            .unwrap();

        let mk_stage = |day: &str, start: i64, end: i64| NewJournalRecord {
            room_id: room.id.clone(),
            agent_id: dev.id.clone(),
            agent_name: dev.name.clone(),
            role_key: "execution".to_string(),
            kind: "stage".to_string(),
            period_key: day.to_string(),
            start_msg_id: start,
            end_msg_id: end,
            milestone_id: String::new(),
            milestone_ids: vec![],
            room_doc_ids: vec![],
            milestone_seq: 1,
            summary: format!("阶段产出 {day}"),
            responsibilities: "后端实现".to_string(),
            deliverables: vec![],
            open_items: String::new(),
            source_stage_ids: vec![],
            author_mode: "self_session".to_string(),
            author_agent_name: dev.name.clone(),
        };

        // Current week 2026-W52 (2 stages) -> MUST NOT trigger mid-week auto rollup
        repo.create(&mk_stage("2026-12-22", 30, 40)).unwrap();
        repo.create(&mk_stage("2026-12-24", 41, 50)).unwrap();
        // Past week 2026-W50 (only 1 stage) -> MUST NOT waste tokens on solo past week
        repo.create(&mk_stage("2026-12-10", 1, 5)).unwrap();
        // Past week 2026-W51 (2 stages) -> MUST be selected for cross-week settlement
        let s1 = repo.create(&mk_stage("2026-12-15", 6, 15)).unwrap();
        let s2 = repo.create(&mk_stage("2026-12-18", 16, 29)).unwrap();

        let pending = repo.list_pending_past_week_rollups("2026-W52").unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].week_key, "2026-W51");
        assert_eq!(pending[0].agent_id, dev.id);
        assert_eq!(pending[0].provider, "codex");

        // Once settled covering both stages, author_mode updates cleanly and pending becomes empty
        let w = repo
            .upsert_weekly(&NewJournalRecord {
                room_id: room.id.clone(),
                agent_id: dev.id.clone(),
                agent_name: dev.name.clone(),
                role_key: "execution".to_string(),
                kind: "weekly".to_string(),
                period_key: "2026-W51".to_string(),
                start_msg_id: 6,
                end_msg_id: 29,
                milestone_id: String::new(),
                milestone_ids: vec![],
                room_doc_ids: vec![],
                milestone_seq: 1,
                summary: "W51 精炼周报".to_string(),
                responsibilities: "后端实现".to_string(),
                deliverables: vec!["sync.java".to_string()],
                open_items: String::new(),
                source_stage_ids: vec![s1.id.clone(), s2.id.clone()],
                author_mode: "self_session".to_string(),
                author_agent_name: dev.name.clone(),
            })
            .unwrap();
        assert_eq!(w.author_mode, "self_session");
        assert!(repo.list_pending_past_week_rollups("2026-W52").unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
