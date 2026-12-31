use rusqlite::{params, Connection, OptionalExtension};

use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::triggers::model::ScheduleRule;

const STEP_P4_TRIGGERS: &str = "p4_triggers_v1";

/// Apply idempotent P4 local schedule & trigger ledger tables (`one_schedules`, `one_schedule_triggers`).
/// `UNIQUE(schedule_id, fire_key)` guarantees zero duplicate firing across ticks or Core restarts!
pub fn apply_p4_trigger_schema(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        "#,
    )?;
    let done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P4_TRIGGERS],
        |row| row.get(0),
    )?;
    if done > 0 {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schedules (
            schedule_id TEXT PRIMARY KEY NOT NULL,
            space_id TEXT NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
            cycle TEXT NOT NULL,
            weekdays_json TEXT NOT NULL DEFAULT '[]',
            day_of_month INTEGER NOT NULL DEFAULT 1,
            time_hhmm TEXT NOT NULL,
            action_kind TEXT NOT NULL,
            workflow_id TEXT,
            workflow_name TEXT,
            instruction_text TEXT,
            task_title TEXT,
            task_project_name TEXT,
            delivery_note TEXT NOT NULL DEFAULT '',
            miss_policy TEXT NOT NULL DEFAULT 'skip_and_notify',
            last_run_status TEXT NOT NULL DEFAULT 'never',
            last_run_label TEXT NOT NULL DEFAULT '',
            last_fired_key TEXT,
            created_by TEXT NOT NULL DEFAULT 'manual',
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_one_schedules_space
            ON one_schedules(space_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_one_schedules_enabled
            ON one_schedules(enabled);

        CREATE TABLE IF NOT EXISTS one_schedule_triggers (
            trigger_id TEXT PRIMARY KEY NOT NULL,
            schedule_id TEXT NOT NULL REFERENCES one_schedules(schedule_id) ON DELETE CASCADE,
            space_id TEXT NOT NULL,
            fire_key TEXT NOT NULL,
            status TEXT NOT NULL,
            target_run_id TEXT,
            error TEXT,
            fired_at REAL NOT NULL,
            UNIQUE(schedule_id, fire_key)
        );
        "#,
    )?;

    conn.execute(
        "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
         VALUES (?1, ?2, ?3)",
        params![
            STEP_P4_TRIGGERS,
            now_epoch(),
            r#"{"v":1,"tables":["one_schedules","one_schedule_triggers"]}"#
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct StoredScheduleRow {
    pub rule: ScheduleRule,
    pub last_fired_key: Option<String>,
}

pub fn list_schedules_in_tx(
    conn: &Connection,
    space_id: &str,
) -> AppResult<Vec<StoredScheduleRow>> {
    let mut stmt = conn.prepare(
        "SELECT schedule_id, space_id, enabled, cycle, weekdays_json, day_of_month, time_hhmm,
                action_kind, workflow_id, workflow_name, instruction_text, task_title, task_project_name,
                delivery_note, miss_policy, last_run_status, last_run_label, last_fired_key, created_by, updated_at
         FROM one_schedules
         WHERE space_id = ?1
         ORDER BY updated_at DESC, schedule_id ASC",
    )?;
    let rows = stmt.query_map(params![space_id], decode_schedule_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_all_enabled_schedules_in_tx(conn: &Connection) -> AppResult<Vec<StoredScheduleRow>> {
    let mut stmt = conn.prepare(
        "SELECT schedule_id, space_id, enabled, cycle, weekdays_json, day_of_month, time_hhmm,
                action_kind, workflow_id, workflow_name, instruction_text, task_title, task_project_name,
                delivery_note, miss_policy, last_run_status, last_run_label, last_fired_key, created_by, updated_at
         FROM one_schedules
         WHERE enabled = 1
         ORDER BY updated_at ASC",
    )?;
    let rows = stmt.query_map([], decode_schedule_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn get_schedule_in_tx(
    conn: &Connection,
    space_id: &str,
    schedule_id: &str,
) -> AppResult<Option<StoredScheduleRow>> {
    conn.query_row(
        "SELECT schedule_id, space_id, enabled, cycle, weekdays_json, day_of_month, time_hhmm,
                action_kind, workflow_id, workflow_name, instruction_text, task_title, task_project_name,
                delivery_note, miss_policy, last_run_status, last_run_label, last_fired_key, created_by, updated_at
         FROM one_schedules
         WHERE space_id = ?1 AND schedule_id = ?2",
        params![space_id, schedule_id],
        decode_schedule_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn upsert_schedule_in_tx(
    conn: &Connection,
    rule: &ScheduleRule,
    last_fired_key: Option<&str>,
) -> AppResult<()> {
    let weekdays_json = serde_json::to_string(&rule.weekdays)
        .map_err(|e| AppError::internal(format!("Failed to serialize weekdays: {e}")))?;
    conn.execute(
        "INSERT INTO one_schedules (
            schedule_id, space_id, enabled, cycle, weekdays_json, day_of_month, time_hhmm,
            action_kind, workflow_id, workflow_name, instruction_text, task_title, task_project_name,
            delivery_note, miss_policy, last_run_status, last_run_label, last_fired_key, created_by, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
         ON CONFLICT(schedule_id) DO UPDATE SET
            space_id = excluded.space_id,
            enabled = excluded.enabled,
            cycle = excluded.cycle,
            weekdays_json = excluded.weekdays_json,
            day_of_month = excluded.day_of_month,
            time_hhmm = excluded.time_hhmm,
            action_kind = excluded.action_kind,
            workflow_id = excluded.workflow_id,
            workflow_name = excluded.workflow_name,
            instruction_text = excluded.instruction_text,
            task_title = excluded.task_title,
            task_project_name = excluded.task_project_name,
            delivery_note = excluded.delivery_note,
            miss_policy = excluded.miss_policy,
            last_run_status = excluded.last_run_status,
            last_run_label = excluded.last_run_label,
            last_fired_key = COALESCE(excluded.last_fired_key, one_schedules.last_fired_key),
            created_by = excluded.created_by,
            updated_at = excluded.updated_at",
        params![
            rule.id,
            rule.space_id,
            if rule.enabled { 1 } else { 0 },
            rule.cycle,
            weekdays_json,
            rule.day_of_month as i64,
            rule.time,
            rule.action_kind,
            rule.workflow_id,
            rule.workflow_name,
            rule.instruction_text,
            rule.task_title,
            rule.task_project_name,
            rule.delivery_note,
            rule.miss_policy,
            rule.last_run_status,
            rule.last_run_label,
            last_fired_key,
            rule.created_by,
            rule.updated_at,
        ],
    )?;
    Ok(())
}

pub fn delete_schedule_in_tx(
    conn: &Connection,
    space_id: &str,
    schedule_id: &str,
) -> AppResult<bool> {
    let changed = conn.execute(
        "DELETE FROM one_schedules WHERE space_id = ?1 AND schedule_id = ?2",
        params![space_id, schedule_id],
    )?;
    Ok(changed > 0)
}

/// Atomically claim a `(schedule_id, fire_key)` slot in `one_schedule_triggers`.
/// Returns `Ok(Some(trigger_id))` on first claim, or `Ok(None)` if this slot was already claimed!
pub fn try_claim_trigger_slot_in_tx(
    conn: &Connection,
    schedule_id: &str,
    space_id: &str,
    fire_key: &str,
    status: &str,
    now: f64,
) -> AppResult<Option<String>> {
    let trigger_id = uid("trig");
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO one_schedule_triggers (
            trigger_id, schedule_id, space_id, fire_key, status, target_run_id, error, fired_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6)",
        params![trigger_id, schedule_id, space_id, fire_key, status, now],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    conn.execute(
        "UPDATE one_schedules SET last_fired_key = ?2 WHERE schedule_id = ?1",
        params![schedule_id, fire_key],
    )?;
    Ok(Some(trigger_id))
}

pub fn finalize_trigger_slot_in_tx(
    conn: &Connection,
    trigger_id: &str,
    schedule_id: &str,
    status: &str,
    target_run_id: Option<&str>,
    error: Option<&str>,
    last_run_status: &str,
    last_run_label: &str,
    now_ms: i64,
) -> AppResult<()> {
    conn.execute(
        "UPDATE one_schedule_triggers
         SET status = ?2, target_run_id = ?3, error = ?4
         WHERE trigger_id = ?1",
        params![trigger_id, status, target_run_id, error],
    )?;
    conn.execute(
        "UPDATE one_schedules
         SET last_run_status = ?2, last_run_label = ?3, updated_at = ?4
         WHERE schedule_id = ?1",
        params![schedule_id, last_run_status, last_run_label, now_ms],
    )?;
    Ok(())
}

fn decode_schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredScheduleRow> {
    let weekdays_raw: String = row.get(4)?;
    let weekdays: Vec<u32> = serde_json::from_str(&weekdays_raw).unwrap_or_default();
    let rule = ScheduleRule {
        id: row.get(0)?,
        space_id: row.get(1)?,
        enabled: row.get::<_, i64>(2)? != 0,
        cycle: row.get(3)?,
        weekdays,
        day_of_month: row.get::<_, i64>(5)?.clamp(1, 28) as u32,
        time: row.get(6)?,
        action_kind: row.get(7)?,
        workflow_id: row.get(8)?,
        workflow_name: row.get(9)?,
        instruction_text: row.get(10)?,
        task_title: row.get(11)?,
        task_project_name: row.get(12)?,
        delivery_note: row.get(13)?,
        miss_policy: row.get(14)?,
        last_run_status: row.get(15)?,
        last_run_label: row.get(16)?,
        created_by: row.get(18)?,
        updated_at: row.get(19)?,
    };
    Ok(StoredScheduleRow {
        rule,
        last_fired_key: row.get(17)?,
    })
}
