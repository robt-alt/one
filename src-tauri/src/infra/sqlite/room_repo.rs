use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};

use crate::domain::agent::{normalize_role_key, Agent};
use crate::domain::orchestration::context_delta::ContextFingerprints;
use crate::domain::room::{
    normalize_chat_mode, HuddleContextScope, Room, RoomMember, RoomSession, UpdateRoomInput,
};
use crate::domain::space::DEFAULT_SPACE_ID;
use crate::domain::usage::SessionUsage;
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::text::take_chars;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct RoomRepo {
    db: Database,
}

#[derive(Debug, Clone, Default)]
pub struct NewRoomRecord {
    pub name: String,
    pub kind: String,
    pub chat_mode: String,
    pub cwd: String,
    pub space_id: String,
    pub workspace_id: String,
    pub member_ids: Vec<String>,
    pub auto_relay: bool,
    pub max_hops: i32,
    pub pinned: bool,
    pub blackboard: String,
    pub user_nickname: String,
    pub avatar_emoji: String,
    pub avatar_color: String,
    pub avatar_url: String,
    pub admin_enabled: bool,
    pub admin_agent_id: String,
    pub admin_provider: String,
    pub admin_model: String,
    pub admin_effort: String,
    pub source_kind: String,
    pub source_session_id: String,
    pub parent_room_id: String,
    pub parent_msg_id: Option<i64>,
    pub huddle_role_key: String,
    pub huddle_lead_agent_id: String,
    pub huddle_status: String,
    pub huddle_context_scope: HuddleContextScope,
    pub role_leads: HashMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub struct SessionPatch {
    pub provider_session_id: Option<String>,
    pub fork_from_session_id: Option<String>,
    pub increment_turn: bool,
    pub reset_turns: bool,
    pub status: Option<String>,
    pub last_error: Option<String>,
    pub last_seen_msg_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct IdleJournalCandidate {
    pub room_id: String,
    pub agent_id: String,
    pub provider: String,
    pub last_activity_at: f64,
    pub last_reported_msg_id: i64,
}

impl RoomRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    fn enrich_room(conn: &Connection, row: &Row<'_>) -> rusqlite::Result<Room> {
        let room_id: String = row.get("id")?;

        let mut mem_stmt = conn.prepare(
            r#"
            SELECT
                a.*,
                COALESCE(rm.nickname, '') AS room_nickname,
                COALESCE(rm.is_role_lead, 0) AS is_role_lead,
                rm.last_seen_msg_id,
                COALESCE(rs.provider_session_id, '') AS provider_session_id,
                COALESCE(rs.fork_from_session_id, '') AS fork_from_session_id,
                COALESCE(rs.turn_count, 0) AS turn_count,
                COALESCE(rs.status, 'idle') AS session_status,
                COALESCE(rs.last_error, '') AS last_error,
                COALESCE(rs.session_usage_json, '{}') AS session_usage_json
            FROM room_members rm
            JOIN agents a ON a.id = rm.agent_id
            LEFT JOIN room_sessions rs ON rs.room_id = rm.room_id AND rs.agent_id = rm.agent_id
            WHERE rm.room_id = ?1
            ORDER BY rm.joined_at ASC, rm.agent_id ASC
            "#,
        )?;
        let members = mem_stmt
            .query_map(params![room_id], |mr| {
                let agent = Database::decode_agent(mr)?;
                let room_nick: String = mr.get("room_nickname")?;
                let is_role_lead_i: i64 = mr.get("is_role_lead").unwrap_or(0);
                let trimmed_nick = room_nick.trim().to_string();
                let display_name = if trimmed_nick.is_empty() {
                    agent.name.clone()
                } else {
                    trimmed_nick.clone()
                };
                Ok(RoomMember {
                    agent,
                    room_nickname: trimmed_nick,
                    display_name,
                    is_role_lead: is_role_lead_i != 0,
                    last_seen_msg_id: mr.get("last_seen_msg_id")?,
                    session: RoomSession {
                        provider_session_id: mr.get("provider_session_id")?,
                        fork_from_session_id: mr.get("fork_from_session_id")?,
                        turn_count: mr.get("turn_count")?,
                        status: mr.get("session_status")?,
                        last_error: mr.get("last_error")?,
                        session_usage: mr
                            .get::<_, String>("session_usage_json")
                            .ok()
                            .and_then(|raw| SessionUsage::from_json_lossy(&raw)),
                    },
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let last_message = conn
            .query_row(
                r#"
                SELECT * FROM messages
                WHERE room_id = ?1
                  AND NOT (sender_type = 'system' AND COALESCE(json_extract(meta_json, '$.is_admin_routing'), 0) = 1)
                ORDER BY id DESC
                LIMIT 1
                "#,
                params![room_id],
                Database::decode_message,
            )
            .optional()?;

        let message_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE room_id = ?1",
            params![room_id],
            |r| r.get(0),
        )?;

        let last_read_msg_id: i64 = row.get("last_read_msg_id").unwrap_or(0);
        let dissolved_at: Option<f64> = row.get("dissolved_at").ok().flatten();
        let unread_count: i64 = if dissolved_at.is_some() {
            0
        } else {
            conn.query_row(
                "SELECT COUNT(*) FROM messages WHERE room_id = ?1 AND id > ?2 AND sender_type = 'agent'",
                params![room_id, last_read_msg_id],
                |r| r.get(0),
            )?
        };

        let admin_agent_id: String = row.get("admin_agent_id").unwrap_or_default();
        let mut admin_agent: Option<Agent> = members
            .iter()
            .find(|m| m.agent.id == admin_agent_id)
            .map(|m| m.agent.clone());
        if admin_agent.is_none() && !admin_agent_id.is_empty() {
            admin_agent = conn
                .query_row(
                    "SELECT * FROM agents WHERE id = ?1",
                    params![admin_agent_id],
                    Database::decode_agent,
                )
                .optional()?;
        }

        let auto_relay_i: i64 = row.get("auto_relay")?;
        let admin_enabled_i: i64 = row.get("admin_enabled").unwrap_or(0);
        let pinned_i: i64 = row.get("pinned")?;
        let paused_i: i64 = row.get("paused")?;
        let admin_provider_raw: String = row.get("admin_provider").unwrap_or_default();
        let chat_mode_raw: String = row.get("chat_mode").unwrap_or_default();

        Ok(Room {
            id: room_id,
            name: row.get("name")?,
            kind: row.get("kind")?,
            chat_mode: normalize_chat_mode(&chat_mode_raw).to_string(),
            cwd: row.get("cwd")?,
            auto_relay: auto_relay_i != 0,
            max_hops: row.get("max_hops")?,
            blackboard: row.get("blackboard")?,
            active_goal: row.get("active_goal").unwrap_or_default(),
            active_goal_since_msg_id: row.get("active_goal_since_msg_id").unwrap_or(0),
            user_nickname: row.get("user_nickname").unwrap_or_default(),
            avatar_emoji: row.get("avatar_emoji").unwrap_or_default(),
            avatar_color: row.get("avatar_color").unwrap_or_default(),
            avatar_url: row.get("avatar_url").unwrap_or_default(),
            admin_enabled: admin_enabled_i != 0,
            admin_agent_id,
            admin_agent,
            admin_provider: if admin_provider_raw.is_empty() {
                "agy".to_string()
            } else {
                admin_provider_raw
            },
            admin_model: row.get("admin_model").unwrap_or_default(),
            admin_effort: row.get("admin_effort").unwrap_or_default(),
            source_kind: row.get("source_kind").unwrap_or_default(),
            source_session_id: row.get("source_session_id").unwrap_or_default(),
            space_id: row
                .get("space_id")
                .unwrap_or_else(|_| DEFAULT_SPACE_ID.to_string()),
            workspace_id: row.get("workspace_id").unwrap_or_default(),
            pinned: pinned_i != 0,
            paused: paused_i != 0,
            last_read_msg_id,
            unread_count,
            dissolved_at,
            parent_room_id: row.get("parent_room_id").unwrap_or_default(),
            parent_msg_id: row.get("parent_msg_id").ok().flatten(),
            huddle_role_key: row.get("huddle_role_key").unwrap_or_default(),
            huddle_lead_agent_id: row.get("huddle_lead_agent_id").unwrap_or_default(),
            huddle_status: row.get("huddle_status").unwrap_or_default(),
            huddle_context_scope: row
                .get::<_, String>("huddle_context_scope_json")
                .ok()
                .and_then(|raw| serde_json::from_str::<HuddleContextScope>(&raw).ok())
                .unwrap_or_default(),
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
            members,
            message_count,
            last_message,
        })
    }

    pub fn list(&self) -> AppResult<Vec<Room>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare("SELECT * FROM rooms ORDER BY pinned DESC, updated_at DESC")?;
        let rooms = stmt
            .query_map([], |row| Self::enrich_room(&conn, row))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rooms)
    }

    pub fn list_in_space(&self, space_id: &str) -> AppResult<Vec<Room>> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM rooms WHERE space_id = ?1 ORDER BY pinned DESC, updated_at DESC",
        )?;
        let rooms = stmt
            .query_map(params![sid], |row| Self::enrich_room(&conn, row))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rooms)
    }

    pub fn list_active_space(&self) -> AppResult<Vec<Room>> {
        let active_space = self.db.active_space_id();
        self.list_in_space(&active_space)
    }

    pub fn get(&self, room_id: &str) -> AppResult<Option<Room>> {
        let conn = self.db.lock();
        let room = conn
            .query_row(
                "SELECT * FROM rooms WHERE id = ?1",
                params![room_id],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?;
        Ok(room)
    }

    pub fn find_self_memo(&self) -> AppResult<Option<Room>> {
        let active_space = self.db.active_space_id();
        self.find_self_memo_in_space(&active_space)
    }

    pub fn find_self_memo_in_space(&self, space_id: &str) -> AppResult<Option<Room>> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let conn = self.db.lock();
        let room = conn
            .query_row(
                "SELECT * FROM rooms WHERE kind = 'self' AND space_id = ?1 ORDER BY created_at ASC LIMIT 1",
                params![sid],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?;
        Ok(room)
    }

    pub fn total_unread(&self) -> AppResult<i64> {
        let conn = self.db.lock();
        let total: i64 = conn.query_row(
            r#"
            SELECT COUNT(*)
            FROM messages m
            JOIN rooms r ON r.id = m.room_id
            WHERE r.dissolved_at IS NULL AND m.sender_type = 'agent' AND m.id > r.last_read_msg_id
            "#,
            [],
            |r| r.get(0),
        )?;
        Ok(total)
    }

    pub fn total_unread_in_space(&self, space_id: &str) -> AppResult<i64> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let conn = self.db.lock();
        let total: i64 = conn.query_row(
            r#"
            SELECT COUNT(*)
            FROM messages m
            JOIN rooms r ON r.id = m.room_id
            WHERE r.space_id = ?1 AND r.dissolved_at IS NULL AND m.sender_type = 'agent' AND m.id > r.last_read_msg_id
            "#,
            params![sid],
            |r| r.get(0),
        )?;
        Ok(total)
    }

    fn resolve_room_space_id(&self, explicit_space_id: &str, workspace_id: &str) -> String {
        let wid = workspace_id.trim();
        if !wid.is_empty() {
            let conn = self.db.lock();
            if let Ok(Some(ws_space)) = conn
                .query_row(
                    "SELECT space_id FROM workspaces WHERE id = ?1",
                    params![wid],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                let clean = ws_space.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
        let explicit = explicit_space_id.trim();
        if !explicit.is_empty() {
            return explicit.to_string();
        }
        self.db.active_space_id()
    }

    pub fn create(&self, input: &NewRoomRecord) -> AppResult<Room> {
        let ts = now_epoch();
        let room_id = uid("rm");
        let resolved_space_id = self.resolve_room_space_id(&input.space_id, &input.workspace_id);
        {
            let conn = self.db.lock();
            let scope_json = serde_json::to_string(&input.huddle_context_scope)
                .unwrap_or_else(|_| "{}".to_string());
            conn.execute(
                r#"
                INSERT INTO rooms (
                    id, name, kind, chat_mode, cwd, auto_relay, max_hops, blackboard, user_nickname,
                    avatar_emoji, avatar_color, avatar_url,
                    admin_enabled, admin_agent_id, admin_provider, admin_model, admin_effort,
                    source_kind, source_session_id, space_id, workspace_id,
                    parent_room_id, parent_msg_id, huddle_role_key, huddle_lead_agent_id, huddle_status,
                    huddle_context_scope_json,
                    pinned, paused, last_read_msg_id, created_at, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                    ?10, ?11, ?12,
                    ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21,
                    ?22, ?23, ?24, ?25, ?26,
                    ?27,
                    ?28, 0, 0, ?29, ?30
                )
                "#,
                params![
                    room_id,
                    input.name.trim(),
                    input.kind,
                    normalize_chat_mode(&input.chat_mode),
                    input.cwd.trim(),
                    if input.auto_relay { 1 } else { 0 },
                    input.max_hops.clamp(0, 50),
                    input.blackboard,
                    input.user_nickname.trim(),
                    input.avatar_emoji.trim(),
                    input.avatar_color.trim(),
                    input.avatar_url.trim(),
                    if input.admin_enabled { 1 } else { 0 },
                    input.admin_agent_id.trim(),
                    if input.admin_provider.trim().is_empty() {
                        "agy"
                    } else {
                        input.admin_provider.trim()
                    },
                    input.admin_model.trim(),
                    input.admin_effort.trim(),
                    input.source_kind.trim(),
                    input.source_session_id.trim(),
                    resolved_space_id,
                    input.workspace_id.trim(),
                    input.parent_room_id.trim(),
                    input.parent_msg_id,
                    input.huddle_role_key.trim(),
                    input.huddle_lead_agent_id.trim(),
                    input.huddle_status.trim(),
                    scope_json,
                    if input.pinned { 1 } else { 0 },
                    ts,
                    ts
                ],
            )?;

            let mut dedup = HashSet::new();
            let mut order_offset = 0.0_f64;
            for aid in &input.member_ids {
                if !dedup.insert(aid.as_str()) {
                    continue;
                }
                let joined_ts = ts + order_offset;
                order_offset += 0.000_001;
                conn.execute(
                    "INSERT OR IGNORE INTO room_members (room_id, agent_id, nickname, is_role_lead, last_seen_msg_id, joined_at) VALUES (?1, ?2, '', 0, 0, ?3)",
                    params![room_id, aid, joined_ts],
                )?;
                conn.execute(
                    r#"
                    INSERT OR IGNORE INTO room_sessions (
                        room_id, agent_id, provider_session_id, fork_from_session_id,
                        turn_count, status, last_error, updated_at
                    ) VALUES (?1, ?2, '', '', 0, 'idle', '', ?3)
                    "#,
                    params![room_id, aid, ts],
                )?;
            }

            // Initialize Role Lead flags for main groups (honoring caller-provided `role_leads` first,
            // defaulting to the first non-admin member per normalized role).
            if input.kind == "group" && input.parent_room_id.trim().is_empty() {
                Self::normalize_role_leads_conn(&conn, &room_id, &input.role_leads)?;
            } else if !input.huddle_lead_agent_id.trim().is_empty() {
                let _ = conn.execute(
                    "UPDATE room_members SET is_role_lead = CASE WHEN agent_id = ?1 THEN 1 ELSE 0 END WHERE room_id = ?2",
                    params![input.huddle_lead_agent_id.trim(), room_id],
                );
            }
        }
        Ok(self.get(&room_id)?.expect("room just inserted"))
    }

    pub(crate) fn normalize_role_leads_conn(
        conn: &Connection,
        room_id: &str,
        preferred: &HashMap<String, String>,
    ) -> AppResult<()> {
        let meta_row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT kind, admin_agent_id, COALESCE(parent_room_id, '') FROM rooms WHERE id = ?1",
                params![room_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((kind, admin_id, parent_room_id)) = meta_row else {
            return Ok(());
        };
        if kind != "group" || !parent_room_id.trim().is_empty() {
            return Ok(());
        }
        let mut stmt = conn.prepare(
            r#"
            SELECT rm.agent_id, a.title, COALESCE(rm.is_role_lead, 0)
            FROM room_members rm
            JOIN agents a ON a.id = rm.agent_id
            WHERE rm.room_id = ?1
            ORDER BY rm.joined_at ASC, rm.agent_id ASC
            "#,
        )?;
        let rows: Vec<(String, String, i64)> = stmt
            .query_map(params![room_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;

        let mut preferred_by_role: HashMap<&'static str, &str> = HashMap::new();
        for (rk_raw, aid) in preferred {
            if !aid.trim().is_empty() {
                preferred_by_role.insert(normalize_role_key(rk_raw), aid.trim());
            }
        }

        let mut by_role: HashMap<&'static str, Vec<(String, bool)>> = HashMap::new();
        for (aid, title, lead_i) in rows {
            if !admin_id.is_empty() && aid == admin_id {
                if lead_i != 0 {
                    conn.execute(
                        "UPDATE room_members SET is_role_lead = 0 WHERE room_id = ?1 AND agent_id = ?2",
                        params![room_id, aid],
                    )?;
                }
                continue;
            }
            let rk = normalize_role_key(&title);
            by_role.entry(rk).or_default().push((aid, lead_i != 0));
        }

        for (rk, members) in by_role {
            let preferred_match = preferred_by_role
                .get(rk)
                .and_then(|wanted| members.iter().find(|(aid, _)| aid == *wanted))
                .map(|(aid, _)| aid.clone());
            let winner = preferred_match
                .or_else(|| members.iter().find(|(_, is_l)| *is_l).map(|(aid, _)| aid.clone()))
                .or_else(|| members.first().map(|(aid, _)| aid.clone()));
            if let Some(winner_id) = winner {
                for (aid, is_l) in &members {
                    let want = *aid == winner_id;
                    if *is_l != want {
                        conn.execute(
                            "UPDATE room_members SET is_role_lead = ?1 WHERE room_id = ?2 AND agent_id = ?3",
                            params![if want { 1 } else { 0 }, room_id, aid],
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Enforce the main-group Role Lead invariant: every normalized role with >=1 non-admin member
    /// has exactly one `is_role_lead = true`, and the room admin never holds `is_role_lead`.
    pub fn ensure_role_leads(&self, room_id: &str) -> AppResult<()> {
        let conn = self.db.lock();
        Self::normalize_role_leads_conn(&conn, room_id, &HashMap::new())
    }

    /// Return IDs of all top-level main groups containing `agent_id`.
    pub fn list_main_group_ids_for_agent(&self, agent_id: &str) -> AppResult<Vec<String>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT r.id
            FROM rooms r
            JOIN room_members rm ON rm.room_id = r.id
            WHERE rm.agent_id = ?1
              AND r.kind = 'group'
              AND COALESCE(r.parent_room_id, '') = ''
            "#,
        )?;
        let room_ids: Vec<String> = stmt
            .query_map(params![agent_id], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(room_ids)
    }

    /// Re-enforce the Role Lead invariant across every main group that contains `agent_id`
    /// (e.g. after editing an agent's role category in Contacts).
    pub fn ensure_role_leads_for_agent(&self, agent_id: &str) -> AppResult<()> {
        let room_ids = self.list_main_group_ids_for_agent(agent_id)?;
        let conn = self.db.lock();
        let empty = HashMap::new();
        for rid in room_ids {
            Self::normalize_role_leads_conn(&conn, &rid, &empty)?;
        }
        Ok(())
    }

    /// Designate `agent_id` as the sole Role Lead for its normalized role inside `room_id`.
    pub fn set_role_lead(&self, room_id: &str, agent_id: &str) -> AppResult<Option<Room>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            let member_title: Option<String> = conn
                .query_row(
                    r#"
                    SELECT a.title
                    FROM room_members rm
                    JOIN agents a ON a.id = rm.agent_id
                    WHERE rm.room_id = ?1 AND rm.agent_id = ?2
                    "#,
                    params![room_id, agent_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(title) = member_title else {
                return Ok(None);
            };
            let target_role = normalize_role_key(&title);
            let mut pref = HashMap::new();
            pref.insert(target_role.to_string(), agent_id.to_string());
            Self::normalize_role_leads_conn(&conn, room_id, &pref)?;
            conn.execute(
                "UPDATE rooms SET updated_at = ?1 WHERE id = ?2",
                params![ts, room_id],
            )?;
        }
        self.get(room_id)
    }

    pub fn update_huddle_state(
        &self,
        room_id: &str,
        status: &str,
        parent_msg_id: Option<i64>,
    ) -> AppResult<Option<Room>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            if let Some(pmid) = parent_msg_id {
                conn.execute(
                    "UPDATE rooms SET huddle_status = ?1, parent_msg_id = ?2, updated_at = ?3 WHERE id = ?4",
                    params![status.trim(), pmid, ts, room_id],
                )?;
            } else {
                conn.execute(
                    "UPDATE rooms SET huddle_status = ?1, updated_at = ?2 WHERE id = ?3",
                    params![status.trim(), ts, room_id],
                )?;
            }
        }
        self.get(room_id)
    }

    pub fn list_child_huddles(&self, parent_room_id: &str) -> AppResult<Vec<Room>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM rooms WHERE parent_room_id = ?1 ORDER BY created_at DESC",
        )?;
        let rows = stmt
            .query_map(params![parent_room_id], |row| Self::enrich_room(&conn, row))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn find_active_huddle_for_role(
        &self,
        parent_room_id: &str,
        role_key: &str,
    ) -> AppResult<Option<Room>> {
        let rk = normalize_role_key(role_key);
        let conn = self.db.lock();
        let room = conn
            .query_row(
                r#"
                SELECT * FROM rooms
                WHERE parent_room_id = ?1
                  AND huddle_role_key = ?2
                  AND dissolved_at IS NULL
                  AND huddle_status IN ('active', 'awaiting_human')
                ORDER BY created_at DESC
                LIMIT 1
                "#,
                params![parent_room_id, rk],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?;
        Ok(room)
    }

    /// Return the most recent child Role Huddle for `(parent_room_id, role_key)` regardless of
    /// status (`active`, `awaiting_human`, `concluded`, `terminated`) so the Role Lead always
    /// receives accurate live lifecycle context in the main group (especially on resumed sessions).
    pub fn find_latest_huddle_for_role(
        &self,
        parent_room_id: &str,
        role_key: &str,
    ) -> AppResult<Option<Room>> {
        let rk = normalize_role_key(role_key);
        let conn = self.db.lock();
        let room = conn
            .query_row(
                r#"
                SELECT * FROM rooms
                WHERE parent_room_id = ?1
                  AND huddle_role_key = ?2
                ORDER BY created_at DESC
                LIMIT 1
                "#,
                params![parent_room_id, rk],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?;
        Ok(room)
    }

    /// Return the currently live (`active` or `awaiting_human`) child huddle chaired by
    /// `lead_agent_id` under `parent_room_id`, covering both same-role and cross-role huddles.
    pub fn find_active_huddle_for_lead(
        &self,
        parent_room_id: &str,
        lead_agent_id: &str,
    ) -> AppResult<Option<Room>> {
        let lead = lead_agent_id.trim();
        if lead.is_empty() {
            return Ok(None);
        }
        let conn = self.db.lock();
        let room = conn
            .query_row(
                r#"
                SELECT * FROM rooms
                WHERE parent_room_id = ?1
                  AND huddle_lead_agent_id = ?2
                  AND dissolved_at IS NULL
                  AND huddle_status IN ('active', 'awaiting_human')
                ORDER BY created_at DESC
                LIMIT 1
                "#,
                params![parent_room_id, lead],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?;
        Ok(room)
    }

    /// Return the most recent child huddle chaired by `lead_agent_id` under `parent_room_id`
    /// regardless of lifecycle status, so the Role Lead always has accurate status context.
    pub fn find_latest_huddle_for_lead(
        &self,
        parent_room_id: &str,
        lead_agent_id: &str,
    ) -> AppResult<Option<Room>> {
        let lead = lead_agent_id.trim();
        if lead.is_empty() {
            return Ok(None);
        }
        let conn = self.db.lock();
        let room = conn
            .query_row(
                r#"
                SELECT * FROM rooms
                WHERE parent_room_id = ?1
                  AND huddle_lead_agent_id = ?2
                ORDER BY created_at DESC
                LIMIT 1
                "#,
                params![parent_room_id, lead],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?;
        Ok(room)
    }

    pub fn update(&self, room_id: &str, patch: &UpdateRoomInput) -> AppResult<Option<Room>> {
        let Some(existing) = self.get(room_id)? else {
            return Ok(None);
        };
        let name = patch
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.name);
        let cwd = patch.cwd.as_deref().map(str::trim).unwrap_or(&existing.cwd);
        let workspace_id = patch
            .workspace_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.workspace_id);
        let auto_relay = patch.auto_relay.unwrap_or(existing.auto_relay);
        let max_hops = patch.max_hops.unwrap_or(existing.max_hops).clamp(0, 50);
        let blackboard = patch.blackboard.as_deref().unwrap_or(&existing.blackboard);
        let active_goal = patch
            .active_goal
            .as_deref()
            .map(|s| take_chars(s.trim(), 60))
            .unwrap_or_else(|| existing.active_goal.clone());
        let active_goal_since_msg_id = if active_goal.is_empty() {
            0
        } else {
            existing.active_goal_since_msg_id
        };
        let user_nickname = patch
            .user_nickname
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.user_nickname);
        let avatar_emoji = patch
            .avatar_emoji
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.avatar_emoji);
        let avatar_color = patch
            .avatar_color
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.avatar_color);
        let avatar_url = patch
            .avatar_url
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.avatar_url);
        let admin_enabled = patch.admin_enabled.unwrap_or(existing.admin_enabled);
        let admin_agent_id = patch
            .admin_agent_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.admin_agent_id);
        let admin_provider = patch
            .admin_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.admin_provider);
        let admin_model = patch
            .admin_model
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.admin_model);
        let admin_effort = patch
            .admin_effort
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.admin_effort);
        let pinned = patch.pinned.unwrap_or(existing.pinned);
        let paused = patch.paused.unwrap_or(existing.paused);
        let chat_mode = patch
            .chat_mode
            .as_deref()
            .map(normalize_chat_mode)
            .unwrap_or_else(|| normalize_chat_mode(&existing.chat_mode));
        let ts = now_epoch();

        let resolved_space_id = self.resolve_room_space_id(&existing.space_id, workspace_id);
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE rooms SET
                    name = ?1, cwd = ?2, space_id = ?3, workspace_id = ?4, auto_relay = ?5, max_hops = ?6,
                    blackboard = ?7, active_goal = ?8, active_goal_since_msg_id = ?9,
                    user_nickname = ?10, avatar_emoji = ?11, avatar_color = ?12,
                    avatar_url = ?13, admin_enabled = ?14, admin_agent_id = ?15,
                    admin_provider = ?16, admin_model = ?17, admin_effort = ?18,
                    pinned = ?19, paused = ?20, chat_mode = ?21, updated_at = ?22
                WHERE id = ?23
                "#,
                params![
                    name,
                    cwd,
                    resolved_space_id,
                    workspace_id,
                    if auto_relay { 1 } else { 0 },
                    max_hops,
                    blackboard,
                    active_goal,
                    active_goal_since_msg_id,
                    user_nickname,
                    avatar_emoji,
                    avatar_color,
                    avatar_url,
                    if admin_enabled { 1 } else { 0 },
                    admin_agent_id,
                    admin_provider,
                    admin_model,
                    admin_effort,
                    if pinned { 1 } else { 0 },
                    if paused { 1 } else { 0 },
                    chat_mode,
                    ts,
                    room_id
                ],
            )?;
        }
        self.get(room_id)
    }

    /// Atomically update a room's active task goal anchor and starting message ID.
    /// Passing an empty goal clears the anchor so the next substantive task establishes a fresh one.
    pub fn set_active_goal(
        &self,
        room_id: &str,
        goal: &str,
        since_msg_id: i64,
    ) -> AppResult<Option<Room>> {
        let clean = take_chars(goal.trim(), 60);
        let since = if clean.is_empty() {
            0
        } else {
            since_msg_id.max(0)
        };
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE rooms SET active_goal = ?1, active_goal_since_msg_id = ?2, updated_at = ?3 WHERE id = ?4",
                params![clean, since, ts, room_id],
            )?;
        }
        self.get(room_id)
    }

    pub fn delete(&self, room_id: &str) -> AppResult<bool> {
        let conn = self.db.lock();
        let _ = conn.execute("DELETE FROM rooms WHERE parent_room_id = ?1", params![room_id])?;
        let n = conn.execute("DELETE FROM rooms WHERE id = ?1", params![room_id])?;
        Ok(n > 0)
    }

    /// Dissolve a room into permanent read-only archived history while keeping messages,
    /// WorkOrder references, and Project Space links intact. Clears bound CLI session IDs.
    pub fn dissolve(&self, room_id: &str) -> AppResult<Option<Room>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            let exists: Option<String> = conn
                .query_row("SELECT id FROM rooms WHERE id = ?1", params![room_id], |r| r.get(0))
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            let max_msg_id: i64 = conn.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM messages WHERE room_id = ?1",
                params![room_id],
                |r| r.get(0),
            )?;
            conn.execute(
                r#"
                UPDATE rooms
                SET dissolved_at = COALESCE(dissolved_at, ?1),
                    paused = 1,
                    auto_relay = 0,
                    pinned = 0,
                    last_read_msg_id = MAX(last_read_msg_id, ?2),
                    updated_at = ?1
                WHERE id = ?3
                "#,
                params![ts, max_msg_id, room_id],
            )?;
            conn.execute(
                r#"
                UPDATE room_sessions
                SET provider_session_id = '',
                    fork_from_session_id = '',
                    status = 'idle',
                    last_error = '',
                    context_fingerprints_json = '{}',
                    updated_at = ?1
                WHERE room_id = ?2
                "#,
                params![ts, room_id],
            )?;
        }
        self.get(room_id)
    }

    /// Return `true` if `session_id` is still referenced by any other room (either as an active
    /// member session or an imported source session), ensuring external CLI cleanup never touches shared sessions.
    pub fn is_session_referenced_outside_room(
        &self,
        room_id: &str,
        session_id: &str,
    ) -> AppResult<bool> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Ok(false);
        }
        let conn = self.db.lock();
        let in_sessions: i64 = conn.query_row(
            r#"
            SELECT COUNT(*) FROM room_sessions
            WHERE room_id != ?1
              AND (provider_session_id = ?2 OR fork_from_session_id = ?2)
            "#,
            params![room_id, sid],
            |r| r.get(0),
        )?;
        if in_sessions > 0 {
            return Ok(true);
        }
        let in_sources: i64 = conn.query_row(
            "SELECT COUNT(*) FROM rooms WHERE id != ?1 AND source_session_id = ?2",
            params![room_id, sid],
            |r| r.get(0),
        )?;
        Ok(in_sources > 0)
    }

    pub fn mark_read(&self, room_id: &str, up_to_msg_id: i64) -> AppResult<Option<Room>> {
        {
            let conn = self.db.lock();
            let exists: Option<String> = conn
                .query_row("SELECT id FROM rooms WHERE id = ?1", params![room_id], |r| r.get(0))
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            let target_id = if up_to_msg_id > 0 {
                up_to_msg_id
            } else {
                conn.query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM messages WHERE room_id = ?1",
                    params![room_id],
                    |r| r.get::<_, i64>(0),
                )?
            };
            conn.execute(
                "UPDATE rooms SET last_read_msg_id = MAX(last_read_msg_id, ?1) WHERE id = ?2",
                params![target_id, room_id],
            )?;
        }
        self.get(room_id)
    }

    pub fn add_member(&self, room_id: &str, agent_id: &str) -> AppResult<Option<Room>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            let exists: Option<String> = conn
                .query_row("SELECT id FROM rooms WHERE id = ?1", params![room_id], |r| r.get(0))
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            conn.execute(
                "INSERT OR IGNORE INTO room_members (room_id, agent_id, nickname, last_seen_msg_id, joined_at) VALUES (?1, ?2, '', 0, ?3)",
                params![room_id, agent_id, ts],
            )?;
            conn.execute(
                r#"
                INSERT OR IGNORE INTO room_sessions (
                    room_id, agent_id, provider_session_id, fork_from_session_id,
                    turn_count, status, last_error, updated_at
                ) VALUES (?1, ?2, '', '', 0, 'idle', '', ?3)
                "#,
                params![room_id, agent_id, ts],
            )?;
            conn.execute("UPDATE rooms SET updated_at = ?1 WHERE id = ?2", params![ts, room_id])?;
        }
        self.get(room_id)
    }

    pub fn set_member_nickname(&self, room_id: &str, agent_id: &str, nickname: &str) -> AppResult<Option<Room>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE room_members SET nickname = ?1 WHERE room_id = ?2 AND agent_id = ?3",
                params![nickname.trim(), room_id, agent_id],
            )?;
            conn.execute("UPDATE rooms SET updated_at = ?1 WHERE id = ?2", params![ts, room_id])?;
        }
        self.get(room_id)
    }

    pub fn remove_member(&self, room_id: &str, agent_id: &str) -> AppResult<Option<Room>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                "DELETE FROM room_members WHERE room_id = ?1 AND agent_id = ?2",
                params![room_id, agent_id],
            )?;
            conn.execute(
                "DELETE FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2",
                params![room_id, agent_id],
            )?;
            conn.execute("UPDATE rooms SET updated_at = ?1 WHERE id = ?2", params![ts, room_id])?;
        }
        self.get(room_id)
    }

    pub fn get_session(&self, room_id: &str, agent_id: &str) -> AppResult<RoomSession> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                r#"
                SELECT provider_session_id, fork_from_session_id, turn_count, status, last_error,
                       COALESCE(session_usage_json, '{}')
                FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2
                "#,
                params![room_id, agent_id],
                |r| {
                    let usage_raw: String = r.get(5).unwrap_or_default();
                    Ok(RoomSession {
                        provider_session_id: r.get(0)?,
                        fork_from_session_id: r.get(1)?,
                        turn_count: r.get(2)?,
                        status: r.get(3)?,
                        last_error: r.get(4)?,
                        session_usage: SessionUsage::from_json_lossy(&usage_raw),
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or(RoomSession {
            provider_session_id: String::new(),
            fork_from_session_id: String::new(),
            turn_count: 0,
            status: "idle".to_string(),
            last_error: String::new(),
            session_usage: None,
        }))
    }

    pub fn update_session(&self, room_id: &str, agent_id: &str, patch: &SessionPatch) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT OR IGNORE INTO room_sessions (
                room_id, agent_id, provider_session_id, fork_from_session_id,
                turn_count, status, last_error, updated_at
            ) VALUES (?1, ?2, '', '', 0, 'idle', '', ?3)
            "#,
            params![room_id, agent_id, ts],
        )?;
        let current = conn.query_row(
            "SELECT provider_session_id, fork_from_session_id, turn_count, status, last_error FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2",
            params![room_id, agent_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )?;
        let next_sid = patch.provider_session_id.as_deref().unwrap_or(&current.0);
        let next_fork = patch.fork_from_session_id.as_deref().unwrap_or(&current.1);
        let next_turns = if patch.reset_turns {
            0
        } else if patch.increment_turn {
            current.2 + 1
        } else {
            current.2
        };
        let next_status = patch.status.as_deref().unwrap_or(&current.3);
        let next_err = patch.last_error.as_deref().unwrap_or(&current.4);

        conn.execute(
            r#"
            UPDATE room_sessions
            SET provider_session_id = ?1, fork_from_session_id = ?2, turn_count = ?3,
                status = ?4, last_error = ?5, updated_at = ?6
            WHERE room_id = ?7 AND agent_id = ?8
            "#,
            params![next_sid, next_fork, next_turns, next_status, next_err, ts, room_id, agent_id],
        )?;

        if let Some(seen) = patch.last_seen_msg_id {
            conn.execute(
                "UPDATE room_members SET last_seen_msg_id = ?1 WHERE room_id = ?2 AND agent_id = ?3",
                params![seen, room_id, agent_id],
            )?;
        }
        Ok(())
    }

    pub fn reset_session(&self, room_id: &str, agent_id: &str) -> AppResult<()> {
        self.update_session(
            room_id,
            agent_id,
            &SessionPatch {
                provider_session_id: Some(String::new()),
                fork_from_session_id: Some(String::new()),
                reset_turns: true,
                status: Some("idle".to_string()),
                last_error: Some(String::new()),
                last_seen_msg_id: Some(0),
                ..Default::default()
            },
        )?;
        self.save_context_fingerprints(room_id, agent_id, &ContextFingerprints::default())?;
        self.save_session_usage(room_id, agent_id, &SessionUsage::default())
    }

    /// Start a fresh lightweight CLI session for every non-admin room member upon milestone split,
    /// clearing native session bloat & static fingerprints while advancing `last_seen_msg_id`
    /// to at least `phase_end_msg_id` so old-phase chatter is not re-fed raw.
    pub fn reset_all_member_sessions_for_phase(
        &self,
        room_id: &str,
        phase_end_msg_id: i64,
        exclude_agent_id: Option<&str>,
    ) -> AppResult<usize> {
        let ts = now_epoch();
        let ex = exclude_agent_id.unwrap_or("");
        let conn = self.db.lock();
        let affected = conn.execute(
            r#"
            UPDATE room_sessions
            SET provider_session_id = '',
                fork_from_session_id = '',
                turn_count = 0,
                status = 'idle',
                last_error = '',
                context_fingerprints_json = '{}',
                session_usage_json = '{}',
                updated_at = ?1
            WHERE room_id = ?2
              AND (?3 = '' OR agent_id != ?3)
            "#,
            params![ts, room_id, ex],
        )?;
        conn.execute(
            r#"
            UPDATE room_members
            SET last_seen_msg_id = MAX(last_seen_msg_id, ?1)
            WHERE room_id = ?2
              AND (?3 = '' OR agent_id != ?3)
            "#,
            params![phase_end_msg_id.max(0), room_id, ex],
        )?;
        Ok(affected)
    }

    /// Record when a member actually participated (chat reply or Workbench unit), driving their
    /// independent 30-minute quiet clock for personal Stage Report generation.
    pub fn touch_member_activity(
        &self,
        room_id: &str,
        agent_id: &str,
        activity_ts: f64,
    ) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO room_sessions (
                room_id, agent_id, provider_session_id, fork_from_session_id,
                turn_count, status, last_error, context_fingerprints_json,
                last_activity_at, last_reported_msg_id, updated_at
            ) VALUES (?1, ?2, '', '', 0, 'idle', '', '{}', ?3, 0, ?3)
            ON CONFLICT(room_id, agent_id) DO UPDATE SET
                last_activity_at = MAX(room_sessions.last_activity_at, excluded.last_activity_at)
            "#,
            params![room_id, agent_id, activity_ts],
        )?;
        Ok(())
    }

    /// Advance a member's settled Stage Report message watermark (`last_reported_msg_id`).
    pub fn set_last_reported_msg_id(
        &self,
        room_id: &str,
        agent_id: &str,
        msg_id: i64,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO room_sessions (
                room_id, agent_id, provider_session_id, fork_from_session_id,
                turn_count, status, last_error, context_fingerprints_json,
                last_activity_at, last_reported_msg_id, updated_at
            ) VALUES (?1, ?2, '', '', 0, 'idle', '', '{}', 0, ?3, ?4)
            ON CONFLICT(room_id, agent_id) DO UPDATE SET
                last_reported_msg_id = MAX(room_sessions.last_reported_msg_id, excluded.last_reported_msg_id),
                updated_at = excluded.updated_at
            "#,
            params![room_id, agent_id, msg_id.max(0), ts],
        )?;
        Ok(())
    }

    /// Read a member's settled Stage Report message watermark (`last_reported_msg_id`), or `0`.
    pub fn get_last_reported_msg_id(&self, room_id: &str, agent_id: &str) -> AppResult<i64> {
        let conn = self.db.lock();
        let val = conn
            .query_row(
                "SELECT COALESCE(last_reported_msg_id, 0) FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2",
                params![room_id, agent_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(0);
        Ok(val)
    }

    /// Return active group-room members who did work (`last_activity_at > 0`) and have stayed quiet
    /// at least until `idle_before_ts` while still having unreported messages authored after `last_reported_msg_id`.
    pub fn list_idle_journal_candidates(
        &self,
        idle_before_ts: f64,
    ) -> AppResult<Vec<IdleJournalCandidate>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT rs.room_id, rs.agent_id, a.provider, rs.last_activity_at, rs.last_reported_msg_id
            FROM room_sessions rs
            JOIN rooms r ON r.id = rs.room_id
            JOIN room_members rm ON rm.room_id = rs.room_id AND rm.agent_id = rs.agent_id
            JOIN agents a ON a.id = rs.agent_id
            WHERE r.kind = 'group'
              AND r.dissolved_at IS NULL
              AND COALESCE(r.admin_agent_id, '') != rs.agent_id
              AND rs.last_activity_at > 0
              AND rs.last_activity_at <= ?1
              AND EXISTS (
                  SELECT 1 FROM messages m
                  WHERE m.room_id = rs.room_id
                    AND m.sender_type = 'agent'
                    AND m.sender_id = rs.agent_id
                    AND m.id > rs.last_reported_msg_id
              )
            ORDER BY rs.last_activity_at ASC
            "#,
        )?;
        let rows = stmt
            .query_map(params![idle_before_ts], |r| {
                Ok(IdleJournalCandidate {
                    room_id: r.get(0)?,
                    agent_id: r.get(1)?,
                    provider: r.get(2)?,
                    last_activity_at: r.get(3)?,
                    last_reported_msg_id: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Plan 1A memory-preserving session rollover: starts a fresh lightweight CLI session
    /// (clears `provider_session_id`, `turn_count`, and static fingerprints) while keeping
    /// `last_seen_msg_id` & `last_reported_msg_id` intact so recent Stage Reports + current phase
    /// context hand over seamlessly.
    pub fn rollover_member_session_keep_memory(
        &self,
        room_id: &str,
        agent_id: &str,
        keep_watermark_msg_id: i64,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            r#"
            UPDATE room_sessions
            SET provider_session_id = '',
                fork_from_session_id = '',
                turn_count = 0,
                status = 'idle',
                last_error = '',
                context_fingerprints_json = '{}',
                session_usage_json = '{}',
                updated_at = ?1
            WHERE room_id = ?2 AND agent_id = ?3
            "#,
            params![ts, room_id, agent_id],
        )?;
        if keep_watermark_msg_id > 0 {
            conn.execute(
                "UPDATE room_members SET last_seen_msg_id = MAX(last_seen_msg_id, ?1) WHERE room_id = ?2 AND agent_id = ?3",
                params![keep_watermark_msg_id, room_id, agent_id],
            )?;
        }
        Ok(())
    }

    pub fn get_context_fingerprints(
        &self,
        room_id: &str,
        agent_id: &str,
    ) -> AppResult<ContextFingerprints> {
        let conn = self.db.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT context_fingerprints_json FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2",
                params![room_id, agent_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .as_deref()
            .map(ContextFingerprints::from_json_lossy)
            .unwrap_or_default())
    }

    pub fn get_session_usage(&self, room_id: &str, agent_id: &str) -> AppResult<SessionUsage> {
        let conn = self.db.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT COALESCE(session_usage_json, '{}') FROM room_sessions WHERE room_id = ?1 AND agent_id = ?2",
                params![room_id, agent_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .as_deref()
            .and_then(SessionUsage::from_json_lossy)
            .unwrap_or_default())
    }

    pub fn save_session_usage(
        &self,
        room_id: &str,
        agent_id: &str,
        usage: &SessionUsage,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let json = usage.to_json();
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO room_sessions (
                room_id, agent_id, provider_session_id, fork_from_session_id,
                turn_count, status, last_error, session_usage_json, updated_at
            ) VALUES (?1, ?2, '', '', 0, 'idle', '', ?3, ?4)
            ON CONFLICT(room_id, agent_id) DO UPDATE SET
                session_usage_json = excluded.session_usage_json,
                updated_at = excluded.updated_at
            "#,
            params![room_id, agent_id, json, ts],
        )?;
        Ok(())
    }

    pub fn save_context_fingerprints(
        &self,
        room_id: &str,
        agent_id: &str,
        fp: &ContextFingerprints,
    ) -> AppResult<()> {
        let ts = now_epoch();
        let json = fp.to_json();
        let conn = self.db.lock();
        conn.execute(
            r#"
            INSERT INTO room_sessions (
                room_id, agent_id, provider_session_id, fork_from_session_id,
                turn_count, status, last_error, context_fingerprints_json, updated_at
            ) VALUES (?1, ?2, '', '', 0, 'idle', '', ?3, ?4)
            ON CONFLICT(room_id, agent_id) DO UPDATE SET
                context_fingerprints_json = excluded.context_fingerprints_json,
                updated_at = excluded.updated_at
            "#,
            params![room_id, agent_id, json, ts],
        )?;
        Ok(())
    }

    pub fn find_dm_room(&self, agent_id: &str, workspace_id: &str) -> AppResult<Option<Room>> {
        let active_space = self.db.active_space_id();
        self.find_dm_room_in_space(agent_id, workspace_id, &active_space)
    }

    pub fn find_dm_room_in_space(
        &self,
        agent_id: &str,
        workspace_id: &str,
        space_id: &str,
    ) -> AppResult<Option<Room>> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let conn = self.db.lock();
        let room = if !workspace_id.is_empty() {
            conn.query_row(
                r#"
                SELECT r.* FROM rooms r
                JOIN room_members rm ON rm.room_id = r.id
                WHERE r.kind = 'dm'
                  AND r.dissolved_at IS NULL
                  AND COALESCE(r.source_kind, '') = ''
                  AND rm.agent_id = ?1
                  AND r.workspace_id = ?2
                ORDER BY r.updated_at DESC
                LIMIT 1
                "#,
                params![agent_id, workspace_id],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?
        } else {
            conn.query_row(
                r#"
                SELECT r.* FROM rooms r
                JOIN room_members rm ON rm.room_id = r.id
                LEFT JOIN workspaces w ON w.id = r.workspace_id
                WHERE r.kind = 'dm'
                  AND r.space_id = ?2
                  AND r.dissolved_at IS NULL
                  AND COALESCE(r.source_kind, '') = ''
                  AND rm.agent_id = ?1
                ORDER BY CASE WHEN COALESCE(w.is_default, 0) = 1 THEN 0 ELSE 1 END, r.updated_at DESC
                LIMIT 1
                "#,
                params![agent_id, sid],
                |row| Self::enrich_room(&conn, row),
            )
            .optional()?
        };
        Ok(room)
    }

    pub fn list_known_provider_session_ids(&self) -> AppResult<HashSet<String>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT provider_session_id FROM room_sessions WHERE COALESCE(provider_session_id, '') != ''",
        )?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<HashSet<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_imported_source_ids(&self) -> AppResult<HashSet<(String, String)>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT source_kind, source_session_id FROM rooms WHERE COALESCE(source_kind, '') != '' AND COALESCE(source_session_id, '') != ''",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<HashSet<_>, _>>()?;
        Ok(rows)
    }

    pub fn apply_admin_settings_to_all_groups(
        &self,
        enabled: bool,
        provider: &str,
        model: &str,
        effort: &str,
    ) -> AppResult<usize> {
        let ts = now_epoch();
        let conn = self.db.lock();
        let n = conn.execute(
            r#"
            UPDATE rooms
            SET admin_enabled = ?1, admin_provider = ?2, admin_model = ?3, admin_effort = ?4, updated_at = ?5
            WHERE kind = 'group' AND dissolved_at IS NULL
            "#,
            params![
                if enabled { 1 } else { 0 },
                if provider.trim().is_empty() { "agy" } else { provider.trim() },
                model.trim(),
                effort.trim(),
                ts
            ],
        )?;
        Ok(n)
    }

    /// Sync the global default user nickname to all active (non-dissolved) rooms that
    /// have not configured a custom per-room nickname (empty or matching `prev_default`).
    pub fn sync_default_user_nickname(
        &self,
        prev_default: &str,
        next_default: &str,
    ) -> AppResult<usize> {
        let prev = prev_default.trim();
        let next = next_default.trim();
        let ts = now_epoch();
        let conn = self.db.lock();
        let n = if prev.is_empty() {
            conn.execute(
                r#"
                UPDATE rooms
                SET user_nickname = ?1, updated_at = ?2
                WHERE dissolved_at IS NULL
                  AND TRIM(user_nickname) = ''
                  AND user_nickname != ?1
                "#,
                params![next, ts],
            )?
        } else {
            conn.execute(
                r#"
                UPDATE rooms
                SET user_nickname = ?1, updated_at = ?2
                WHERE dissolved_at IS NULL
                  AND (TRIM(user_nickname) = '' OR TRIM(user_nickname) = ?3)
                  AND user_nickname != ?1
                "#,
                params![next, ts, prev],
            )?
        };
        Ok(n)
    }
}
