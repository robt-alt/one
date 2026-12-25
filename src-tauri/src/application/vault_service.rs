use std::sync::Arc;

use crate::domain::vault::{
    CreateMemoryInput, CreateSkillInput, Memory, Skill, UpdateMemoryInput, UpdateSkillInput,
};
use crate::infra::sqlite::{vault_repo::VaultRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};

#[derive(Clone)]
pub struct VaultService {
    repo: VaultRepo,
    events: Arc<dyn EventBus>,
}

impl VaultService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            repo: VaultRepo::new(db),
            events,
        }
    }

    pub fn list_memories(&self, scope: Option<&str>, agent_id: Option<&str>) -> AppResult<Vec<Memory>> {
        self.repo.list_memories(scope, agent_id, false)
    }

    pub fn create_memory(&self, input: &CreateMemoryInput) -> AppResult<Memory> {
        if input.title.trim().is_empty() || input.content.trim().is_empty() {
            return Err(AppError::invalid("vault.memory_fields_required"));
        }
        let mem = self.repo.create_memory(input)?;
        self.events.emit(DomainEvent::MemoriesChanged {});
        Ok(mem)
    }

    pub fn update_memory(&self, mem_id: &str, patch: &UpdateMemoryInput) -> AppResult<Memory> {
        let updated = self
            .repo
            .update_memory(mem_id, patch)?
            .ok_or_else(|| AppError::not_found("vault.memory_not_found"))?;
        self.events.emit(DomainEvent::MemoriesChanged {});
        Ok(updated)
    }

    pub fn review_memory(
        &self,
        mem_id: &str,
        action: &str,
        root_workspace_id: Option<&str>,
    ) -> AppResult<Memory> {
        let clean_action = action.trim();
        if !matches!(
            clean_action,
            "approve_project" | "approve_global" | "approve_agent" | "dismiss"
        ) {
            return Err(AppError::invalid("vault.invalid_review_action"));
        }
        let updated = self
            .repo
            .review_memory(mem_id, clean_action, root_workspace_id)?
            .ok_or_else(|| AppError::not_found("vault.memory_not_found"))?;
        self.events.emit(DomainEvent::MemoriesChanged {});
        if let Some(ref rid) = updated.source_room_id {
            if !rid.trim().is_empty() {
                self.events
                    .emit(DomainEvent::RoomMemoryChanged { room_id: rid.clone() });
            }
        }
        Ok(updated)
    }

    pub fn delete_memory(&self, mem_id: &str) -> AppResult<()> {
        if !self.repo.delete_memory(mem_id)? {
            return Err(AppError::not_found("vault.memory_not_found"));
        }
        self.events.emit(DomainEvent::MemoriesChanged {});
        Ok(())
    }

    pub fn list_skills(&self) -> AppResult<Vec<Skill>> {
        self.repo.list_skills(false)
    }

    pub fn create_skill(&self, input: &CreateSkillInput) -> AppResult<Skill> {
        if input.name.trim().is_empty() {
            return Err(AppError::invalid("vault.skill_name_required"));
        }
        let sk = self.repo.create_skill(input)?;
        self.events.emit(DomainEvent::SkillsChanged {});
        Ok(sk)
    }

    pub fn update_skill(&self, skill_id: &str, patch: &UpdateSkillInput) -> AppResult<Skill> {
        let updated = self
            .repo
            .update_skill(skill_id, patch)?
            .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?;
        self.events.emit(DomainEvent::SkillsChanged {});
        Ok(updated)
    }

    pub fn delete_skill(&self, skill_id: &str) -> AppResult<()> {
        if !self.repo.delete_skill(skill_id)? {
            return Err(AppError::not_found("vault.skill_not_found"));
        }
        self.events.emit(DomainEvent::SkillsChanged {});
        Ok(())
    }
}
