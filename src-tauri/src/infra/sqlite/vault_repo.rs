use rusqlite::{params, OptionalExtension};
use std::collections::HashSet;

use crate::domain::agent::Agent;
use crate::domain::vault::{
    CreateMemoryInput, CreateSkillInput, Memory, Skill, UpdateMemoryInput, UpdateSkillInput,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct VaultRepo {
    db: Database,
}

impl VaultRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    // ---- Memories ----

    pub fn list_memories(
        &self,
        scope: Option<&str>,
        agent_id: Option<&str>,
        only_enabled: bool,
    ) -> AppResult<Vec<Memory>> {
        let mut clauses: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        if only_enabled {
            clauses.push("enabled = 1".to_string());
        }
        if let Some(s) = scope {
            clauses.push("scope = ?".to_string());
            values.push(s.to_string().into());
        }
        if let Some(aid) = agent_id {
            clauses.push("agent_id = ?".to_string());
            values.push(aid.to_string().into());
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!("SELECT * FROM memories {where_sql} ORDER BY updated_at DESC");
        let conn = self.db.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), Database::decode_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_applicable_memories(&self, agent_id: &str) -> AppResult<Vec<Memory>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM memories
            WHERE enabled = 1 AND (scope = 'global' OR agent_id = ?1)
            ORDER BY CASE WHEN scope = 'global' THEN 0 ELSE 1 END, updated_at DESC
            "#,
        )?;
        let rows = stmt
            .query_map(params![agent_id], Database::decode_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_memory(&self, mem_id: &str) -> AppResult<Option<Memory>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM memories WHERE id = ?1",
                params![mem_id],
                Database::decode_memory,
            )
            .optional()?;
        Ok(row)
    }

    pub fn create_memory(&self, input: &CreateMemoryInput) -> AppResult<Memory> {
        let ts = now_epoch();
        let id = uid("mem");
        let scope = if input.scope == "agent" { "agent" } else { "global" };
        let agent_id = if scope == "agent" {
            input.agent_id.clone()
        } else {
            None
        };
        let tags_json = serde_json::to_string(&input.tags)?;
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                INSERT INTO memories (
                    id, scope, agent_id, title, content, source_room_id, source_msg_id,
                    tags_json, enabled, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10)
                "#,
                params![
                    id,
                    scope,
                    agent_id,
                    input.title.trim(),
                    input.content.trim(),
                    input.source_room_id,
                    input.source_msg_id,
                    tags_json,
                    ts,
                    ts
                ],
            )?;
        }
        Ok(self.get_memory(&id)?.expect("memory just inserted"))
    }

    pub fn update_memory(&self, mem_id: &str, patch: &UpdateMemoryInput) -> AppResult<Option<Memory>> {
        let Some(existing) = self.get_memory(mem_id)? else {
            return Ok(None);
        };
        let title = patch.title.as_deref().map(str::trim).unwrap_or(&existing.title);
        let content = patch.content.as_deref().map(str::trim).unwrap_or(&existing.content);
        let scope = match patch.scope.as_deref() {
            Some("global") => "global",
            Some("agent") => "agent",
            _ => &existing.scope,
        };
        let agent_id = if scope == "global" {
            None
        } else if let Some(ref inner) = patch.agent_id {
            inner.clone()
        } else {
            existing.agent_id.clone()
        };
        let tags = patch.tags.as_ref().unwrap_or(&existing.tags);
        let tags_json = serde_json::to_string(tags)?;
        let enabled = patch.enabled.unwrap_or(existing.enabled);
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE memories
                SET title = ?1, content = ?2, scope = ?3, agent_id = ?4, tags_json = ?5, enabled = ?6, updated_at = ?7
                WHERE id = ?8
                "#,
                params![title, content, scope, agent_id, tags_json, if enabled { 1 } else { 0 }, ts, mem_id],
            )?;
        }
        self.get_memory(mem_id)
    }

    pub fn delete_memory(&self, mem_id: &str) -> AppResult<bool> {
        let conn = self.db.lock();
        let n = conn.execute("DELETE FROM memories WHERE id = ?1", params![mem_id])?;
        Ok(n > 0)
    }

    // ---- Skills ----

    pub fn list_skills(&self, only_enabled: bool) -> AppResult<Vec<Skill>> {
        let sql = if only_enabled {
            "SELECT * FROM skills WHERE enabled = 1 ORDER BY updated_at DESC"
        } else {
            "SELECT * FROM skills ORDER BY updated_at DESC"
        };
        let conn = self.db.lock();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map([], Database::decode_skill)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_applicable_skills(&self, agent: &Agent) -> AppResult<Vec<Skill>> {
        let all_enabled = self.list_skills(true)?;
        if agent.enabled_skills.is_empty() {
            return Ok(all_enabled);
        }
        let allowed: HashSet<&str> = agent.enabled_skills.iter().map(String::as_str).collect();
        Ok(all_enabled
            .into_iter()
            .filter(|s| allowed.contains(s.id.as_str()))
            .collect())
    }

    pub fn get_skill(&self, skill_id: &str) -> AppResult<Option<Skill>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM skills WHERE id = ?1",
                params![skill_id],
                Database::decode_skill,
            )
            .optional()?;
        Ok(row)
    }

    pub fn create_skill(&self, input: &CreateSkillInput) -> AppResult<Skill> {
        let ts = now_epoch();
        let id = uid("sk");
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                INSERT INTO skills (id, name, description, instructions, enabled, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                "#,
                params![
                    id,
                    input.name.trim(),
                    input.description.trim(),
                    input.instructions.trim(),
                    if input.enabled { 1 } else { 0 },
                    ts,
                    ts
                ],
            )?;
        }
        Ok(self.get_skill(&id)?.expect("skill just inserted"))
    }

    pub fn update_skill(&self, skill_id: &str, patch: &UpdateSkillInput) -> AppResult<Option<Skill>> {
        let Some(existing) = self.get_skill(skill_id)? else {
            return Ok(None);
        };
        let name = patch
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.name);
        let description = patch
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.description);
        let instructions = patch
            .instructions
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.instructions);
        let enabled = patch.enabled.unwrap_or(existing.enabled);
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE skills SET name = ?1, description = ?2, instructions = ?3, enabled = ?4, updated_at = ?5 WHERE id = ?6",
                params![name, description, instructions, if enabled { 1 } else { 0 }, ts, skill_id],
            )?;
        }
        self.get_skill(skill_id)
    }

    pub fn delete_skill(&self, skill_id: &str) -> AppResult<bool> {
        let conn = self.db.lock();
        let n = conn.execute("DELETE FROM skills WHERE id = ?1", params![skill_id])?;
        Ok(n > 0)
    }
}
