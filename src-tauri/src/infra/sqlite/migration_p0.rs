use rusqlite::{params, Connection};
use std::collections::HashSet;

use crate::shared::error::AppResult;
use crate::shared::time::now_epoch;

const STEP_BLOCK_A: &str = "p0_block_a_v1";
const STEP_BLOCK_B: &str = "p0_block_b_v1";
const STEP_BLOCK_C: &str = "p0_block_c_v1";

fn table_columns(conn: &Connection, table: &str) -> AppResult<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut cols = HashSet::new();
    for col in rows {
        cols.insert(col?);
    }
    Ok(cols)
}

fn table_exists(conn: &Connection, table: &str) -> AppResult<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(1) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn step_completed(conn: &Connection, step: &str) -> AppResult<bool> {
    if !table_exists(conn, "one_schema_steps")? {
        return Ok(false);
    }
    let count: i64 = conn.query_row(
        "SELECT COUNT(1) FROM one_schema_steps WHERE step = ?1",
        params![step],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn record_step(conn: &Connection, step: &str, details_json: &str) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO one_schema_steps (step, completed_at, details_json)
         VALUES (?1, ?2, ?3)",
        params![step, now_epoch(), details_json],
    )?;
    Ok(())
}

/// Block A: Business-agnostic execution engine, runs, plans, attempts, evidence, waits,
/// operations, command receipts, space revisions, and deletion scopes (02#ddl-core).
/// Can execute on a standalone SQLite database with ZERO legacy task tables.
pub fn apply_block_a(conn: &Connection) -> AppResult<()> {
    if step_completed(conn, STEP_BLOCK_A)? {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_schema_steps (
            step TEXT PRIMARY KEY,
            completed_at REAL NOT NULL,
            details_json TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS one_space_revisions (
            space_id TEXT PRIMARY KEY,
            revision INTEGER NOT NULL CHECK(revision >= 0)
        );
        CREATE TABLE IF NOT EXISTS one_command_receipts (
            space_id TEXT NOT NULL,
            source TEXT NOT NULL,
            request_id TEXT NOT NULL,
            actor_id TEXT NOT NULL,
            command TEXT NOT NULL,
            payload_key TEXT NOT NULL,
            result_json TEXT NOT NULL,
            committed_at REAL NOT NULL,
            owner_kind TEXT NOT NULL,
            owner_id TEXT NOT NULL,
            PRIMARY KEY(space_id, source, request_id)
        );
        CREATE INDEX IF NOT EXISTS one_receipt_owner
            ON one_command_receipts(space_id, owner_kind, owner_id);
        CREATE TABLE IF NOT EXISTS one_deletion_scopes (
            space_id TEXT NOT NULL,
            scope_kind TEXT NOT NULL,
            scope_id TEXT NOT NULL,
            request_id TEXT NOT NULL,
            actor_id TEXT NOT NULL,
            created_at REAL NOT NULL,
            CHECK(scope_kind IN ('work','workflow') OR (scope_kind='space' AND scope_id=space_id)),
            PRIMARY KEY(space_id, scope_kind, scope_id)
        );
        CREATE TABLE IF NOT EXISTS execution_runs (
            run_id TEXT PRIMARY KEY,
            space_id TEXT NOT NULL,
            source_kind TEXT NOT NULL,
            source_id TEXT NOT NULL,
            request_id TEXT NOT NULL,
            previous_run_id TEXT REFERENCES execution_runs(run_id) ON DELETE SET NULL,
            parent_run_id TEXT,
            plan_version INTEGER NOT NULL CHECK(plan_version > 0),
            status TEXT NOT NULL CHECK(status IN
                ('queued','running','waiting','paused','completed','failed','cancelled')),
            revision INTEGER NOT NULL DEFAULT 1,
            scope_json TEXT NOT NULL,
            inputs_json TEXT NOT NULL,
            config_json TEXT NOT NULL,
            result_json TEXT,
            pause_sources_json TEXT NOT NULL DEFAULT '[]',
            next_check_at REAL,
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL,
            UNIQUE(space_id, source_kind, source_id, request_id),
            UNIQUE(space_id, run_id),
            CHECK(parent_run_id IS NULL OR parent_run_id <> run_id),
            FOREIGN KEY(space_id, parent_run_id) REFERENCES execution_runs(space_id, run_id)
                DEFERRABLE INITIALLY DEFERRED,
            FOREIGN KEY(run_id, plan_version) REFERENCES execution_plans(run_id, plan_version)
                DEFERRABLE INITIALLY DEFERRED
        );
        CREATE INDEX IF NOT EXISTS execution_children
            ON execution_runs(space_id, parent_run_id);
        CREATE INDEX IF NOT EXISTS execution_run_due
            ON execution_runs(COALESCE(next_check_at, 0), run_id)
            WHERE status IN ('queued','running','waiting');
        CREATE VIEW IF NOT EXISTS execution_open_runs AS
        SELECT r.* FROM execution_runs AS r
        WHERE NOT EXISTS (
            SELECT 1 FROM one_deletion_scopes AS d
            WHERE d.space_id = r.space_id
              AND (d.scope_kind = 'space'
                   OR (d.scope_kind = r.source_kind AND d.scope_id = r.source_id))
        );
        CREATE TABLE IF NOT EXISTS execution_plans (
            run_id TEXT NOT NULL REFERENCES execution_runs(run_id) ON DELETE CASCADE,
            plan_version INTEGER NOT NULL,
            format_version INTEGER NOT NULL,
            base_version INTEGER,
            plan_json TEXT NOT NULL,
            decision_json TEXT NOT NULL,
            created_at REAL NOT NULL,
            PRIMARY KEY(run_id, plan_version)
        );
        CREATE TABLE IF NOT EXISTS execution_node_runs (
            run_id TEXT NOT NULL REFERENCES execution_runs(run_id) ON DELETE CASCADE,
            node_id TEXT NOT NULL,
            generation INTEGER NOT NULL DEFAULT 1 CHECK(generation > 0),
            revision INTEGER NOT NULL DEFAULT 1,
            status TEXT NOT NULL CHECK(status IN
                ('unready','ready','running','waiting','completed','failed','skipped','cancelled')),
            current_attempt_id TEXT,
            effective_attempt_id TEXT,
            wait_id TEXT,
            wait_seq INTEGER NOT NULL DEFAULT 0 CHECK(wait_seq >= 0),
            reason_json TEXT,
            next_check_at REAL,
            updated_at REAL NOT NULL,
            PRIMARY KEY(run_id, node_id),
            FOREIGN KEY(run_id, node_id, current_attempt_id)
                REFERENCES execution_attempts(run_id, node_id, attempt_id) DEFERRABLE INITIALLY DEFERRED,
            FOREIGN KEY(run_id, node_id, effective_attempt_id)
                REFERENCES execution_attempts(run_id, node_id, attempt_id) DEFERRABLE INITIALLY DEFERRED,
            FOREIGN KEY(run_id, wait_id) REFERENCES execution_waits(run_id, wait_id)
                DEFERRABLE INITIALLY DEFERRED
        );
        CREATE INDEX IF NOT EXISTS execution_node_due
            ON execution_node_runs(COALESCE(next_check_at, 0), run_id, node_id)
            WHERE status IN ('unready','ready','running','waiting');
        CREATE TABLE IF NOT EXISTS execution_attempts (
            attempt_id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            node_id TEXT NOT NULL,
            attempt_no INTEGER NOT NULL CHECK(attempt_no > 0),
            plan_version INTEGER NOT NULL,
            generation INTEGER NOT NULL,
            phase TEXT NOT NULL CHECK(phase IN
                ('claimed','started','waiting','settled','interrupted','unknown')),
            actor_id TEXT,
            inputs_json TEXT NOT NULL,
            resources_json TEXT NOT NULL,
            progress_seq INTEGER NOT NULL DEFAULT 0,
            progress_json TEXT NOT NULL,
            repair_count INTEGER NOT NULL DEFAULT 0,
            result_json TEXT,
            error_json TEXT,
            owner_instance TEXT,
            fence INTEGER NOT NULL DEFAULT 1,
            claimed_at REAL NOT NULL,
            started_at REAL,
            finished_at REAL,
            UNIQUE(run_id, node_id, attempt_no),
            UNIQUE(run_id, node_id, attempt_id),
            FOREIGN KEY(run_id, node_id) REFERENCES execution_node_runs(run_id, node_id) ON DELETE CASCADE,
            FOREIGN KEY(run_id, plan_version) REFERENCES execution_plans(run_id, plan_version)
                DEFERRABLE INITIALLY DEFERRED
        );
        CREATE INDEX IF NOT EXISTS execution_active_attempts
            ON execution_attempts(phase, owner_instance);
        CREATE TABLE IF NOT EXISTS execution_evidence (
            attempt_id TEXT NOT NULL REFERENCES execution_attempts(attempt_id) ON DELETE CASCADE,
            evidence_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            body_json TEXT NOT NULL,
            observed_at REAL NOT NULL,
            PRIMARY KEY(attempt_id, evidence_id)
        );
        CREATE TABLE IF NOT EXISTS execution_waits (
            wait_id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL REFERENCES execution_runs(run_id) ON DELETE CASCADE,
            node_id TEXT,
            attempt_id TEXT,
            generation INTEGER,
            reason TEXT NOT NULL,
            request_key TEXT NOT NULL,
            target_kind TEXT NOT NULL,
            target_id TEXT NOT NULL,
            scope_json TEXT NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('open','consumed','obsolete')),
            answer_json TEXT,
            created_at REAL NOT NULL,
            consumed_at REAL,
            next_check_at REAL,
            UNIQUE(run_id, wait_id),
            CHECK(attempt_id IS NULL OR node_id IS NOT NULL),
            FOREIGN KEY(run_id, node_id) REFERENCES execution_node_runs(run_id, node_id) ON DELETE CASCADE,
            FOREIGN KEY(run_id, node_id, attempt_id) REFERENCES execution_attempts(run_id, node_id, attempt_id)
                DEFERRABLE INITIALLY DEFERRED
        );
        CREATE UNIQUE INDEX IF NOT EXISTS execution_one_open_request
            ON execution_waits(run_id, request_key)
            WHERE status = 'open';
        CREATE UNIQUE INDEX IF NOT EXISTS execution_one_interruption
            ON execution_waits(run_id)
            WHERE reason = 'interrupted' AND status = 'open' AND node_id IS NULL;
        CREATE INDEX IF NOT EXISTS execution_wait_target
            ON execution_waits(target_kind, target_id, status);
        CREATE INDEX IF NOT EXISTS execution_wait_due
            ON execution_waits(COALESCE(next_check_at, 0), wait_id)
            WHERE status IN ('open');
        CREATE TABLE IF NOT EXISTS execution_operations (
            operation_id TEXT PRIMARY KEY NOT NULL,
            space_id TEXT NOT NULL,
            owner_kind TEXT NOT NULL,
            owner_id TEXT NOT NULL,
            operation_key TEXT NOT NULL,
            handler TEXT NOT NULL,
            target_kind TEXT NOT NULL,
            target_id TEXT NOT NULL,
            input_json TEXT NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('pending','sent','unknown','retry','done','void')),
            revision INTEGER NOT NULL DEFAULT 1,
            owner_instance TEXT,
            receipt_json TEXT,
            next_check_at REAL,
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL,
            UNIQUE(space_id, owner_kind, owner_id, operation_key, handler, target_kind, target_id)
        );
        CREATE INDEX IF NOT EXISTS execution_op_due
            ON execution_operations(COALESCE(next_check_at, 0), operation_id)
            WHERE status IN ('pending','sent','unknown','retry');
        CREATE INDEX IF NOT EXISTS execution_op_target
            ON execution_operations(target_kind, target_id, status);
        CREATE INDEX IF NOT EXISTS execution_op_owner
            ON execution_operations(owner_kind, owner_id, status);
        "#,
    )?;

    record_step(
        conn,
        STEP_BLOCK_A,
        r#"{"v":1,"source_version":0,"target_version":1,"counts":{"tables":11,"views":1}}"#,
    )?;
    Ok(())
}

/// Block B: Work-order bindings, decisions, attempt links, direct pauses, migration progress,
/// and incremental columns on `work_orders` & `work_reviews` (preserving 20 cols on `work_units`).
pub fn apply_block_b(conn: &Connection) -> AppResult<()> {
    if step_completed(conn, STEP_BLOCK_B)? {
        return Ok(());
    }
    if !table_exists(conn, "work_orders")? {
        return Ok(());
    }

    let order_cols = table_columns(conn, "work_orders")?;
    if !order_cols.contains("owner_revision") {
        conn.execute(
            "ALTER TABLE work_orders ADD COLUMN owner_revision INTEGER NOT NULL DEFAULT 1 CHECK(owner_revision > 0)",
            [],
        )?;
    }
    if !order_cols.contains("order_revision") {
        conn.execute(
            "ALTER TABLE work_orders ADD COLUMN order_revision INTEGER NOT NULL DEFAULT 0 CHECK(order_revision >= 0)",
            [],
        )?;
    }
    if !order_cols.contains("current_run_id") {
        conn.execute(
            "ALTER TABLE work_orders ADD COLUMN current_run_id TEXT REFERENCES execution_runs(run_id) ON DELETE SET NULL",
            [],
        )?;
    }
    if !order_cols.contains("owner_run_id") {
        conn.execute(
            "ALTER TABLE work_orders ADD COLUMN owner_run_id TEXT REFERENCES execution_runs(run_id) ON DELETE RESTRICT",
            [],
        )?;
    }

    conn.execute_batch(
        r#"
        CREATE INDEX IF NOT EXISTS work_owned_by_run ON work_orders(space_id, owner_run_id);
        CREATE UNIQUE INDEX IF NOT EXISTS execution_current_work
            ON execution_runs(space_id, source_id)
            WHERE source_kind = 'work' AND status IN ('queued','running','waiting','paused');
        CREATE TABLE IF NOT EXISTS work_node_bindings (
            run_id TEXT NOT NULL,
            node_id TEXT NOT NULL,
            order_id TEXT NOT NULL REFERENCES work_orders(id) ON DELETE CASCADE,
            kind TEXT NOT NULL CHECK(kind IN ('unit','owned','reference','gate')),
            unit_id TEXT REFERENCES work_units(id) ON DELETE RESTRICT,
            child_order_id TEXT REFERENCES work_orders(id) ON DELETE RESTRICT,
            archived_child_id TEXT,
            assignment_key TEXT NOT NULL,
            binding_json TEXT NOT NULL,
            PRIMARY KEY(run_id, node_id),
            UNIQUE(run_id, assignment_key),
            UNIQUE(run_id, unit_id),
            FOREIGN KEY(run_id, node_id) REFERENCES execution_node_runs(run_id, node_id) ON DELETE CASCADE,
            CHECK((kind='unit' AND unit_id IS NOT NULL
                   AND child_order_id IS NULL AND archived_child_id IS NULL)
               OR (kind IN ('owned','reference') AND unit_id IS NULL
                   AND ((child_order_id IS NULL) <> (archived_child_id IS NULL)))
               OR (kind='gate' AND unit_id IS NULL
                   AND child_order_id IS NULL AND archived_child_id IS NULL))
        );
        CREATE INDEX IF NOT EXISTS work_binding_child ON work_node_bindings(child_order_id, kind);
        CREATE INDEX IF NOT EXISTS work_owner_children ON work_orders(space_id, parent_order_id);
        CREATE TABLE IF NOT EXISTS work_decisions (
            decision_id TEXT PRIMARY KEY,
            order_id TEXT NOT NULL REFERENCES work_orders(id) ON DELETE CASCADE,
            decision_key TEXT NOT NULL,
            kind TEXT NOT NULL,
            actor_id TEXT NOT NULL,
            run_id TEXT,
            plan_version INTEGER,
            context_json TEXT NOT NULL,
            result_json TEXT NOT NULL,
            created_at REAL NOT NULL,
            UNIQUE(order_id, decision_key)
        );
        CREATE TABLE IF NOT EXISTS work_attempt_links (
            attempt_id TEXT NOT NULL REFERENCES execution_attempts(attempt_id) ON DELETE CASCADE,
            kind TEXT NOT NULL CHECK(kind IN ('checkpoint','verification','review')),
            record_id TEXT NOT NULL,
            PRIMARY KEY(attempt_id, kind, record_id)
        );
        CREATE UNIQUE INDEX IF NOT EXISTS work_attempt_lookup
            ON work_attempt_links(kind, record_id);
        CREATE TABLE IF NOT EXISTS work_pause_requests (
            pause_id TEXT PRIMARY KEY,
            order_id TEXT NOT NULL REFERENCES work_orders(id) ON DELETE CASCADE,
            mode TEXT NOT NULL CHECK(mode IN ('graceful','immediate')),
            actor_id TEXT NOT NULL,
            created_at REAL NOT NULL,
            released_at REAL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS work_one_direct_pause
            ON work_pause_requests(order_id)
            WHERE released_at IS NULL;
        CREATE TABLE IF NOT EXISTS work_migration_progress (
            order_id TEXT PRIMARY KEY REFERENCES work_orders(id) ON DELETE CASCADE,
            source_key TEXT NOT NULL,
            state TEXT NOT NULL,
            counts_json TEXT NOT NULL,
            issues_json TEXT NOT NULL DEFAULT '[]'
        );
        "#,
    )?;

    if table_exists(conn, "work_reviews")? {
        let rev_cols = table_columns(conn, "work_reviews")?;
        for (col, ddl) in [
            ("review_round_id", "ALTER TABLE work_reviews ADD COLUMN review_round_id TEXT"),
            ("blocker_role", "ALTER TABLE work_reviews ADD COLUMN blocker_role TEXT"),
            ("materials_json", "ALTER TABLE work_reviews ADD COLUMN materials_json TEXT"),
            ("raw_targets_json", "ALTER TABLE work_reviews ADD COLUMN raw_targets_json TEXT"),
            ("source_ref", "ALTER TABLE work_reviews ADD COLUMN source_ref TEXT"),
        ] {
            if !rev_cols.contains(col) {
                conn.execute(ddl, [])?;
            }
        }
        conn.execute_batch(
            r#"
            CREATE UNIQUE INDEX IF NOT EXISTS work_review_source
                ON work_reviews(order_id, source_ref)
                WHERE source_ref IS NOT NULL;
            CREATE INDEX IF NOT EXISTS work_review_round
                ON work_reviews(order_id, review_round_id);
            "#,
        )?;
    }

    // D87: room_sessions.active_turn_id for chat turn recovery
    if table_exists(conn, "room_sessions")? {
        let rs_cols = table_columns(conn, "room_sessions")?;
        if !rs_cols.contains("active_turn_id") {
            conn.execute("ALTER TABLE room_sessions ADD COLUMN active_turn_id TEXT", [])?;
        }
    }

    record_step(
        conn,
        STEP_BLOCK_B,
        r#"{"v":1,"source_version":0,"target_version":1,"counts":{"tables":5}}"#,
    )?;
    Ok(())
}

/// Block C: Durable native session identity & business grant references (02#ddl-session / D87).
pub fn apply_block_c(conn: &Connection) -> AppResult<()> {
    if step_completed(conn, STEP_BLOCK_C)? {
        return Ok(());
    }

    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS one_sessions (
            session_id TEXT PRIMARY KEY NOT NULL,
            provider_scope TEXT NOT NULL,
            native_id TEXT,
            environment_json TEXT NOT NULL,
            managed INTEGER NOT NULL CHECK(managed IN (0, 1)),
            state TEXT NOT NULL CHECK(state IN ('available','cleaning','retired')),
            updated_at REAL NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS one_native_session
            ON one_sessions(provider_scope, native_id)
            WHERE native_id IS NOT NULL;
        CREATE TABLE IF NOT EXISTS one_session_refs (
            ref_id TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL REFERENCES one_sessions(session_id),
            space_id TEXT NOT NULL,
            owner_kind TEXT NOT NULL,
            owner_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            responsibility TEXT NOT NULL,
            subject_key TEXT NOT NULL,
            access_json TEXT NOT NULL,
            revision INTEGER NOT NULL DEFAULT 1,
            expires_at REAL,
            revoked_at REAL,
            last_used_at REAL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS one_current_session_ref
            ON one_session_refs(session_id, space_id, owner_kind, owner_id, agent_id, responsibility, subject_key)
            WHERE revoked_at IS NULL;
        CREATE INDEX IF NOT EXISTS one_session_candidates
            ON one_session_refs(space_id, agent_id, responsibility, subject_key);
        CREATE INDEX IF NOT EXISTS one_ref_expiry
            ON one_session_refs(expires_at)
            WHERE revoked_at IS NULL;
        "#,
    )?;

    record_step(
        conn,
        STEP_BLOCK_C,
        r#"{"v":1,"source_version":0,"target_version":1,"counts":{"tables":2}}"#,
    )?;
    Ok(())
}

/// Apply all P0 schema blocks (A -> B -> C) idempotently.
pub fn apply_p0_schema(conn: &Connection) -> AppResult<()> {
    apply_block_a(conn)?;
    apply_block_b(conn)?;
    apply_block_c(conn)?;
    Ok(())
}

#[cfg(test)]
#[path = "migration_p0_tests.rs"]
mod tests;
