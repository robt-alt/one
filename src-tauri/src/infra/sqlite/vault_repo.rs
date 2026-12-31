use rusqlite::{params, OptionalExtension};
use std::collections::HashSet;

use crate::domain::agent::Agent;
use crate::domain::space::DEFAULT_SPACE_ID;
use crate::domain::vault::{
    CreateMemoryInput, CreateSkillInput, Memory, MemoryEvidenceRef, Skill, UpdateMemoryInput,
    UpdateSkillInput,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

const MAX_EVIDENCE_REFS: usize = 12;

#[derive(Clone)]
pub struct VaultRepo {
    db: Database,
}

fn normalize_scope(raw: &str) -> &'static str {
    match raw.trim() {
        "project" => "project",
        "agent" => "agent",
        _ => "global",
    }
}

fn normalize_status(raw: &str) -> &'static str {
    match raw.trim() {
        "pending" => "pending",
        "dismissed" => "dismissed",
        _ => "approved",
    }
}

fn normalize_source_kind(raw: &str) -> &'static str {
    match raw.trim() {
        "critique" => "critique",
        "agent_proposal" => "agent_proposal",
        "calibration" => "calibration",
        _ => "manual",
    }
}

impl VaultRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    // ---- Memories ----

    fn resolve_space_for_root_ws(&self, root_workspace_id: &str, fallback_space_id: &str) -> String {
        let root_ws = root_workspace_id.trim();
        if !root_ws.is_empty() {
            let conn = self.db.lock();
            if let Ok(Some(sid)) = conn
                .query_row(
                    "SELECT space_id FROM workspaces WHERE id = ?1",
                    params![root_ws],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                let clean = sid.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
        let fb = fallback_space_id.trim();
        if !fb.is_empty() {
            fb.to_string()
        } else {
            DEFAULT_SPACE_ID.to_string()
        }
    }

    pub fn list_memories_in_space(
        &self,
        space_id: &str,
        scope: Option<&str>,
        agent_id: Option<&str>,
        only_enabled: bool,
    ) -> AppResult<Vec<Memory>> {
        let sid = space_id.trim();
        let mut clauses: Vec<String> = vec![
            "status != 'dismissed'".to_string(),
            "(scope = 'agent' OR space_id = ? OR root_workspace_id IN (SELECT id FROM workspaces WHERE space_id = ?))".to_string(),
        ];
        let mut values: Vec<rusqlite::types::Value> = vec![
            sid.to_string().into(),
            sid.to_string().into(),
        ];

        if only_enabled {
            clauses.push("enabled = 1".to_string());
            clauses.push("status = 'approved'".to_string());
        }
        if let Some(s) = scope {
            clauses.push("scope = ?".to_string());
            values.push(s.to_string().into());
        }
        if let Some(aid) = agent_id {
            clauses.push("agent_id = ?".to_string());
            values.push(aid.to_string().into());
        }
        let where_sql = format!("WHERE {}", clauses.join(" AND "));
        let sql = format!(
            "SELECT * FROM memories {where_sql} ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END, updated_at DESC"
        );
        let conn = self.db.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), Database::decode_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// List non-dismissed memories by default (or filter explicitly by scope / agent).
    pub fn list_memories(
        &self,
        scope: Option<&str>,
        agent_id: Option<&str>,
        only_enabled: bool,
    ) -> AppResult<Vec<Memory>> {
        let mut clauses: Vec<String> = vec!["status != 'dismissed'".to_string()];
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        if only_enabled {
            clauses.push("enabled = 1".to_string());
            clauses.push("status = 'approved'".to_string());
        }
        if let Some(s) = scope {
            clauses.push("scope = ?".to_string());
            values.push(s.to_string().into());
        }
        if let Some(aid) = agent_id {
            clauses.push("agent_id = ?".to_string());
            values.push(aid.to_string().into());
        }
        let where_sql = format!("WHERE {}", clauses.join(" AND "));
        let sql = format!(
            "SELECT * FROM memories {where_sql} ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END, updated_at DESC"
        );
        let conn = self.db.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), Database::decode_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Strict runtime injection query: ONLY returns `status = 'approved' AND enabled = 1`
    /// memories matching Space-Wide Global (`space_id = space_of(root_workspace_id)`) +
    /// Current Root Project (`root_workspace_id`) + Current Shared Agent (`scope = 'agent'`).
    /// Pending, dismissed, and other-space memories NEVER leak into agent prompts.
    pub fn list_applicable_memories(
        &self,
        agent_id: &str,
        root_workspace_id: &str,
    ) -> AppResult<Vec<Memory>> {
        let root_ws = root_workspace_id.trim();
        let space_id = self.resolve_space_for_root_ws(root_ws, DEFAULT_SPACE_ID);
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM memories
            WHERE enabled = 1
              AND status = 'approved'
              AND (
                (scope = 'global' AND space_id = ?3)
                OR (scope = 'project' AND ?2 != '' AND root_workspace_id = ?2)
                OR (scope = 'agent' AND agent_id = ?1)
              )
            ORDER BY CASE scope
              WHEN 'project' THEN 0
              WHEN 'global' THEN 1
              ELSE 2
            END, updated_at DESC
            "#,
        )?;
        let rows = stmt
            .query_map(params![agent_id, root_ws, space_id], Database::decode_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Load the full dedup & blacklist comparison pool (`approved` + `pending` + `dismissed`)
    /// across this Space's Global rules, the given `root_workspace_id`, and a target agent's personal rules.
    pub fn list_dedup_pool(&self, root_workspace_id: &str) -> AppResult<Vec<Memory>> {
        self.list_dedup_pool_with_agent(root_workspace_id, None)
    }

    pub fn list_dedup_pool_with_agent(
        &self,
        root_workspace_id: &str,
        target_agent_id: Option<&str>,
    ) -> AppResult<Vec<Memory>> {
        let root_ws = root_workspace_id.trim();
        let target_aid = target_agent_id.map(str::trim).unwrap_or("");
        let space_id = self.resolve_space_for_root_ws(root_ws, DEFAULT_SPACE_ID);
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT * FROM memories
            WHERE (scope = 'global' AND space_id = ?3)
               OR (scope = 'project' AND ?1 != '' AND root_workspace_id = ?1)
               OR (scope = 'project' AND ?1 = '' AND root_workspace_id = '' AND space_id = ?3)
               OR (scope = 'agent' AND ?2 != '' AND agent_id = ?2)
            ORDER BY updated_at DESC
            LIMIT 200
            "#,
        )?;
        let rows = stmt
            .query_map(params![root_ws, target_aid, space_id], Database::decode_memory)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Fetch up to `limit` titles of existing active (`approved` + `pending`) memories in this
    /// Space's Global pool and the current root project to guide Layer-1 Prompt deduplication.
    pub fn list_top_existing_titles(
        &self,
        root_workspace_id: &str,
        limit: usize,
    ) -> AppResult<Vec<String>> {
        let root_ws = root_workspace_id.trim();
        let space_id = self.resolve_space_for_root_ws(root_ws, DEFAULT_SPACE_ID);
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT title FROM memories
            WHERE status IN ('approved', 'pending')
              AND ((scope = 'global' AND space_id = ?3) OR (?1 != '' AND root_workspace_id = ?1))
            ORDER BY CASE WHEN root_workspace_id = ?1 THEN 0 ELSE 1 END,
                     evidence_count DESC,
                     updated_at DESC
            LIMIT ?2
            "#,
        )?;
        let rows = stmt
            .query_map(params![root_ws, limit.clamp(1, 50) as i64, space_id], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(rows)
    }

    /// Check whether any memory (`pending`, `approved`, or `dismissed`) already references
    /// `work_order_id` in `evidence_refs_json` — provides restart-safe idempotency for rework distillation.
    pub fn has_evidence_for_work_order(&self, work_order_id: &str) -> AppResult<bool> {
        let clean = work_order_id.trim();
        if clean.is_empty() {
            return Ok(false);
        }
        let needle = format!("\"work_order_id\":\"{clean}\"");
        let conn = self.db.lock();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM memories WHERE instr(evidence_refs_json, ?1) > 0 LIMIT 1",
                params![needle],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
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
        self.create_memory_in_space(DEFAULT_SPACE_ID, input)
    }

    pub fn create_memory_in_space(
        &self,
        fallback_space_id: &str,
        input: &CreateMemoryInput,
    ) -> AppResult<Memory> {
        let ts = now_epoch();
        let id = uid("mem");
        let scope = normalize_scope(&input.scope);
        let agent_id = if scope == "agent" {
            input.agent_id.clone()
        } else {
            None
        };
        let root_ws = input.root_workspace_id.trim().to_string();
        let space_id = if scope == "agent" {
            String::new()
        } else {
            self.resolve_space_for_root_ws(&root_ws, fallback_space_id)
        };
        let status = normalize_status(input.status.as_deref().unwrap_or("approved"));
        let source_kind = normalize_source_kind(input.source_kind.as_deref().unwrap_or("manual"));
        let tags_json = serde_json::to_string(&input.tags)?;
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                INSERT INTO memories (
                    id, scope, agent_id, space_id, root_workspace_id, status, source_kind,
                    evidence_count, evidence_refs_json,
                    title, content, source_room_id, source_msg_id,
                    tags_json, enabled, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, '[]', ?8, ?9, ?10, ?11, ?12, 1, ?13, ?14)
                "#,
                params![
                    id,
                    scope,
                    agent_id,
                    space_id,
                    root_ws,
                    status,
                    source_kind,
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

    /// Create a brand-new `status = 'pending'` candidate experience with its initial evidence anchor.
    #[allow(clippy::too_many_arguments)]
    pub fn create_pending_candidate(
        &self,
        root_workspace_id: &str,
        title: &str,
        content: &str,
        source_kind: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<Memory> {
        self.create_pending_candidate_for_agent(
            root_workspace_id,
            None,
            title,
            content,
            source_kind,
            tags,
            evidence,
        )
    }

    /// Create a brand-new `status = 'pending'` candidate experience optionally bound to a specific
    /// agent (`scope = 'agent'`, following that agent across all projects once approved).
    #[allow(clippy::too_many_arguments)]
    pub fn create_pending_candidate_for_agent(
        &self,
        root_workspace_id: &str,
        target_agent_id: Option<&str>,
        title: &str,
        content: &str,
        source_kind: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<Memory> {
        self.create_candidate_for_agent(
            root_workspace_id,
            target_agent_id,
            title,
            content,
            source_kind,
            "pending",
            tags,
            evidence,
        )
    }

    /// Create a distilled experience candidate with explicit initial status (`"pending"` or `"approved"`).
    #[allow(clippy::too_many_arguments)]
    pub fn create_candidate_for_agent(
        &self,
        root_workspace_id: &str,
        target_agent_id: Option<&str>,
        title: &str,
        content: &str,
        source_kind: &str,
        initial_status: &str,
        tags: &[String],
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<Memory> {
        let ts = now_epoch();
        let id = uid("mem");
        let root_ws = root_workspace_id.trim();
        let clean_agent_id = target_agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let scope = if clean_agent_id.is_some() {
            "agent"
        } else if root_ws.is_empty() {
            "global"
        } else {
            "project"
        };
        let space_id = if scope == "agent" {
            String::new()
        } else {
            self.resolve_space_for_root_ws(root_ws, DEFAULT_SPACE_ID)
        };
        let clean_source = normalize_source_kind(source_kind);
        let clean_status = normalize_status(initial_status);
        let tags_json = serde_json::to_string(tags)?;
        let refs_json = serde_json::to_string(&vec![evidence])?;
        let source_room = if evidence.room_id.trim().is_empty() {
            None
        } else {
            Some(evidence.room_id.clone())
        };
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                INSERT INTO memories (
                    id, scope, agent_id, space_id, root_workspace_id, status, source_kind,
                    evidence_count, evidence_refs_json,
                    title, content, source_room_id, source_msg_id,
                    tags_json, enabled, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, ?10, ?11, ?12, ?13, 1, ?14, ?14)
                "#,
                params![
                    id,
                    scope,
                    clean_agent_id,
                    space_id,
                    root_ws,
                    clean_status,
                    clean_source,
                    refs_json,
                    title.trim(),
                    content.trim(),
                    source_room,
                    evidence.msg_id,
                    tags_json,
                    ts,
                ],
            )?;
        }
        Ok(self.get_memory(&id)?.expect("distilled memory just inserted"))
    }

    /// Increment `evidence_count` and append a deduplicated evidence reference onto an existing
    /// `pending` or `approved` memory when another critique/proposal independently confirms the same pitfall.
    pub fn reinforce_evidence(
        &self,
        mem_id: &str,
        evidence: &MemoryEvidenceRef,
    ) -> AppResult<Option<Memory>> {
        let Some(existing) = self.get_memory(mem_id)? else {
            return Ok(None);
        };
        let already_linked = existing.evidence_refs.iter().any(|r| {
            r.room_id == evidence.room_id
                && ((evidence.msg_id.is_some() && r.msg_id == evidence.msg_id)
                    || (evidence.work_order_id.is_some()
                        && r.work_order_id == evidence.work_order_id))
        });
        if already_linked {
            return Ok(Some(existing));
        }
        let mut next_refs = existing.evidence_refs;
        next_refs.push(evidence.clone());
        if next_refs.len() > MAX_EVIDENCE_REFS {
            let drain = next_refs.len() - MAX_EVIDENCE_REFS;
            next_refs.drain(0..drain);
        }
        let refs_json = serde_json::to_string(&next_refs)?;
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE memories
                SET evidence_count = evidence_count + 1,
                    evidence_refs_json = ?1,
                    updated_at = ?2
                WHERE id = ?3
                "#,
                params![refs_json, ts, mem_id],
            )?;
        }
        self.get_memory(mem_id)
    }

    /// User review decision on a pending (or existing) memory:
    /// - `"approve_agent"`: approve into `scope = 'agent'` bound to `existing.agent_id` (follows that agent across all projects)
    /// - `"approve_project"`: approve into `scope = 'project'` bound to `target_root_workspace_id` (or existing root)
    /// - `"approve_global"`: approve into `scope = 'global'` (applies to every project)
    /// - `"dismiss"`: mark `status = 'dismissed', enabled = 0` (retained as dedup blacklist)
    pub fn review_memory(
        &self,
        mem_id: &str,
        action: &str,
        target_root_workspace_id: Option<&str>,
    ) -> AppResult<Option<Memory>> {
        let Some(existing) = self.get_memory(mem_id)? else {
            return Ok(None);
        };
        let ts = now_epoch();
        let (next_status, next_scope, next_root, next_agent, next_enabled) = match action.trim() {
            "approve_agent" => {
                let target_agent = existing
                    .agent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let scope = if target_agent.is_some() { "agent" } else { "global" };
                (
                    "approved",
                    scope,
                    existing.root_workspace_id.clone(),
                    target_agent,
                    1i64,
                )
            }
            "approve_project" => {
                let root = target_root_workspace_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(existing.root_workspace_id.trim())
                    .to_string();
                let scope = if root.is_empty() { "global" } else { "project" };
                ("approved", scope, root, None::<String>, 1i64)
            }
            "approve_global" => (
                "approved",
                "global",
                existing.root_workspace_id.clone(),
                None::<String>,
                1i64,
            ),
            "dismiss" => (
                "dismissed",
                existing.scope.as_str(),
                existing.root_workspace_id.clone(),
                existing.agent_id.clone(),
                0i64,
            ),
            _ => return Ok(Some(existing)),
        };
        let next_space_id = if next_scope == "agent" {
            String::new()
        } else if !next_root.trim().is_empty() {
            self.resolve_space_for_root_ws(&next_root, &existing.space_id)
        } else if !existing.space_id.trim().is_empty() {
            existing.space_id.clone()
        } else {
            DEFAULT_SPACE_ID.to_string()
        };
        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE memories
                SET status = ?1,
                    scope = ?2,
                    space_id = ?3,
                    root_workspace_id = ?4,
                    agent_id = ?5,
                    enabled = ?6,
                    updated_at = ?7
                WHERE id = ?8
                "#,
                params![
                    next_status,
                    next_scope,
                    next_space_id,
                    next_root,
                    next_agent,
                    next_enabled,
                    ts,
                    mem_id
                ],
            )?;
        }
        self.get_memory(mem_id)
    }

    pub fn update_memory(&self, mem_id: &str, patch: &UpdateMemoryInput) -> AppResult<Option<Memory>> {
        let Some(existing) = self.get_memory(mem_id)? else {
            return Ok(None);
        };
        let title = patch.title.as_deref().map(str::trim).unwrap_or(&existing.title);
        let content = patch.content.as_deref().map(str::trim).unwrap_or(&existing.content);
        let scope = match patch.scope.as_deref() {
            Some(s) => normalize_scope(s),
            None => existing.scope.as_str(),
        };
        let agent_id = if scope == "agent" {
            if let Some(ref inner) = patch.agent_id {
                inner.clone()
            } else {
                existing.agent_id.clone()
            }
        } else {
            None
        };
        let root_ws = patch
            .root_workspace_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(existing.root_workspace_id.trim())
            .to_string();
        let status = match patch.status.as_deref() {
            Some(st) => normalize_status(st),
            None => existing.status.as_str(),
        };
        let tags = patch.tags.as_ref().unwrap_or(&existing.tags);
        let tags_json = serde_json::to_string(tags)?;
        let enabled = patch.enabled.unwrap_or(existing.enabled);
        let ts = now_epoch();

        let next_space_id = if scope == "agent" {
            String::new()
        } else if !root_ws.is_empty() {
            self.resolve_space_for_root_ws(&root_ws, &existing.space_id)
        } else if !existing.space_id.trim().is_empty() {
            existing.space_id.clone()
        } else {
            DEFAULT_SPACE_ID.to_string()
        };

        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE memories
                SET title = ?1,
                    content = ?2,
                    scope = ?3,
                    agent_id = ?4,
                    space_id = ?5,
                    root_workspace_id = ?6,
                    status = ?7,
                    tags_json = ?8,
                    enabled = ?9,
                    updated_at = ?10
                WHERE id = ?11
                "#,
                params![
                    title,
                    content,
                    scope,
                    agent_id,
                    next_space_id,
                    root_ws,
                    status,
                    tags_json,
                    if enabled { 1 } else { 0 },
                    ts,
                    mem_id
                ],
            )?;
        }
        self.get_memory(mem_id)
    }

    pub fn set_memory_linked_skill(
        &self,
        mem_id: &str,
        skill_id: &str,
        skill_name: &str,
    ) -> AppResult<Option<Memory>> {
        let ts = now_epoch();
        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE memories SET linked_skill_id = ?1, linked_skill_name = ?2, updated_at = ?3 WHERE id = ?4",
                params![skill_id.trim(), skill_name.trim(), ts, mem_id],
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
                INSERT INTO skills (id, name, description, instructions, enabled, revision, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7)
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
        let ts = now_epoch();
        self.db.write_tx(|tx| {
            let Some(existing) = tx
                .query_row(
                    "SELECT * FROM skills WHERE id = ?1",
                    params![skill_id],
                    Database::decode_skill,
                )
                .optional()?
            else {
                return Ok(None);
            };

            if let Some(expected_rev) = patch.expected_revision {
                if existing.revision != expected_rev {
                    return Err(crate::shared::error::AppError::conflict(
                        "vault.skill_version_conflict",
                    )
                    .with_param("expected_revision", expected_rev.to_string())
                    .with_param("current_revision", existing.revision.to_string()));
                }
            }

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

            let changed = tx.execute(
                "UPDATE skills
                 SET name = ?1, description = ?2, instructions = ?3, enabled = ?4,
                     revision = revision + 1, updated_at = ?5
                 WHERE id = ?6 AND revision = ?7",
                params![
                    name,
                    description,
                    instructions,
                    if enabled { 1 } else { 0 },
                    ts,
                    skill_id,
                    existing.revision
                ],
            )?;
            if changed == 0 {
                return Err(crate::shared::error::AppError::conflict(
                    "vault.skill_version_conflict",
                ));
            }
            if name != existing.name {
                let _ = tx.execute(
                    "UPDATE memories SET linked_skill_name = ?1 WHERE linked_skill_id = ?2",
                    params![name, skill_id],
                );
            }
            tx.query_row(
                "SELECT * FROM skills WHERE id = ?1",
                params![skill_id],
                Database::decode_skill,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub fn delete_skill(&self, skill_id: &str) -> AppResult<bool> {
        let conn = self.db.lock();
        let n = conn.execute("DELETE FROM skills WHERE id = ?1", params![skill_id])?;
        if n > 0 {
            let _ = conn.execute(
                "UPDATE memories SET linked_skill_id = '', linked_skill_name = '' WHERE linked_skill_id = ?1",
                params![skill_id],
            );
        }
        Ok(n > 0)
    }
}

#[cfg(test)]
#[path = "vault_repo_tests.rs"]
mod tests;
