use std::collections::HashSet;
use std::sync::Arc;

use crate::application::{
    runtime_interaction_hub::RuntimeInteractionHub, work::WorkService,
};
use crate::domain::{
    room::Room,
    runtime_interaction::RuntimeInteractionRequest,
    settings::UpdateSettingsInput,
    space::{
        CreateSpaceInput, Space, SpaceSnapshot, SpaceSummary, UpdateSpaceInput, DEFAULT_SPACE_ID,
    },
    work::WorkOrder,
};
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::sqlite::{
    project_doc_repo::ProjectDocRepo, room_repo::RoomRepo, settings_repo::SettingsRepo,
    space_repo::SpaceRepo, vault_repo::VaultRepo, work_repo::WorkRepo,
    workspace_repo::WorkspaceRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct SpaceService {
    db: Database,
    space_repo: SpaceRepo,
    ws_repo: WorkspaceRepo,
    room_repo: RoomRepo,
    doc_repo: ProjectDocRepo,
    vault_repo: VaultRepo,
    work_repo: WorkRepo,
    settings_repo: SettingsRepo,
    work_service: WorkService,
    interactions: Arc<RuntimeInteractionHub>,
    runtime_pool: Arc<PersistentRuntimePool>,
    events: Arc<dyn EventBus>,
}

impl SpaceService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Database,
        work_service: WorkService,
        interactions: Arc<RuntimeInteractionHub>,
        runtime_pool: Arc<PersistentRuntimePool>,
        events: Arc<dyn EventBus>,
    ) -> Self {
        Self {
            space_repo: SpaceRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            doc_repo: ProjectDocRepo::new(db.clone()),
            vault_repo: VaultRepo::new(db.clone()),
            work_repo: WorkRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            work_service,
            interactions,
            runtime_pool,
            events,
        }
    }

    pub fn active_space_id(&self) -> String {
        self.db.active_space_id()
    }

    pub fn ensure_default(&self) -> AppResult<Space> {
        self.space_repo.ensure_default()
    }

    pub fn list(&self) -> AppResult<Vec<Space>> {
        self.space_repo.ensure_default()?;
        self.space_repo.list()
    }

    pub fn list_summaries(&self) -> AppResult<Vec<SpaceSummary>> {
        self.space_repo.list_summaries()
    }

    pub fn filter_pending_interactions(
        rooms: &[Room],
        work_orders: &[WorkOrder],
        all_pending: Vec<RuntimeInteractionRequest>,
    ) -> Vec<RuntimeInteractionRequest> {
        let room_ids: HashSet<&str> = rooms.iter().map(|r| r.id.as_str()).collect();
        let order_ids: HashSet<&str> = work_orders.iter().map(|o| o.id.as_str()).collect();
        all_pending
            .into_iter()
            .filter(|req| {
                let has_order = !req.order_id.trim().is_empty();
                let has_room = !req.room_id.trim().is_empty();
                if has_order && order_ids.contains(req.order_id.trim()) {
                    return true;
                }
                if has_room && room_ids.contains(req.room_id.trim()) {
                    return true;
                }
                !has_order && !has_room
            })
            .collect()
    }

    pub fn snapshot_for_space(&self, space_id: &str) -> AppResult<SpaceSnapshot> {
        let sid = space_id.trim();
        let fallback_cwd = if sid == DEFAULT_SPACE_ID {
            let fallback = default_workspace_dir();
            self.settings_repo
                .get(&fallback)
                .map(|s| s.default_workspace)
                .unwrap_or(fallback)
        } else {
            String::new()
        };
        let _ = self.ws_repo.ensure_default_in_space(sid, &fallback_cwd)?;
        let spaces = self.space_repo.list()?;
        let space_summaries = self.space_repo.list_summaries()?;
        let workspaces = self.ws_repo.list_in_space(sid)?;
        let rooms = self.room_repo.list_in_space(sid)?;
        let project_docs = self.doc_repo.list_all_in_space(sid)?;
        let project_doc_proposals = self
            .doc_repo
            .list_proposals_in_space(sid, None, Some("pending"), 200)?;
        let memories = self.vault_repo.list_memories_in_space(sid, None, None, false)?;
        let work_orders = self.work_repo.list_orders_in_space(sid)?;
        let pending_interactions = Self::filter_pending_interactions(
            &rooms,
            &work_orders,
            self.interactions.list_pending(),
        );
        Ok(SpaceSnapshot {
            active_space_id: sid.to_string(),
            spaces,
            space_summaries,
            workspaces,
            rooms,
            project_docs,
            project_doc_proposals,
            memories,
            work_orders,
            pending_interactions,
        })
    }

    fn emit_spaces_changed(&self) {
        if let (Ok(spaces), Ok(space_summaries)) =
            (self.space_repo.list(), self.space_repo.list_summaries())
        {
            self.events.emit(DomainEvent::SpacesChanged {
                spaces,
                space_summaries,
            });
        }
    }

    pub fn create(&self, input: &CreateSpaceInput) -> AppResult<Space> {
        if input.name.trim().is_empty() {
            return Err(AppError::invalid("space.name_required"));
        }
        let created = self.space_repo.create(input)?;
        self.emit_spaces_changed();
        Ok(created)
    }

    pub fn update(&self, space_id: &str, patch: &UpdateSpaceInput) -> AppResult<Space> {
        let Some(updated) = self.space_repo.update(space_id, patch)? else {
            return Err(AppError::not_found("space.not_found"));
        };
        self.emit_spaces_changed();
        Ok(updated)
    }

    pub fn switch(&self, space_id: &str) -> AppResult<SpaceSnapshot> {
        let sid = space_id.trim();
        let Some(target) = self.space_repo.get(sid)? else {
            return Err(AppError::not_found("space.not_found"));
        };
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.update(
            &UpdateSettingsInput {
                active_space_id: Some(target.id.clone()),
                ..Default::default()
            },
            &fallback,
        )?;
        let snapshot = self.snapshot_for_space(&target.id)?;
        self.events.emit(DomainEvent::SettingsChanged { settings });
        self.emit_spaces_changed();
        Ok(snapshot)
    }

    pub fn delete(&self, space_id: &str) -> AppResult<SpaceSnapshot> {
        let sid = space_id.trim();
        let Some(existing) = self.space_repo.get(sid)? else {
            return Err(AppError::not_found("space.not_found"));
        };
        if existing.is_default {
            return Err(AppError::forbidden("space.default_protected"));
        }

        // Stop any active work orders and clear pending runtime interactions/sessions in this space.
        let (room_ids, order_ids) = self.space_repo.list_entity_ids_in_space(&existing.id)?;
        for oid in &order_ids {
            let _ = self.work_service.cancel_order(oid, true);
            self.interactions.cancel_for_order(oid);
        }
        for rid in &room_ids {
            self.interactions.cancel_for_room(rid);
            self.runtime_pool.evict_room(rid);
        }

        let was_active = self.active_space_id() == existing.id;
        self.space_repo.delete_cascade(&existing.id)?;

        let next_active_id = if was_active {
            let fallback = default_workspace_dir();
            let settings = self.settings_repo.update(
                &UpdateSettingsInput {
                    active_space_id: Some(DEFAULT_SPACE_ID.to_string()),
                    ..Default::default()
                },
                &fallback,
            )?;
            self.events.emit(DomainEvent::SettingsChanged { settings });
            DEFAULT_SPACE_ID.to_string()
        } else {
            self.active_space_id()
        };

        let snapshot = self.snapshot_for_space(&next_active_id)?;
        self.emit_spaces_changed();
        Ok(snapshot)
    }
}

#[cfg(test)]
#[path = "space_service_tests.rs"]
mod tests;
