use rusqlite::{params, OptionalExtension, Row};

use crate::domain::milestone::{RoomMilestone, UpdateMilestoneInput};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct MilestoneRepo {
    db: Database,
}

impl MilestoneRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn decode(row: &Row<'_>) -> rusqlite::Result<RoomMilestone> {
        let deliv_raw: String = row.get("deliverables_json")?;
        let deliverables: Vec<String> = serde_json::from_str(&deliv_raw).unwrap_or_default();
        Ok(RoomMilestone {
            id: row.get("id")?,
            room_id: row.get("room_id")?,
            seq: row.get("seq")?,
            title: row.get("title")?,
            start_msg_id: row.get("start_msg_id")?,
            end_msg_id: row.get("end_msg_id")?,
            summary: row.get("summary")?,
            deliverables,
            status: row.get("status")?,
            access_count: row.get("access_count")?,
            created_at: row.get("created_at")?,
            closed_at: row.get("closed_at")?,
        })
    }

    pub fn list_by_room(&self, room_id: &str) -> AppResult<Vec<RoomMilestone>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM room_milestones WHERE room_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt
            .query_map(params![room_id], Self::decode)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, id: &str) -> AppResult<Option<RoomMilestone>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM room_milestones WHERE id = ?1",
                params![id],
                Self::decode,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_active(&self, room_id: &str) -> AppResult<Option<RoomMilestone>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM room_milestones WHERE room_id = ?1 AND status = 'active' ORDER BY seq DESC LIMIT 1",
                params![room_id],
                Self::decode,
            )
            .optional()?;
        Ok(row)
    }

    /// Ensure an active (`status = 'active'`) task row exists for `room_id`, creating one with a
    /// permanent `id` and monotonic `seq` on task birth (or updating the existing active task title).
    pub fn ensure_active_task(
        &self,
        room_id: &str,
        title: &str,
        start_msg_id: i64,
    ) -> AppResult<RoomMilestone> {
        let clean_title = title.trim();
        if let Some(existing) = self.get_active(room_id)? {
            let next_title = if clean_title.is_empty() {
                existing.title.clone()
            } else {
                clean_title.to_string()
            };
            let next_start = if existing.start_msg_id <= 0 && start_msg_id > 0 {
                start_msg_id
            } else {
                existing.start_msg_id
            };
            if next_title != existing.title || next_start != existing.start_msg_id {
                let conn = self.db.lock();
                conn.execute(
                    "UPDATE room_milestones SET title = ?1, start_msg_id = ?2 WHERE id = ?3",
                    params![next_title, next_start, existing.id],
                )?;
                drop(conn);
                if let Some(refreshed) = self.get(&existing.id)? {
                    return Ok(refreshed);
                }
            }
            return Ok(existing);
        }

        let id = uid("ms");
        let ts = now_epoch();
        let conn = self.db.lock();
        let next_seq: i32 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM room_milestones WHERE room_id = ?1",
            params![room_id],
            |r| r.get(0),
        )?;
        let final_title = if clean_title.is_empty() {
            format!("任务 #{next_seq}")
        } else {
            clean_title.to_string()
        };
        let start = start_msg_id.max(0);
        conn.execute(
            r#"
            INSERT INTO room_milestones (
                id, room_id, seq, title, start_msg_id, end_msg_id,
                summary, deliverables_json, status, access_count, created_at, closed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, 0, '', '[]', 'active', 0, ?6, 0)
            "#,
            params![id, room_id, next_seq, final_title, start, ts],
        )?;
        Ok(RoomMilestone {
            id,
            room_id: room_id.to_string(),
            seq: next_seq,
            title: final_title,
            start_msg_id: start,
            end_msg_id: 0,
            summary: String::new(),
            deliverables: Vec::new(),
            status: "active".to_string(),
            access_count: 0,
            created_at: ts,
            closed_at: 0.0,
        })
    }

    /// Archive an existing `status = 'active'` task IN-PLACE so its permanent `id` and `seq` never
    /// change from birth through archival (preserving all Stage Report linkages cleanly).
    pub fn close_active_in_place(
        &self,
        id: &str,
        title: &str,
        start_msg_id: i64,
        end_msg_id: i64,
        summary: &str,
        deliverables: &[String],
    ) -> AppResult<Option<RoomMilestone>> {
        let Some(existing) = self.get(id)? else {
            return Ok(None);
        };
        let ts = now_epoch();
        let final_title = if title.trim().is_empty() {
            existing.title.clone()
        } else {
            title.trim().to_string()
        };
        let deliv_json = serde_json::to_string(deliverables).unwrap_or_else(|_| "[]".to_string());
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE room_milestones
                SET title = ?1,
                    start_msg_id = ?2,
                    end_msg_id = ?3,
                    summary = ?4,
                    deliverables_json = ?5,
                    status = 'closed',
                    closed_at = ?6
                WHERE id = ?7
                "#,
                params![
                    final_title,
                    start_msg_id,
                    end_msg_id,
                    summary.trim(),
                    deliv_json,
                    ts,
                    id,
                ],
            )?;
        }
        self.get(id)
    }

    /// Remove any un-archivable empty `status = 'active'` task stub for `room_id`.
    pub fn discard_active(&self, room_id: &str) -> AppResult<usize> {
        let conn = self.db.lock();
        let n = conn.execute(
            "DELETE FROM room_milestones WHERE room_id = ?1 AND status = 'active'",
            params![room_id],
        )?;
        Ok(n)
    }

    pub fn create_closed(
        &self,
        room_id: &str,
        title: &str,
        start_msg_id: i64,
        end_msg_id: i64,
        summary: &str,
        deliverables: &[String],
    ) -> AppResult<RoomMilestone> {
        let id = uid("ms");
        let ts = now_epoch();
        let deliv_json = serde_json::to_string(deliverables).unwrap_or_else(|_| "[]".to_string());
        let conn = self.db.lock();
        let next_seq: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM room_milestones WHERE room_id = ?1",
                params![room_id],
                |r| r.get(0),
            )?;
        let final_title = if title.trim().is_empty() {
            format!("M{next_seq}")
        } else {
            title.trim().to_string()
        };
        conn.execute(
            r#"
            INSERT INTO room_milestones (
                id, room_id, seq, title, start_msg_id, end_msg_id,
                summary, deliverables_json, status, access_count, created_at, closed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'closed', 0, ?9, ?9)
            "#,
            params![
                id,
                room_id,
                next_seq,
                final_title,
                start_msg_id,
                end_msg_id,
                summary.trim(),
                deliv_json,
                ts,
            ],
        )?;
        Ok(RoomMilestone {
            id,
            room_id: room_id.to_string(),
            seq: next_seq,
            title: final_title,
            start_msg_id,
            end_msg_id,
            summary: summary.trim().to_string(),
            deliverables: deliverables.to_vec(),
            status: "closed".to_string(),
            access_count: 0,
            created_at: ts,
            closed_at: ts,
        })
    }

    pub fn update(&self, id: &str, patch: &UpdateMilestoneInput) -> AppResult<Option<RoomMilestone>> {
        let Some(existing) = self.get(id)? else {
            return Ok(None);
        };
        let next_title = patch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.title)
            .to_string();
        let next_summary = patch
            .summary
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.summary)
            .to_string();
        let next_deliverables = patch
            .deliverables
            .clone()
            .unwrap_or_else(|| existing.deliverables.clone());
        let deliv_json =
            serde_json::to_string(&next_deliverables).unwrap_or_else(|_| "[]".to_string());

        let conn = self.db.lock();
        conn.execute(
            "UPDATE room_milestones SET title = ?1, summary = ?2, deliverables_json = ?3 WHERE id = ?4",
            params![next_title, next_summary, deliv_json, id],
        )?;
        drop(conn);
        self.get(id)
    }

    pub fn delete(&self, id: &str) -> AppResult<Option<String>> {
        let Some(existing) = self.get(id)? else {
            return Ok(None);
        };
        let conn = self.db.lock();
        conn.execute("DELETE FROM room_milestones WHERE id = ?1", params![id])?;
        Ok(Some(existing.room_id))
    }

    /// ACT-R access reinforcement: bump `access_count` whenever a closed milestone is recalled
    /// via FTS5 BM25 or inspected via `fetch_message_range`.
    pub fn increment_access_counts(&self, ids: &[String]) -> AppResult<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.db.lock();
        for id in ids {
            let _ = conn.execute(
                "UPDATE room_milestones SET access_count = access_count + 1 WHERE id = ?1",
                params![id],
            );
        }
        Ok(())
    }

    /// Increment `access_count` for any closed milestone in `room_id` whose range overlaps `[lo..=hi]`.
    pub fn increment_access_for_range(&self, room_id: &str, lo: i64, hi: i64) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            r#"
            UPDATE room_milestones
            SET access_count = access_count + 1
            WHERE room_id = ?1
              AND status = 'closed'
              AND end_msg_id >= ?2
              AND start_msg_id <= ?3
            "#,
            params![room_id, lo.min(hi), lo.max(hi)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};

    #[test]
    fn milestone_repo_crud_and_access_reinforcement_work() {
        let dir = std::env::temp_dir().join(format!("one-ms-repo-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(&dir.join("test.sqlite3")).unwrap();
        let room_repo = RoomRepo::new(db.clone());
        let ms_repo = MilestoneRepo::new(db);

        let room = room_repo
            .create(&NewRoomRecord {
                name: "MS Room".to_string(),
                kind: "group".to_string(),
                workspace_id: "ws_default".to_string(),
                ..Default::default()
            })
            .unwrap();

        let m1 = ms_repo
            .create_closed(
                &room.id,
                "阶段一",
                1,
                25,
                "完成核心架构",
                &["Doc #1".to_string()],
            )
            .unwrap();
        assert_eq!(m1.seq, 1);
        assert_eq!(m1.deliverables, vec!["Doc #1".to_string()]);

        let m2 = ms_repo
            .create_closed(&room.id, "阶段二", 26, 60, "交付测试", &[])
            .unwrap();
        assert_eq!(m2.seq, 2);

        ms_repo.increment_access_for_range(&room.id, 10, 15).unwrap();
        let reloaded = ms_repo.get(&m1.id).unwrap().unwrap();
        assert_eq!(reloaded.access_count, 1);

        let updated = ms_repo
            .update(
                &m1.id,
                &UpdateMilestoneInput {
                    title: Some("阶段一（已定稿）".to_string()),
                    summary: Some("更新后的结项摘要".to_string()),
                    deliverables: None,
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(updated.title, "阶段一（已定稿）");
        assert_eq!(updated.summary, "更新后的结项摘要");

        let list = ms_repo.list_by_room(&room.id).unwrap();
        assert_eq!(list.len(), 2);

        assert_eq!(ms_repo.delete(&m2.id).unwrap(), Some(room.id.clone()));
        assert_eq!(ms_repo.list_by_room(&room.id).unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
