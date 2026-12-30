use rusqlite::{params, OptionalExtension};

use crate::domain::space::DEFAULT_SPACE_ID;
use crate::domain::workspace::{CreateWorkspaceInput, UpdateWorkspaceInput, Workspace};
use crate::infra::sqlite::db::Database;
use crate::shared::error::AppResult;
use crate::shared::id::uid;
use crate::shared::time::now_epoch;

#[derive(Clone)]
pub struct WorkspaceRepo {
    db: Database,
}

impl WorkspaceRepo {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn ensure_default(&self, default_cwd: &str) -> AppResult<Workspace> {
        let active_space = self.db.active_space_id();
        self.ensure_default_in_space(&active_space, default_cwd)
    }

    pub fn ensure_default_in_space(&self, space_id: &str, default_cwd: &str) -> AppResult<Workspace> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let conn = self.db.lock();
        let existing = conn
            .query_row(
                "SELECT * FROM workspaces WHERE space_id = ?1 AND is_default = 1 ORDER BY created_at ASC LIMIT 1",
                params![sid],
                Database::decode_workspace,
            )
            .optional()?;
        let ws = match existing {
            Some(w) => w,
            None => {
                let ts = now_epoch();
                let ws_id = if sid == DEFAULT_SPACE_ID {
                    "ws_default".to_string()
                } else {
                    uid("ws")
                };
                let ws_name = if sid == DEFAULT_SPACE_ID {
                    "默认空间"
                } else {
                    "默认项目"
                };
                conn.execute(
                    r#"
                    INSERT OR IGNORE INTO workspaces (id, space_id, name, cwd, description, is_default, sort_order, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, '', 1, 0, ?5, ?6)
                    "#,
                    params![ws_id, sid, ws_name, default_cwd.trim(), ts, ts],
                )?;
                conn.query_row(
                    "SELECT * FROM workspaces WHERE id = ?1",
                    params![ws_id],
                    Database::decode_workspace,
                )?
            }
        };
        conn.execute(
            "UPDATE rooms SET workspace_id = ?1 WHERE space_id = ?2 AND COALESCE(workspace_id, '') = '' AND kind != 'self'",
            params![ws.id, sid],
        )?;
        Ok(ws)
    }

    pub fn list(&self) -> AppResult<Vec<Workspace>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM workspaces ORDER BY is_default DESC, sort_order ASC, created_at ASC",
        )?;
        let rows = stmt
            .query_map([], Database::decode_workspace)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_in_space(&self, space_id: &str) -> AppResult<Vec<Workspace>> {
        let sid = if space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            space_id.trim()
        };
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM workspaces WHERE space_id = ?1 ORDER BY is_default DESC, sort_order ASC, created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![sid], Database::decode_workspace)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_active_space(&self) -> AppResult<Vec<Workspace>> {
        let active_space = self.db.active_space_id();
        self.list_in_space(&active_space)
    }

    pub fn get(&self, workspace_id: &str) -> AppResult<Option<Workspace>> {
        let conn = self.db.lock();
        let row = conn
            .query_row(
                "SELECT * FROM workspaces WHERE id = ?1",
                params![workspace_id],
                Database::decode_workspace,
            )
            .optional()?;
        Ok(row)
    }

    pub fn create(&self, input: &CreateWorkspaceInput, fallback_cwd: &str) -> AppResult<Workspace> {
        let active_space = self.db.active_space_id();
        self.create_in_space(&active_space, input, fallback_cwd)
    }

    pub fn create_in_space(
        &self,
        space_id: &str,
        input: &CreateWorkspaceInput,
        _fallback_cwd: &str,
    ) -> AppResult<Workspace> {
        let ts = now_epoch();
        let ws_id = uid("ws");
        // Non-default projects may leave `cwd` empty to serve purely as Feishu-style hierarchy
        // categories; individual chats/groups or sub-projects inside can bind their own directories.
        let cwd = input.cwd.trim();
        let raw_parent = input.parent_id.trim();
        let (parent_id, resolved_space_id) = if !raw_parent.is_empty() {
            if let Some(parent_ws) = self.get(raw_parent)? {
                (parent_ws.id, parent_ws.space_id)
            } else {
                (
                    String::new(),
                    if space_id.trim().is_empty() {
                        DEFAULT_SPACE_ID.to_string()
                    } else {
                        space_id.trim().to_string()
                    },
                )
            }
        } else {
            (
                String::new(),
                if space_id.trim().is_empty() {
                    DEFAULT_SPACE_ID.to_string()
                } else {
                    space_id.trim().to_string()
                },
            )
        };
        {
            let conn = self.db.lock();
            let max_order: i64 = conn.query_row(
                "SELECT COALESCE(MAX(sort_order), 0) FROM workspaces WHERE space_id = ?1",
                params![&resolved_space_id],
                |row| row.get(0),
            )?;
            conn.execute(
                r#"
                INSERT INTO workspaces (id, space_id, name, cwd, description, parent_id, setup_cmd, verify_cmd, is_default, sort_order, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11)
                "#,
                params![
                    ws_id,
                    resolved_space_id,
                    input.name.trim(),
                    cwd,
                    input.description.trim(),
                    parent_id,
                    input.setup_cmd.trim(),
                    input.verify_cmd.trim(),
                    max_order + 1,
                    ts,
                    ts
                ],
            )?;
        }
        Ok(self.get(&ws_id)?.expect("workspace just inserted"))
    }

    fn is_descendant_of(&self, candidate_id: &str, ancestor_id: &str) -> AppResult<bool> {
        let mut cursor = candidate_id.trim().to_string();
        let mut hops = 0;
        while !cursor.is_empty() && hops < 64 {
            if cursor == ancestor_id {
                return Ok(true);
            }
            let Some(ws) = self.get(&cursor)? else {
                break;
            };
            cursor = ws.parent_id;
            hops += 1;
        }
        Ok(false)
    }

    /// Walk upward through `parent_id` to find the top-level Root Project owning this workspace.
    /// Returns `(root_id, root_name)`.
    pub fn resolve_root_workspace(&self, workspace_id: &str) -> AppResult<Option<(String, String)>> {
        let mut cursor = workspace_id.trim().to_string();
        let mut current: Option<Workspace> = None;
        let mut hops = 0;
        while !cursor.is_empty() && hops < 64 {
            let Some(ws) = self.get(&cursor)? else {
                break;
            };
            let next_pid = ws.parent_id.trim().to_string();
            current = Some(ws);
            if next_pid.is_empty() {
                break;
            }
            cursor = next_pid;
            hops += 1;
        }
        Ok(current.map(|w| (w.id, w.name)))
    }

    /// Walk from `workspace_id` upward through `parent_id` to find the nearest bound directory,
    /// returning `""` when neither this project nor any ancestor binds a local directory.
    pub fn resolve_effective_cwd(&self, workspace_id: &str) -> AppResult<String> {
        let mut cursor = workspace_id.trim().to_string();
        let mut hops = 0;
        while !cursor.is_empty() && hops < 64 {
            let Some(ws) = self.get(&cursor)? else {
                break;
            };
            if !ws.cwd.trim().is_empty() {
                return Ok(ws.cwd.trim().to_string());
            }
            cursor = ws.parent_id;
            hops += 1;
        }
        Ok(String::new())
    }

    /// Walk upward through `parent_id` to resolve `(setup_cmd, verify_cmd)` with nearest-override
    /// inheritance so sub-projects automatically inherit root project scripts unless overridden.
    pub fn resolve_effective_scripts(&self, workspace_id: &str) -> AppResult<(String, String)> {
        let mut cursor = workspace_id.trim().to_string();
        let mut setup_cmd = String::new();
        let mut verify_cmd = String::new();
        let mut hops = 0;
        while !cursor.is_empty() && hops < 64 {
            let Some(ws) = self.get(&cursor)? else {
                break;
            };
            if setup_cmd.is_empty() && !ws.setup_cmd.trim().is_empty() {
                setup_cmd = ws.setup_cmd.trim().to_string();
            }
            if verify_cmd.is_empty() && !ws.verify_cmd.trim().is_empty() {
                verify_cmd = ws.verify_cmd.trim().to_string();
            }
            if !setup_cmd.is_empty() && !verify_cmd.is_empty() {
                break;
            }
            cursor = ws.parent_id;
            hops += 1;
        }
        Ok((setup_cmd, verify_cmd))
    }

    fn collect_subtree_ids(&self, root_id: &str) -> AppResult<Vec<String>> {
        let all = self.list()?;
        let mut ids = vec![root_id.to_string()];
        let mut idx = 0;
        while idx < ids.len() {
            let cur = ids[idx].clone();
            for ws in &all {
                if ws.parent_id == cur && !ids.iter().any(|x| x == &ws.id) {
                    ids.push(ws.id.clone());
                }
            }
            idx += 1;
        }
        Ok(ids)
    }

    fn sync_subtree_room_cwds(&self, root_id: &str, ts: f64) -> AppResult<()> {
        let subtree_ids = self.collect_subtree_ids(root_id)?;
        let mut resolved: Vec<(String, String)> = Vec::with_capacity(subtree_ids.len());
        for wid in subtree_ids {
            let eff = self.resolve_effective_cwd(&wid)?;
            resolved.push((wid, eff));
        }
        let conn = self.db.lock();
        for (wid, eff_cwd) in resolved {
            conn.execute(
                r#"
                UPDATE rooms SET cwd = ?1, updated_at = ?2
                WHERE workspace_id = ?3 AND COALESCE(source_kind, '') = ''
                "#,
                params![eff_cwd, ts, wid],
            )?;
        }
        Ok(())
    }

    pub fn update(&self, workspace_id: &str, patch: &UpdateWorkspaceInput) -> AppResult<Option<Workspace>> {
        let Some(existing) = self.get(workspace_id)? else {
            return Ok(None);
        };
        let next_name = patch
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.name)
            .to_string();
        let next_cwd = patch
            .cwd
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.cwd)
            .to_string();
        let next_desc = patch
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.description)
            .to_string();
        let next_parent = if existing.is_default {
            String::new()
        } else if let Some(raw_parent) = patch.parent_id.as_deref() {
            let trimmed = raw_parent.trim();
            if trimmed.is_empty() {
                String::new()
            } else if trimmed == workspace_id
                || self.get(trimmed)?.is_none()
                || self.is_descendant_of(trimmed, workspace_id)?
            {
                existing.parent_id.clone()
            } else {
                trimmed.to_string()
            }
        } else {
            existing.parent_id.clone()
        };
        let next_setup_cmd = patch
            .setup_cmd
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.setup_cmd)
            .to_string();
        let next_verify_cmd = patch
            .verify_cmd
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.verify_cmd)
            .to_string();
        let ts = now_epoch();

        {
            let conn = self.db.lock();
            conn.execute(
                "UPDATE workspaces SET name = ?1, cwd = ?2, description = ?3, parent_id = ?4, setup_cmd = ?5, verify_cmd = ?6, updated_at = ?7 WHERE id = ?8",
                params![next_name, next_cwd, next_desc, next_parent, next_setup_cmd, next_verify_cmd, ts, workspace_id],
            )?;
        }
        if patch.cwd.is_some() || patch.parent_id.is_some() {
            self.sync_subtree_room_cwds(workspace_id, ts)?;
        }
        self.get(workspace_id)
    }

    pub fn delete(&self, workspace_id: &str, default_workspace_id: &str) -> AppResult<bool> {
        let Some(existing) = self.get(workspace_id)? else {
            return Ok(false);
        };
        if existing.is_default {
            return Ok(false);
        }
        let fallback_room_ws = if existing.parent_id.trim().is_empty() {
            default_workspace_id
        } else {
            existing.parent_id.as_str()
        };
        let ts = now_epoch();
        let conn = self.db.lock();
        conn.execute(
            "UPDATE rooms SET workspace_id = ?1, updated_at = ?2 WHERE workspace_id = ?3",
            params![fallback_room_ws, ts, workspace_id],
        )?;
        conn.execute(
            "UPDATE workspaces SET parent_id = ?1, updated_at = ?2 WHERE parent_id = ?3",
            params![existing.parent_id, ts, workspace_id],
        )?;
        conn.execute(
            "UPDATE project_docs SET root_workspace_id = ?1, updated_at = ?2 WHERE root_workspace_id = ?3",
            params![fallback_room_ws, ts, workspace_id],
        )?;
        conn.execute(
            "UPDATE memories SET root_workspace_id = ?1, updated_at = ?2 WHERE root_workspace_id = ?3",
            params![fallback_room_ws, ts, workspace_id],
        )?;
        let deleted = conn.execute("DELETE FROM workspaces WHERE id = ?1", params![workspace_id])?;
        Ok(deleted > 0)
    }
}
