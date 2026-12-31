use std::sync::Arc;

use crate::domain::settings::UpdateSettingsInput;
use crate::domain::space::DEFAULT_SPACE_ID;
use crate::domain::workspace::{CreateWorkspaceInput, UpdateWorkspaceInput, Workspace};
use crate::infra::sqlite::{
    project_doc_repo::ProjectDocRepo, room_repo::RoomRepo, settings_repo::SettingsRepo,
    workspace_repo::WorkspaceRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct WorkspaceService {
    db: Database,
    ws_repo: WorkspaceRepo,
    doc_repo: ProjectDocRepo,
    room_repo: RoomRepo,
    settings_repo: SettingsRepo,
    events: Arc<dyn EventBus>,
}

impl WorkspaceService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            ws_repo: WorkspaceRepo::new(db.clone()),
            doc_repo: ProjectDocRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            events,
        }
    }

    pub fn list(&self) -> AppResult<Vec<Workspace>> {
        let sid = self.db.active_space_id();
        self.list_in_space(&sid)
    }

    pub fn list_in_space(&self, space_id: &str) -> AppResult<Vec<Workspace>> {
        self.ws_repo.list_in_space(space_id)
    }

    pub fn ensure_default(&self) -> AppResult<Workspace> {
        let sid = self.db.active_space_id();
        self.ensure_default_in_space(&sid)
    }

    pub fn ensure_default_in_space(&self, space_id: &str) -> AppResult<Workspace> {
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        let cwd = if settings.default_workspace.trim().is_empty() {
            fallback
        } else {
            settings.default_workspace
        };
        self.ws_repo.ensure_default_in_space(space_id, &cwd)
    }

    pub fn create(&self, input: &CreateWorkspaceInput) -> AppResult<Workspace> {
        let sid = self.db.active_space_id();
        self.create_in_space(&sid, input)
    }

    pub fn create_in_space(
        &self,
        space_id: &str,
        input: &CreateWorkspaceInput,
    ) -> AppResult<Workspace> {
        if input.name.trim().is_empty() {
            return Err(AppError::invalid("workspace.name_required"));
        }
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        let base_cwd = if settings.default_workspace.trim().is_empty() {
            fallback
        } else {
            settings.default_workspace
        };
        let ws = self.ws_repo.create_in_space(space_id, input, &base_cwd)?;
        let target_space = if ws.space_id.trim().is_empty() {
            DEFAULT_SPACE_ID
        } else {
            ws.space_id.as_str()
        };
        self.events.emit(DomainEvent::WorkspacesChanged {
            workspaces: self.ws_repo.list_in_space(target_space)?,
        });
        Ok(ws)
    }

    pub fn update(&self, workspace_id: &str, patch: &UpdateWorkspaceInput) -> AppResult<Workspace> {
        let Some(updated) = self.ws_repo.update(workspace_id, patch)? else {
            return Err(AppError::not_found("workspace.not_found"));
        };
        if updated.is_default
            && updated.space_id == DEFAULT_SPACE_ID
            && patch.cwd.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
        {
            let fallback = default_workspace_dir();
            let settings = self.settings_repo.update(
                &UpdateSettingsInput {
                    default_workspace: Some(updated.cwd.clone()),
                    ..Default::default()
                },
                &fallback,
            )?;
            self.events.emit(DomainEvent::SettingsChanged { settings });
        }
        self.events.emit(DomainEvent::WorkspacesChanged {
            workspaces: self.ws_repo.list_in_space(&updated.space_id)?,
        });
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&updated.space_id)?,
        });
        Ok(updated)
    }

    pub fn delete(&self, workspace_id: &str) -> AppResult<()> {
        let Some(existing) = self.ws_repo.get(workspace_id)? else {
            return Err(AppError::not_found("workspace.not_found"));
        };
        if existing.is_default {
            return Err(AppError::forbidden("workspace.default_protected"));
        }
        let def = self.ws_repo.ensure_default_in_space(&existing.space_id, "")?;
        self.ws_repo.delete(workspace_id, &def.id)?;
        self.events.emit(DomainEvent::WorkspacesChanged {
            workspaces: self.ws_repo.list_in_space(&existing.space_id)?,
        });
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&existing.space_id)?,
        });
        self.events.emit(DomainEvent::ProjectDocsChanged {
            docs: self.doc_repo.list_all_in_space(&existing.space_id)?,
        });
        self.events.emit(DomainEvent::MemoriesChanged {});
        Ok(())
    }
}
