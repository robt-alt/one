use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use crate::application::{load_capacity_limits_from_db, AppServices};
use crate::domain::agent::{CreateAgentInput, UpdateAgentInput};
use crate::domain::settings::UpdateSettingsInput;
use crate::infra::sqlite::agent_repo::AgentRepo;
use crate::infra::sqlite::db::Database;
use crate::infra::sqlite::settings_repo::SettingsRepo;
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::AppPaths;

struct NoopEventBus;
impl EventBus for NoopEventBus {
    fn emit(&self, _event: DomainEvent) {}
}

fn temp_db_path(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "one_wal_pool_test_{}_{}_{}",
        label,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("one.db")
}

#[test]
fn a280_wal_read_snapshot_never_blocks_behind_uncommitted_writer_and_drains_cleanly() {
    let db_path = temp_db_path("concurrency");
    let db = Database::open(&db_path).unwrap();
    assert_eq!(db.journal_mode(), "wal");

    // Seed a setting row so the reader observes committed state cleanly
    db.write_tx(|tx| {
        tx.execute(
            "INSERT OR REPLACE INTO settings(key, value_json, updated_at) VALUES ('probe', '\"v1\"', 1.0)",
            [],
        )?;
        Ok(())
    })
    .unwrap();

    // Warm the RO pool with one initial read
    let v0: String = db
        .read_snapshot(|tx| {
            let s: String = tx.query_row(
                "SELECT value_json FROM settings WHERE key = 'probe'",
                [],
                |r| r.get(0),
            )?;
            Ok(s)
        })
        .unwrap();
    assert_eq!(v0, "\"v1\"");
    let (idle_after_warm, active_after_warm, draining) = db.readonly_pool_stats();
    assert_eq!(idle_after_warm, 1, "RO connection should return to idle pool");
    assert_eq!(active_after_warm, 0);
    assert!(!draining);

    // Thread A holds an uncommitted `BEGIN IMMEDIATE` write transaction for 250ms.
    // Thread B executes `read_snapshot` concurrently and MUST finish well before Thread A commits!
    let barrier = Arc::new(Barrier::new(2));
    let db_writer = db.clone();
    let b_writer = barrier.clone();
    let writer_handle = std::thread::spawn(move || {
        db_writer
            .write_tx(|tx| {
                tx.execute(
                    "UPDATE settings SET value_json = '\"v2\"', updated_at = 2.0 WHERE key = 'probe'",
                    [],
                )?;
                b_writer.wait();
                std::thread::sleep(Duration::from_millis(250));
                Ok(())
            })
            .unwrap();
    });

    barrier.wait();
    let t0 = Instant::now();
    let read_during_write: String = db
        .read_snapshot(|tx| {
            let s: String = tx.query_row(
                "SELECT value_json FROM settings WHERE key = 'probe'",
                [],
                |r| r.get(0),
            )?;
            Ok(s)
        })
        .unwrap();
    let read_elapsed = t0.elapsed();

    assert_eq!(
        read_during_write, "\"v1\"",
        "WAL snapshot reader must observe pre-commit v1 without waiting for uncommitted v2"
    );
    assert!(
        read_elapsed < Duration::from_millis(120),
        "WAL read_snapshot took {:?} while writer held lock for 250ms (must be non-blocking!)",
        read_elapsed
    );

    writer_handle.join().unwrap();

    // After writer commits, pooled RO reader sees committed v2 immediately
    let read_after_commit: String = db
        .read_snapshot(|tx| {
            let s: String = tx.query_row(
                "SELECT value_json FROM settings WHERE key = 'probe'",
                [],
                |r| r.get(0),
            )?;
            Ok(s)
        })
        .unwrap();
    assert_eq!(read_after_commit, "\"v2\"");

    // Drain RO pool for WAL TRUNCATE maintenance, verify 0 idle/active handles, then reopen seamlessly
    db.with_drained_readonly_pool(Duration::from_secs(2), || {
        let (idle, active, draining_now) = db.readonly_pool_stats();
        assert_eq!(idle, 0, "all idle RO handles must be closed while drained");
        assert_eq!(active, 0);
        assert!(draining_now);
        let conn = db.lock();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    })
    .unwrap();

    // Post-reopen read_snapshot succeeds cleanly and repopulates pool
    let read_after_drain: String = db
        .read_snapshot(|tx| {
            let s: String = tx.query_row(
                "SELECT value_json FROM settings WHERE key = 'probe'",
                [],
                |r| r.get(0),
            )?;
            Ok(s)
        })
        .unwrap();
    assert_eq!(read_after_drain, "\"v2\"");

    // Final clean DB close drains RO pool + closes writer with 0 leaked handles
    db.try_close().expect("try_close should succeed cleanly");
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[test]
fn p0_b_agent_max_parallel_tasks_check_constraint_and_live_settings_refresh() {
    let db_path = temp_db_path("limits_refresh");
    let root = db_path.parent().unwrap().to_path_buf();
    let paths = AppPaths::from_data_dir(root.clone());
    let db = Database::open(&db_path).unwrap();

    let agent_repo = AgentRepo::new(db.clone());
    let settings_repo = SettingsRepo::new(db.clone());

    // 1. Default settings match P0-B finalized defaults (global=10, default_agent=3, smart_auto)
    let defaults = settings_repo.get("").unwrap();
    assert_eq!(defaults.max_active_sessions, 10);
    assert_eq!(defaults.default_agent_task_limit, 3);
    assert_eq!(defaults.interruption_recovery_mode, "smart_auto");

    // 2. Creating an agent with max_parallel_tasks <= 0 is rejected by validation
    let bad = agent_repo.create(&CreateAgentInput {
        name: "BadLimit".to_string(),
        provider: "claude".to_string(),
        title: "execution".to_string(),
        personality: String::new(),
        avatar_emoji: "🤖".to_string(),
        avatar_color: "#1456f0".to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: String::new(),
        default_cwd: String::new(),
        sandbox_mode: "safe".to_string(),
        enabled_skills: Vec::new(),
        node_id: String::new(),
        max_parallel_tasks: Some(0),
    });
    assert_eq!(bad.unwrap_err().code, "agent.max_parallel_tasks_invalid");

    // 3. SQLite CHECK(max_parallel_tasks > 0) also rejects direct invalid SQL writes!
    {
        let conn = db.lock();
        let sql_err = conn.execute(
            "INSERT INTO agents (id, name, provider, max_parallel_tasks, created_at, updated_at)
             VALUES ('ag_bad', 'RawBad', 'claude', 0, 1.0, 1.0)",
            [],
        );
        assert!(sql_err.is_err(), "SQLite CHECK(max_parallel_tasks > 0) must reject 0");
    }

    // 4. Live AppServices wiring initializes & refreshes SessionManager limits on settings + agent edits
    let services = AppServices::new(paths, db.clone(), Arc::new(NoopEventBus));
    let ag = services
        .agents
        .create(&CreateAgentInput {
            name: "DevA".to_string(),
            provider: "claude".to_string(),
            title: "execution".to_string(),
            personality: String::new(),
            avatar_emoji: "🤖".to_string(),
            avatar_color: "#1456f0".to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            role_prompt: String::new(),
            default_cwd: String::new(),
            sandbox_mode: "safe".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
            max_parallel_tasks: None,
        })
        .unwrap();
    assert_eq!(ag.max_parallel_tasks, None);
    assert_eq!(services.sessions.coordinator().limits().limit_for_agent(&ag.id), 3);

    // Update global settings -> SessionManager refreshes immediately!
    let updated_settings = services
        .settings
        .update(&UpdateSettingsInput {
            max_active_sessions: Some(6),
            default_agent_task_limit: Some(2),
            interruption_recovery_mode: Some("manual".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(updated_settings.max_active_sessions, 6);
    assert_eq!(updated_settings.default_agent_task_limit, 2);
    assert_eq!(updated_settings.interruption_recovery_mode, "manual");
    let live_limits = services.sessions.coordinator().limits();
    assert_eq!(live_limits.global_max, 6);
    assert_eq!(live_limits.default_per_agent_max, 2);
    assert_eq!(live_limits.limit_for_agent(&ag.id), 2);

    // Set member override = 5 -> live limits immediately reflect 5 for ag!
    let ag_override = services
        .agents
        .update(
            &ag.id,
            &UpdateAgentInput {
                max_parallel_tasks: Some(Some(5)),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(ag_override.max_parallel_tasks, Some(5));
    assert_eq!(services.sessions.coordinator().limits().limit_for_agent(&ag.id), 5);

    // Reset member override back to NULL via `Some(None)` -> inherits global default (2)!
    let ag_reset = services
        .agents
        .update(
            &ag.id,
            &UpdateAgentInput {
                max_parallel_tasks: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(ag_reset.max_parallel_tasks, None);
    assert_eq!(services.sessions.coordinator().limits().limit_for_agent(&ag.id), 2);
    assert_eq!(
        load_capacity_limits_from_db(&db).limit_for_agent(&ag.id),
        2
    );

    // Also verify JSON deserialization of tri-state `max_parallel_tasks` on UpdateAgentInput:
    let omitted: UpdateAgentInput = serde_json::from_str(r#"{"name":"X"}"#).unwrap();
    assert_eq!(omitted.max_parallel_tasks, None);
    let cleared: UpdateAgentInput =
        serde_json::from_str(r#"{"max_parallel_tasks":null}"#).unwrap();
    assert_eq!(cleared.max_parallel_tasks, Some(None));
    let explicit: UpdateAgentInput = serde_json::from_str(r#"{"max_parallel_tasks":4}"#).unwrap();
    assert_eq!(explicit.max_parallel_tasks, Some(Some(4)));

    services.shutdown_mcp();
    services.shutdown_core_loops();
    drop(services);
    drop(agent_repo);
    drop(settings_repo);
    drop(db);
    let _ = std::fs::remove_dir_all(root);
}
