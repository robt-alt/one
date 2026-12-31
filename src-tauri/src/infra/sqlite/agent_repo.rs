use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;

use crate::domain::agent::{Agent, CreateAgentInput, UpdateAgentInput};
use crate::infra::sqlite::db::Database;
use crate::shared::error::{AppError, AppResult};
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
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM agents WHERE ephemeral_order_id = ''",
            [],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// List permanent agents only (strictly excluding task-scoped ephemeral agents so the global
    /// roster is never polluted).
    pub fn list(&self) -> AppResult<Vec<Agent>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM agents WHERE ephemeral_order_id = '' ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map([], Database::decode_agent)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// List all task-scoped ephemeral agents spawned for a specific WorkOrder.
    pub fn list_ephemeral_by_order(&self, order_id: &str) -> AppResult<Vec<Agent>> {
        let oid = order_id.trim();
        if oid.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM agents WHERE ephemeral_order_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![oid], Database::decode_agent)?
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

    /// Return all explicit per-agent `max_parallel_tasks` overrides (`NULL` entries omitted so they
    /// inherit `AppSettings.default_agent_task_limit`).
    pub fn list_parallel_overrides(&self) -> AppResult<BTreeMap<String, usize>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, max_parallel_tasks FROM agents WHERE max_parallel_tasks IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        let mut out = BTreeMap::new();
        for item in rows {
            let (id, lim) = item?;
            if lim > 0 {
                out.insert(id, lim as usize);
            }
        }
        Ok(out)
    }

    fn resolve_unique_name(conn: &Connection, base_name: &str, exclude_id: Option<&str>) -> AppResult<String> {
        let base = base_name.trim();
        if base.is_empty() {
            return Err(crate::shared::error::AppError::invalid("agent.name_required"));
        }
        let is_taken = |candidate: &str| -> AppResult<bool> {
            let hit: Option<String> = conn
                .query_row(
                    "SELECT id FROM agents WHERE name = ?1",
                    params![candidate],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(match (hit, exclude_id) {
                (Some(id), Some(ex)) => id != ex,
                (Some(_), None) => true,
                (None, _) => false,
            })
        };
        if !is_taken(base)? {
            return Ok(base.to_string());
        }
        for n in 2..=999 {
            let candidate = format!("{base} #{n}");
            if !is_taken(&candidate)? {
                return Ok(candidate);
            }
        }
        Ok(format!("{base} #{}", now_epoch() as u64))
    }

    pub fn create(&self, input: &CreateAgentInput) -> AppResult<Agent> {
        self.create_with_scope(input, "")
    }

    /// Create a task-scoped ephemeral specialist agent bound to `order_id`. Automatically avoids
    /// `agents.name UNIQUE` collisions while keeping the permanent global roster clean.
    pub fn create_ephemeral(&self, order_id: &str, input: &CreateAgentInput) -> AppResult<Agent> {
        self.create_with_scope(input, order_id.trim())
    }

    fn create_with_scope(&self, input: &CreateAgentInput, ephemeral_order_id: &str) -> AppResult<Agent> {
        if let Some(lim) = input.max_parallel_tasks {
            if lim <= 0 {
                return Err(AppError::invalid("agent.max_parallel_tasks_invalid"));
            }
        }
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
            let final_name = if ephemeral_order_id.is_empty() {
                input.name.trim().to_string()
            } else {
                Self::resolve_unique_name(&conn, &input.name, None)?
            };
            conn.execute(
                r#"
                INSERT INTO agents (
                    id, name, title, personality, avatar_emoji, avatar_color, provider,
                    model, reasoning_effort, role_prompt, default_cwd, sandbox_mode,
                    enabled_skills_json, node_id, ephemeral_order_id, max_parallel_tasks,
                    created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                "#,
                params![
                    id,
                    final_name,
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
                    ephemeral_order_id,
                    input.max_parallel_tasks,
                    ts,
                    ts
                ],
            )?;
            id
        };
        Ok(self.get(&id)?.expect("agent just inserted"))
    }

    /// Promote a task-scoped ephemeral agent into a permanent member by clearing `ephemeral_order_id`,
    /// preserving all historical task provenance, execution history, and distilled memories.
    pub fn promote_ephemeral(
        &self,
        agent_id: &str,
        preferred_name: Option<&str>,
    ) -> AppResult<Option<Agent>> {
        let Some(existing) = self.get(agent_id)? else {
            return Ok(None);
        };
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            let desired = preferred_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&existing.name);
            let final_name = Self::resolve_unique_name(&conn, desired, Some(agent_id))?;
            conn.execute(
                "UPDATE agents SET name = ?1, ephemeral_order_id = '', updated_at = ?2 WHERE id = ?3",
                params![final_name, ts, agent_id],
            )?;
        }
        self.get(agent_id)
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
        let max_parallel_tasks = match patch.max_parallel_tasks {
            None => existing.max_parallel_tasks,
            Some(None) => None,
            Some(Some(n)) => {
                if n <= 0 {
                    return Err(AppError::invalid("agent.max_parallel_tasks_invalid"));
                }
                Some(n)
            }
        };
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE agents SET
                    name = ?1, title = ?2, personality = ?3, avatar_emoji = ?4, avatar_color = ?5,
                    provider = ?6, model = ?7, reasoning_effort = ?8, role_prompt = ?9,
                    default_cwd = ?10, sandbox_mode = ?11, enabled_skills_json = ?12, node_id = ?13,
                    max_parallel_tasks = ?14, updated_at = ?15
                WHERE id = ?16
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
                    max_parallel_tasks,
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
