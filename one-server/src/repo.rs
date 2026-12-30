use std::path::Path;
use std::sync::{Arc, Mutex};

use one_team_protocol::{CloudUser, UserSessionInfo};
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::error::ServerError;

#[derive(Debug, Clone)]
pub struct OtpRecord {
    pub id: i64,
    pub email: String,
    pub code_hash: String,
    pub attempts: i64,
    pub expires_at: f64,
    pub consumed_at: Option<f64>,
    pub created_at: f64,
}

#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: String,
    pub user_id: String,
    pub device_name: String,
    pub device_os: String,
    pub refresh_token_hash: String,
    pub expires_at: f64,
    pub revoked_at: Option<f64>,
    pub last_seen_at: f64,
    pub created_at: f64,
}

/// SQLite-backed persistence repository for `one-server`.
/// Encapsulated behind crisp domain methods so migrating to PostgreSQL in cloud deployments
/// touches only this storage adapter.
#[derive(Clone)]
pub struct ServerStore {
    conn: Arc<Mutex<Connection>>,
}

impl ServerStore {
    pub fn open(path: &Path) -> Result<Self, ServerError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn find_user_by_email(&self, email: &str) -> Result<Option<CloudUser>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let user = conn
            .query_row(
                "SELECT id, email, display_name, role_title, avatar_url, created_at, updated_at
                 FROM users WHERE email = ?1",
                params![email],
                decode_user,
            )
            .optional()?;
        Ok(user)
    }

    pub fn find_user_by_id(&self, user_id: &str) -> Result<Option<CloudUser>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let user = conn
            .query_row(
                "SELECT id, email, display_name, role_title, avatar_url, created_at, updated_at
                 FROM users WHERE id = ?1",
                params![user_id],
                decode_user,
            )
            .optional()?;
        Ok(user)
    }

    pub fn create_user(
        &self,
        id: &str,
        email: &str,
        display_name: &str,
        now: f64,
    ) -> Result<CloudUser, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO users (id, email, display_name, role_title, avatar_url, created_at, updated_at)
             VALUES (?1, ?2, ?3, '', '', ?4, ?4)",
            params![id, email, display_name, now],
        )?;
        Ok(CloudUser {
            id: id.to_string(),
            email: email.to_string(),
            display_name: display_name.to_string(),
            role_title: String::new(),
            avatar_url: String::new(),
            created_at: now,
            updated_at: now,
        })
    }

    pub fn update_user_profile(
        &self,
        user_id: &str,
        display_name: Option<&str>,
        role_title: Option<&str>,
        avatar_url: Option<&str>,
        now: f64,
    ) -> Result<Option<CloudUser>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let existing = conn
            .query_row(
                "SELECT id, email, display_name, role_title, avatar_url, created_at, updated_at
                 FROM users WHERE id = ?1",
                params![user_id],
                decode_user,
            )
            .optional()?;
        let Some(mut user) = existing else {
            return Ok(None);
        };
        if let Some(dn) = display_name {
            let clean = dn.trim();
            if !clean.is_empty() {
                user.display_name = clean.chars().take(64).collect();
            }
        }
        if let Some(rt) = role_title {
            user.role_title = rt.trim().chars().take(64).collect();
        }
        if let Some(av) = avatar_url {
            user.avatar_url = av.trim().chars().take(512).collect();
        }
        user.updated_at = now;
        conn.execute(
            "UPDATE users SET display_name = ?1, role_title = ?2, avatar_url = ?3, updated_at = ?4
             WHERE id = ?5",
            params![
                user.display_name,
                user.role_title,
                user.avatar_url,
                user.updated_at,
                user.id
            ],
        )?;
        Ok(Some(user))
    }

    pub fn latest_otp_created_at(&self, email: &str) -> Result<Option<f64>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let ts = conn
            .query_row(
                "SELECT created_at FROM email_otps WHERE email = ?1 ORDER BY id DESC LIMIT 1",
                params![email],
                |r| r.get::<_, f64>(0),
            )
            .optional()?;
        Ok(ts)
    }

    pub fn insert_otp(
        &self,
        email: &str,
        code_hash: &str,
        expires_at: f64,
        now: f64,
    ) -> Result<i64, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        // Invalidate any older unconsumed OTPs for this email so only the newest code works.
        conn.execute(
            "UPDATE email_otps SET consumed_at = ?1 WHERE email = ?2 AND consumed_at IS NULL",
            params![now, email],
        )?;
        conn.execute(
            "INSERT INTO email_otps (email, code_hash, attempts, expires_at, consumed_at, created_at)
             VALUES (?1, ?2, 0, ?3, NULL, ?4)",
            params![email, code_hash, expires_at, now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn find_latest_unconsumed_otp(&self, email: &str) -> Result<Option<OtpRecord>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rec = conn
            .query_row(
                "SELECT id, email, code_hash, attempts, expires_at, consumed_at, created_at
                 FROM email_otps
                 WHERE email = ?1 AND consumed_at IS NULL
                 ORDER BY id DESC LIMIT 1",
                params![email],
                |r| {
                    Ok(OtpRecord {
                        id: r.get(0)?,
                        email: r.get(1)?,
                        code_hash: r.get(2)?,
                        attempts: r.get(3)?,
                        expires_at: r.get(4)?,
                        consumed_at: r.get(5)?,
                        created_at: r.get(6)?,
                    })
                },
            )
            .optional()?;
        Ok(rec)
    }

    pub fn increment_otp_attempts(&self, otp_id: i64) -> Result<i64, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE email_otps SET attempts = attempts + 1 WHERE id = ?1",
            params![otp_id],
        )?;
        let attempts: i64 = conn.query_row(
            "SELECT attempts FROM email_otps WHERE id = ?1",
            params![otp_id],
            |r| r.get(0),
        )?;
        Ok(attempts)
    }

    pub fn consume_otp(&self, otp_id: i64, now: f64) -> Result<(), ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE email_otps SET consumed_at = ?1 WHERE id = ?2",
            params![now, otp_id],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_session(
        &self,
        session_id: &str,
        user_id: &str,
        device_name: &str,
        device_os: &str,
        refresh_token_hash: &str,
        expires_at: f64,
        now: f64,
    ) -> Result<(), ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO user_sessions (
                id, user_id, device_name, device_os, refresh_token_hash,
                expires_at, revoked_at, last_seen_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?7)",
            params![
                session_id,
                user_id,
                device_name,
                device_os,
                refresh_token_hash,
                expires_at,
                now
            ],
        )?;
        Ok(())
    }

    pub fn find_session_by_id(&self, session_id: &str) -> Result<Option<SessionRecord>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rec = conn
            .query_row(
                "SELECT id, user_id, device_name, device_os, refresh_token_hash,
                        expires_at, revoked_at, last_seen_at, created_at
                 FROM user_sessions WHERE id = ?1",
                params![session_id],
                decode_session,
            )
            .optional()?;
        Ok(rec)
    }

    pub fn find_session_by_refresh_hash(
        &self,
        refresh_hash: &str,
    ) -> Result<Option<SessionRecord>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rec = conn
            .query_row(
                "SELECT id, user_id, device_name, device_os, refresh_token_hash,
                        expires_at, revoked_at, last_seen_at, created_at
                 FROM user_sessions WHERE refresh_token_hash = ?1",
                params![refresh_hash],
                decode_session,
            )
            .optional()?;
        Ok(rec)
    }

    pub fn rotate_session_refresh(
        &self,
        session_id: &str,
        new_refresh_hash: &str,
        new_expires_at: f64,
        now: f64,
    ) -> Result<(), ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE user_sessions
             SET refresh_token_hash = ?1, expires_at = ?2, last_seen_at = ?3
             WHERE id = ?4 AND revoked_at IS NULL",
            params![new_refresh_hash, new_expires_at, now, session_id],
        )?;
        Ok(())
    }

    pub fn touch_session(&self, session_id: &str, now: f64) -> Result<(), ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE user_sessions SET last_seen_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )?;
        Ok(())
    }

    pub fn revoke_session(&self, session_id: &str, now: f64) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE user_sessions SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
            params![now, session_id],
        )?;
        Ok(changed > 0)
    }

    pub fn revoke_user_session(
        &self,
        user_id: &str,
        session_id: &str,
        now: f64,
    ) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE user_sessions SET revoked_at = ?1
             WHERE id = ?2 AND user_id = ?3 AND revoked_at IS NULL",
            params![now, session_id, user_id],
        )?;
        Ok(changed > 0)
    }

    pub fn list_active_sessions(
        &self,
        user_id: &str,
        current_session_id: &str,
        now: f64,
    ) -> Result<Vec<UserSessionInfo>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, device_name, device_os, created_at, last_seen_at, expires_at
             FROM user_sessions
             WHERE user_id = ?1 AND revoked_at IS NULL AND expires_at > ?2
             ORDER BY last_seen_at DESC",
        )?;
        let rows = stmt
            .query_map(params![user_id, now], |r| {
                let id: String = r.get(0)?;
                Ok(UserSessionInfo {
                    is_current: id == current_session_id,
                    id,
                    device_name: r.get(1)?,
                    device_os: r.get(2)?,
                    created_at: r.get(3)?,
                    last_seen_at: r.get(4)?,
                    expires_at: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn decode_user(row: &Row<'_>) -> rusqlite::Result<CloudUser> {
    Ok(CloudUser {
        id: row.get(0)?,
        email: row.get(1)?,
        display_name: row.get(2)?,
        role_title: row.get(3)?,
        avatar_url: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn decode_session(row: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        id: row.get(0)?,
        user_id: row.get(1)?,
        device_name: row.get(2)?,
        device_os: row.get(3)?,
        refresh_token_hash: row.get(4)?,
        expires_at: row.get(5)?,
        revoked_at: row.get(6)?,
        last_seen_at: row.get(7)?,
        created_at: row.get(8)?,
    })
}

fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS users (
            id TEXT PRIMARY KEY,
            email TEXT NOT NULL UNIQUE,
            display_name TEXT NOT NULL,
            role_title TEXT NOT NULL DEFAULT '',
            avatar_url TEXT NOT NULL DEFAULT '',
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        );

        CREATE TABLE IF NOT EXISTS email_otps (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            email TEXT NOT NULL,
            code_hash TEXT NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0,
            expires_at REAL NOT NULL,
            consumed_at REAL,
            created_at REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_email_otps_email ON email_otps(email, id DESC);

        CREATE TABLE IF NOT EXISTS user_sessions (
            id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            device_name TEXT NOT NULL DEFAULT '',
            device_os TEXT NOT NULL DEFAULT '',
            refresh_token_hash TEXT NOT NULL UNIQUE,
            expires_at REAL NOT NULL,
            revoked_at REAL,
            last_seen_at REAL NOT NULL,
            created_at REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_user_sessions_user ON user_sessions(user_id);

        CREATE TABLE IF NOT EXISTS user_nodes (
            node_id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            node_name TEXT NOT NULL DEFAULT '',
            os TEXT NOT NULL DEFAULT '',
            arch TEXT NOT NULL DEFAULT '',
            providers_json TEXT NOT NULL DEFAULT '[]',
            token_hash TEXT NOT NULL UNIQUE,
            online INTEGER NOT NULL DEFAULT 0,
            last_seen_at REAL NOT NULL,
            revoked_at REAL,
            created_at REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_user_nodes_user ON user_nodes(user_id);
        "#,
    )
}
