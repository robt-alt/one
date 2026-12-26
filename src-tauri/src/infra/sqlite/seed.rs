use crate::domain::agent::{Agent, CreateAgentInput};
use crate::domain::orchestration::prompt_templates::{load_template, PromptId, PromptLocale};
use crate::domain::settings::UpdateSettingsInput;
use crate::infra::sqlite::agent_repo::AgentRepo;
use crate::infra::sqlite::db::Database;
use crate::infra::sqlite::settings_repo::SettingsRepo;
use crate::infra::sqlite::workspace_repo::WorkspaceRepo;
use crate::shared::error::AppResult;

/// Ensure a real contact named "群管理员" exists and is recorded as `default_admin_agent_id`.
pub fn ensure_default_admin_agent(db: &Database, default_workspace: &str) -> AppResult<Agent> {
    let settings_repo = SettingsRepo::new(db.clone());
    let agent_repo = AgentRepo::new(db.clone());
    let settings = settings_repo.get(default_workspace)?;

    if !settings.default_admin_agent_id.trim().is_empty() {
        if let Some(found) = agent_repo.get(&settings.default_admin_agent_id)? {
            return Ok(found);
        }
    }

    let admin = if let Some(by_name) = agent_repo.get_by_name("群管理员")? {
        by_name
    } else {
        agent_repo.create(&CreateAgentInput {
            name: "群管理员".to_string(),
            provider: if settings.default_admin_provider.is_empty() {
                "agy".to_string()
            } else {
                settings.default_admin_provider.clone()
            },
            title: "coordination".to_string(),
            personality: "理性中立".to_string(),
            avatar_emoji: "👑".to_string(),
            avatar_color: "#d97706".to_string(),
            model: if settings.default_admin_model.is_empty() {
                "gemini-4-hydrogen".to_string()
            } else {
                settings.default_admin_model.clone()
            },
            reasoning_effort: if settings.default_admin_effort.is_empty() {
                "low".to_string()
            } else {
                settings.default_admin_effort.clone()
            },
            role_prompt: load_template(PromptId::SeedAdmin, PromptLocale::ZhCn)
                .trim()
                .to_string(),
            default_cwd: String::new(),
            sandbox_mode: "readonly".to_string(),
            enabled_skills: Vec::new(),
            node_id: String::new(),
        })?
    };

    settings_repo.update(
        &UpdateSettingsInput {
            default_admin_agent_id: Some(admin.id.clone()),
            ..Default::default()
        },
        default_workspace,
    )?;

    Ok(admin)
}

/// Seed minimal baseline state on an empty DB: default workspace + default Group Admin agent.
/// Fresh installations never pre-create persona agents, preset skills, or starter group chats.
pub fn seed_defaults_if_empty(db: &Database, default_cwd: &str) -> AppResult<()> {
    let ws_repo = WorkspaceRepo::new(db.clone());
    ws_repo.ensure_default(default_cwd)?;
    ensure_default_admin_agent(db, default_cwd)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::sqlite::room_repo::RoomRepo;
    use crate::infra::sqlite::vault_repo::VaultRepo;

    #[test]
    fn seed_defaults_creates_only_workspace_and_admin() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Database::open(&tmp.path().join("fresh.sqlite3")).unwrap();

        seed_defaults_if_empty(&db, "/tmp/ws").unwrap();
        // Idempotent on second invocation.
        seed_defaults_if_empty(&db, "/tmp/ws").unwrap();

        let agents = AgentRepo::new(db.clone()).list().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].name, "群管理员");

        let settings = SettingsRepo::new(db.clone()).get("/tmp/ws").unwrap();
        assert_eq!(settings.default_admin_agent_id, agents[0].id);

        assert!(RoomRepo::new(db.clone()).list().unwrap().is_empty());
        assert!(VaultRepo::new(db.clone()).list_skills(false).unwrap().is_empty());
        assert_eq!(WorkspaceRepo::new(db.clone()).list().unwrap().len(), 1);
    }
}
