use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::domain::agent::{normalize_role_key, Agent};
use crate::domain::message::{Attachment, Message};
use crate::domain::space::{Space, DEFAULT_SPACE_COLOR, DEFAULT_SPACE_ID, DEFAULT_SPACE_NAME};
use crate::domain::vault::{Memory, Skill};
use crate::domain::workspace::Workspace;
use crate::infra::sqlite::agent_repo::{allocate_next_agent_id, parse_short_agent_seq};
use crate::infra::sqlite::migration_p0;
use crate::shared::error::{AppError, AppResult};
use crate::shared::time::now_epoch;

const WRITE_TX_BUSY_TIMEOUT_MS: u64 = 200;
const WRITE_TX_MAX_ATTEMPTS: usize = 3;
const RO_POOL_MAX_IDLE: usize = 4;
const RO_POOL_DRAIN_WAIT_SECS: u64 = 5;

/// RAII guard restoring `PRAGMA busy_timeout` on normal return or panic unwind (T-P2-02).
struct BusyTimeoutGuard<'a> {
    conn: &'a mut Connection,
    previous_ms: u64,
    restored: bool,
}

impl<'a> BusyTimeoutGuard<'a> {
    fn install(conn: &'a mut Connection, short_ms: u64) -> AppResult<Self> {
        let previous_ms: u64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
            .unwrap_or(5000)
            .max(0) as u64;
        conn.busy_timeout(Duration::from_millis(short_ms))?;
        Ok(Self {
            conn,
            previous_ms,
            restored: false,
        })
    }

    fn conn_mut(&mut self) -> &mut Connection {
        self.conn
    }

    fn restore(mut self) -> AppResult<()> {
        self.conn
            .busy_timeout(Duration::from_millis(self.previous_ms))?;
        self.restored = true;
        Ok(())
    }
}

impl Drop for BusyTimeoutGuard<'_> {
    fn drop(&mut self) {
        if !self.restored {
            let _ = self
                .conn
                .busy_timeout(Duration::from_millis(self.previous_ms));
            self.restored = true;
        }
    }
}

/// RAII guard restoring `PRAGMA query_only` on the main connection for non-WAL / in-memory snapshots.
struct QueryOnlyGuard<'a> {
    conn: &'a mut Connection,
    previous: i64,
    restored: bool,
}

impl<'a> QueryOnlyGuard<'a> {
    fn enable(conn: &'a mut Connection) -> AppResult<Self> {
        let previous: i64 = conn
            .query_row("PRAGMA query_only", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        conn.pragma_update(None, "query_only", "ON")?;
        Ok(Self {
            conn,
            previous,
            restored: false,
        })
    }

    fn conn_mut(&mut self) -> &mut Connection {
        self.conn
    }

    fn restore(mut self) -> AppResult<()> {
        self.conn
            .pragma_update(None, "query_only", self.previous)?;
        self.restored = true;
        Ok(())
    }
}

impl Drop for QueryOnlyGuard<'_> {
    fn drop(&mut self) {
        if !self.restored {
            let _ = self
                .conn
                .pragma_update(None, "query_only", self.previous);
            self.restored = true;
        }
    }
}

struct RoPoolInner {
    idle: Vec<Connection>,
    active_readers: usize,
    draining: bool,
}

struct RoPool {
    state: Mutex<RoPoolInner>,
    condvar: Condvar,
    max_idle: usize,
}

impl RoPool {
    fn new(max_idle: usize) -> Self {
        Self {
            state: Mutex::new(RoPoolInner {
                idle: Vec::new(),
                active_readers: 0,
                draining: false,
            }),
            condvar: Condvar::new(),
            max_idle: max_idle.max(1),
        }
    }

    fn drain(&self, timeout: Duration) -> AppResult<()> {
        let mut st = self.state.lock().expect("ro_pool lock poisoned");
        st.draining = true;
        // Close all idle read-only handles immediately so WAL checkpoint / VACUUM / close see 0 idle readers.
        st.idle.clear();
        let deadline = Instant::now() + timeout;
        while st.active_readers > 0 {
            let now = Instant::now();
            if now >= deadline {
                st.draining = false;
                self.condvar.notify_all();
                return Err(AppError::conflict("db.readers_still_active"));
            }
            let remaining = deadline.saturating_duration_since(now);
            let (guard, wait_res) = self
                .condvar
                .wait_timeout(st, remaining)
                .expect("ro_pool lock poisoned");
            st = guard;
            if wait_res.timed_out() && st.active_readers > 0 {
                st.draining = false;
                self.condvar.notify_all();
                return Err(AppError::conflict("db.readers_still_active"));
            }
        }
        Ok(())
    }

    fn resume(&self) {
        let mut st = self.state.lock().expect("ro_pool lock poisoned");
        st.draining = false;
        self.condvar.notify_all();
    }

    fn stats(&self) -> (usize, usize, bool) {
        let st = self.state.lock().expect("ro_pool lock poisoned");
        (st.idle.len(), st.active_readers, st.draining)
    }
}

struct RoConnGuard<'a> {
    pool: &'a RoPool,
    conn: Option<Connection>,
}

impl<'a> RoConnGuard<'a> {
    fn conn_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().expect("ro_conn always present while guard alive")
    }
}

impl Drop for RoConnGuard<'_> {
    fn drop(&mut self) {
        let mut st = self.pool.state.lock().expect("ro_pool lock poisoned");
        if let Some(conn) = self.conn.take() {
            if !st.draining && st.idle.len() < self.pool.max_idle {
                st.idle.push(conn);
            }
            // Otherwise drop `conn` directly to close the SQLite handle cleanly.
        }
        st.active_readers = st.active_readers.saturating_sub(1);
        if st.active_readers == 0 {
            self.pool.condvar.notify_all();
        }
    }
}

struct ResumeRoPoolGuard<'a>(&'a RoPool);

impl Drop for ResumeRoPoolGuard<'_> {
    fn drop(&mut self) {
        self.0.resume();
    }
}

/// Thread-safe SQLite database handle with P0 transactional write/read snapshot support
/// and a managed WAL read-only connection pool that never blocks behind active writers.
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    db_path: Option<PathBuf>,
    journal_mode: String,
    ro_pool: Arc<RoPool>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("db_path", &self.db_path)
            .field("journal_mode", &self.journal_mode)
            .finish()
    }
}

impl Database {
    pub fn open(db_path: &Path) -> AppResult<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap_or_else(|_| "wal".to_string())
            .to_ascii_lowercase();
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: Some(db_path.to_path_buf()),
            journal_mode,
            ro_pool: Arc::new(RoPool::new(RO_POOL_MAX_IDLE)),
        };
        db.init_schema()?;
        Ok(db)
    }

    /// Open an existing file database without `SQLITE_OPEN_CREATE` (N-P1-02 / A215).
    /// Fails immediately if the path does not exist, ensuring 0 accidental empty DB files.
    pub fn open_existing(db_path: &Path) -> AppResult<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(db_path, flags)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap_or_else(|_| "delete".to_string())
            .to_ascii_lowercase();
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: Some(db_path.to_path_buf()),
            journal_mode,
            ro_pool: Arc::new(RoPool::new(RO_POOL_MAX_IDLE)),
        };
        {
            let guard = db.lock();
            let skill_cols = Self::table_columns(&guard, "skills")?;
            if !skill_cols.is_empty() && !skill_cols.contains("revision") {
                guard.execute(
                    "ALTER TABLE skills ADD COLUMN revision INTEGER NOT NULL DEFAULT 1",
                    [],
                )?;
            }
            migration_p0::apply_p0_schema(&guard)?;
            crate::plugins::apply_p1_plugin_schema(&guard)?;
            crate::plugins::apply_p2_plugin_gateway_schema(&guard)?;
            crate::plugins::apply_p5_plugin_dependencies_schema(&guard)?;
            crate::plugins::apply_p5_marketplace_schema(&guard)?;
            crate::application::memory::apply_p1_skill_evolution_schema(&guard)?;
            crate::workflows::apply_p3_workflow_schema(&guard)?;
            crate::workflows::apply_p4_workflow_evolution_schema(&guard)?;
            crate::triggers::apply_p4_trigger_schema(&guard)?;
            crate::triggers::apply_p5_external_events_schema(&guard)?;
        }
        Ok(db)
    }

    /// Open an isolated in-memory database initialized with the full schema (for unit tests).
    pub fn open_in_memory() -> AppResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: None,
            journal_mode: "memory".to_string(),
            ro_pool: Arc::new(RoPool::new(RO_POOL_MAX_IDLE)),
        };
        db.init_schema()?;
        Ok(db)
    }

    /// Open a standalone Block-A-only database with ZERO legacy task/room tables (A214).
    /// Used to verify the generic `execution/` engine is strictly business-agnostic.
    pub fn open_block_a_only(db_path: Option<&Path>) -> AppResult<Self> {
        let (conn, journal_mode, stored_path) = match db_path {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let conn = Connection::open(path)?;
                conn.pragma_update(None, "journal_mode", "WAL")?;
                conn.pragma_update(None, "foreign_keys", "ON")?;
                conn.busy_timeout(Duration::from_secs(5))?;
                let jm: String = conn
                    .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                    .unwrap_or_else(|_| "wal".to_string())
                    .to_ascii_lowercase();
                (conn, jm, Some(path.to_path_buf()))
            }
            None => {
                let conn = Connection::open_in_memory()?;
                conn.pragma_update(None, "foreign_keys", "ON")?;
                conn.busy_timeout(Duration::from_secs(5))?;
                (conn, "memory".to_string(), None)
            }
        };
        migration_p0::apply_block_a(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: stored_path,
            journal_mode,
            ro_pool: Arc::new(RoPool::new(RO_POOL_MAX_IDLE)),
        })
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    pub fn journal_mode(&self) -> &str {
        &self.journal_mode
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().expect("sqlite mutex poisoned")
    }

    /// Execute a single atomic business write transaction (`BEGIN IMMEDIATE`) with automatic
    /// `SQLITE_BUSY` retry after dropping the mutex guard (N-P1-01 / P0-6 / T-P2-02).
    pub fn write_tx<T, F>(&self, mut apply: F) -> AppResult<T>
    where
        F: FnMut(&Transaction<'_>) -> AppResult<T>,
    {
        let mut last_err: Option<AppError> = None;

        for attempt in 0..WRITE_TX_MAX_ATTEMPTS {
            let outcome: Result<T, AppError> = {
                let mut conn = self.lock();
                let mut timeout_guard =
                    BusyTimeoutGuard::install(&mut conn, WRITE_TX_BUSY_TIMEOUT_MS)?;

                let res = {
                    let tx_res = timeout_guard
                        .conn_mut()
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(AppError::from);

                    match tx_res {
                        Ok(tx) => match apply(&tx) {
                            Ok(val) => match tx.commit() {
                                Ok(()) => Ok(val),
                                Err(e) => Err(AppError::from(e)),
                            },
                            Err(app_err) => {
                                if let Err(rb_err) = tx.rollback() {
                                    tracing::error!(
                                        "[sqlite] write_tx rollback failed after {:?}: {}",
                                        app_err,
                                        rb_err
                                    );
                                }
                                Err(app_err)
                            }
                        },
                        Err(e) => Err(e),
                    }
                };

                // Explicitly restore previous busy_timeout on normal exit before dropping guard.
                if let Err(restore_err) = timeout_guard.restore() {
                    tracing::error!("[sqlite] failed to restore busy_timeout: {}", restore_err);
                }
                res
            };

            match outcome {
                Ok(val) => return Ok(val),
                Err(err) if err.is_db_busy() && attempt + 1 < WRITE_TX_MAX_ATTEMPTS => {
                    last_err = Some(err);
                    // Backoff outside the mutex so same-process readers can proceed cleanly.
                    let delay_ms = match attempt {
                        0 => 30,
                        _ => 75,
                    };
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                Err(err) => return Err(err),
            }
        }

        Err(last_err.unwrap_or_else(|| AppError::new("db.busy")))
    }

    /// Execute a consistent read-only snapshot transaction (N-P1-02 / N-P3-01 / P0-B WAL).
    /// - For WAL file-backed databases, checks out a pooled `SQLITE_OPEN_READ_ONLY` + `query_only = ON`
    ///   connection without touching `self.conn`, so UI snapshots never wait behind an active writer.
    /// - For in-memory or non-WAL (e.g., DELETE) databases, runs a `query_only = ON` deferred
    ///   transaction on the main connection and restores `query_only` on exit.
    pub fn read_snapshot<T, F>(&self, query: F) -> AppResult<T>
    where
        F: FnOnce(&Transaction<'_>) -> AppResult<T>,
    {
        if self.journal_mode == "wal" {
            if let Some(path) = &self.db_path {
                let mut guard = self.checkout_ro_conn(path)?;
                let tx = guard
                    .conn_mut()
                    .transaction_with_behavior(TransactionBehavior::Deferred)?;
                let val = query(&tx)?;
                let _ = tx.rollback();
                return Ok(val);
            }
        }

        let mut conn = self.lock();
        let mut ro_guard = QueryOnlyGuard::enable(&mut conn)?;
        let res = {
            let tx = ro_guard
                .conn_mut()
                .transaction_with_behavior(TransactionBehavior::Deferred)?;
            let val = query(&tx);
            let _ = tx.rollback();
            val
        };
        ro_guard.restore()?;
        res
    }

    fn checkout_ro_conn(&self, db_path: &Path) -> AppResult<RoConnGuard<'_>> {
        let maybe_conn = {
            let mut st = self.ro_pool.state.lock().expect("ro_pool lock poisoned");
            let deadline = Instant::now() + Duration::from_secs(RO_POOL_DRAIN_WAIT_SECS);
            while st.draining {
                let now = Instant::now();
                if now >= deadline {
                    return Err(AppError::new("db.busy"));
                }
                let remaining = deadline.saturating_duration_since(now);
                let (guard, wait_res) = self
                    .ro_pool
                    .condvar
                    .wait_timeout(st, remaining)
                    .expect("ro_pool lock poisoned");
                st = guard;
                if wait_res.timed_out() && st.draining {
                    return Err(AppError::new("db.busy"));
                }
            }
            st.active_readers += 1;
            st.idle.pop()
        };

        let conn = match maybe_conn {
            Some(c) => c,
            None => match Self::open_read_conn(db_path) {
                Ok(c) => c,
                Err(err) => {
                    let mut st = self.ro_pool.state.lock().expect("ro_pool lock poisoned");
                    st.active_readers = st.active_readers.saturating_sub(1);
                    if st.active_readers == 0 {
                        self.ro_pool.condvar.notify_all();
                    }
                    return Err(err);
                }
            },
        };

        Ok(RoConnGuard {
            pool: &self.ro_pool,
            conn: Some(conn),
        })
    }

    fn open_read_conn(db_path: &Path) -> AppResult<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(db_path, flags)?;
        conn.pragma_update(None, "query_only", "ON")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(2))?;
        Ok(conn)
    }

    /// Drain and close all pooled read-only WAL connections and wait for active readers to finish
    /// (required before WAL TRUNCATE checkpoint, VACUUM, exclusive backup/swap, or DB close).
    pub fn drain_readonly_pool(&self, timeout: Duration) -> AppResult<()> {
        self.ro_pool.drain(timeout)
    }

    /// Re-enable the WAL read-only connection pool after maintenance completes.
    pub fn resume_readonly_pool(&self) {
        self.ro_pool.resume();
    }

    /// Execute `f` while the WAL read-only pool is drained, unconditionally resuming it on return or unwind.
    pub fn with_drained_readonly_pool<T, F>(&self, timeout: Duration, f: F) -> AppResult<T>
    where
        F: FnOnce() -> AppResult<T>,
    {
        self.ro_pool.drain(timeout)?;
        let _resume = ResumeRoPoolGuard(&self.ro_pool);
        f()
    }

    /// Return `(idle_count, active_readers, draining)` for WAL read-only pool diagnostics/tests.
    pub fn readonly_pool_stats(&self) -> (usize, usize, bool) {
        self.ro_pool.stats()
    }

    /// Consume the last `Database` handle and close the SQLite connection cleanly (N-P1-02).
    /// Drains all pooled read-only WAL handles first; fails and hands back `self` if any other
    /// clones or in-flight tasks still hold the `Arc`.
    pub fn try_close(self) -> Result<(), (Self, AppError)> {
        if let Err(err) = self.ro_pool.drain(Duration::from_secs(2)) {
            return Err((self, err));
        }
        let db_path = self.db_path;
        let journal_mode = self.journal_mode;
        let ro_pool = self.ro_pool;
        match Arc::try_unwrap(self.conn) {
            Ok(mutex) => {
                let conn = match mutex.into_inner() {
                    Ok(c) => c,
                    Err(poisoned) => {
                        tracing::error!(
                            "[sqlite] mutex poisoned during try_close; recovering connection"
                        );
                        poisoned.into_inner()
                    }
                };
                match conn.close() {
                    Ok(()) => Ok(()),
                    Err((conn, err)) => {
                        ro_pool.resume();
                        Err((
                            Self {
                                conn: Arc::new(Mutex::new(conn)),
                                db_path,
                                journal_mode,
                                ro_pool,
                            },
                            AppError::from(err),
                        ))
                    }
                }
            }
            Err(arc) => {
                ro_pool.resume();
                Err((
                    Self {
                        conn: arc,
                        db_path,
                        journal_mode,
                        ro_pool,
                    },
                    AppError::conflict("db.still_in_use"),
                ))
            }
        }
    }

    /// Transaction-safe version of `active_space_id` that reuses the caller's connection (P0-6).
    pub fn active_space_id_in_tx(conn: &Connection) -> String {
        let candidate = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'active_space_id'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|val| val.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty());

        if let Some(sid) = candidate {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(1) FROM spaces WHERE id = ?1",
                    params![&sid],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if exists > 0 {
                return sid;
            }
        }
        DEFAULT_SPACE_ID.to_string()
    }

    /// Resolve the persisted active Space ID from `settings`, always verifying it exists in
    /// `spaces` and safely falling back to `space_default`.
    pub fn active_space_id(&self) -> String {
        let conn = self.lock();
        Self::active_space_id_in_tx(&conn)
    }

    fn table_columns(conn: &Connection, table: &str) -> AppResult<HashSet<String>> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut cols = HashSet::new();
        for col in rows {
            cols.insert(col?);
        }
        Ok(cols)
    }

    fn init_schema(&self) -> AppResult<()> {
        let conn = self.lock();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS agents (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL DEFAULT '',
                personality TEXT NOT NULL DEFAULT '',
                avatar_emoji TEXT NOT NULL DEFAULT '🤖',
                avatar_color TEXT NOT NULL DEFAULT '#1456f0',
                provider TEXT NOT NULL,
                model TEXT NOT NULL DEFAULT '',
                reasoning_effort TEXT NOT NULL DEFAULT '',
                role_prompt TEXT NOT NULL DEFAULT '',
                default_cwd TEXT NOT NULL DEFAULT '',
                sandbox_mode TEXT NOT NULL DEFAULT 'safe',
                enabled_skills_json TEXT NOT NULL DEFAULT '[]',
                node_id TEXT NOT NULL DEFAULT '',
                ephemeral_order_id TEXT NOT NULL DEFAULT '',
                max_parallel_tasks INTEGER CHECK(max_parallel_tasks > 0),
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS rooms (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'group',
                chat_mode TEXT NOT NULL DEFAULT 'group',
                cwd TEXT NOT NULL DEFAULT '',
                auto_relay INTEGER NOT NULL DEFAULT 0,
                max_hops INTEGER NOT NULL DEFAULT 0,
                blackboard TEXT NOT NULL DEFAULT '',
                active_goal TEXT NOT NULL DEFAULT '',
                active_goal_since_msg_id INTEGER NOT NULL DEFAULT 0,
                user_nickname TEXT NOT NULL DEFAULT '',
                avatar_emoji TEXT NOT NULL DEFAULT '',
                avatar_color TEXT NOT NULL DEFAULT '',
                avatar_url TEXT NOT NULL DEFAULT '',
                admin_enabled INTEGER NOT NULL DEFAULT 0,
                admin_agent_id TEXT NOT NULL DEFAULT '',
                admin_provider TEXT NOT NULL DEFAULT 'agy',
                admin_model TEXT NOT NULL DEFAULT '',
                admin_effort TEXT NOT NULL DEFAULT '',
                source_kind TEXT NOT NULL DEFAULT '',
                source_session_id TEXT NOT NULL DEFAULT '',
                space_id TEXT NOT NULL DEFAULT 'space_default',
                workspace_id TEXT NOT NULL DEFAULT '',
                pinned INTEGER NOT NULL DEFAULT 0,
                paused INTEGER NOT NULL DEFAULT 0,
                last_read_msg_id INTEGER NOT NULL DEFAULT 0,
                dissolved_at REAL,
                parent_room_id TEXT NOT NULL DEFAULT '',
                parent_msg_id INTEGER,
                huddle_role_key TEXT NOT NULL DEFAULT '',
                huddle_lead_agent_id TEXT NOT NULL DEFAULT '',
                huddle_status TEXT NOT NULL DEFAULT '',
                huddle_context_scope_json TEXT NOT NULL DEFAULT '{}',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS room_members (
                room_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                nickname TEXT NOT NULL DEFAULT '',
                is_role_lead INTEGER NOT NULL DEFAULT 0,
                last_seen_msg_id INTEGER NOT NULL DEFAULT 0,
                joined_at REAL NOT NULL,
                PRIMARY KEY (room_id, agent_id),
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE,
                FOREIGN KEY (agent_id) REFERENCES agents(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS room_sessions (
                room_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                provider_session_id TEXT NOT NULL DEFAULT '',
                fork_from_session_id TEXT NOT NULL DEFAULT '',
                turn_count INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'idle',
                last_error TEXT NOT NULL DEFAULT '',
                context_fingerprints_json TEXT NOT NULL DEFAULT '{}',
                session_usage_json TEXT NOT NULL DEFAULT '{}',
                last_activity_at REAL NOT NULL DEFAULT 0,
                last_reported_msg_id INTEGER NOT NULL DEFAULT 0,
                updated_at REAL NOT NULL,
                PRIMARY KEY (room_id, agent_id),
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE,
                FOREIGN KEY (agent_id) REFERENCES agents(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL,
                sender_type TEXT NOT NULL,
                sender_id TEXT NOT NULL,
                sender_name TEXT NOT NULL,
                content TEXT NOT NULL,
                attachments_json TEXT NOT NULL DEFAULT '[]',
                mentions_json TEXT NOT NULL DEFAULT '[]',
                meta_json TEXT NOT NULL DEFAULT '{}',
                created_at REAL NOT NULL,
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_messages_room_id ON messages(room_id, id);

            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                content,
                sender_name,
                room_id UNINDEXED,
                tokenize = 'trigram'
            );

            CREATE TRIGGER IF NOT EXISTS trg_messages_fts_insert
            AFTER INSERT ON messages
            WHEN NEW.sender_type != 'system'
            BEGIN
                INSERT INTO messages_fts(rowid, content, sender_name, room_id)
                VALUES (NEW.id, NEW.content, NEW.sender_name, NEW.room_id);
            END;

            CREATE TRIGGER IF NOT EXISTS trg_messages_fts_update
            AFTER UPDATE OF content, sender_name ON messages
            BEGIN
                DELETE FROM messages_fts WHERE rowid = OLD.id;
                INSERT INTO messages_fts(rowid, content, sender_name, room_id)
                SELECT NEW.id, NEW.content, NEW.sender_name, NEW.room_id
                WHERE NEW.sender_type != 'system';
            END;

            CREATE TRIGGER IF NOT EXISTS trg_messages_fts_delete
            AFTER DELETE ON messages
            BEGIN
                DELETE FROM messages_fts WHERE rowid = OLD.id;
            END;

            CREATE TRIGGER IF NOT EXISTS trg_rooms_fts_delete
            AFTER DELETE ON rooms
            BEGIN
                DELETE FROM messages_fts WHERE room_id = OLD.id;
            END;

            CREATE TABLE IF NOT EXISTS room_milestones (
                id TEXT PRIMARY KEY,
                room_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                title TEXT NOT NULL,
                start_msg_id INTEGER NOT NULL DEFAULT 0,
                end_msg_id INTEGER NOT NULL DEFAULT 0,
                summary TEXT NOT NULL DEFAULT '',
                deliverables_json TEXT NOT NULL DEFAULT '[]',
                status TEXT NOT NULL DEFAULT 'closed',
                access_count INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                closed_at REAL NOT NULL,
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_room_milestones_room_seq
                ON room_milestones(room_id, seq);

            CREATE TABLE IF NOT EXISTS agent_journals (
                id TEXT PRIMARY KEY,
                room_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                agent_name TEXT NOT NULL DEFAULT '',
                role_key TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL DEFAULT 'stage',
                period_key TEXT NOT NULL DEFAULT '',
                start_msg_id INTEGER NOT NULL DEFAULT 0,
                end_msg_id INTEGER NOT NULL DEFAULT 0,
                milestone_id TEXT NOT NULL DEFAULT '',
                milestone_ids_json TEXT NOT NULL DEFAULT '[]',
                room_doc_ids_json TEXT NOT NULL DEFAULT '[]',
                milestone_seq INTEGER NOT NULL DEFAULT 0,
                summary TEXT NOT NULL DEFAULT '',
                responsibilities TEXT NOT NULL DEFAULT '',
                deliverables_json TEXT NOT NULL DEFAULT '[]',
                open_items TEXT NOT NULL DEFAULT '',
                source_stage_ids_json TEXT NOT NULL DEFAULT '[]',
                author_mode TEXT NOT NULL DEFAULT 'self_fork',
                author_agent_name TEXT NOT NULL DEFAULT '',
                access_count INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL,
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_agent_journals_room_agent
                ON agent_journals(room_id, agent_id, kind, created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_agent_journals_room_kind
                ON agent_journals(room_id, kind, created_at DESC);

            CREATE TABLE IF NOT EXISTS memories (
                id TEXT PRIMARY KEY,
                scope TEXT NOT NULL DEFAULT 'global',
                agent_id TEXT,
                space_id TEXT NOT NULL DEFAULT '',
                root_workspace_id TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'approved',
                source_kind TEXT NOT NULL DEFAULT 'manual',
                evidence_count INTEGER NOT NULL DEFAULT 1,
                evidence_refs_json TEXT NOT NULL DEFAULT '[]',
                title TEXT NOT NULL,
                content TEXT NOT NULL,
                source_room_id TEXT,
                source_msg_id INTEGER,
                tags_json TEXT NOT NULL DEFAULT '[]',
                linked_skill_id TEXT NOT NULL DEFAULT '',
                linked_skill_name TEXT NOT NULL DEFAULT '',
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL,
                FOREIGN KEY (agent_id) REFERENCES agents(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS agent_calibration_events (
                id TEXT PRIMARY KEY,
                agent_id TEXT NOT NULL,
                role_key TEXT NOT NULL DEFAULT '',
                room_id TEXT NOT NULL DEFAULT '',
                root_workspace_id TEXT NOT NULL DEFAULT '',
                event_kind TEXT NOT NULL,
                trigger_source TEXT NOT NULL DEFAULT '',
                rework_rounds INTEGER NOT NULL DEFAULT 0,
                source_msg_id INTEGER,
                work_order_id TEXT NOT NULL DEFAULT '',
                defect_summary TEXT NOT NULL DEFAULT '',
                promoted_memory_id TEXT NOT NULL DEFAULT '',
                created_at REAL NOT NULL,
                FOREIGN KEY (agent_id) REFERENCES agents(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_agent_calibration_agent_time
                ON agent_calibration_events(agent_id, created_at DESC);

            CREATE TABLE IF NOT EXISTS skills (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                description TEXT NOT NULL DEFAULT '',
                instructions TEXT NOT NULL DEFAULT '',
                enabled INTEGER NOT NULL DEFAULT 1,
                revision INTEGER NOT NULL DEFAULT 1,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS spaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                icon TEXT NOT NULL DEFAULT '',
                color TEXT NOT NULL DEFAULT '#111318',
                description TEXT NOT NULL DEFAULT '',
                is_default INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS workspaces (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL DEFAULT 'space_default',
                name TEXT NOT NULL,
                cwd TEXT NOT NULL DEFAULT '',
                description TEXT NOT NULL DEFAULT '',
                parent_id TEXT NOT NULL DEFAULT '',
                setup_cmd TEXT NOT NULL DEFAULT '',
                verify_cmd TEXT NOT NULL DEFAULT '',
                is_default INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS room_topics (
                room_id TEXT NOT NULL,
                topic_id INTEGER NOT NULL,
                summary TEXT NOT NULL DEFAULT '',
                updated_at REAL NOT NULL,
                PRIMARY KEY (room_id, topic_id),
                FOREIGN KEY (room_id) REFERENCES rooms(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS project_docs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                root_workspace_id TEXT NOT NULL,
                parent_id INTEGER,
                node_type TEXT NOT NULL DEFAULT 'doc',
                sort_order INTEGER NOT NULL DEFAULT 0,
                title TEXT NOT NULL,
                category TEXT NOT NULL DEFAULT 'design',
                context_weight TEXT NOT NULL DEFAULT 'on_demand',
                summary TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL DEFAULT '',
                source_workspace_id TEXT NOT NULL DEFAULT '',
                source_workspace_name TEXT NOT NULL DEFAULT '',
                source_room_id TEXT NOT NULL DEFAULT '',
                source_room_name TEXT NOT NULL DEFAULT '',
                source_msg_id INTEGER,
                author_name TEXT NOT NULL DEFAULT '',
                version INTEGER NOT NULL DEFAULT 1,
                status TEXT NOT NULL DEFAULT 'published',
                has_draft INTEGER NOT NULL DEFAULT 0,
                draft_parent_id INTEGER,
                draft_parent_set INTEGER NOT NULL DEFAULT 0,
                draft_title TEXT NOT NULL DEFAULT '',
                draft_category TEXT NOT NULL DEFAULT '',
                draft_summary TEXT NOT NULL DEFAULT '',
                draft_content TEXT NOT NULL DEFAULT '',
                draft_updated_at REAL NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_project_docs_root
                ON project_docs(root_workspace_id, updated_at DESC);

            CREATE TABLE IF NOT EXISTS project_doc_revisions (
                doc_id INTEGER NOT NULL,
                version INTEGER NOT NULL,
                title TEXT NOT NULL,
                category TEXT NOT NULL DEFAULT 'design',
                summary TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL DEFAULT '',
                author_name TEXT NOT NULL DEFAULT '',
                created_at REAL NOT NULL,
                PRIMARY KEY (doc_id, version),
                FOREIGN KEY (doc_id) REFERENCES project_docs(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_project_doc_revisions_doc
                ON project_doc_revisions(doc_id, version DESC);

            CREATE TABLE IF NOT EXISTS project_doc_proposals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                doc_id INTEGER NOT NULL,
                root_workspace_id TEXT NOT NULL DEFAULT '',
                base_version INTEGER NOT NULL DEFAULT 1,
                author_agent_id TEXT NOT NULL DEFAULT '',
                author_name TEXT NOT NULL DEFAULT '',
                source_room_id TEXT NOT NULL DEFAULT '',
                source_work_order_id TEXT NOT NULL DEFAULT '',
                reason TEXT NOT NULL DEFAULT '',
                proposed_title TEXT NOT NULL DEFAULT '',
                proposed_summary TEXT NOT NULL DEFAULT '',
                proposed_content TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'pending',
                created_at REAL NOT NULL,
                resolved_at REAL NOT NULL DEFAULT 0,
                FOREIGN KEY (doc_id) REFERENCES project_docs(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_pdoc_proposals_doc_status
                ON project_doc_proposals(doc_id, status, created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_pdoc_proposals_status_time
                ON project_doc_proposals(status, created_at DESC);

            CREATE TABLE IF NOT EXISTS room_docs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                room_id TEXT NOT NULL,
                title TEXT NOT NULL,
                category TEXT NOT NULL DEFAULT 'design',
                summary TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL DEFAULT '',
                author_agent_id TEXT NOT NULL DEFAULT '',
                author_name TEXT NOT NULL DEFAULT '',
                source_msg_id INTEGER,
                parent_doc_id INTEGER,
                relation TEXT NOT NULL DEFAULT '',
                version INTEGER NOT NULL DEFAULT 1,
                promoted_project_doc_id INTEGER,
                promoted_version INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_room_docs_room
                ON room_docs(room_id, updated_at DESC);

            CREATE TABLE IF NOT EXISTS room_doc_revisions (
                doc_id INTEGER NOT NULL,
                version INTEGER NOT NULL,
                title TEXT NOT NULL,
                category TEXT NOT NULL DEFAULT 'design',
                summary TEXT NOT NULL DEFAULT '',
                content TEXT NOT NULL DEFAULT '',
                author_agent_id TEXT NOT NULL DEFAULT '',
                author_name TEXT NOT NULL DEFAULT '',
                created_at REAL NOT NULL,
                PRIMARY KEY (doc_id, version),
                FOREIGN KEY (doc_id) REFERENCES room_docs(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_room_doc_revisions_doc
                ON room_doc_revisions(doc_id, version DESC);

            CREATE TABLE IF NOT EXISTS work_orders (
                id TEXT PRIMARY KEY,
                space_id TEXT NOT NULL DEFAULT 'space_default',
                title TEXT NOT NULL,
                brief TEXT NOT NULL DEFAULT '',
                root_workspace_id TEXT NOT NULL DEFAULT '',
                source_room_id TEXT NOT NULL DEFAULT '',
                source_msg_id INTEGER,
                card_msg_id INTEGER,
                source_doc_ids_json TEXT NOT NULL DEFAULT '[]',
                isolation_mode TEXT NOT NULL DEFAULT 'sandbox',
                approval_policy TEXT NOT NULL DEFAULT 'gate_start_and_deliver',
                effect_level TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'pending_approval',
                current_stage_index INTEGER NOT NULL DEFAULT 0,
                max_rework_rounds INTEGER NOT NULL DEFAULT 2,
                rework_count INTEGER NOT NULL DEFAULT 0,
                delivery_summary TEXT NOT NULL DEFAULT '',
                parent_agent_id TEXT NOT NULL DEFAULT '',
                next_role TEXT NOT NULL DEFAULT '',
                parent_summary TEXT NOT NULL DEFAULT '',
                target_order_id TEXT NOT NULL DEFAULT '',
                parent_order_id TEXT NOT NULL DEFAULT '',
                depends_on_order_ids_json TEXT NOT NULL DEFAULT '[]',
                execution_mode TEXT NOT NULL DEFAULT '',
                raw_input TEXT NOT NULL DEFAULT '',
                task_meta_json TEXT NOT NULL DEFAULT '{}',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_work_orders_room
                ON work_orders(source_room_id, updated_at DESC);

            CREATE TABLE IF NOT EXISTS work_stages (
                id TEXT PRIMARY KEY,
                order_id TEXT NOT NULL,
                stage_index INTEGER NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                role_key TEXT NOT NULL DEFAULT 'execution',
                stage_kind TEXT NOT NULL DEFAULT 'produce',
                status TEXT NOT NULL DEFAULT 'pending',
                join_summary TEXT NOT NULL DEFAULT '',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL,
                FOREIGN KEY (order_id) REFERENCES work_orders(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_work_stages_order
                ON work_stages(order_id, stage_index ASC);

            CREATE TABLE IF NOT EXISTS work_units (
                id TEXT PRIMARY KEY,
                order_id TEXT NOT NULL,
                stage_id TEXT NOT NULL,
                title TEXT NOT NULL,
                brief_override TEXT NOT NULL DEFAULT '',
                workspace_id TEXT NOT NULL DEFAULT '',
                target_cwd TEXT NOT NULL DEFAULT '',
                driver_id TEXT NOT NULL DEFAULT 'file_asset',
                agent_id TEXT NOT NULL DEFAULT '',
                provider_session_id TEXT NOT NULL DEFAULT '',
                sandbox_path TEXT NOT NULL DEFAULT '',
                sandbox_meta_json TEXT NOT NULL DEFAULT '{}',
                status TEXT NOT NULL DEFAULT 'pending',
                current_round INTEGER NOT NULL DEFAULT 0,
                retry_count INTEGER NOT NULL DEFAULT 0,
                summary TEXT NOT NULL DEFAULT '',
                error TEXT NOT NULL DEFAULT '',
                activity_steps_json TEXT NOT NULL DEFAULT '[]',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL,
                FOREIGN KEY (order_id) REFERENCES work_orders(id) ON DELETE CASCADE,
                FOREIGN KEY (stage_id) REFERENCES work_stages(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_work_units_stage
                ON work_units(stage_id, created_at ASC);

            CREATE TABLE IF NOT EXISTS work_checkpoints (
                id TEXT PRIMARY KEY,
                unit_id TEXT NOT NULL,
                round INTEGER NOT NULL DEFAULT 1,
                ref_token TEXT NOT NULL DEFAULT '',
                summary TEXT NOT NULL DEFAULT '',
                artifact_count INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                FOREIGN KEY (unit_id) REFERENCES work_units(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_work_checkpoints_unit
                ON work_checkpoints(unit_id, round ASC);

            CREATE TABLE IF NOT EXISTS work_artifacts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                unit_id TEXT NOT NULL,
                checkpoint_id TEXT NOT NULL,
                relative_path TEXT NOT NULL,
                change_kind TEXT NOT NULL DEFAULT 'modified',
                artifact_kind TEXT NOT NULL DEFAULT 'other',
                size_bytes INTEGER NOT NULL DEFAULT 0,
                meta_json TEXT NOT NULL DEFAULT '{}',
                FOREIGN KEY (unit_id) REFERENCES work_units(id) ON DELETE CASCADE,
                FOREIGN KEY (checkpoint_id) REFERENCES work_checkpoints(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_work_artifacts_cp
                ON work_artifacts(checkpoint_id, id ASC);

            CREATE TABLE IF NOT EXISTS work_verifications (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                unit_id TEXT NOT NULL,
                checkpoint_id TEXT NOT NULL DEFAULT '',
                verifier_id TEXT NOT NULL DEFAULT 'command',
                command_label TEXT NOT NULL DEFAULT '',
                passed INTEGER NOT NULL DEFAULT 0,
                exit_code INTEGER NOT NULL DEFAULT 0,
                summary TEXT NOT NULL DEFAULT '',
                log_tail TEXT NOT NULL DEFAULT '',
                evidence_paths_json TEXT NOT NULL DEFAULT '[]',
                duration_ms INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL,
                FOREIGN KEY (unit_id) REFERENCES work_units(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_work_verifications_unit
                ON work_verifications(unit_id, id DESC);

            CREATE TABLE IF NOT EXISTS work_reviews (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                stage_id TEXT NOT NULL,
                order_id TEXT NOT NULL,
                reviewer_agent_id TEXT NOT NULL DEFAULT '',
                reviewer_name TEXT NOT NULL DEFAULT '',
                verdict TEXT NOT NULL DEFAULT 'pending',
                summary TEXT NOT NULL DEFAULT '',
                target_unit_ids_json TEXT NOT NULL DEFAULT '[]',
                created_at REAL NOT NULL,
                FOREIGN KEY (stage_id) REFERENCES work_stages(id) ON DELETE CASCADE,
                FOREIGN KEY (order_id) REFERENCES work_orders(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_work_reviews_stage
                ON work_reviews(stage_id, id DESC);

            CREATE TABLE IF NOT EXISTS remote_devices (
                id TEXT PRIMARY KEY,
                device_name TEXT NOT NULL DEFAULT '',
                token_hash TEXT NOT NULL UNIQUE,
                user_id TEXT NOT NULL DEFAULT 'owner',
                created_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                revoked_at REAL
            );
            CREATE INDEX IF NOT EXISTS idx_remote_devices_active
                ON remote_devices(revoked_at, last_seen_at DESC);

            CREATE TABLE IF NOT EXISTS remote_idempotency (
                client_msg_id TEXT PRIMARY KEY,
                room_id TEXT NOT NULL,
                message_id INTEGER NOT NULL,
                created_at REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_remote_idempotency_created
                ON remote_idempotency(created_at);

            CREATE TABLE IF NOT EXISTS remote_tunnel_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                mode TEXT NOT NULL DEFAULT 'quick',
                tunnel_token TEXT NOT NULL DEFAULT '',
                fixed_public_url TEXT NOT NULL DEFAULT '',
                auto_start INTEGER NOT NULL DEFAULT 0,
                updated_at REAL NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS remote_nodes (
                node_id TEXT PRIMARY KEY,
                node_name TEXT NOT NULL DEFAULT '',
                os TEXT NOT NULL DEFAULT '',
                arch TEXT NOT NULL DEFAULT '',
                version TEXT NOT NULL DEFAULT '',
                providers_json TEXT NOT NULL DEFAULT '[]',
                default_cwd TEXT NOT NULL DEFAULT '',
                owner_user_id TEXT NOT NULL DEFAULT 'owner',
                created_at REAL NOT NULL,
                last_seen_at REAL NOT NULL,
                revoked_at REAL
            );
            CREATE INDEX IF NOT EXISTS idx_remote_nodes_active
                ON remote_nodes(revoked_at, last_seen_at DESC);
            "#,
        )?;

        // Safe incremental column migrations for imported legacy SQLite databases.
        // Idempotent baseline revision backfill so pre-existing docs immediately have a
        // current-version snapshot for future `vN -> vN+1` diffs.
        let _ = conn.execute(
            r#"
            INSERT OR IGNORE INTO room_doc_revisions (
                doc_id, version, title, category, summary, content, author_agent_id, author_name, created_at
            )
            SELECT id, version, title, category, summary, content, author_agent_id, author_name, updated_at
            FROM room_docs
            WHERE version > 0
            "#,
            [],
        );
        let _ = conn.execute(
            r#"
            INSERT OR IGNORE INTO project_doc_revisions (
                doc_id, version, title, category, summary, content, author_name, created_at
            )
            SELECT id, version, title, category, summary, content, author_name, updated_at
            FROM project_docs
            WHERE node_type != 'folder' AND status = 'published' AND version > 0
            "#,
            [],
        );

        let agent_cols = Self::table_columns(&conn, "agents")?;
        if !agent_cols.contains("reasoning_effort") {
            conn.execute("ALTER TABLE agents ADD COLUMN reasoning_effort TEXT NOT NULL DEFAULT ''", [])?;
        }
        if !agent_cols.contains("personality") {
            conn.execute("ALTER TABLE agents ADD COLUMN personality TEXT NOT NULL DEFAULT ''", [])?;
        }
        if !agent_cols.contains("node_id") {
            conn.execute("ALTER TABLE agents ADD COLUMN node_id TEXT NOT NULL DEFAULT ''", [])?;
        }
        if !agent_cols.contains("ephemeral_order_id") {
            conn.execute(
                "ALTER TABLE agents ADD COLUMN ephemeral_order_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !agent_cols.contains("max_parallel_tasks") {
            conn.execute(
                "ALTER TABLE agents ADD COLUMN max_parallel_tasks INTEGER CHECK(max_parallel_tasks > 0)",
                [],
            )?;
        }
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_agents_ephemeral ON agents(ephemeral_order_id)",
            [],
        );

        let room_cols = Self::table_columns(&conn, "rooms")?;
        for col in [
            "avatar_emoji",
            "avatar_color",
            "avatar_url",
            "admin_agent_id",
            "admin_model",
            "admin_effort",
            "user_nickname",
            "source_kind",
            "source_session_id",
            "workspace_id",
            "active_goal",
            "parent_room_id",
            "huddle_role_key",
            "huddle_lead_agent_id",
            "huddle_status",
        ] {
            if !room_cols.contains(col) {
                conn.execute(&format!("ALTER TABLE rooms ADD COLUMN {col} TEXT NOT NULL DEFAULT ''"), [])?;
            }
        }
        if !room_cols.contains("active_goal_since_msg_id") {
            conn.execute(
                "ALTER TABLE rooms ADD COLUMN active_goal_since_msg_id INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !room_cols.contains("parent_msg_id") {
            conn.execute("ALTER TABLE rooms ADD COLUMN parent_msg_id INTEGER", [])?;
        }
        if !room_cols.contains("huddle_context_scope_json") {
            conn.execute(
                "ALTER TABLE rooms ADD COLUMN huddle_context_scope_json TEXT NOT NULL DEFAULT '{}'",
                [],
            )?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_rooms_parent ON rooms(parent_room_id)",
            [],
        )?;
        if !room_cols.contains("admin_enabled") {
            conn.execute("ALTER TABLE rooms ADD COLUMN admin_enabled INTEGER NOT NULL DEFAULT 0", [])?;
        }
        if !room_cols.contains("admin_provider") {
            conn.execute("ALTER TABLE rooms ADD COLUMN admin_provider TEXT NOT NULL DEFAULT 'agy'", [])?;
        }
        if !room_cols.contains("last_read_msg_id") {
            conn.execute("ALTER TABLE rooms ADD COLUMN last_read_msg_id INTEGER NOT NULL DEFAULT 0", [])?;
            conn.execute(
                "UPDATE rooms SET last_read_msg_id = COALESCE((SELECT MAX(m.id) FROM messages m WHERE m.room_id = rooms.id), 0)",
                [],
            )?;
        }
        if !room_cols.contains("dissolved_at") {
            conn.execute("ALTER TABLE rooms ADD COLUMN dissolved_at REAL", [])?;
        }
        if !room_cols.contains("chat_mode") {
            conn.execute(
                "ALTER TABLE rooms ADD COLUMN chat_mode TEXT NOT NULL DEFAULT 'group'",
                [],
            )?;
        }
        if !room_cols.contains("space_id") {
            conn.execute(
                "ALTER TABLE rooms ADD COLUMN space_id TEXT NOT NULL DEFAULT 'space_default'",
                [],
            )?;
        }
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_rooms_space ON rooms(space_id, updated_at DESC)",
            [],
        );

        let sess_cols = Self::table_columns(&conn, "room_sessions")?;
        if !sess_cols.contains("fork_from_session_id") {
            conn.execute(
                "ALTER TABLE room_sessions ADD COLUMN fork_from_session_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !sess_cols.contains("context_fingerprints_json") {
            conn.execute(
                "ALTER TABLE room_sessions ADD COLUMN context_fingerprints_json TEXT NOT NULL DEFAULT '{}'",
                [],
            )?;
        }
        if !sess_cols.contains("session_usage_json") {
            conn.execute(
                "ALTER TABLE room_sessions ADD COLUMN session_usage_json TEXT NOT NULL DEFAULT '{}'",
                [],
            )?;
        }
        if !sess_cols.contains("last_activity_at") {
            conn.execute(
                "ALTER TABLE room_sessions ADD COLUMN last_activity_at REAL NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !sess_cols.contains("last_reported_msg_id") {
            conn.execute(
                "ALTER TABLE room_sessions ADD COLUMN last_reported_msg_id INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        let member_cols = Self::table_columns(&conn, "room_members")?;
        if !member_cols.contains("nickname") {
            conn.execute("ALTER TABLE room_members ADD COLUMN nickname TEXT NOT NULL DEFAULT ''", [])?;
        }
        if !member_cols.contains("is_role_lead") {
            conn.execute(
                "ALTER TABLE room_members ADD COLUMN is_role_lead INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        // Backfill Role Lead invariant on existing main groups via the single shared normalizer.
        {
            let mut room_stmt = conn.prepare(
                "SELECT id FROM rooms WHERE kind = 'group' AND COALESCE(parent_room_id, '') = ''",
            )?;
            let main_group_ids: Vec<String> = room_stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let empty_pref = HashMap::new();
            for rid in main_group_ids {
                crate::infra::sqlite::room_repo::RoomRepo::normalize_role_leads_conn(
                    &conn,
                    &rid,
                    &empty_pref,
                )?;
            }
        }

        let ws_cols = Self::table_columns(&conn, "workspaces")?;
        if !ws_cols.contains("space_id") {
            conn.execute(
                "ALTER TABLE workspaces ADD COLUMN space_id TEXT NOT NULL DEFAULT 'space_default'",
                [],
            )?;
        }
        if !ws_cols.contains("parent_id") {
            conn.execute("ALTER TABLE workspaces ADD COLUMN parent_id TEXT NOT NULL DEFAULT ''", [])?;
        }
        if !ws_cols.contains("setup_cmd") {
            conn.execute("ALTER TABLE workspaces ADD COLUMN setup_cmd TEXT NOT NULL DEFAULT ''", [])?;
        }
        if !ws_cols.contains("verify_cmd") {
            conn.execute("ALTER TABLE workspaces ADD COLUMN verify_cmd TEXT NOT NULL DEFAULT ''", [])?;
        }
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_workspaces_space ON workspaces(space_id, is_default DESC, sort_order ASC)",
            [],
        );

        let mem_cols = Self::table_columns(&conn, "memories")?;
        if !mem_cols.contains("space_id") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN space_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !mem_cols.contains("root_workspace_id") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN root_workspace_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !mem_cols.contains("status") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN status TEXT NOT NULL DEFAULT 'approved'",
                [],
            )?;
        }
        if !mem_cols.contains("source_kind") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN source_kind TEXT NOT NULL DEFAULT 'manual'",
                [],
            )?;
        }
        if !mem_cols.contains("evidence_count") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN evidence_count INTEGER NOT NULL DEFAULT 1",
                [],
            )?;
        }
        if !mem_cols.contains("evidence_refs_json") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN evidence_refs_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        if !mem_cols.contains("linked_skill_id") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN linked_skill_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !mem_cols.contains("linked_skill_name") {
            conn.execute(
                "ALTER TABLE memories ADD COLUMN linked_skill_name TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_memories_root_status ON memories(root_workspace_id, status, updated_at DESC)",
            [],
        )?;

        let skill_cols = Self::table_columns(&conn, "skills")?;
        if !skill_cols.contains("revision") {
            conn.execute(
                "ALTER TABLE skills ADD COLUMN revision INTEGER NOT NULL DEFAULT 1",
                [],
            )?;
        }

        let pdoc_cols = Self::table_columns(&conn, "project_docs")?;
        if !pdoc_cols.contains("parent_id") {
            conn.execute("ALTER TABLE project_docs ADD COLUMN parent_id INTEGER", [])?;
        }
        if !pdoc_cols.contains("node_type") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN node_type TEXT NOT NULL DEFAULT 'doc'",
                [],
            )?;
        }
        if !pdoc_cols.contains("sort_order") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !pdoc_cols.contains("status") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN status TEXT NOT NULL DEFAULT 'published'",
                [],
            )?;
        }
        if !pdoc_cols.contains("has_draft") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN has_draft INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_parent_id") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_parent_id INTEGER",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_parent_set") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_parent_set INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_title") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_title TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_category") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_category TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_summary") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_summary TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_content") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_content TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !pdoc_cols.contains("draft_updated_at") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN draft_updated_at REAL NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !pdoc_cols.contains("context_weight") {
            conn.execute(
                "ALTER TABLE project_docs ADD COLUMN context_weight TEXT NOT NULL DEFAULT 'on_demand'",
                [],
            )?;
        }

        let rdoc_cols = Self::table_columns(&conn, "room_docs")?;
        if !rdoc_cols.contains("parent_doc_id") {
            conn.execute("ALTER TABLE room_docs ADD COLUMN parent_doc_id INTEGER", [])?;
        }
        if !rdoc_cols.contains("relation") {
            conn.execute(
                "ALTER TABLE room_docs ADD COLUMN relation TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_room_docs_parent ON room_docs(room_id, parent_doc_id)",
            [],
        );

        let wo_cols = Self::table_columns(&conn, "work_orders")?;
        if !wo_cols.contains("parent_agent_id") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN parent_agent_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("next_role") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN next_role TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("parent_summary") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN parent_summary TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("target_order_id") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN target_order_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("effect_level") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN effect_level TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("parent_order_id") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN parent_order_id TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("depends_on_order_ids_json") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN depends_on_order_ids_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        if !wo_cols.contains("execution_mode") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN execution_mode TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("raw_input") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN raw_input TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        if !wo_cols.contains("task_meta_json") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN task_meta_json TEXT NOT NULL DEFAULT '{}'",
                [],
            )?;
        }
        if !wo_cols.contains("space_id") {
            conn.execute(
                "ALTER TABLE work_orders ADD COLUMN space_id TEXT NOT NULL DEFAULT 'space_default'",
                [],
            )?;
        }
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_work_orders_parent ON work_orders(parent_order_id)",
            [],
        );
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_work_orders_space ON work_orders(space_id, updated_at DESC)",
            [],
        );

        // Idempotently seed the default top-level Space and backfill `space_id` across
        // existing projects, rooms, work orders, and space/project memories.
        {
            let ts = now_epoch();
            conn.execute(
                r#"
                INSERT OR IGNORE INTO spaces (
                    id, name, icon, color, description, is_default, sort_order, created_at, updated_at
                ) VALUES (?1, ?2, '', ?3, '', 1, 0, ?4, ?4)
                "#,
                params![DEFAULT_SPACE_ID, DEFAULT_SPACE_NAME, DEFAULT_SPACE_COLOR, ts],
            )?;
            conn.execute(
                "UPDATE workspaces SET space_id = ?1 WHERE COALESCE(space_id, '') = ''",
                params![DEFAULT_SPACE_ID],
            )?;
            conn.execute(
                r#"
                UPDATE rooms
                SET space_id = COALESCE(
                    (SELECT w.space_id FROM workspaces w WHERE w.id = rooms.workspace_id),
                    ?1
                )
                WHERE COALESCE(space_id, '') = ''
                   OR (
                       COALESCE(workspace_id, '') != ''
                       AND EXISTS (SELECT 1 FROM workspaces w WHERE w.id = rooms.workspace_id AND w.space_id != rooms.space_id)
                   )
                "#,
                params![DEFAULT_SPACE_ID],
            )?;
            conn.execute(
                r#"
                UPDATE work_orders
                SET space_id = COALESCE(
                    (SELECT w.space_id FROM workspaces w WHERE w.id = work_orders.root_workspace_id),
                    (SELECT r.space_id FROM rooms r WHERE r.id = work_orders.source_room_id),
                    ?1
                )
                WHERE COALESCE(space_id, '') = ''
                   OR (
                       COALESCE(root_workspace_id, '') != ''
                       AND EXISTS (SELECT 1 FROM workspaces w WHERE w.id = work_orders.root_workspace_id AND w.space_id != work_orders.space_id)
                   )
                "#,
                params![DEFAULT_SPACE_ID],
            )?;
            conn.execute(
                r#"
                UPDATE memories
                SET space_id = COALESCE(
                    (SELECT w.space_id FROM workspaces w WHERE w.id = memories.root_workspace_id),
                    ?1
                )
                WHERE scope != 'agent' AND COALESCE(space_id, '') = ''
                "#,
                params![DEFAULT_SPACE_ID],
            )?;
        }

        let wu_cols = Self::table_columns(&conn, "work_units")?;
        if !wu_cols.contains("activity_steps_json") {
            conn.execute(
                "ALTER TABLE work_units ADD COLUMN activity_steps_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }

        let jrn_cols = Self::table_columns(&conn, "agent_journals")?;
        if !jrn_cols.contains("milestone_ids_json") {
            conn.execute(
                "ALTER TABLE agent_journals ADD COLUMN milestone_ids_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        if !jrn_cols.contains("room_doc_ids_json") {
            conn.execute(
                "ALTER TABLE agent_journals ADD COLUMN room_doc_ids_json TEXT NOT NULL DEFAULT '[]'",
                [],
            )?;
        }
        let _ = conn.execute(
            r#"
            UPDATE agent_journals
            SET milestone_ids_json = json_array(milestone_id)
            WHERE (milestone_ids_json = '' OR milestone_ids_json = '[]')
              AND TRIM(milestone_id) != ''
            "#,
            [],
        );

        // Promote any existing room with a non-empty `active_goal` that has no `status = 'active'`
        // row in `room_milestones` yet into a real active task row with a permanent ID.
        let rooms_missing_active_task: Vec<(String, String, i64)> = {
            let mut stmt = conn.prepare(
                r#"
                SELECT r.id, r.active_goal, r.active_goal_since_msg_id
                FROM rooms r
                WHERE r.kind = 'group'
                  AND r.dissolved_at IS NULL
                  AND TRIM(r.active_goal) != ''
                  AND NOT EXISTS (
                      SELECT 1 FROM room_milestones rm
                      WHERE rm.room_id = r.id AND rm.status = 'active'
                  )
                "#,
            )?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        if !rooms_missing_active_task.is_empty() {
            let ts = now_epoch();
            for (rid, goal, since_id) in rooms_missing_active_task {
                let next_seq: i32 = conn.query_row(
                    "SELECT COALESCE(MAX(seq), 0) + 1 FROM room_milestones WHERE room_id = ?1",
                    params![rid],
                    |r| r.get(0),
                )?;
                let id = crate::shared::id::uid("ms");
                let _ = conn.execute(
                    r#"
                    INSERT INTO room_milestones (
                        id, room_id, seq, title, start_msg_id, end_msg_id,
                        summary, deliverables_json, status, access_count, created_at, closed_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, 0, '', '[]', 'active', 0, ?6, 0)
                    "#,
                    params![id, rid, next_seq, goal.trim(), since_id.max(0), ts],
                );
            }
        }

        // Convert orphaned 'thinking' sessions left across app restarts into explicit error notices.
        let mut stale_stmt = conn.prepare(
            r#"
            SELECT rs.room_id, rs.agent_id, a.name, a.provider, a.avatar_emoji, a.avatar_color, a.title
            FROM room_sessions rs
            LEFT JOIN agents a ON a.id = rs.agent_id
            WHERE rs.status = 'thinking'
            "#,
        )?;
        let stale_rows: Vec<(String, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> =
            stale_stmt
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
        drop(stale_stmt);

        if !stale_rows.is_empty() {
            let ts = now_epoch();
            for (room_id, agent_id, name, provider, emoji, color, title) in stale_rows {
                conn.execute(
                    "UPDATE room_sessions SET status = 'error', last_error = ?1, updated_at = ?2 WHERE room_id = ?3 AND agent_id = ?4",
                    params!["interrupted_by_restart", ts, room_id, agent_id],
                )?;
                let meta = json!({
                    "is_error": true,
                    "error_kind": "interrupted",
                    "sys_code": "interrupted_by_restart",
                    "sys_params": {},
                    "provider": provider.unwrap_or_default(),
                    "avatar_emoji": emoji.unwrap_or_else(|| "🤖".to_string()),
                    "avatar_color": color.unwrap_or_else(|| "#1456f0".to_string()),
                    "title": title.unwrap_or_default(),
                });
                conn.execute(
                    r#"
                    INSERT INTO messages (
                        room_id, sender_type, sender_id, sender_name, content,
                        attachments_json, mentions_json, meta_json, created_at
                    ) VALUES (?1, 'agent', ?2, ?3, ?4, '[]', '[]', ?5, ?6)
                    "#,
                    params![
                        room_id,
                        agent_id,
                        name.unwrap_or_else(|| "智能体".to_string()),
                        "本轮回复失败：应用重启中断了当前任务。你可以点击下方「重试」重新唤醒我。",
                        meta.to_string(),
                        ts
                    ],
                )?;
            }
        }

        // Recover orphaned in-flight work orders/units interrupted by an abrupt app restart.
        let restart_ts = now_epoch();
        conn.execute(
            "UPDATE work_units SET status = 'failed', error = 'interrupted_by_restart', updated_at = ?1 WHERE status IN ('preparing', 'running', 'verifying')",
            params![restart_ts],
        )?;
        conn.execute(
            "UPDATE work_stages SET status = 'failed', updated_at = ?1 WHERE status IN ('running', 'synthesizing')",
            params![restart_ts],
        )?;
        conn.execute(
            "UPDATE work_orders SET status = 'failed', updated_at = ?1 WHERE status = 'running'",
            params![restart_ts],
        )?;

        Self::compact_legacy_agent_ids(&conn)?;

        // Idempotently decouple the legacy hardcoded `@审查官` phrase in the default seeded
        // architect prompt so rooms with renamed or absent reviewers never receive ghost handoffs.
        conn.execute(
            "UPDATE agents SET role_prompt = REPLACE(role_prompt, ?1, ?2), updated_at = ?3 WHERE role_prompt LIKE '%' || ?1 || '%'",
            params![
                "完成后在群里交接给 @审查官 请求挑刺审核。",
                "若群内有负责审查把关的成员，完成后可交由其挑刺评审。",
                now_epoch()
            ],
        )?;

        // P0 schema blocks A/B/C, P1 plugins & skill evolution, P2 plugin gateway, P3 workflows, P4 triggers.
        migration_p0::apply_p0_schema(&conn)?;
        crate::plugins::apply_p1_plugin_schema(&conn)?;
        crate::plugins::apply_p2_plugin_gateway_schema(&conn)?;
        crate::plugins::apply_p5_plugin_dependencies_schema(&conn)?;
        crate::plugins::apply_p5_marketplace_schema(&conn)?;
        crate::application::memory::apply_p1_skill_evolution_schema(&conn)?;
        crate::workflows::apply_p3_workflow_schema(&conn)?;
        crate::workflows::apply_p4_workflow_evolution_schema(&conn)?;
        crate::triggers::apply_p4_trigger_schema(&conn)?;
        crate::triggers::apply_p5_external_events_schema(&conn)?;

        Ok(())
    }

    /// One-time atomic compaction of legacy random-hex agent keys (e.g. `ag_149b9630e3`)
    /// into clean monotonic short keys (`ag_1`, `ag_2`, ...), updating all referencing tables.
    fn compact_legacy_agent_ids(conn: &Connection) -> AppResult<()> {
        let mut stmt = conn.prepare("SELECT id FROM agents ORDER BY created_at ASC, id ASC")?;
        let legacy_ids: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|id| parse_short_agent_seq(id).is_none())
            .collect();
        drop(stmt);

        if legacy_ids.is_empty() {
            return Ok(());
        }

        conn.pragma_update(None, "foreign_keys", "OFF")?;
        let migrate_res: AppResult<()> = (|| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let mut mapping: HashMap<String, String> = HashMap::new();
            for old_id in &legacy_ids {
                let new_id = allocate_next_agent_id(conn)?;
                mapping.insert(old_id.clone(), new_id);
            }

            for (old_id, new_id) in &mapping {
                conn.execute(
                    "UPDATE agents SET id = ?1 WHERE id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE room_members SET agent_id = ?1 WHERE agent_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE room_sessions SET agent_id = ?1 WHERE agent_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE memories SET agent_id = ?1 WHERE agent_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE rooms SET admin_agent_id = ?1 WHERE admin_agent_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE messages SET sender_id = ?1 WHERE sender_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE work_units SET agent_id = ?1 WHERE agent_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE work_orders SET parent_agent_id = ?1 WHERE parent_agent_id = ?2",
                    params![new_id, old_id],
                )?;
                conn.execute(
                    "UPDATE work_reviews SET reviewer_agent_id = ?1 WHERE reviewer_agent_id = ?2",
                    params![new_id, old_id],
                )?;
            }

            // Remap `default_admin_agent_id` in settings if it pointed at a compacted agent.
            if let Some(raw_val) = conn
                .query_row(
                    "SELECT value_json FROM settings WHERE key = 'default_admin_agent_id'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                if let Ok(Value::String(cur)) = serde_json::from_str::<Value>(&raw_val) {
                    if let Some(new_id) = mapping.get(&cur) {
                        let encoded = serde_json::to_string(&Value::String(new_id.clone()))?;
                        conn.execute(
                            "UPDATE settings SET value_json = ?1, updated_at = ?2 WHERE key = 'default_admin_agent_id'",
                            params![encoded, now_epoch()],
                        )?;
                    }
                }
            }

            // Remap agent IDs referenced inside message `mentions_json` and `meta_json`.
            let mut msg_stmt = conn.prepare(
                "SELECT id, mentions_json, meta_json FROM messages WHERE mentions_json != '[]' OR meta_json != '{}'",
            )?;
            let msg_rows: Vec<(i64, String, String)> = msg_stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(msg_stmt);

            for (msg_id, mentions_raw, meta_raw) in msg_rows {
                let mut mentions_changed = false;
                let mut mentions_out = mentions_raw.clone();
                if let Ok(mut arr) = serde_json::from_str::<Vec<String>>(&mentions_raw) {
                    for item in &mut arr {
                        if let Some(new_id) = mapping.get(item.as_str()) {
                            *item = new_id.clone();
                            mentions_changed = true;
                        }
                    }
                    if mentions_changed {
                        mentions_out = serde_json::to_string(&arr)?;
                    }
                }

                let mut meta_changed = false;
                let mut meta_out = meta_raw.clone();
                if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&meta_raw) {
                    if let Some(Value::String(aid)) = obj.get_mut("agent_id") {
                        if let Some(new_id) = mapping.get(aid.as_str()) {
                            *aid = new_id.clone();
                            meta_changed = true;
                        }
                    }
                    if let Some(Value::Array(next_arr)) = obj.get_mut("next_ids") {
                        for item in next_arr.iter_mut() {
                            if let Value::String(aid) = item {
                                if let Some(new_id) = mapping.get(aid.as_str()) {
                                    *aid = new_id.clone();
                                    meta_changed = true;
                                }
                            }
                        }
                    }
                    if meta_changed {
                        meta_out = serde_json::to_string(&Value::Object(obj))?;
                    }
                }

                if mentions_changed || meta_changed {
                    conn.execute(
                        "UPDATE messages SET mentions_json = ?1, meta_json = ?2 WHERE id = ?3",
                        params![mentions_out, meta_out, msg_id],
                    )?;
                }
            }

            conn.execute_batch("COMMIT")?;
            Ok(())
        })();

        if migrate_res.is_err() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate_res
    }

    pub(crate) fn decode_agent(row: &Row<'_>) -> rusqlite::Result<Agent> {
        let skills_json: String = row.get("enabled_skills_json")?;
        let enabled_skills: Vec<String> = serde_json::from_str(&skills_json).unwrap_or_default();
        let raw_title: String = row.get("title")?;
        Ok(Agent {
            id: row.get("id")?,
            name: row.get("name")?,
            title: normalize_role_key(&raw_title).to_string(),
            personality: row.get("personality").unwrap_or_default(),
            avatar_emoji: row.get("avatar_emoji")?,
            avatar_color: row.get("avatar_color")?,
            provider: row.get("provider")?,
            model: row.get("model")?,
            reasoning_effort: row.get("reasoning_effort")?,
            role_prompt: row.get("role_prompt")?,
            default_cwd: row.get("default_cwd")?,
            sandbox_mode: row.get("sandbox_mode")?,
            enabled_skills,
            node_id: row.get("node_id").unwrap_or_default(),
            ephemeral_order_id: row.get("ephemeral_order_id").unwrap_or_default(),
            max_parallel_tasks: row.get("max_parallel_tasks").ok().flatten(),
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    pub(crate) fn decode_message(row: &Row<'_>) -> rusqlite::Result<Message> {
        let att_json: String = row.get("attachments_json")?;
        let mentions_json: String = row.get("mentions_json")?;
        let meta_json: String = row.get("meta_json")?;
        let attachments: Vec<Attachment> = serde_json::from_str(&att_json).unwrap_or_default();
        let mentions: Vec<String> = serde_json::from_str(&mentions_json).unwrap_or_default();
        let meta = serde_json::from_str(&meta_json).unwrap_or_default();
        Ok(Message {
            id: row.get("id")?,
            room_id: row.get("room_id")?,
            sender_type: row.get("sender_type")?,
            sender_id: row.get("sender_id")?,
            sender_name: row.get("sender_name")?,
            content: row.get("content")?,
            attachments,
            mentions,
            meta,
            created_at: row.get("created_at")?,
        })
    }

    pub(crate) fn decode_memory(row: &Row<'_>) -> rusqlite::Result<Memory> {
        let tags_json: String = row.get("tags_json")?;
        let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
        let refs_json: String = row.get("evidence_refs_json").unwrap_or_else(|_| "[]".into());
        let evidence_refs = serde_json::from_str(&refs_json).unwrap_or_default();
        let enabled_i: i64 = row.get("enabled")?;
        Ok(Memory {
            id: row.get("id")?,
            scope: row.get("scope")?,
            agent_id: row.get("agent_id")?,
            space_id: row.get("space_id").unwrap_or_default(),
            root_workspace_id: row.get("root_workspace_id").unwrap_or_default(),
            status: row.get("status").unwrap_or_else(|_| "approved".to_string()),
            source_kind: row
                .get("source_kind")
                .unwrap_or_else(|_| "manual".to_string()),
            evidence_count: row.get("evidence_count").unwrap_or(1),
            evidence_refs,
            title: row.get("title")?,
            content: row.get("content")?,
            source_room_id: row.get("source_room_id")?,
            source_msg_id: row.get("source_msg_id")?,
            tags,
            linked_skill_id: row.get("linked_skill_id").unwrap_or_default(),
            linked_skill_name: row.get("linked_skill_name").unwrap_or_default(),
            enabled: enabled_i != 0,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    pub(crate) fn decode_skill(row: &Row<'_>) -> rusqlite::Result<Skill> {
        let enabled_i: i64 = row.get("enabled")?;
        Ok(Skill {
            id: row.get("id")?,
            name: row.get("name")?,
            description: row.get("description")?,
            instructions: row.get("instructions")?,
            enabled: enabled_i != 0,
            revision: row.get("revision").unwrap_or(1),
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    pub(crate) fn decode_space(row: &Row<'_>) -> rusqlite::Result<Space> {
        let is_default_i: i64 = row.get("is_default")?;
        Ok(Space {
            id: row.get("id")?,
            name: row.get("name")?,
            icon: row.get("icon").unwrap_or_default(),
            color: row
                .get("color")
                .unwrap_or_else(|_| DEFAULT_SPACE_COLOR.to_string()),
            description: row.get("description").unwrap_or_default(),
            is_default: is_default_i != 0,
            sort_order: row.get("sort_order")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }

    pub(crate) fn decode_workspace(row: &Row<'_>) -> rusqlite::Result<Workspace> {
        let is_default_i: i64 = row.get("is_default")?;
        Ok(Workspace {
            id: row.get("id")?,
            space_id: row
                .get("space_id")
                .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string()),
            name: row.get("name")?,
            cwd: row.get("cwd")?,
            description: row.get("description")?,
            parent_id: row.get("parent_id").unwrap_or_default(),
            setup_cmd: row.get("setup_cmd").unwrap_or_default(),
            verify_cmd: row.get("verify_cmd").unwrap_or_default(),
            is_default: is_default_i != 0,
            sort_order: row.get("sort_order")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

#[cfg(test)]
#[path = "wal_pool_tests.rs"]
mod wal_pool_tests;
