use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

/// Sliding window for gentle short-term personal calibration reminders (14 days).
pub const CALIBRATION_SHORT_WINDOW_SECS: f64 = 14.0 * 86_400.0;
/// Rolling window for gated promotion from repeated solo misses into a personal Experience (30 days).
pub const CALIBRATION_PROMOTION_WINDOW_SECS: f64 = 30.0 * 86_400.0;
/// Consecutive clean solo approvals (`solo_ok`) required to automatically clear short-term reminders.
pub const CALIBRATION_DECAY_OK_STREAK: usize = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentCalibrationEvent {
    pub id: String,
    pub agent_id: String,
    pub role_key: String,
    pub room_id: String,
    pub root_workspace_id: String,
    /// `"solo_miss"` | `"solo_ok"`
    pub event_kind: String,
    /// `"work_rework"` | `"chat_block"` | `"peer_review_catch"` | `"work_approved"` | `"chat_approved"`
    pub trigger_source: String,
    pub rework_rounds: i32,
    pub source_msg_id: Option<i64>,
    pub work_order_id: String,
    pub defect_summary: String,
    pub promoted_memory_id: String,
    pub created_at: f64,
}

#[derive(Debug, Clone)]
pub struct NewCalibrationEvent {
    pub agent_id: String,
    pub role_key: String,
    pub room_id: String,
    pub root_workspace_id: String,
    pub event_kind: String,
    pub trigger_source: String,
    pub rework_rounds: i32,
    pub source_msg_id: Option<i64>,
    pub work_order_id: String,
    pub defect_summary: String,
}

/// Pure decay selector for gentle short-term reminders:
/// Scans an agent's recent calibration events (newest first). Once `CALIBRATION_DECAY_OK_STREAK`
/// consecutive `solo_ok` approvals appear ahead of older `solo_miss` records, those misses decay
/// cleanly so the agent never becomes overly timid. Returns up to 2 active `solo_miss` records.
pub fn select_active_calibration_misses(
    events_desc: &[AgentCalibrationEvent],
) -> Vec<&AgentCalibrationEvent> {
    let mut active = Vec::new();
    let mut ok_streak = 0usize;
    for ev in events_desc {
        match ev.event_kind.as_str() {
            "solo_ok" => {
                ok_streak += 1;
                if ok_streak >= CALIBRATION_DECAY_OK_STREAK {
                    break;
                }
            }
            "solo_miss" => {
                ok_streak = 0;
                active.push(ev);
                if active.len() >= 2 {
                    break;
                }
            }
            _ => {}
        }
    }
    active
}

#[derive(Clone)]
pub struct CalibrationRepo {
    db: Database,
}

impl CalibrationRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn decode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentCalibrationEvent> {
        Ok(AgentCalibrationEvent {
            id: row.get(0)?,
            agent_id: row.get(1)?,
            role_key: row.get(2)?,
            room_id: row.get(3)?,
            root_workspace_id: row.get(4)?,
            event_kind: row.get(5)?,
            trigger_source: row.get(6)?,
            rework_rounds: row.get(7)?,
            source_msg_id: row.get(8)?,
            work_order_id: row.get(9)?,
            defect_summary: row.get(10)?,
            promoted_memory_id: row.get(11)?,
            created_at: row.get(12)?,
        })
    }

    /// Record a calibration event idempotently (deduping identical `(agent_id, work_order_id,
    /// event_kind, rework_rounds)` or `(agent_id, room_id, source_msg_id, event_kind)`).
    pub fn record(&self, input: &NewCalibrationEvent) -> AppResult<Option<AgentCalibrationEvent>> {
        let agent_id = input.agent_id.trim();
        let event_kind = match input.event_kind.trim() {
            "solo_miss" => "solo_miss",
            "solo_ok" => "solo_ok",
            _ => return Ok(None),
        };
        if agent_id.is_empty() {
            return Ok(None);
        }

        let work_order_id = input.work_order_id.trim();
        let room_id = input.room_id.trim();
        let defect_summary = take_chars(input.defect_summary.trim(), 280);
        let ts = now_epoch();
        let id = uid("cal");

        let conn = self.db.lock();
        if !work_order_id.is_empty() {
            let exists: Option<i64> = conn
                .query_row(
                    r#"
                    SELECT 1 FROM agent_calibration_events
                    WHERE agent_id = ?1 AND work_order_id = ?2
                      AND event_kind = ?3 AND rework_rounds = ?4
                    LIMIT 1
                    "#,
                    params![agent_id, work_order_id, event_kind, input.rework_rounds],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                return Ok(None);
            }
        } else if let Some(mid) = input.source_msg_id.filter(|&m| m > 0) {
            let exists: Option<i64> = conn
                .query_row(
                    r#"
                    SELECT 1 FROM agent_calibration_events
                    WHERE agent_id = ?1 AND room_id = ?2
                      AND source_msg_id = ?3 AND event_kind = ?4
                    LIMIT 1
                    "#,
                    params![agent_id, room_id, mid, event_kind],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                return Ok(None);
            }
        }

        conn.execute(
            r#"
            INSERT INTO agent_calibration_events (
                id, agent_id, role_key, room_id, root_workspace_id,
                event_kind, trigger_source, rework_rounds, source_msg_id,
                work_order_id, defect_summary, promoted_memory_id, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, '', ?12)
            "#,
            params![
                id,
                agent_id,
                input.role_key.trim(),
                room_id,
                input.root_workspace_id.trim(),
                event_kind,
                input.trigger_source.trim(),
                input.rework_rounds,
                input.source_msg_id,
                work_order_id,
                defect_summary,
                ts,
            ],
        )?;
        let row = conn
            .query_row(
                "SELECT id, agent_id, role_key, room_id, root_workspace_id, event_kind, trigger_source, rework_rounds, source_msg_id, work_order_id, defect_summary, promoted_memory_id, created_at FROM agent_calibration_events WHERE id = ?1",
                params![id],
                Self::decode_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_recent_for_agent(
        &self,
        agent_id: &str,
        since_epoch: f64,
        limit: usize,
    ) -> AppResult<Vec<AgentCalibrationEvent>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, agent_id, role_key, room_id, root_workspace_id,
                   event_kind, trigger_source, rework_rounds, source_msg_id,
                   work_order_id, defect_summary, promoted_memory_id, created_at
            FROM agent_calibration_events
            WHERE agent_id = ?1 AND created_at >= ?2
            ORDER BY created_at DESC, rowid DESC
            LIMIT ?3
            "#,
        )?;
        let rows = stmt
            .query_map(params![agent_id.trim(), since_epoch, limit.clamp(1, 50) as i64], Self::decode_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_unpromoted_misses(
        &self,
        agent_id: &str,
        since_epoch: f64,
        limit: usize,
    ) -> AppResult<Vec<AgentCalibrationEvent>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, agent_id, role_key, room_id, root_workspace_id,
                   event_kind, trigger_source, rework_rounds, source_msg_id,
                   work_order_id, defect_summary, promoted_memory_id, created_at
            FROM agent_calibration_events
            WHERE agent_id = ?1
              AND event_kind = 'solo_miss'
              AND promoted_memory_id = ''
              AND created_at >= ?2
            ORDER BY created_at DESC, rowid DESC
            LIMIT ?3
            "#,
        )?;
        let rows = stmt
            .query_map(params![agent_id.trim(), since_epoch, limit.clamp(1, 20) as i64], Self::decode_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn mark_promoted(&self, event_ids: &[String], memory_id: &str) -> AppResult<()> {
        if event_ids.is_empty() {
            return Ok(());
        }
        let conn = self.db.lock();
        for eid in event_ids {
            conn.execute(
                "UPDATE agent_calibration_events SET promoted_memory_id = ?1 WHERE id = ?2",
                params![memory_id.trim(), eid.trim()],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ev(id: &str, kind: &str, summary: &str, ts: f64) -> AgentCalibrationEvent {
        AgentCalibrationEvent {
            id: id.into(),
            agent_id: "ag_4".into(),
            role_key: "execution".into(),
            room_id: "rm_1".into(),
            root_workspace_id: "ws_1".into(),
            event_kind: kind.into(),
            trigger_source: if kind == "solo_miss" { "chat_block" } else { "chat_approved" }.into(),
            rework_rounds: 0,
            source_msg_id: None,
            work_order_id: String::new(),
            defect_summary: summary.into(),
            promoted_memory_id: String::new(),
            created_at: ts,
        }
    }

    #[test]
    fn calibration_misses_decay_after_two_consecutive_clean_solo_approvals() {
        let single_ok_still_active = vec![
            mk_ev("e3", "solo_ok", "", 30.0),
            mk_ev("e2", "solo_miss", "漏了跨平台并发隔离", 20.0),
        ];
        let active = select_active_calibration_misses(&single_ok_still_active);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "e2");

        let two_oks_clear = vec![
            mk_ev("e4", "solo_ok", "", 40.0),
            mk_ev("e3", "solo_ok", "", 30.0),
            mk_ev("e2", "solo_miss", "漏了跨平台并发隔离", 20.0),
        ];
        assert!(select_active_calibration_misses(&two_oks_clear).is_empty());

        let newer_miss_after_decay = vec![
            mk_ev("e5", "solo_miss", "接口契约遗漏 timeout", 50.0),
            mk_ev("e4", "solo_ok", "", 40.0),
            mk_ev("e3", "solo_ok", "", 30.0),
            mk_ev("e2", "solo_miss", "旧问题已衰减", 20.0),
        ];
        let active2 = select_active_calibration_misses(&newer_miss_after_decay);
        assert_eq!(active2.len(), 1);
        assert_eq!(active2[0].id, "e5");
    }
}
