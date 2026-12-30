use std::path::Path;
use std::sync::{Arc, Mutex};

use one_team_protocol::{
    CloudTeam, CloudTeamInvite, CloudTeamMember, CloudUser, UserSessionInfo,
};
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

    // ── Phase 2: Teams, Members & Invites ──────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    pub fn create_team_with_default_invite(
        &self,
        team_id: &str,
        name: &str,
        description: &str,
        owner_user_id: &str,
        invite_id: &str,
        invite_code: &str,
        invite_expires_at: f64,
        now: f64,
    ) -> Result<CloudTeam, ServerError> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO teams (id, name, description, owner_user_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![team_id, name, description, owner_user_id, now],
        )?;
        tx.execute(
            "INSERT INTO team_members (team_id, user_id, role, joined_at)
             VALUES (?1, ?2, 'owner', ?3)",
            params![team_id, owner_user_id, now],
        )?;
        tx.execute(
            "INSERT INTO team_invites (
                id, team_id, code, created_by_user_id, max_uses, used_count,
                expires_at, revoked_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, 0, 0, ?5, NULL, ?6)",
            params![invite_id, team_id, invite_code, owner_user_id, invite_expires_at, now],
        )?;
        tx.commit()?;
        drop(conn);
        self.get_team_for_user(team_id, owner_user_id, now)?
            .ok_or_else(|| ServerError::internal("Failed loading newly created team"))
    }

    pub fn list_teams_for_user(
        &self,
        user_id: &str,
        now: f64,
    ) -> Result<Vec<CloudTeam>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT
                t.id,
                t.name,
                t.description,
                t.owner_user_id,
                COALESCE(ou.display_name, ''),
                tm.role,
                (SELECT COUNT(*) FROM team_members m WHERE m.team_id = t.id) AS member_count,
                CASE
                    WHEN tm.role IN ('owner', 'admin') THEN COALESCE((
                        SELECT i.code
                        FROM team_invites i
                        WHERE i.team_id = t.id
                          AND i.revoked_at IS NULL
                          AND i.expires_at > ?2
                          AND (i.max_uses = 0 OR i.used_count < i.max_uses)
                        ORDER BY i.created_at DESC
                        LIMIT 1
                    ), '')
                    ELSE ''
                END AS active_invite_code,
                t.created_at,
                t.updated_at
             FROM teams t
             INNER JOIN team_members tm ON tm.team_id = t.id AND tm.user_id = ?1
             LEFT JOIN users ou ON ou.id = t.owner_user_id
             ORDER BY t.created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![user_id, now], decode_cloud_team)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_team_for_user(
        &self,
        team_id: &str,
        user_id: &str,
        now: f64,
    ) -> Result<Option<CloudTeam>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let team = conn
            .query_row(
                "SELECT
                    t.id,
                    t.name,
                    t.description,
                    t.owner_user_id,
                    COALESCE(ou.display_name, ''),
                    tm.role,
                    (SELECT COUNT(*) FROM team_members m WHERE m.team_id = t.id) AS member_count,
                    CASE
                        WHEN tm.role IN ('owner', 'admin') THEN COALESCE((
                            SELECT i.code
                            FROM team_invites i
                            WHERE i.team_id = t.id
                              AND i.revoked_at IS NULL
                              AND i.expires_at > ?3
                              AND (i.max_uses = 0 OR i.used_count < i.max_uses)
                            ORDER BY i.created_at DESC
                            LIMIT 1
                        ), '')
                        ELSE ''
                    END AS active_invite_code,
                    t.created_at,
                    t.updated_at
                 FROM teams t
                 INNER JOIN team_members tm ON tm.team_id = t.id AND tm.user_id = ?2
                 LEFT JOIN users ou ON ou.id = t.owner_user_id
                 WHERE t.id = ?1",
                params![team_id, user_id, now],
                decode_cloud_team,
            )
            .optional()?;
        Ok(team)
    }

    pub fn get_team_membership_role(
        &self,
        team_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let role = conn
            .query_row(
                "SELECT role FROM team_members WHERE team_id = ?1 AND user_id = ?2",
                params![team_id, user_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(role)
    }

    pub fn team_exists(&self, team_id: &str) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let found: Option<i64> = conn
            .query_row("SELECT 1 FROM teams WHERE id = ?1", params![team_id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(found.is_some())
    }

    pub fn update_team(
        &self,
        team_id: &str,
        name: Option<&str>,
        description: Option<&str>,
        now: f64,
    ) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let existing: Option<(String, String)> = conn
            .query_row(
                "SELECT name, description FROM teams WHERE id = ?1",
                params![team_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((cur_name, cur_desc)) = existing else {
            return Ok(false);
        };
        let next_name = name
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| v.chars().take(64).collect::<String>())
            .unwrap_or(cur_name);
        let next_desc = description
            .map(|v| v.trim().chars().take(240).collect::<String>())
            .unwrap_or(cur_desc);
        let changed = conn.execute(
            "UPDATE teams SET name = ?1, description = ?2, updated_at = ?3 WHERE id = ?4",
            params![next_name, next_desc, now, team_id],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_team(&self, team_id: &str) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute("DELETE FROM teams WHERE id = ?1", params![team_id])?;
        Ok(changed > 0)
    }

    pub fn list_team_invites(
        &self,
        team_id: &str,
        now: f64,
    ) -> Result<Vec<CloudTeamInvite>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, team_id, code, max_uses, used_count, expires_at, created_at
             FROM team_invites
             WHERE team_id = ?1 AND revoked_at IS NULL AND expires_at > ?2
             ORDER BY created_at DESC",
        )?;
        let rows = stmt
            .query_map(params![team_id, now], decode_cloud_invite)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_team_invite(
        &self,
        invite_id: &str,
        team_id: &str,
        code: &str,
        created_by_user_id: &str,
        max_uses: i64,
        expires_at: f64,
        now: f64,
    ) -> Result<CloudTeamInvite, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO team_invites (
                id, team_id, code, created_by_user_id, max_uses, used_count,
                expires_at, revoked_at, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, NULL, ?7)",
            params![
                invite_id,
                team_id,
                code,
                created_by_user_id,
                max_uses,
                expires_at,
                now
            ],
        )?;
        Ok(CloudTeamInvite {
            id: invite_id.to_string(),
            team_id: team_id.to_string(),
            code: code.to_string(),
            max_uses,
            used_count: 0,
            expires_at,
            created_at: now,
        })
    }

    pub fn revoke_team_invite(
        &self,
        team_id: &str,
        invite_id: &str,
        now: f64,
    ) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE team_invites SET revoked_at = ?1
             WHERE id = ?2 AND team_id = ?3 AND revoked_at IS NULL",
            params![now, invite_id, team_id],
        )?;
        Ok(changed > 0)
    }

    pub fn redeem_team_invite(
        &self,
        code_upper: &str,
        user_id: &str,
        now: f64,
    ) -> Result<CloudTeam, ServerError> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;

        #[allow(clippy::type_complexity)]
        let rec: Option<(String, String, i64, i64, f64, Option<f64>)> = tx
            .query_row(
                "SELECT id, team_id, max_uses, used_count, expires_at, revoked_at
                 FROM team_invites WHERE UPPER(code) = ?1",
                params![code_upper],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;

        let Some((invite_id, team_id, max_uses, used_count, expires_at, revoked_at)) = rec else {
            return Err(ServerError::not_found(
                "team.invite_not_found",
                "Invite code not found",
            ));
        };

        if revoked_at.is_some() {
            return Err(ServerError::bad_request(
                "team.invite_revoked",
                "Invite code has been revoked",
            ));
        }
        if expires_at <= now {
            return Err(ServerError::bad_request(
                "team.invite_expired",
                "Invite code has expired",
            ));
        }

        let already_member: Option<String> = tx
            .query_row(
                "SELECT role FROM team_members WHERE team_id = ?1 AND user_id = ?2",
                params![team_id, user_id],
                |r| r.get(0),
            )
            .optional()?;

        if already_member.is_none() {
            if max_uses > 0 && used_count >= max_uses {
                return Err(ServerError::bad_request(
                    "team.invite_exhausted",
                    "Invite code has reached its maximum redemptions",
                ));
            }
            tx.execute(
                "INSERT INTO team_members (team_id, user_id, role, joined_at)
                 VALUES (?1, ?2, 'member', ?3)",
                params![team_id, user_id, now],
            )?;
            tx.execute(
                "UPDATE team_invites SET used_count = used_count + 1 WHERE id = ?1",
                params![invite_id],
            )?;
        }

        tx.commit()?;
        drop(conn);

        self.get_team_for_user(&team_id, user_id, now)?
            .ok_or_else(|| ServerError::not_found("team.not_found", "Team not found"))
    }

    pub fn list_team_members(
        &self,
        team_id: &str,
        viewer_user_id: &str,
    ) -> Result<Vec<CloudTeamMember>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT
                tm.user_id,
                tm.team_id,
                u.email,
                u.display_name,
                u.role_title,
                u.avatar_url,
                tm.role,
                EXISTS(
                    SELECT 1 FROM user_nodes n
                    WHERE n.user_id = tm.user_id AND n.online = 1 AND n.revoked_at IS NULL
                ) AS online,
                tm.joined_at
             FROM team_members tm
             INNER JOIN users u ON u.id = tm.user_id
             WHERE tm.team_id = ?1
             ORDER BY
                CASE tm.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 ELSE 2 END,
                tm.joined_at ASC",
        )?;
        let rows = stmt
            .query_map(params![team_id], |r| decode_cloud_member(r, viewer_user_id))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_all_members_for_user_teams(
        &self,
        viewer_user_id: &str,
    ) -> Result<Vec<CloudTeamMember>, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT
                tm.user_id,
                tm.team_id,
                u.email,
                u.display_name,
                u.role_title,
                u.avatar_url,
                tm.role,
                EXISTS(
                    SELECT 1 FROM user_nodes n
                    WHERE n.user_id = tm.user_id AND n.online = 1 AND n.revoked_at IS NULL
                ) AS online,
                tm.joined_at
             FROM team_members tm
             INNER JOIN team_members mine ON mine.team_id = tm.team_id AND mine.user_id = ?1
             INNER JOIN users u ON u.id = tm.user_id
             ORDER BY
                tm.team_id ASC,
                CASE tm.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 ELSE 2 END,
                tm.joined_at ASC",
        )?;
        let rows = stmt
            .query_map(params![viewer_user_id], |r| {
                decode_cloud_member(r, viewer_user_id)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_team_member_role(
        &self,
        team_id: &str,
        target_user_id: &str,
        new_role: &str,
    ) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "UPDATE team_members SET role = ?1 WHERE team_id = ?2 AND user_id = ?3",
            params![new_role, team_id, target_user_id],
        )?;
        Ok(changed > 0)
    }

    pub fn remove_team_member(
        &self,
        team_id: &str,
        target_user_id: &str,
    ) -> Result<bool, ServerError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn.execute(
            "DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2",
            params![team_id, target_user_id],
        )?;
        Ok(changed > 0)
    }
}

fn decode_cloud_team(row: &Row<'_>) -> rusqlite::Result<CloudTeam> {
    let count: i64 = row.get(6)?;
    Ok(CloudTeam {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        owner_user_id: row.get(3)?,
        owner_name: row.get(4)?,
        my_role: row.get(5)?,
        member_count: count.max(0) as usize,
        active_invite_code: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn decode_cloud_invite(row: &Row<'_>) -> rusqlite::Result<CloudTeamInvite> {
    Ok(CloudTeamInvite {
        id: row.get(0)?,
        team_id: row.get(1)?,
        code: row.get(2)?,
        max_uses: row.get(3)?,
        used_count: row.get(4)?,
        expires_at: row.get(5)?,
        created_at: row.get(6)?,
    })
}

fn decode_cloud_member(row: &Row<'_>, viewer_user_id: &str) -> rusqlite::Result<CloudTeamMember> {
    let user_id: String = row.get(0)?;
    let online_flag: i64 = row.get(7)?;
    Ok(CloudTeamMember {
        is_self: user_id == viewer_user_id,
        user_id,
        team_id: row.get(1)?,
        email: row.get(2)?,
        display_name: row.get(3)?,
        role_title: row.get(4)?,
        avatar_url: row.get(5)?,
        team_role: row.get(6)?,
        online: online_flag != 0,
        shared_agents: Vec::new(),
        joined_at: row.get(8)?,
    })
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

        CREATE TABLE IF NOT EXISTS teams (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            owner_user_id TEXT NOT NULL REFERENCES users(id),
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        );

        CREATE TABLE IF NOT EXISTS team_members (
            team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            role TEXT NOT NULL DEFAULT 'member',
            joined_at REAL NOT NULL,
            PRIMARY KEY (team_id, user_id)
        );
        CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(user_id);

        CREATE TABLE IF NOT EXISTS team_invites (
            id TEXT PRIMARY KEY,
            team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
            code TEXT NOT NULL UNIQUE,
            created_by_user_id TEXT NOT NULL REFERENCES users(id),
            max_uses INTEGER NOT NULL DEFAULT 0,
            used_count INTEGER NOT NULL DEFAULT 0,
            expires_at REAL NOT NULL,
            revoked_at REAL,
            created_at REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_team_invites_team ON team_invites(team_id);
        "#,
    )
}
