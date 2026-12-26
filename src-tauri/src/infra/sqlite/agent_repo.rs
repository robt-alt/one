use rusqlite::{params, Connection, OptionalExtension};

use crate::domain::agent::{Agent, CreateAgentInput, UpdateAgentInput};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::time::now_epoch;

const AGENT_ID_SEQ_KEY: &str = "agent_id_seq";

/// Parse a short numeric agent key like `"ag_1"` -> `Some(1)`.
/// Returns `None` for legacy random hex keys like `"ag_149b9630e3"`.
pub(crate) fn parse_short_agent_seq(id: &str) -> Option<u64> {
    let rest = id.trim().strip_prefix("ag_")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u64>().ok().filter(|&n| n >= 1)
}

/// Allocate the next monotonic short agent key (`ag_1`, `ag_2`, ...), never reusing deleted numbers.
pub(crate) fn allocate_next_agent_id(conn: &Connection) -> AppResult<String> {
    let stored_seq: u64 = conn
        .query_row(
            "SELECT value_json FROM settings WHERE key = ?1",
            params![AGENT_ID_SEQ_KEY],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0);

    let mut max_seen = stored_seq;
    {
        let mut stmt = conn.prepare("SELECT id FROM agents")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for id in rows.flatten() {
            if let Some(n) = parse_short_agent_seq(&id) {
                max_seen = max_seen.max(n);
            }
        }
    }
    {
        let mut stmt =
            conn.prepare("SELECT DISTINCT sender_id FROM messages WHERE sender_type = 'agent'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for id in rows.flatten() {
            if let Some(n) = parse_short_agent_seq(&id) {
                max_seen = max_seen.max(n);
            }
        }
    }

    let mut next = max_seen + 1;
    loop {
        let candidate = format!("ag_{next}");
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM agents WHERE id = ?1",
                params![candidate],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            let ts = now_epoch();
            conn.execute(
                r#"
                INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)
                ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at
                "#,
                params![AGENT_ID_SEQ_KEY, next.to_string(), ts],
            )?;
            return Ok(candidate);
        }
        next += 1;
    }
}

#[derive(Clone)]
pub struct AgentRepo {
    db: Database,
}

impl AgentRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn count(&self) -> AppResult<i64> {
        let conn = self.db.lock();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM agents", [], |r| r.get(0))?;
        Ok(n)
    }

    pub fn list(&self) -> AppResult<Vec<Agent>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare("SELECT * FROM agents ORDER BY created_at ASC")?;
        let rows = stmt
            .query_map([], Database::decode_agent)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, agent_id: &str) -> AppResult<Option<Agent>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM agents WHERE id = ?1",
                params![agent_id],
                Database::decode_agent,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_by_name(&self, name: &str) -> AppResult<Option<Agent>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM agents WHERE name = ?1",
                params![name.trim()],
                Database::decode_agent,
            )
            .optional()?;
        Ok(row)
    }

    pub fn create(&self, input: &CreateAgentInput) -> AppResult<Agent> {
        let ts = now_epoch();
        let skills_json = serde_json::to_string(&input.enabled_skills)?;
        let emoji = if input.avatar_emoji.trim().is_empty() {
            "🤖"
        } else {
            input.avatar_emoji.trim()
        };
        let color = if input.avatar_color.trim().is_empty() {
            "#1456f0"
        } else {
            input.avatar_color.trim()
        };
        let sandbox = if input.sandbox_mode.trim().is_empty() {
            "safe"
        } else {
            input.sandbox_mode.trim()
        };
        let id = {
            let conn = self.db.lock();
            let id = allocate_next_agent_id(&conn)?;
            conn.execute(
                r#"
                INSERT INTO agents (
                    id, name, title, personality, avatar_emoji, avatar_color, provider,
                    model, reasoning_effort, role_prompt, default_cwd, sandbox_mode,
                    enabled_skills_json, node_id, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                "#,
                params![
                    id,
                    input.name.trim(),
                    input.title.trim(),
                    input.personality.trim(),
                    emoji,
                    color,
                    input.provider.trim(),
                    input.model.trim(),
                    input.reasoning_effort.trim(),
                    input.role_prompt.trim(),
                    input.default_cwd.trim(),
                    sandbox,
                    skills_json,
                    input.node_id.trim(),
                    ts,
                    ts
                ],
            )?;
            id
        };
        Ok(self.get(&id)?.expect("agent just inserted"))
    }

    pub fn update(&self, agent_id: &str, patch: &UpdateAgentInput) -> AppResult<Option<Agent>> {
        let Some(existing) = self.get(agent_id)? else {
            return Ok(None);
        };
        let name = patch
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.name);
        let provider = patch
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.provider);
        let title = patch.title.as_deref().map(str::trim).unwrap_or(&existing.title);
        let personality = patch
            .personality
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.personality);
        let avatar_emoji = patch
            .avatar_emoji
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.avatar_emoji);
        let avatar_color = patch
            .avatar_color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.avatar_color);
        let model = patch.model.as_deref().map(str::trim).unwrap_or(&existing.model);
        let effort = patch
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.reasoning_effort);
        let role_prompt = patch
            .role_prompt
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.role_prompt);
        let default_cwd = patch
            .default_cwd
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.default_cwd);
        let sandbox_mode = patch
            .sandbox_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.sandbox_mode);
        let enabled_skills = patch
            .enabled_skills
            .as_ref()
            .unwrap_or(&existing.enabled_skills);
        let skills_json = serde_json::to_string(enabled_skills)?;
        let node_id = patch
            .node_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.node_id);
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE agents SET
                    name = ?1, title = ?2, personality = ?3, avatar_emoji = ?4, avatar_color = ?5,
                    provider = ?6, model = ?7, reasoning_effort = ?8, role_prompt = ?9,
                    default_cwd = ?10, sandbox_mode = ?11, enabled_skills_json = ?12, node_id = ?13,
                    updated_at = ?14
                WHERE id = ?15
                "#,
                params![
                    name,
                    title,
                    personality,
                    avatar_emoji,
                    avatar_color,
                    provider,
                    model,
                    effort,
                    role_prompt,
                    default_cwd,
                    sandbox_mode,
                    skills_json,
                    node_id,
                    ts,
                    agent_id
                ],
            )?;
        }
        self.get(agent_id)
    }

    pub fn delete(&self, agent_id: &str) -> AppResult<bool> {
        let conn = self.db.lock();
        let n = conn.execute("DELETE FROM agents WHERE id = ?1", params![agent_id])?;
        Ok(n > 0)
    }
}
