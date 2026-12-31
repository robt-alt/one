use std::sync::Arc;

use crate::application::load_capacity_limits_from_db;
use crate::domain::settings::{AppSettings, SyncDefaultNicknameResult, UpdateSettingsInput};
use crate::domain::workspace::UpdateWorkspaceInput;
use crate::infra::providers::registry::is_valid_provider;
use crate::infra::sqlite::{
    room_repo::RoomRepo, settings_repo::SettingsRepo, workspace_repo::WorkspaceRepo, Database,
};
use crate::sessions::SessionManager;
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct SettingsService {
    db: Database,
    settings_repo: SettingsRepo,
    ws_repo: WorkspaceRepo,
    room_repo: RoomRepo,
    events: Arc<dyn EventBus>,
    sessions: Option<SessionManager>,
}

impl SettingsService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            settings_repo: SettingsRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            db,
            events,
            sessions: None,
        }
    }

    pub fn with_session_manager(mut self, sessions: SessionManager) -> Self {
        self.sessions = Some(sessions);
        self
    }

    pub fn get(&self) -> AppResult<AppSettings> {
        let fallback = default_workspace_dir();
        self.settings_repo.get(&fallback)
    }

    pub fn update(&self, patch: &UpdateSettingsInput) -> AppResult<AppSettings> {
        if let Some(ref prov) = patch.default_admin_provider {
            if !is_valid_provider(prov) {
                return Err(
                    AppError::invalid("provider.unsupported").with_param("provider", prov.clone())
                );
            }
        }
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.update(patch, &fallback)?;

        if let Some(ref raw_cwd) = patch.default_workspace {
            let trimmed = raw_cwd.trim();
            if !trimmed.is_empty() {
                let default_ws = self
                    .ws_repo
                    .ensure_default_in_space(crate::domain::space::DEFAULT_SPACE_ID, trimmed)?;
                self.ws_repo.update(
                    &default_ws.id,
                    &UpdateWorkspaceInput {
                        cwd: Some(trimmed.to_string()),
                        ..Default::default()
                    },
                )?;
                self.events.emit(DomainEvent::WorkspacesChanged {
                    workspaces: self
                        .ws_repo
                        .list_in_space(crate::domain::space::DEFAULT_SPACE_ID)?,
                });
                self.events.emit(DomainEvent::RoomsChanged {
                    rooms: self
                        .room_repo
                        .list_in_space(crate::domain::space::DEFAULT_SPACE_ID)?,
                });
            }
        }
        if patch.max_active_sessions.is_some() || patch.default_agent_task_limit.is_some() {
            if let Some(ref sessions) = self.sessions {
                sessions.update_limits(load_capacity_limits_from_db(&self.db));
            }
        }
        self.events.emit(DomainEvent::SettingsChanged {
            settings: settings.clone(),
        });
        Ok(settings)
    }

    pub fn apply_admin_to_all(&self) -> AppResult<usize> {
        let settings = self.get()?;
        let updated = self.room_repo.apply_admin_settings_to_all_groups(
            settings.default_admin_enabled,
            &settings.default_admin_provider,
            &settings.default_admin_model,
            &settings.default_admin_effort,
        )?;
        let active_space = self.db.active_space_id();
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&active_space)?,
        });
        Ok(updated)
    }

    /// Persist the global default user nickname and sync it to all active rooms
    /// that do not have a custom per-room nickname override.
    pub fn set_default_user_nickname(&self, nickname: &str) -> AppResult<SyncDefaultNicknameResult> {
        let fallback = default_workspace_dir();
        let prev = self.settings_repo.get(&fallback)?.default_user_nickname;
        let clean = nickname.trim().to_string();
        let settings = self.settings_repo.update(
            &UpdateSettingsInput {
                default_user_nickname: Some(clean.clone()),
                ..Default::default()
            },
            &fallback,
        )?;
        let synced_rooms = self
            .room_repo
            .sync_default_user_nickname(&prev, &settings.default_user_nickname)?;
        self.events.emit(DomainEvent::SettingsChanged {
            settings: settings.clone(),
        });
        if synced_rooms > 0 {
            self.events.emit(DomainEvent::RoomsChanged {
                rooms: self.room_repo.list()?,
            });
        }
        Ok(SyncDefaultNicknameResult {
            nickname: settings.default_user_nickname,
            synced_rooms,
        })
    }
}

#[cfg(test)]
#[path = "settings_service_tests.rs"]
mod tests;
