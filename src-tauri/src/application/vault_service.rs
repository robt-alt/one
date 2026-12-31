use std::sync::Arc;

use crate::domain::agent::UpdateAgentInput;
use crate::domain::vault::{
    append_memory_entry_to_skill, format_memory_skill_entry, AdoptMemoryToSkillInput,
    AdoptMemoryToSkillResult, CreateMemoryInput, CreateSkillInput, Memory, Skill,
    UpdateMemoryInput, UpdateSkillInput,
};
use crate::infra::sqlite::{agent_repo::AgentRepo, vault_repo::VaultRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};

#[derive(Clone)]
pub struct VaultService {
    db: Database,
    repo: VaultRepo,
    agent_repo: AgentRepo,
    events: Arc<dyn EventBus>,
}

impl VaultService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            repo: VaultRepo::new(db.clone()),
            agent_repo: AgentRepo::new(db.clone()),
            db,
            events,
        }
    }

    pub fn list_memories(&self, scope: Option<&str>, agent_id: Option<&str>) -> AppResult<Vec<Memory>> {
        let sid = self.db.active_space_id();
        self.list_memories_in_space(&sid, scope, agent_id)
    }

    pub fn list_memories_in_space(
        &self,
        space_id: &str,
        scope: Option<&str>,
        agent_id: Option<&str>,
    ) -> AppResult<Vec<Memory>> {
        self.repo.list_memories_in_space(space_id, scope, agent_id, false)
    }

    pub fn create_memory(&self, input: &CreateMemoryInput) -> AppResult<Memory> {
        let sid = self.db.active_space_id();
        self.create_memory_in_space(&sid, input)
    }

    pub fn create_memory_in_space(
        &self,
        space_id: &str,
        input: &CreateMemoryInput,
    ) -> AppResult<Memory> {
        if input.title.trim().is_empty() || input.content.trim().is_empty() {
            return Err(AppError::invalid("vault.memory_fields_required"));
        }
        let mem = self.repo.create_memory_in_space(space_id, input)?;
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
        self.events.emit(DomainEvent::MemoriesChanged {});
        Ok(updated)
    }

    pub fn delete_skill(&self, skill_id: &str) -> AppResult<()> {
        if !self.repo.delete_skill(skill_id)? {
            return Err(AppError::not_found("vault.skill_not_found"));
        }
        self.events.emit(DomainEvent::SkillsChanged {});
        self.events.emit(DomainEvent::MemoriesChanged {});
        Ok(())
    }

    /// Atomically write an experience (`Memory`) into a reusable `Skill` (appending to an existing
    /// Skill or creating a new one), approve the memory if pending, link `linked_skill_id`/`linked_skill_name`,
    /// and add the Skill to the owning agent's explicit `enabled_skills` allowlist when present.
    pub fn adopt_memory_to_skill(
        &self,
        input: &AdoptMemoryToSkillInput,
    ) -> AppResult<AdoptMemoryToSkillResult> {
        let mem = self
            .repo
            .get_memory(input.mem_id.trim())?
            .ok_or_else(|| AppError::not_found("vault.memory_not_found"))?;

        let entry = format_memory_skill_entry(
            &mem.title,
            &mem.content,
            input.rule_markdown.as_deref(),
        );
        if entry.trim().is_empty() {
            return Err(AppError::invalid("vault.memory_fields_required"));
        }

        let target_skill_id = input
            .skill_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let skill = if let Some(sid) = target_skill_id {
            let existing_skill = self
                .repo
                .get_skill(sid)?
                .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?;
            let next_instructions =
                append_memory_entry_to_skill(&existing_skill.instructions, &entry);
            if next_instructions == existing_skill.instructions.trim() && existing_skill.enabled {
                // Idempotent retry (`A179`): rule entry is already present in this Skill — avoid
                // redundant revision bump or duplicate append.
                existing_skill
            } else {
                self.repo
                    .update_skill(
                        sid,
                        &UpdateSkillInput {
                            instructions: Some(next_instructions),
                            enabled: Some(true),
                            expected_revision: Some(existing_skill.revision),
                            ..Default::default()
                        },
                    )?
                    .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?
            }
        } else {
            let name = input
                .new_skill_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::invalid("vault.skill_name_required"))?;
            // Idempotent retry (`A179`): if a Skill with this exact name already exists and the
            // memory was already linked to it (or already contains the entry), reuse it cleanly.
            let existing_by_name = self
                .repo
                .list_skills(false)?
                .into_iter()
                .find(|s| s.name == name);
            if let Some(existing_skill) = existing_by_name {
                let next_instructions =
                    append_memory_entry_to_skill(&existing_skill.instructions, &entry);
                if next_instructions == existing_skill.instructions.trim() && existing_skill.enabled
                {
                    existing_skill
                } else {
                    self.repo
                        .update_skill(
                            &existing_skill.id,
                            &UpdateSkillInput {
                                instructions: Some(next_instructions),
                                enabled: Some(true),
                                expected_revision: Some(existing_skill.revision),
                                ..Default::default()
                            },
                        )?
                        .ok_or_else(|| AppError::not_found("vault.skill_not_found"))?
                }
            } else {
                let desc = input
                    .new_skill_description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&mem.title);
                self.repo.create_skill(&CreateSkillInput {
                    name: name.to_string(),
                    description: desc.to_string(),
                    instructions: entry,
                    enabled: true,
                })?
            }
        };

        let explicit_action = input
            .review_action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let effective_action = if let Some(act) = explicit_action {
            if !matches!(act, "approve_project" | "approve_global" | "approve_agent") {
                return Err(AppError::invalid("vault.invalid_review_action"));
            }
            Some(act)
        } else if mem.status != "approved" {
            Some(if mem.agent_id.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                "approve_agent"
            } else if !mem.root_workspace_id.trim().is_empty()
                || input
                    .root_workspace_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                "approve_project"
            } else {
                "approve_global"
            })
        } else {
            None
        };

        if let Some(act) = effective_action {
            let _ = self
                .repo
                .review_memory(&mem.id, act, input.root_workspace_id.as_deref())?;
        }

        let updated_mem = self
            .repo
            .set_memory_linked_skill(&mem.id, &skill.id, &skill.name)?
            .ok_or_else(|| AppError::not_found("vault.memory_not_found"))?;

        let mut agent_updated = false;
        if input.bind_agent {
            if let Some(ref aid) = updated_mem.agent_id {
                if let Some(agent) = self.agent_repo.get(aid)? {
                    // Only append to non-empty allowlists (`[]` already grants all enabled skills).
                    if !agent.enabled_skills.is_empty()
                        && !agent.enabled_skills.iter().any(|s| s == &skill.id)
                    {
                        let mut next_skills = agent.enabled_skills;
                        next_skills.push(skill.id.clone());
                        let _ = self.agent_repo.update(
                            aid,
                            &UpdateAgentInput {
                                enabled_skills: Some(next_skills),
                                ..Default::default()
                            },
                        )?;
                        agent_updated = true;
                        self.events.emit(DomainEvent::AgentsChanged {
                            agents: self.agent_repo.list()?,
                        });
                    }
                }
            }
        }

        self.events.emit(DomainEvent::SkillsChanged {});
        self.events.emit(DomainEvent::MemoriesChanged {});
        if let Some(ref rid) = updated_mem.source_room_id {
            if !rid.trim().is_empty() {
                self.events
                    .emit(DomainEvent::RoomMemoryChanged { room_id: rid.clone() });
            }
        }

        Ok(AdoptMemoryToSkillResult {
            memory: updated_mem,
            skill,
            agent_updated,
        })
    }
}

#[cfg(test)]
#[path = "vault_service_tests.rs"]
mod tests;
