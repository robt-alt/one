use rusqlite::{params, Connection, OptionalExtension};

use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;
use crate::workflows::model::{SubmitWorkflowConfirmInput, WorkflowDefinition};

const STEP_P3_WORKFLOWS: &str = "p3_workflows_v1";

#[derive(Debug, Clone)]
pub struct WorkflowRunMetaRow {
    pub run_id: String,
    pub space_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub run_number: i64,
    pub trigger_label: String,
    pub harness_label: String,
    pub is_partial_test: bool,
    pub partial_range_label: Option<String>,
    pub draft_override: Option<SubmitWorkflowConfirmInput>,
    pub started_at: i64,
    pub updated_at: i64,
}

/// Apply idempotent P3 workflow tables (`one_workflows`, `one_workflow_runs`).
/// `one_workflow_runs.run_id` references `execution_runs(run_id)` 1:1 (D41).
pub fn apply_p3_workflow_schema(conn: &Connection) -> AppResult<()> {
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
        params![STEP_P3_WORKFLOWS],
        |row| row.get(0),
    )?;
    if done > 0 {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_workflows (
            workflow_id TEXT PRIMARY KEY NOT NULL,
            space_id TEXT NOT NULL,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            icon TEXT NOT NULL DEFAULT 'flow',
            tag TEXT NOT NULL DEFAULT '',
            lifecycle TEXT NOT NULL DEFAULT 'draft',
            version INTEGER NOT NULL DEFAULT 1,
            schedule_enabled INTEGER NOT NULL DEFAULT 0,
            schedule_summary TEXT,
            chat_callable INTEGER NOT NULL DEFAULT 1,
            harness_policy TEXT NOT NULL DEFAULT 'follow_global',
            definition_json TEXT NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_one_workflows_space
            ON one_workflows(space_id, updated_at DESC);

        CREATE TABLE IF NOT EXISTS one_workflow_runs (
            run_id TEXT PRIMARY KEY NOT NULL REFERENCES execution_runs(run_id) ON DELETE CASCADE,
            space_id TEXT NOT NULL,
            workflow_id TEXT NOT NULL,
            workflow_name TEXT NOT NULL,
            run_number INTEGER NOT NULL,
            trigger_label TEXT NOT NULL DEFAULT '',
            harness_label TEXT NOT NULL DEFAULT '',
            is_partial_test INTEGER NOT NULL DEFAULT 0,
            partial_range_label TEXT,
            draft_override_json TEXT,
            started_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_one_workflow_runs_space
            ON one_workflow_runs(space_id, started_at DESC);
        "#,
    )?;

    conn.execute(
        "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
         VALUES (?1, ?2, ?3)",
        params![
            STEP_P3_WORKFLOWS,
            now_epoch(),
            r#"{"v":1,"tables":["one_workflows","one_workflow_runs"]}"#
        ],
    )?;
    Ok(())
}

pub fn list_workflows_in_tx(
    conn: &Connection,
    space_id: &str,
) -> AppResult<Vec<WorkflowDefinition>> {
    let mut stmt = conn.prepare(
        "SELECT definition_json FROM one_workflows
         WHERE space_id = ?1
         ORDER BY updated_at DESC, workflow_id ASC",
    )?;
    let rows = stmt.query_map(params![space_id], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for raw in rows {
        let json_str = raw?;
        if let Ok(wf) = serde_json::from_str::<WorkflowDefinition>(&json_str) {
            out.push(wf);
        }
    }
    Ok(out)
}

pub fn get_workflow_in_tx(
    conn: &Connection,
    space_id: &str,
    workflow_id: &str,
) -> AppResult<Option<WorkflowDefinition>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT definition_json FROM one_workflows WHERE space_id = ?1 AND workflow_id = ?2",
            params![space_id, workflow_id],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        Some(s) => {
            let wf = serde_json::from_str(&s)
                .map_err(|e| AppError::internal(format!("Corrupt workflow json: {e}")))?;
            Ok(Some(wf))
        }
        None => Ok(None),
    }
}

pub fn upsert_workflow_in_tx(conn: &Connection, wf: &WorkflowDefinition) -> AppResult<()> {
    let def_json = serde_json::to_string(wf)
        .map_err(|e| AppError::internal(format!("Failed to serialize workflow: {e}")))?;
    let lifecycle = wf.lifecycle.as_deref().unwrap_or("ready");
    conn.execute(
        "INSERT INTO one_workflows (
            workflow_id, space_id, name, description, icon, tag, lifecycle, version,
            schedule_enabled, schedule_summary, chat_callable, harness_policy, definition_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(workflow_id) DO UPDATE SET
            space_id = excluded.space_id,
            name = excluded.name,
            description = excluded.description,
            icon = excluded.icon,
            tag = excluded.tag,
            lifecycle = excluded.lifecycle,
            version = excluded.version,
            schedule_enabled = excluded.schedule_enabled,
            schedule_summary = excluded.schedule_summary,
            chat_callable = excluded.chat_callable,
            harness_policy = excluded.harness_policy,
            definition_json = excluded.definition_json,
            updated_at = excluded.updated_at",
        params![
            wf.id,
            wf.space_id,
            wf.name,
            wf.description,
            wf.icon,
            wf.tag,
            lifecycle,
            wf.version,
            if wf.schedule_enabled { 1 } else { 0 },
            wf.schedule_summary,
            if wf.chat_callable { 1 } else { 0 },
            wf.harness_policy,
            def_json,
            wf.updated_at,
        ],
    )?;
    Ok(())
}

pub fn delete_workflow_in_tx(
    conn: &Connection,
    space_id: &str,
    workflow_id: &str,
) -> AppResult<bool> {
    let changed = conn.execute(
        "DELETE FROM one_workflows WHERE space_id = ?1 AND workflow_id = ?2",
        params![space_id, workflow_id],
    )?;
    Ok(changed > 0)
}

pub fn next_run_number_in_tx(conn: &Connection, space_id: &str) -> AppResult<i64> {
    let max_num: i64 = conn.query_row(
        "SELECT COALESCE(MAX(run_number), 0) FROM one_workflow_runs WHERE space_id = ?1",
        params![space_id],
        |row| row.get(0),
    )?;
    Ok(max_num + 1)
}

pub fn insert_workflow_run_in_tx(conn: &Connection, row: &WorkflowRunMetaRow) -> AppResult<()> {
    let override_json = row
        .draft_override
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| AppError::internal(format!("Failed to serialize draft override: {e}")))?;
    conn.execute(
        "INSERT INTO one_workflow_runs (
            run_id, space_id, workflow_id, workflow_name, run_number, trigger_label, harness_label,
            is_partial_test, partial_range_label, draft_override_json, started_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            row.run_id,
            row.space_id,
            row.workflow_id,
            row.workflow_name,
            row.run_number,
            row.trigger_label,
            row.harness_label,
            if row.is_partial_test { 1 } else { 0 },
            row.partial_range_label,
            override_json,
            row.started_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub fn list_workflow_runs_in_tx(
    conn: &Connection,
    space_id: &str,
) -> AppResult<Vec<WorkflowRunMetaRow>> {
    let mut stmt = conn.prepare(
        "SELECT run_id, space_id, workflow_id, workflow_name, run_number, trigger_label, harness_label,
                is_partial_test, partial_range_label, draft_override_json, started_at, updated_at
         FROM one_workflow_runs
         WHERE space_id = ?1
         ORDER BY started_at DESC, run_number DESC
         LIMIT 100",
    )?;
    let rows = stmt.query_map(params![space_id], decode_run_meta_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn get_workflow_run_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<Option<WorkflowRunMetaRow>> {
    conn.query_row(
        "SELECT run_id, space_id, workflow_id, workflow_name, run_number, trigger_label, harness_label,
                is_partial_test, partial_range_label, draft_override_json, started_at, updated_at
         FROM one_workflow_runs
         WHERE space_id = ?1 AND run_id = ?2",
        params![space_id, run_id],
        decode_run_meta_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn update_workflow_run_override_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
    payload: &SubmitWorkflowConfirmInput,
    now_ms: i64,
) -> AppResult<()> {
    let json_str = serde_json::to_string(payload)
        .map_err(|e| AppError::internal(format!("Failed to serialize confirm payload: {e}")))?;
    conn.execute(
        "UPDATE one_workflow_runs
         SET draft_override_json = ?3, updated_at = ?4
         WHERE space_id = ?1 AND run_id = ?2",
        params![space_id, run_id, json_str, now_ms],
    )?;
    Ok(())
}

pub fn delete_workflow_run_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<bool> {
    let changed = conn.execute(
        "DELETE FROM one_workflow_runs WHERE space_id = ?1 AND run_id = ?2",
        params![space_id, run_id],
    )?;
    Ok(changed > 0)
}

fn decode_run_meta_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkflowRunMetaRow> {
    let override_raw: Option<String> = row.get(9)?;
    let draft_override = override_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<SubmitWorkflowConfirmInput>(s).ok());
    Ok(WorkflowRunMetaRow {
        run_id: row.get(0)?,
        space_id: row.get(1)?,
        workflow_id: row.get(2)?,
        workflow_name: row.get(3)?,
        run_number: row.get(4)?,
        trigger_label: row.get(5)?,
        harness_label: row.get(6)?,
        is_partial_test: row.get::<_, i64>(7)? != 0,
        partial_range_label: row.get(8)?,
        draft_override,
        started_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}
