use super::*;
use crate::infra::sqlite::db::Database;
use crate::infra::sqlite::lock::DirectoryLock;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "one_p0_sqlite_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn assert_zero_fk_violations(conn: &Connection) {
    let mut stmt = conn.prepare("PRAGMA foreign_key_check").unwrap();
    let rows: Vec<String> = stmt
        .query_map([], |r| {
            Ok(format!(
                "table={} rowid={:?} parent={}",
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?
            ))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(rows.is_empty(), "expected 0 FK violations, found: {:?}", rows);
}

#[test]
fn block_a_standalone_wal_and_delete_constraints_and_repeated_interrupt_waits() {
    let dir = temp_test_dir("block_a");
    for mode in ["WAL", "DELETE"] {
        let path = dir.join(format!("standalone_{}.db", mode.to_lowercase()));
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", mode).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();

        // Apply twice to prove idempotency
        apply_block_a(&conn).unwrap();
        apply_block_a(&conn).unwrap();
        assert_zero_fk_violations(&conn);

        // Zero legacy work tables exist in Block A standalone mode (A214)
        assert!(!table_exists(&conn, "work_orders").unwrap());
        assert!(table_exists(&conn, "execution_runs").unwrap());

        // Insert a run + plan in one transaction (deferred circular FKs)
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.execute(
            "INSERT INTO execution_runs(run_id,space_id,source_kind,source_id,request_id,plan_version,status,revision,scope_json,inputs_json,config_json,pause_sources_json,created_at,updated_at)
             VALUES('r1','sp1','workflow','wf1','req1',1,'queued',1,'{}','{}','{}','[]',100.0,100.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO execution_plans(run_id,plan_version,format_version,plan_json,decision_json,created_at)
             VALUES('r1',1,1,'{}','{}',100.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO execution_node_runs(run_id,node_id,generation,revision,status,wait_seq,updated_at)
             VALUES('r1','n1',1,1,'ready',0,100.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO execution_attempts(attempt_id,run_id,node_id,attempt_no,plan_version,generation,phase,inputs_json,resources_json,progress_json,claimed_at)
             VALUES('att1','r1','n1',1,1,1,'claimed','{}','{}','{}',100.0)",
            [],
        )
        .unwrap();
        conn.execute_batch("COMMIT").unwrap();

        // CHECK(attempt_id IS NULL OR node_id IS NOT NULL) rejects orphan attempt without node
        let bad = conn.execute(
            "INSERT INTO execution_waits(wait_id,run_id,node_id,attempt_id,reason,request_key,target_kind,target_id,scope_json,status,created_at)
             VALUES('w_bad','r1',NULL,'att1','interrupted','rk_bad','run','r1','{}','open',100.0)",
            [],
        );
        assert!(bad.is_err(), "attempt_id without node_id must violate CHECK");

        // Run-level interruption wait (both node_id & attempt_id NULL) succeeds
        conn.execute(
            "INSERT INTO execution_waits(wait_id,run_id,node_id,attempt_id,reason,request_key,target_kind,target_id,scope_json,status,created_at)
             VALUES('w1','r1',NULL,NULL,'interrupted','rk_same','run','r1','{}','open',100.0)",
            [],
        )
        .unwrap();

        // Second concurrent open interruption wait fails unique partial index
        let dup = conn.execute(
            "INSERT INTO execution_waits(wait_id,run_id,node_id,attempt_id,reason,request_key,target_kind,target_id,scope_json,status,created_at)
             VALUES('w2','r1',NULL,NULL,'interrupted','rk_other','run','r1','{}','open',101.0)",
            [],
        );
        assert!(dup.is_err(), "duplicate open interruption must fail unique index");

        // After consuming w1, T-P0-01 repeated crash with SAME request_key must succeed!
        conn.execute(
            "UPDATE execution_waits SET status='consumed', consumed_at=102.0 WHERE wait_id='w1'",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO execution_waits(wait_id,run_id,node_id,attempt_id,reason,request_key,target_kind,target_id,scope_json,status,created_at)
             VALUES('w2','r1',NULL,NULL,'interrupted','rk_same','run','r1','{}','open',103.0)",
            [],
        )
        .unwrap();

        assert_zero_fk_violations(&conn);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_p0_schema_preserves_20_col_work_units_and_open_existing_rejects_missing() {
    let dir = temp_test_dir("full_schema");
    let missing_path = dir.join("does_not_exist.db");

    // A215 / N-P1-02: open_existing must fail without creating an empty file
    assert!(Database::open_existing(&missing_path).is_err());
    assert!(!missing_path.exists());

    let db_path = dir.join("one.db");
    let db = Database::open(&db_path).unwrap();
    {
        let conn = db.lock();
        assert_zero_fk_violations(&conn);
        // D89 / A278: work_units preserves 20 columns in P0-A and P0-B
        let cols = table_columns(&conn, "work_units").unwrap();
        assert_eq!(cols.len(), 20, "work_units must keep 20 columns in P0: {:?}", cols);
        assert!(cols.contains("title"));
        assert!(cols.contains("activity_steps_json"));

        // Block B & C tables exist
        for tbl in [
            "execution_runs",
            "execution_plans",
            "execution_node_runs",
            "execution_attempts",
            "execution_evidence",
            "execution_waits",
            "execution_operations",
            "one_space_revisions",
            "one_command_receipts",
            "one_deletion_scopes",
            "work_node_bindings",
            "work_decisions",
            "work_attempt_links",
            "work_pause_requests",
            "work_migration_progress",
            "one_sessions",
            "one_session_refs",
        ] {
            assert!(table_exists(&conn, tbl).unwrap(), "missing table {tbl}");
        }
    }

    // try_close rejects while a clone is alive, then succeeds after dropping the clone (A215)
    let clone = db.clone();
    let (db, err) = db.try_close().unwrap_err();
    assert_eq!(err.code, "db.still_in_use");
    drop(clone);
    db.try_close().unwrap();

    // open_existing succeeds on created DB
    let reopened = Database::open_existing(&db_path).unwrap();
    reopened.try_close().unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_tx_rollback_and_wal_read_snapshot_concurrency() {
    let dir = temp_test_dir("tx_wal");
    let db_path = dir.join("wal_concurrency.db");
    let db = Database::open_block_a_only(Some(&db_path)).unwrap();

    // Seed revision = 1
    db.write_tx(|tx| {
        tx.execute(
            "INSERT INTO one_space_revisions(space_id, revision) VALUES('sp1', 1)",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    // Error inside write_tx rolls back cleanly
    let err = db
        .write_tx(|tx| {
            tx.execute(
                "UPDATE one_space_revisions SET revision = 99 WHERE space_id = 'sp1'",
                [],
            )?;
            Err::<(), _>(crate::shared::error::AppError::conflict("simulated_failure"))
        })
        .unwrap_err();
    assert_eq!(err.code, "simulated_failure");

    let rev: i64 = db
        .read_snapshot(|tx| {
            Ok(tx.query_row(
                "SELECT revision FROM one_space_revisions WHERE space_id = 'sp1'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(rev, 1);

    // read_snapshot enforces query_only = ON (writes are rejected)
    let ro_write_err = db.read_snapshot(|tx| {
        tx.execute(
            "UPDATE one_space_revisions SET revision = 50 WHERE space_id = 'sp1'",
            [],
        )?;
        Ok(())
    });
    assert!(ro_write_err.is_err(), "read_snapshot must reject writes");

    // A280: While a separate writer holds an uncommitted write transaction on WAL,
    // read_snapshot must still read the consistent pre-commit value (1) without blocking!
    let barrier_locked = Arc::new(Barrier::new(2));
    let barrier_done = Arc::new(Barrier::new(2));
    let b1 = barrier_locked.clone();
    let b2 = barrier_done.clone();
    let writer_path = db_path.clone();

    let writer = std::thread::spawn(move || {
        let conn = Connection::open(&writer_path).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn.execute(
            "UPDATE one_space_revisions SET revision = 2 WHERE space_id = 'sp1'",
            [],
        )
        .unwrap();
        b1.wait(); // Writer now holds uncommitted update
        b2.wait(); // Wait until reader finishes reading snapshot = 1
        conn.execute_batch("COMMIT").unwrap();
    });

    barrier_locked.wait();
    let observed_during_write: i64 = db
        .read_snapshot(|tx| {
            Ok(tx.query_row(
                "SELECT revision FROM one_space_revisions WHERE space_id = 'sp1'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(observed_during_write, 1);
    barrier_done.wait();
    writer.join().unwrap();

    // After commit, new read_snapshot sees 2
    let observed_after_commit: i64 = db
        .read_snapshot(|tx| {
            Ok(tx.query_row(
                "SELECT revision FROM one_space_revisions WHERE space_id = 'sp1'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(observed_after_commit, 2);

    // D86: DirectoryLock prevents second holder while active
    let lock1 = DirectoryLock::acquire(&dir).unwrap();
    assert!(DirectoryLock::acquire(&dir).is_err());
    drop(lock1);
    let _lock2 = DirectoryLock::acquire(&dir).unwrap();

    db.try_close().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
