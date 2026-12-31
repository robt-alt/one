use rusqlite::{params, Connection, OptionalExtension};

use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;
use crate::workflows::model::{
    SubmitWorkflowConfirmInput, WorkflowArtifactRecord, WorkflowDefinition,
};

const STEP_P3_WORKFLOWS: &str = "p3_workflows_v1";
const STEP_P3_WORKFLOW_ARTIFACTS: &str = "p3_workflow_artifacts_v1";
const STEP_P4_NESTED_LINKS: &str = "p4_nested_links_v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedNodeLinkRow {
    pub space_id: String,
    pub parent_run_id: String,
    pub parent_node_id: String,
    pub generation: i64,
    pub child_kind: String,
    pub child_run_id: Option<String>,
    pub child_order_id: Option<String>,
    pub hop_depth: u32,
    pub call_chain: Vec<String>,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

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
    if done == 0 {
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
    }

    // D52 artifact lifecycle & cross-run reference lease tables
    let art_done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P3_WORKFLOW_ARTIFACTS],
        |row| row.get(0),
    )?;
    if art_done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_workflow_artifacts (
                artifact_id TEXT PRIMARY KEY NOT NULL,
                space_id TEXT NOT NULL,
                run_id TEXT NOT NULL REFERENCES execution_runs(run_id) ON DELETE CASCADE,
                node_id TEXT NOT NULL,
                generation INTEGER NOT NULL DEFAULT 1,
                kind TEXT NOT NULL CHECK(kind IN ('final_deliverable','intermediate','shared_temp','execution_record')),
                label TEXT NOT NULL,
                content_text TEXT,
                storage_path TEXT,
                status TEXT NOT NULL CHECK(status IN ('active','promoted_final','purged')),
                expires_at REAL,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL,
                purged_at REAL
            );
            CREATE INDEX IF NOT EXISTS idx_one_wf_artifacts_run
                ON one_workflow_artifacts(space_id, run_id, created_at ASC);
            CREATE INDEX IF NOT EXISTS idx_one_wf_artifacts_expire
                ON one_workflow_artifacts(space_id, status, expires_at);

            CREATE TABLE IF NOT EXISTS one_workflow_artifact_refs (
                artifact_id TEXT NOT NULL REFERENCES one_workflow_artifacts(artifact_id) ON DELETE CASCADE,
                holder_kind TEXT NOT NULL,
                holder_id TEXT NOT NULL,
                acquired_at REAL NOT NULL,
                released_at REAL,
                PRIMARY KEY (artifact_id, holder_kind, holder_id)
            );
            CREATE INDEX IF NOT EXISTS idx_one_wf_art_refs_active
                ON one_workflow_artifact_refs(artifact_id)
                WHERE released_at IS NULL;
            "#,
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P3_WORKFLOW_ARTIFACTS,
                now_epoch(),
                r#"{"v":1,"tables":["one_workflow_artifacts","one_workflow_artifact_refs"]}"#
            ],
        )?;
    }

    // P4 bidirectional nesting link table (`one_nested_node_links`) for idempotent restart-safe
    // child workflow / delegated task creation & cycle/hop propagation (`A27`, `A35`, `A123`, `A258`).
    let links_done: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![STEP_P4_NESTED_LINKS],
        |row| row.get(0),
    )?;
    if links_done == 0 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS one_nested_node_links (
                space_id TEXT NOT NULL,
                parent_run_id TEXT NOT NULL REFERENCES execution_runs(run_id) ON DELETE CASCADE,
                parent_node_id TEXT NOT NULL,
                generation INTEGER NOT NULL DEFAULT 1,
                child_kind TEXT NOT NULL CHECK(child_kind IN ('workflow','task')),
                child_run_id TEXT,
                child_order_id TEXT,
                hop_depth INTEGER NOT NULL DEFAULT 1,
                call_chain_json TEXT NOT NULL DEFAULT '[]',
                status TEXT NOT NULL DEFAULT 'active',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (parent_run_id, parent_node_id, generation)
            );
            CREATE INDEX IF NOT EXISTS idx_one_nested_links_child_run
                ON one_nested_node_links(space_id, child_run_id);
            CREATE INDEX IF NOT EXISTS idx_one_nested_links_child_order
                ON one_nested_node_links(space_id, child_order_id);
            "#,
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
             VALUES (?1, ?2, ?3)",
            params![
                STEP_P4_NESTED_LINKS,
                now_epoch(),
                r#"{"v":1,"tables":["one_nested_node_links"]}"#
            ],
        )?;
    }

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

pub fn get_nested_link_in_tx(
    conn: &Connection,
    parent_run_id: &str,
    parent_node_id: &str,
    generation: i64,
) -> AppResult<Option<NestedNodeLinkRow>> {
    conn.query_row(
        "SELECT space_id, parent_run_id, parent_node_id, generation, child_kind,
                child_run_id, child_order_id, hop_depth, call_chain_json, status,
                created_at, updated_at
         FROM one_nested_node_links
         WHERE parent_run_id = ?1 AND parent_node_id = ?2 AND generation = ?3",
        params![parent_run_id, parent_node_id, generation],
        decode_nested_link_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn upsert_nested_link_in_tx(conn: &Connection, row: &NestedNodeLinkRow) -> AppResult<()> {
    let chain_json = serde_json::to_string(&row.call_chain)
        .map_err(|e| AppError::internal(format!("Failed to serialize call_chain: {e}")))?;
    conn.execute(
        "INSERT INTO one_nested_node_links (
            space_id, parent_run_id, parent_node_id, generation, child_kind,
            child_run_id, child_order_id, hop_depth, call_chain_json, status,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(parent_run_id, parent_node_id, generation) DO UPDATE SET
            child_run_id = COALESCE(excluded.child_run_id, one_nested_node_links.child_run_id),
            child_order_id = COALESCE(excluded.child_order_id, one_nested_node_links.child_order_id),
            hop_depth = excluded.hop_depth,
            call_chain_json = excluded.call_chain_json,
            status = excluded.status,
            updated_at = excluded.updated_at",
        params![
            row.space_id,
            row.parent_run_id,
            row.parent_node_id,
            row.generation,
            row.child_kind,
            row.child_run_id,
            row.child_order_id,
            row.hop_depth as i64,
            chain_json,
            row.status,
            row.created_at,
            row.updated_at,
        ],
    )?;
    Ok(())
}

pub fn find_parent_link_by_child_run_in_tx(
    conn: &Connection,
    space_id: &str,
    child_run_id: &str,
) -> AppResult<Option<NestedNodeLinkRow>> {
    conn.query_row(
        "SELECT space_id, parent_run_id, parent_node_id, generation, child_kind,
                child_run_id, child_order_id, hop_depth, call_chain_json, status,
                created_at, updated_at
         FROM one_nested_node_links
         WHERE space_id = ?1 AND child_run_id = ?2
         ORDER BY updated_at DESC LIMIT 1",
        params![space_id, child_run_id],
        decode_nested_link_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn find_parent_link_by_child_order_in_tx(
    conn: &Connection,
    space_id: &str,
    child_order_id: &str,
) -> AppResult<Option<NestedNodeLinkRow>> {
    conn.query_row(
        "SELECT space_id, parent_run_id, parent_node_id, generation, child_kind,
                child_run_id, child_order_id, hop_depth, call_chain_json, status,
                created_at, updated_at
         FROM one_nested_node_links
         WHERE space_id = ?1 AND child_order_id = ?2
         ORDER BY updated_at DESC LIMIT 1",
        params![space_id, child_order_id],
        decode_nested_link_row,
    )
    .optional()
    .map_err(AppError::from)
}

pub fn list_child_links_for_parent_in_tx(
    conn: &Connection,
    space_id: &str,
    parent_run_id: &str,
) -> AppResult<Vec<NestedNodeLinkRow>> {
    let mut stmt = conn.prepare(
        "SELECT space_id, parent_run_id, parent_node_id, generation, child_kind,
                child_run_id, child_order_id, hop_depth, call_chain_json, status,
                created_at, updated_at
         FROM one_nested_node_links
         WHERE space_id = ?1 AND parent_run_id = ?2
         ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map(params![space_id, parent_run_id], decode_nested_link_row)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn decode_nested_link_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NestedNodeLinkRow> {
    let raw_chain: String = row.get(8)?;
    let call_chain: Vec<String> = serde_json::from_str(&raw_chain).unwrap_or_default();
    Ok(NestedNodeLinkRow {
        space_id: row.get(0)?,
        parent_run_id: row.get(1)?,
        parent_node_id: row.get(2)?,
        generation: row.get(3)?,
        child_kind: row.get(4)?,
        child_run_id: row.get(5)?,
        child_order_id: row.get(6)?,
        hop_depth: row.get::<_, i64>(7)?.max(0) as u32,
        call_chain,
        status: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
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

pub fn insert_artifact_in_tx(conn: &Connection, art: &WorkflowArtifactRecord) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO one_workflow_artifacts (
            artifact_id, space_id, run_id, node_id, generation, kind, label,
            content_text, storage_path, status, expires_at, created_at, updated_at, purged_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            art.artifact_id,
            art.space_id,
            art.run_id,
            art.node_id,
            art.generation,
            art.kind,
            art.label,
            art.content_text,
            art.storage_path,
            art.status,
            art.expires_at,
            art.created_at,
            art.updated_at,
            art.purged_at,
        ],
    )?;
    Ok(())
}

pub fn list_run_artifacts_in_tx(
    conn: &Connection,
    space_id: &str,
    run_id: &str,
) -> AppResult<Vec<WorkflowArtifactRecord>> {
    let mut stmt = conn.prepare(
        "SELECT a.artifact_id, a.space_id, a.run_id, a.node_id, a.generation, a.kind, a.label,
                a.content_text, a.storage_path, a.status, a.expires_at, a.created_at, a.updated_at,
                a.purged_at,
                (SELECT COUNT(1) FROM one_workflow_artifact_refs r
                 WHERE r.artifact_id = a.artifact_id AND r.released_at IS NULL) AS active_refs
         FROM one_workflow_artifacts a
         WHERE a.space_id = ?1 AND a.run_id = ?2
         ORDER BY a.created_at ASC, a.artifact_id ASC",
    )?;
    let rows = stmt.query_map(params![space_id, run_id], |row| {
        Ok(WorkflowArtifactRecord {
            artifact_id: row.get(0)?,
            space_id: row.get(1)?,
            run_id: row.get(2)?,
            node_id: row.get(3)?,
            generation: row.get(4)?,
            kind: row.get(5)?,
            label: row.get(6)?,
            content_text: row.get(7)?,
            storage_path: row.get(8)?,
            status: row.get(9)?,
            expires_at: row.get(10)?,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
            purged_at: row.get(13)?,
            active_ref_count: row.get(14)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn acquire_artifact_ref_in_tx(
    conn: &Connection,
    artifact_id: &str,
    holder_kind: &str,
    holder_id: &str,
    now: f64,
) -> AppResult<()> {
    // Reject acquiring a lease on an already-purged artifact so GC & lease acquisition stay atomic (D52)
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM one_workflow_artifacts WHERE artifact_id = ?1",
            params![artifact_id],
            |r| r.get(0),
        )
        .optional()?;
    match status.as_deref() {
        None => {
            return Err(AppError::not_found(format!(
                "Artifact `{artifact_id}` not found"
            )))
        }
        Some("purged") => {
            return Err(AppError::conflict(format!(
                "workflow.artifact_already_purged:{artifact_id}"
            )))
        }
        _ => {}
    }
    conn.execute(
        "INSERT INTO one_workflow_artifact_refs (artifact_id, holder_kind, holder_id, acquired_at, released_at)
         VALUES (?1, ?2, ?3, ?4, NULL)
         ON CONFLICT(artifact_id, holder_kind, holder_id)
         DO UPDATE SET acquired_at = excluded.acquired_at, released_at = NULL",
        params![artifact_id, holder_kind, holder_id, now],
    )?;
    Ok(())
}

pub fn release_artifact_ref_in_tx(
    conn: &Connection,
    artifact_id: &str,
    holder_kind: &str,
    holder_id: &str,
    now: f64,
) -> AppResult<bool> {
    let changed = conn.execute(
        "UPDATE one_workflow_artifact_refs
         SET released_at = ?4
         WHERE artifact_id = ?1 AND holder_kind = ?2 AND holder_id = ?3 AND released_at IS NULL",
        params![artifact_id, holder_kind, holder_id, now],
    )?;
    Ok(changed > 0)
}

pub fn promote_artifact_to_final_in_tx(
    conn: &Connection,
    space_id: &str,
    artifact_id: &str,
    new_storage_path: Option<&str>,
    now: f64,
) -> AppResult<bool> {
    let changed = conn.execute(
        "UPDATE one_workflow_artifacts
         SET kind = 'final_deliverable',
             status = 'promoted_final',
             storage_path = COALESCE(?3, storage_path),
             expires_at = NULL,
             updated_at = ?4
         WHERE space_id = ?1 AND artifact_id = ?2 AND status != 'purged'",
        params![space_id, artifact_id, new_storage_path, now],
    )?;
    Ok(changed > 0)
}
