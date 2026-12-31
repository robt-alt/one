use rusqlite::{params, Connection, OptionalExtension};

use crate::shared::error::{AppError, AppResult};
use crate::shared::id::uid;
use crate::shared::time::now_epoch;
use crate::triggers::model::{
    default_timezone, ScheduleNotificationRecord, ScheduleRule, ScheduleTriggerRecord,
};

const STEP_P4_TRIGGERS: &str = "p4_triggers_v1";
const STEP_P4_TRIGGERS_V2: &str = "p4_triggers_v2_complete";

/// Apply idempotent P4 local schedule & trigger ledger tables (`one_schedules`,
/// `one_schedule_triggers`, `one_schedule_notifications`).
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
    let done_v1: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P4_TRIGGERS],
        |row| row.get(0),
    )?;
    if done_v1 == 0 {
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
    }

    let done_v2: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P4_TRIGGERS_V2],
        |row| row.get(0),
    )?;
    if done_v2 == 0 {
        ensure_column(conn, "one_schedules", "timezone", "TEXT NOT NULL DEFAULT 'local'")?;
        ensure_column(conn, "one_schedules", "agent_id", "TEXT")?;
        ensure_column(conn, "one_schedules", "agent_name", "TEXT")?;
        ensure_column(
            conn,
            "one_schedules",
            "needs_target_rebind",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_column(conn, "one_schedules", "task_project_id", "TEXT")?;
        ensure_column(conn, "one_schedules", "task_assignee_id", "TEXT")?;
        ensure_column(conn, "one_schedules", "initial_input_template", "TEXT")?;
        ensure_column(conn, "one_schedules", "missed_count", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_column(conn, "one_schedules", "request_id", "TEXT")?;
        ensure_column(conn, "one_schedules", "latest_missed_key", "TEXT")?;

        ensure_column(conn, "one_schedule_triggers", "target_order_id", "TEXT")?;
        ensure_column(conn, "one_schedule_triggers", "target_turn_id", "TEXT")?;
        ensure_column(conn, "one_schedule_triggers", "reply_summary", "TEXT")?;
        ensure_column(conn, "one_schedule_triggers", "period_input", "TEXT")?;

        conn.execute_batch(
            r#"
            CREATE UNIQUE INDEX IF NOT EXISTS idx_one_schedules_space_request
                ON one_schedules(space_id, request_id)
                WHERE request_id IS NOT NULL;

            CREATE TABLE IF NOT EXISTS one_schedule_notifications (
                notification_id TEXT PRIMARY KEY NOT NULL,
                space_id TEXT NOT NULL,
                schedule_id TEXT NOT NULL REFERENCES one_schedules(schedule_id) ON DELETE CASCADE,
                summary_key TEXT NOT NULL,
                kind TEXT NOT NULL,
                missed_count INTEGER NOT NULL DEFAULT 0,
                missed_fire_keys_json TEXT NOT NULL DEFAULT '[]',
                latest_fire_key TEXT NOT NULL DEFAULT '',
                target_destination TEXT NOT NULL DEFAULT '',
                message TEXT NOT NULL,
                created_at REAL NOT NULL,
                UNIQUE(schedule_id, summary_key)
            );
            CREATE INDEX IF NOT EXISTS idx_one_sched_notif_space
                ON one_schedule_notifications(space_id, created_at DESC);
            "#,
        )?;

        // Normalize legacy `chief_instruction` rows safely without auto-enabling (`04#schedule`)
        conn.execute(
            "UPDATE one_schedules
             SET action_kind = 'agent_instruction',
                 needs_target_rebind = CASE WHEN agent_id IS NULL OR TRIM(agent_id) = '' THEN 1 ELSE 0 END
             WHERE action_kind = 'chief_instruction'",
            [],
        )?;

        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P4_TRIGGERS_V2,
                now_epoch(),
                r#"{"v":2,"features":["3_targets","timezone","missed_summary","request_id"]}"#
            ],
        )?;
    }

    Ok(())
}

fn ensure_column(conn: &Connection, table: &str, column: &str, col_def: &str) -> AppResult<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == column) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {col_def}"),
            [],
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct StoredScheduleRow {
    pub rule: ScheduleRule,
    pub last_fired_key: Option<String>,
    pub latest_missed_key: Option<String>,
    pub request_id: Option<String>,
}

const SELECT_SCHEDULE_COLS: &str = "
    schedule_id, space_id, enabled, cycle, weekdays_json, day_of_month, time_hhmm,
    timezone, action_kind, workflow_id, workflow_name, agent_id, agent_name,
    needs_target_rebind, instruction_text, task_title, task_project_id, task_project_name,
    task_assignee_id, initial_input_template, delivery_note, miss_policy,
    last_run_status, last_run_label, missed_count, last_fired_key, latest_missed_key,
    request_id, created_by, updated_at
";

pub fn list_schedules_in_tx(
    conn: &Connection,
    space_id: &str,
) -> AppResult<Vec<StoredScheduleRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_SCHEDULE_COLS}
         FROM one_schedules
         WHERE space_id = ?1
         ORDER BY updated_at DESC, schedule_id ASC"
    ))?;
    let rows = stmt.query_map(params![space_id], decode_schedule_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_all_enabled_schedules_in_tx(conn: &Connection) -> AppResult<Vec<StoredScheduleRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_SCHEDULE_COLS}
         FROM one_schedules
         WHERE enabled = 1
         ORDER BY updated_at ASC"
    ))?;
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
        &format!(
            "SELECT {SELECT_SCHEDULE_COLS}
             FROM one_schedules
             WHERE space_id = ?1 AND schedule_id = ?2"
        ),
        params![space_id, schedule_id],
        decode_schedule_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn find_schedule_by_request_in_tx(
    conn: &Connection,
    space_id: &str,
    request_id: &str,
) -> AppResult<Option<StoredScheduleRow>> {
    conn.query_row(
        &format!(
            "SELECT {SELECT_SCHEDULE_COLS}
             FROM one_schedules
             WHERE space_id = ?1 AND request_id = ?2"
        ),
        params![space_id, request_id],
        decode_schedule_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn upsert_schedule_in_tx(
    conn: &Connection,
    rule: &ScheduleRule,
    last_fired_key: Option<&str>,
    latest_missed_key: Option<&str>,
    request_id: Option<&str>,
) -> AppResult<()> {
    let weekdays_json = serde_json::to_string(&rule.weekdays)
        .map_err(|e| AppError::internal(format!("Failed to serialize weekdays: {e}")))?;
    conn.execute(
        "INSERT INTO one_schedules (
            schedule_id, space_id, enabled, cycle, weekdays_json, day_of_month, time_hhmm,
            timezone, action_kind, workflow_id, workflow_name, agent_id, agent_name,
            needs_target_rebind, instruction_text, task_title, task_project_id, task_project_name,
            task_assignee_id, initial_input_template, delivery_note, miss_policy,
            last_run_status, last_run_label, missed_count, last_fired_key, latest_missed_key,
            request_id, created_by, updated_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17, ?18,
            ?19, ?20, ?21, ?22,
            ?23, ?24, ?25, ?26, ?27,
            ?28, ?29, ?30
         )
         ON CONFLICT(schedule_id) DO UPDATE SET
            space_id = excluded.space_id,
            enabled = excluded.enabled,
            cycle = excluded.cycle,
            weekdays_json = excluded.weekdays_json,
            day_of_month = excluded.day_of_month,
            time_hhmm = excluded.time_hhmm,
            timezone = excluded.timezone,
            action_kind = excluded.action_kind,
            workflow_id = excluded.workflow_id,
            workflow_name = excluded.workflow_name,
            agent_id = excluded.agent_id,
            agent_name = excluded.agent_name,
            needs_target_rebind = excluded.needs_target_rebind,
            instruction_text = excluded.instruction_text,
            task_title = excluded.task_title,
            task_project_id = excluded.task_project_id,
            task_project_name = excluded.task_project_name,
            task_assignee_id = excluded.task_assignee_id,
            initial_input_template = excluded.initial_input_template,
            delivery_note = excluded.delivery_note,
            miss_policy = excluded.miss_policy,
            last_run_status = excluded.last_run_status,
            last_run_label = excluded.last_run_label,
            missed_count = excluded.missed_count,
            last_fired_key = COALESCE(excluded.last_fired_key, one_schedules.last_fired_key),
            latest_missed_key = COALESCE(excluded.latest_missed_key, one_schedules.latest_missed_key),
            request_id = COALESCE(excluded.request_id, one_schedules.request_id),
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
            rule.timezone,
            rule.action_kind,
            rule.workflow_id,
            rule.workflow_name,
            rule.agent_id,
            rule.agent_name,
            if rule.needs_target_rebind { 1 } else { 0 },
            rule.instruction_text,
            rule.task_title,
            rule.task_project_id,
            rule.task_project_name,
            rule.task_assignee_id,
            rule.initial_input_template,
            rule.delivery_note,
            rule.miss_policy,
            rule.last_run_status,
            rule.last_run_label,
            rule.missed_count as i64,
            last_fired_key,
            latest_missed_key,
            request_id,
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
    period_input: Option<&str>,
    now: f64,
) -> AppResult<Option<String>> {
    let trigger_id = uid("trig");
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO one_schedule_triggers (
            trigger_id, schedule_id, space_id, fire_key, status,
            target_run_id, target_order_id, target_turn_id, reply_summary, period_input,
            error, fired_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL, NULL, ?6, NULL, ?7)",
        params![trigger_id, schedule_id, space_id, fire_key, status, period_input, now],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    if !fire_key.starts_with("manual:") && !fire_key.starts_with("catchup:") {
        conn.execute(
            "UPDATE one_schedules SET last_fired_key = ?2 WHERE schedule_id = ?1",
            params![schedule_id, fire_key],
        )?;
    }
    Ok(Some(trigger_id))
}

/// Look up an existing trigger row for `(schedule_id, fire_key)` (for crash reconciliation `A48`).
pub fn get_trigger_by_key_in_tx(
    conn: &Connection,
    schedule_id: &str,
    fire_key: &str,
) -> AppResult<Option<ScheduleTriggerRecord>> {
    conn.query_row(
        "SELECT trigger_id, schedule_id, space_id, fire_key, status,
                target_run_id, target_order_id, target_turn_id, reply_summary, period_input,
                error, fired_at
         FROM one_schedule_triggers
         WHERE schedule_id = ?1 AND fire_key = ?2",
        params![schedule_id, fire_key],
        decode_trigger_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn list_triggers_for_schedule_in_tx(
    conn: &Connection,
    space_id: &str,
    schedule_id: &str,
) -> AppResult<Vec<ScheduleTriggerRecord>> {
    let mut stmt = conn.prepare(
        "SELECT trigger_id, schedule_id, space_id, fire_key, status,
                target_run_id, target_order_id, target_turn_id, reply_summary, period_input,
                error, fired_at
         FROM one_schedule_triggers
         WHERE space_id = ?1 AND schedule_id = ?2
         ORDER BY fired_at DESC, fire_key DESC
         LIMIT 100",
    )?;
    let rows = stmt.query_map(params![space_id, schedule_id], decode_trigger_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_incomplete_firing_triggers_in_tx(
    conn: &Connection,
) -> AppResult<Vec<ScheduleTriggerRecord>> {
    let mut stmt = conn.prepare(
        "SELECT trigger_id, schedule_id, space_id, fire_key, status,
                target_run_id, target_order_id, target_turn_id, reply_summary, period_input,
                error, fired_at
         FROM one_schedule_triggers
         WHERE status = 'firing'
         ORDER BY fired_at ASC",
    )?;
    let rows = stmt.query_map([], decode_trigger_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub fn finalize_trigger_slot_in_tx(
    conn: &Connection,
    trigger_id: &str,
    schedule_id: &str,
    status: &str,
    target_run_id: Option<&str>,
    target_order_id: Option<&str>,
    target_turn_id: Option<&str>,
    reply_summary: Option<&str>,
    error: Option<&str>,
    last_run_status: &str,
    last_run_label: &str,
    missed_count: u32,
    latest_missed_key: Option<&str>,
    now_ms: i64,
) -> AppResult<()> {
    conn.execute(
        "UPDATE one_schedule_triggers
         SET status = ?2,
             target_run_id = COALESCE(?3, target_run_id),
             target_order_id = COALESCE(?4, target_order_id),
             target_turn_id = COALESCE(?5, target_turn_id),
             reply_summary = COALESCE(?6, reply_summary),
             error = ?7
         WHERE trigger_id = ?1",
        params![
            trigger_id,
            status,
            target_run_id,
            target_order_id,
            target_turn_id,
            reply_summary,
            error
        ],
    )?;
    conn.execute(
        "UPDATE one_schedules
         SET last_run_status = ?2,
             last_run_label = ?3,
             missed_count = ?4,
             latest_missed_key = COALESCE(?5, latest_missed_key),
             updated_at = ?6
         WHERE schedule_id = ?1",
        params![
            schedule_id,
            last_run_status,
            last_run_label,
            missed_count as i64,
            latest_missed_key,
            now_ms
        ],
    )?;
    Ok(())
}

/// Insert a deduplicated schedule notification (`UNIQUE(schedule_id, summary_key)` — `A269`, `A275`).
/// Returns `Ok(true)` if newly inserted, `Ok(false)` if already recorded!
pub fn insert_notification_once_in_tx(
    conn: &Connection,
    rec: &ScheduleNotificationRecord,
) -> AppResult<bool> {
    let keys_json = serde_json::to_string(&rec.missed_fire_keys)
        .map_err(|e| AppError::internal(format!("Failed to serialize missed_fire_keys: {e}")))?;
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO one_schedule_notifications (
            notification_id, space_id, schedule_id, summary_key, kind,
            missed_count, missed_fire_keys_json, latest_fire_key,
            target_destination, message, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            rec.notification_id,
            rec.space_id,
            rec.schedule_id,
            rec.summary_key,
            rec.kind,
            rec.missed_count as i64,
            keys_json,
            rec.latest_fire_key,
            rec.target_destination,
            rec.message,
            rec.created_at,
        ],
    )?;
    Ok(inserted > 0)
}

pub fn list_notifications_in_tx(
    conn: &Connection,
    space_id: &str,
    schedule_id: Option<&str>,
) -> AppResult<Vec<ScheduleNotificationRecord>> {
    let mut out = Vec::new();
    if let Some(sid) = schedule_id {
        let mut stmt = conn.prepare(
            "SELECT notification_id, space_id, schedule_id, summary_key, kind,
                    missed_count, missed_fire_keys_json, latest_fire_key,
                    target_destination, message, created_at
             FROM one_schedule_notifications
             WHERE space_id = ?1 AND schedule_id = ?2
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id, sid], decode_notification_row)?;
        for r in rows {
            out.push(r?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT notification_id, space_id, schedule_id, summary_key, kind,
                    missed_count, missed_fire_keys_json, latest_fire_key,
                    target_destination, message, created_at
             FROM one_schedule_notifications
             WHERE space_id = ?1
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id], decode_notification_row)?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}

fn decode_schedule_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredScheduleRow> {
    let weekdays_raw: String = row.get(4)?;
    let weekdays: Vec<u32> = serde_json::from_str(&weekdays_raw).unwrap_or_default();
    let tz_raw: Option<String> = row.get(7)?;
    let timezone = tz_raw
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(default_timezone);
    let raw_action_kind: String = row.get(8)?;
    let action_kind = if raw_action_kind == "chief_instruction" {
        "agent_instruction".to_string()
    } else {
        raw_action_kind
    };
    let rule = ScheduleRule {
        id: row.get(0)?,
        space_id: row.get(1)?,
        enabled: row.get::<_, i64>(2)? != 0,
        cycle: row.get(3)?,
        weekdays,
        day_of_month: row.get::<_, i64>(5)?.clamp(1, 28) as u32,
        time: row.get(6)?,
        timezone,
        action_kind,
        workflow_id: row.get(9)?,
        workflow_name: row.get(10)?,
        agent_id: row.get(11)?,
        agent_name: row.get(12)?,
        needs_target_rebind: row.get::<_, i64>(13)? != 0,
        instruction_text: row.get(14)?,
        task_title: row.get(15)?,
        task_project_id: row.get(16)?,
        task_project_name: row.get(17)?,
        task_assignee_id: row.get(18)?,
        initial_input_template: row.get(19)?,
        delivery_note: row.get(20)?,
        miss_policy: row.get(21)?,
        last_run_status: row.get(22)?,
        last_run_label: row.get(23)?,
        missed_count: row.get::<_, i64>(24)?.max(0) as u32,
        created_by: row.get(28)?,
        updated_at: row.get(29)?,
    };
    Ok(StoredScheduleRow {
        rule,
        last_fired_key: row.get(25)?,
        latest_missed_key: row.get(26)?,
        request_id: row.get(27)?,
    })
}

fn decode_trigger_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleTriggerRecord> {
    Ok(ScheduleTriggerRecord {
        trigger_id: row.get(0)?,
        schedule_id: row.get(1)?,
        space_id: row.get(2)?,
        fire_key: row.get(3)?,
        status: row.get(4)?,
        target_run_id: row.get(5)?,
        target_order_id: row.get(6)?,
        target_turn_id: row.get(7)?,
        reply_summary: row.get(8)?,
        period_input: row.get(9)?,
        error: row.get(10)?,
        fired_at: row.get(11)?,
    })
}

fn decode_notification_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<ScheduleNotificationRecord> {
    let raw_keys: String = row.get(6)?;
    let missed_fire_keys: Vec<String> = serde_json::from_str(&raw_keys).unwrap_or_default();
    Ok(ScheduleNotificationRecord {
        notification_id: row.get(0)?,
        space_id: row.get(1)?,
        schedule_id: row.get(2)?,
        summary_key: row.get(3)?,
        kind: row.get(4)?,
        missed_count: row.get::<_, i64>(5)?.max(0) as u32,
        missed_fire_keys,
        latest_fire_key: row.get(7)?,
        target_destination: row.get(8)?,
        message: row.get(9)?,
        created_at: row.get(10)?,
    })
}
