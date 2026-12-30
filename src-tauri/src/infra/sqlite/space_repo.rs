use rusqlite::{params, OptionalExtension};

use crate::domain::space::{
    CreateSpaceInput, Space, SpaceSummary, UpdateSpaceInput, DEFAULT_SPACE_COLOR,
    DEFAULT_SPACE_ID, DEFAULT_SPACE_NAME,
};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct SpaceRepo {
    db: Database,
}

impl SpaceRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn ensure_default(&self) -> AppResult<Space> {
        let conn = self.db.lock();
        if let Some(existing) = conn
            .query_row(
                "SELECT * FROM spaces WHERE is_default = 1 ORDER BY created_at ASC LIMIT 1",
                [],
                Database::decode_space,
            )
            .optional()?
        {
            return Ok(existing);
        }
        let ts = now_epoch();
        conn.execute(
            r#"
            INSERT OR IGNORE INTO spaces (
                id, name, icon, color, description, is_default, sort_order, created_at, updated_at
            ) VALUES (?1, ?2, '', ?3, '', 1, 0, ?4, ?4)
            "#,
            params![DEFAULT_SPACE_ID, DEFAULT_SPACE_NAME, DEFAULT_SPACE_COLOR, ts],
        )?;
        let row = conn.query_row(
            "SELECT * FROM spaces WHERE id = ?1",
            params![DEFAULT_SPACE_ID],
            Database::decode_space,
        )?;
        Ok(row)
    }

    pub fn list(&self) -> AppResult<Vec<Space>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM spaces ORDER BY is_default DESC, sort_order ASC, created_at ASC",
        )?;
        let rows = stmt
            .query_map([], Database::decode_space)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get(&self, space_id: &str) -> AppResult<Option<Space>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM spaces WHERE id = ?1",
                params![space_id.trim()],
                Database::decode_space,
            )
            .optional()?;
        Ok(row)
    }

    /// Resolve the owning Space ID for a given project (`workspace_id`), falling back to active space.
    pub fn resolve_space_for_workspace(&self, workspace_id: &str) -> AppResult<String> {
        let wid = workspace_id.trim();
        if wid.is_empty() {
            return Ok(self.db.active_space_id());
        }
        let conn = self.db.lock();
        let found: Option<String> = conn
            .query_row(
                "SELECT space_id FROM workspaces WHERE id = ?1",
                params![wid],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.db.active_space_id()))
    }

    /// Resolve the owning Space ID for a given room (`room_id`).
    pub fn resolve_space_for_room(&self, room_id: &str) -> AppResult<Option<String>> {
        let rid = room_id.trim();
        if rid.is_empty() {
            return Ok(None);
        }
        let conn = self.db.lock();
        let found: Option<String> = conn
            .query_row(
                "SELECT space_id FROM rooms WHERE id = ?1",
                params![rid],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
    }

    /// Atomically create a new Space together with its dedicated default Project (`is_default = 1`).
    pub fn create(&self, input: &CreateSpaceInput) -> AppResult<Space> {
        let ts = now_epoch();
        let space_id = uid("space");
        let default_ws_id = uid("ws");
        let name = input.name.trim();
        let icon = input.icon.trim();
        let color = {
            let c = input.color.trim();
            if c.is_empty() {
                DEFAULT_SPACE_COLOR
            } else {
                c
            }
        };
        let description = input.description.trim();
        let default_cwd = input.default_cwd.trim();

        {
            let mut conn = self.db.lock();
            let tx = conn.transaction()?;
            let max_order: i64 = tx.query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM spaces",
                [],
                |row| row.get(0),
            )?;
            tx.execute(
                r#"
                INSERT INTO spaces (
                    id, name, icon, color, description, is_default, sort_order, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?7)
                "#,
                params![space_id, name, icon, color, description, max_order + 1, ts],
            )?;
            tx.execute(
                r#"
                INSERT INTO workspaces (
                    id, space_id, name, cwd, description, parent_id, setup_cmd, verify_cmd,
                    is_default, sort_order, created_at, updated_at
                ) VALUES (?1, ?2, '默认项目', ?3, '', '', '', '', 1, 0, ?4, ?4)
                "#,
                params![default_ws_id, space_id, default_cwd, ts],
            )?;
            tx.commit()?;
        }

        Ok(self.get(&space_id)?.expect("space just inserted"))
    }

    pub fn update(&self, space_id: &str, patch: &UpdateSpaceInput) -> AppResult<Option<Space>> {
        let Some(existing) = self.get(space_id)? else {
            return Ok(None);
        };
        let next_name = patch
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.name)
            .to_string();
        let next_icon = patch
            .icon
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.icon)
            .to_string();
        let next_color = patch
            .color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.color)
            .to_string();
        let next_desc = patch
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.description)
            .to_string();
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            conn.execute(
                r#"
                UPDATE spaces
                SET name = ?1, icon = ?2, color = ?3, description = ?4, updated_at = ?5
                WHERE id = ?6
                "#,
                params![next_name, next_icon, next_color, next_desc, ts, existing.id],
            )?;
        }
        self.get(&existing.id)
    }

    /// List room IDs and work order IDs belonging to a space (used by `SpaceService` to stop
    /// active tasks/turns cleanly before cascading deletion).
    pub fn list_entity_ids_in_space(&self, space_id: &str) -> AppResult<(Vec<String>, Vec<String>)> {
        let conn = self.db.lock();
        let mut room_stmt = conn.prepare("SELECT id FROM rooms WHERE space_id = ?1")?;
        let room_ids = room_stmt
            .query_map(params![space_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(room_stmt);

        let mut order_stmt = conn.prepare("SELECT id FROM work_orders WHERE space_id = ?1")?;
        let order_ids = order_stmt
            .query_map(params![space_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((room_ids, order_ids))
    }

    /// Atomically delete a non-default Space and every piece of isolated business data inside it
    /// (projects, rooms/messages/sessions/docs/milestones/journals, work orders, knowledge docs,
    /// and space/project memories). Shared agents, squads, skills, and CLI configs remain intact.
    pub fn delete_cascade(&self, space_id: &str) -> AppResult<bool> {
        let Some(existing) = self.get(space_id)? else {
            return Ok(false);
        };
        if existing.is_default {
            return Ok(false);
        }

        let mut conn = self.db.lock();
        let tx = conn.transaction()?;

        // Delete room_docs explicitly (no FK on room_docs.room_id).
        tx.execute(
            "DELETE FROM room_docs WHERE room_id IN (SELECT id FROM rooms WHERE space_id = ?1)",
            params![&existing.id],
        )?;
        // Delete rooms (cascades messages, room_members, room_sessions, room_milestones, agent_journals, room_topics, messages_fts).
        tx.execute("DELETE FROM rooms WHERE space_id = ?1", params![&existing.id])?;

        // Delete work orders (cascades work_stages, work_units, work_checkpoints, work_artifacts, work_verifications, work_reviews).
        tx.execute(
            "DELETE FROM work_orders WHERE space_id = ?1",
            params![&existing.id],
        )?;

        // Delete knowledge docs (cascades project_doc_revisions, project_doc_proposals).
        tx.execute(
            "DELETE FROM project_docs WHERE root_workspace_id IN (SELECT id FROM workspaces WHERE space_id = ?1)",
            params![&existing.id],
        )?;

        // Delete space-scoped & project-scoped memories (shared agent-scoped memories stay with the agent).
        tx.execute(
            r#"
            DELETE FROM memories
            WHERE scope != 'agent'
              AND (
                space_id = ?1
                OR root_workspace_id IN (SELECT id FROM workspaces WHERE space_id = ?1)
              )
            "#,
            params![&existing.id],
        )?;

        // Delete calibration events tied to workspaces in this space.
        tx.execute(
            "DELETE FROM agent_calibration_events WHERE root_workspace_id IN (SELECT id FROM workspaces WHERE space_id = ?1)",
            params![&existing.id],
        )?;

        // Delete projects belonging to this space.
        tx.execute(
            "DELETE FROM workspaces WHERE space_id = ?1",
            params![&existing.id],
        )?;

        let deleted = tx.execute("DELETE FROM spaces WHERE id = ?1", params![&existing.id])?;
        tx.commit()?;
        Ok(deleted > 0)
    }

    /// Compute live per-space summary counts (projects, active rooms, work orders, docs,
    /// unread messages, and active/attention work orders) for the Space Switcher UI.
    pub fn list_summaries(&self) -> AppResult<Vec<SpaceSummary>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            r#"
            SELECT
                s.id,
                (SELECT COUNT(1) FROM workspaces w WHERE w.space_id = s.id),
                (SELECT COUNT(1) FROM rooms r WHERE r.space_id = s.id AND r.dissolved_at IS NULL AND COALESCE(r.parent_room_id, '') = '' AND r.kind != 'self'),
                (SELECT COUNT(1) FROM work_orders wo WHERE wo.space_id = s.id),
                (SELECT COUNT(1) FROM project_docs d JOIN workspaces w ON w.id = d.root_workspace_id WHERE w.space_id = s.id AND d.node_type != 'folder'),
                COALESCE((
                    SELECT SUM(
                        (SELECT COUNT(1) FROM messages m
                         WHERE m.room_id = r.id
                           AND m.id > r.last_read_msg_id
                           AND m.sender_type = 'agent')
                    )
                    FROM rooms r
                    WHERE r.space_id = s.id AND r.dissolved_at IS NULL
                ), 0),
                (SELECT COUNT(1) FROM work_orders wo
                 WHERE wo.space_id = s.id
                   AND wo.status IN ('running', 'paused', 'pending_approval', 'awaiting_stage_gate', 'awaiting_review', 'awaiting_rework', 'ready_to_deliver', 'failed'))
            FROM spaces s
            ORDER BY s.is_default DESC, s.sort_order ASC, s.created_at ASC
            "#,
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SpaceSummary {
                    space_id: row.get(0)?,
                    project_count: row.get(1)?,
                    room_count: row.get(2)?,
                    work_order_count: row.get(3)?,
                    doc_count: row.get(4)?,
                    unread_count: row.get(5)?,
                    active_work_count: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
