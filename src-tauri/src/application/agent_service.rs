use std::sync::Arc;

use crate::application::load_capacity_limits_from_db;
use crate::domain::agent::{normalize_role_key, Agent, CreateAgentInput, UpdateAgentInput};
use crate::domain::room::Room;
use crate::infra::providers::registry::{is_valid_provider, resolve_default_admin_provider};
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    room_repo::{NewRoomRecord, RoomRepo},
    settings_repo::SettingsRepo,
    workspace_repo::WorkspaceRepo,
    Database,
};
use crate::sessions::SessionManager;
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct AgentService {
    db: Database,
    agent_repo: AgentRepo,
    room_repo: RoomRepo,
    ws_repo: WorkspaceRepo,
    settings_repo: SettingsRepo,
    events: Arc<dyn EventBus>,
    runtime_pool: Option<Arc<PersistentRuntimePool>>,
    sessions: Option<SessionManager>,
}

impl AgentService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            agent_repo: AgentRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            events,
            runtime_pool: None,
            sessions: None,
        }
    }

    pub fn with_runtime_pool(mut self, pool: Arc<PersistentRuntimePool>) -> Self {
        self.runtime_pool = Some(pool);
        self
    }

    pub fn with_session_manager(mut self, sessions: SessionManager) -> Self {
        self.sessions = Some(sessions);
        self
    }

    fn refresh_session_limits(&self) {
        if let Some(ref sessions) = self.sessions {
            sessions.update_limits(load_capacity_limits_from_db(&self.db));
        }
    }

    pub fn list(&self) -> AppResult<Vec<Agent>> {
        self.agent_repo.list()
    }

    pub fn list_ephemeral_by_order(&self, order_id: &str) -> AppResult<Vec<Agent>> {
        self.agent_repo.list_ephemeral_by_order(order_id)
    }

    /// Promote a task-scoped ephemeral agent into the permanent roster, preserving its ID,
    /// historical task provenance, and distilled memories.
    pub fn promote_ephemeral(
        &self,
        agent_id: &str,
        preferred_name: Option<&str>,
    ) -> AppResult<Agent> {
        let promoted = self
            .agent_repo
            .promote_ephemeral(agent_id, preferred_name)?
            .ok_or_else(|| AppError::not_found("agent.not_found"))?;
        self.events.emit(DomainEvent::AgentsChanged {
            agents: self.agent_repo.list()?,
        });
        Ok(promoted)
    }

    pub fn create(&self, input: &CreateAgentInput) -> AppResult<Agent> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::invalid("agent.name_required"));
        }
        if !is_valid_provider(&input.provider) {
            return Err(
                AppError::invalid("provider.unsupported").with_param("provider", input.provider.clone())
            );
        }
        if self.agent_repo.get_by_name(name)?.is_some() {
            return Err(AppError::conflict("agent.name_duplicate").with_param("name", name));
        }
        let mut normalized = input.clone();
        normalized.title = normalize_role_key(&input.title).to_string();
        let agent = self.agent_repo.create(&normalized)?;
        if agent.max_parallel_tasks.is_some() {
            self.refresh_session_limits();
        }
        self.events.emit(DomainEvent::AgentsChanged {
            agents: self.agent_repo.list()?,
        });
        Ok(agent)
    }

    pub fn update(&self, agent_id: &str, patch: &UpdateAgentInput) -> AppResult<Agent> {
        if self.agent_repo.get(agent_id)?.is_none() {
            return Err(AppError::not_found("agent.not_found"));
        }
        if let Some(ref prov) = patch.provider {
            if !is_valid_provider(prov) {
                return Err(
                    AppError::invalid("provider.unsupported").with_param("provider", prov.clone())
                );
            }
        }
        if let Some(ref raw_name) = patch.name {
            let trimmed = raw_name.trim();
            if !trimmed.is_empty() {
                if let Some(other) = self.agent_repo.get_by_name(trimmed)? {
                    if other.id != agent_id {
                        return Err(
                            AppError::conflict("agent.name_duplicate").with_param("name", trimmed)
                        );
                    }
                }
            }
        }
        let mut normalized_patch = patch.clone();
        if let Some(ref raw_title) = patch.title {
            normalized_patch.title = Some(normalize_role_key(raw_title).to_string());
        }
        let updated = self
            .agent_repo
            .update(agent_id, &normalized_patch)?
            .ok_or_else(|| AppError::not_found("agent.not_found"))?;
        if normalized_patch.title.is_some() {
            let _ = self.room_repo.ensure_role_leads_for_agent(agent_id);
        }
        if patch.provider.is_some()
            || patch.model.is_some()
            || patch.reasoning_effort.is_some()
            || patch.sandbox_mode.is_some()
            || patch.role_prompt.is_some()
            || patch.default_cwd.is_some()
        {
            if let Some(ref pool) = self.runtime_pool {
                pool.evict_agent(agent_id);
            }
        }
        if patch.max_parallel_tasks.is_some() {
            self.refresh_session_limits();
        }
        self.events.emit(DomainEvent::AgentsChanged {
            agents: self.agent_repo.list()?,
        });
        let active_space = self.db.active_space_id();
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&active_space)?,
        });
        Ok(updated)
    }

    pub fn delete(&self, agent_id: &str) -> AppResult<()> {
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        if !settings.default_admin_agent_id.is_empty() && settings.default_admin_agent_id == agent_id {
            return Err(AppError::forbidden("agent.default_admin_protected"));
        }
        let affected_groups = self
            .room_repo
            .list_main_group_ids_for_agent(agent_id)
            .unwrap_or_default();
        if !self.agent_repo.delete(agent_id)? {
            return Err(AppError::not_found("agent.not_found"));
        }
        if let Some(ref pool) = self.runtime_pool {
            pool.evict_agent(agent_id);
        }
        self.refresh_session_limits();
        for rid in affected_groups {
            let _ = self.room_repo.ensure_role_leads(&rid);
        }
        self.events.emit(DomainEvent::AgentsChanged {
            agents: self.agent_repo.list()?,
        });
        let active_space = self.db.active_space_id();
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&active_space)?,
        });
        Ok(())
    }

    pub fn open_or_create_dm(&self, agent_id: &str, workspace_id: &str) -> AppResult<Room> {
        let sid = self.db.active_space_id();
        self.open_or_create_dm_in_space(&sid, agent_id, workspace_id)
    }

    pub fn open_or_create_dm_in_space(
        &self,
        space_id: &str,
        agent_id: &str,
        workspace_id: &str,
    ) -> AppResult<Room> {
        let agent = self
            .agent_repo
            .get(agent_id)?
            .ok_or_else(|| AppError::not_found("agent.not_found"))?;
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        let default_cwd = if settings.default_workspace.trim().is_empty() {
            fallback.clone()
        } else {
            settings.default_workspace.clone()
        };
        let default_ws = self.ws_repo.ensure_default_in_space(space_id, &default_cwd)?;
        let requested_ws = if !workspace_id.trim().is_empty() {
            self.ws_repo.get(workspace_id.trim())?
        } else {
            None
        };

        let (target_ws, dm_cwd) = if let Some(ws) = requested_ws {
            if let Some(existing) = self
                .room_repo
                .find_dm_room_in_space(agent_id, &ws.id, &ws.space_id)?
            {
                return Ok(existing);
            }
            let cwd = if !ws.cwd.trim().is_empty() {
                ws.cwd.clone()
            } else if !agent.default_cwd.trim().is_empty() {
                agent.default_cwd.clone()
            } else {
                fallback
            };
            (ws, cwd)
        } else {
            if let Some(existing) = self
                .room_repo
                .find_dm_room_in_space(agent_id, "", &default_ws.space_id)?
            {
                return Ok(existing);
            }
            let cwd = if !agent.default_cwd.trim().is_empty() {
                agent.default_cwd.clone()
            } else if !default_ws.cwd.trim().is_empty() {
                default_ws.cwd.clone()
            } else {
                fallback
            };
            (default_ws, cwd)
        };

        let target_space = target_ws.space_id.clone();
        let room = self.room_repo.create(&NewRoomRecord {
            name: agent.name,
            kind: "dm".to_string(),
            cwd: dm_cwd,
            space_id: target_space.clone(),
            workspace_id: target_ws.id,
            member_ids: vec![agent_id.to_string()],
            auto_relay: false,
            max_hops: 1,
            pinned: false,
            blackboard: String::new(),
            user_nickname: settings.default_user_nickname.clone(),
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            avatar_url: String::new(),
            admin_enabled: false,
            admin_agent_id: String::new(),
            admin_provider: resolve_default_admin_provider(&settings.default_admin_provider),
            admin_model: String::new(),
            admin_effort: String::new(),
            source_kind: String::new(),
            source_session_id: String::new(),
            ..Default::default()
        })?;
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&room.space_id)?,
        });
        Ok(room)
    }
}
