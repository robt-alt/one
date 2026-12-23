use serde_json::json;

use crate::domain::agent::{Agent, CreateAgentInput};
use crate::domain::message::sys_meta;
use crate::domain::orchestration::prompt_templates::{load_template, PromptId, PromptLocale};
use crate::domain::room::UpdateRoomInput;
use crate::domain::settings::UpdateSettingsInput;
use crate::domain::vault::CreateSkillInput;
use crate::infra::sqlite::agent_repo::AgentRepo;
use crate::infra::sqlite::db::Database;
use crate::infra::sqlite::message_repo::MessageRepo;
use crate::infra::sqlite::room_repo::{NewRoomRecord, RoomRepo};
use crate::infra::sqlite::settings_repo::SettingsRepo;
use crate::infra::sqlite::vault_repo::VaultRepo;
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

/// Seed starter agents, universal SRP skill, default workspace, and default group on an empty DB.
pub fn seed_defaults_if_empty(db: &Database, default_cwd: &str) -> AppResult<()> {
    let agent_repo = AgentRepo::new(db.clone());
    let ws_repo = WorkspaceRepo::new(db.clone());
    let default_ws = ws_repo.ensure_default(default_cwd)?;

    if agent_repo.count()? > 0 {
        ensure_default_admin_agent(db, default_cwd)?;
        return Ok(());
    }

    let architect = agent_repo.create(&CreateAgentInput {
        name: "架构师".to_string(),
        title: "planning".to_string(),
        personality: "冷静克制".to_string(),
        avatar_emoji: "🧠".to_string(),
        avatar_color: "#1456f0".to_string(),
        provider: "agy".to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: load_template(PromptId::SeedArchitect, PromptLocale::ZhCn)
            .trim()
            .to_string(),
        default_cwd: String::new(),
        sandbox_mode: "safe".to_string(),
        enabled_skills: Vec::new(),
    })?;

    let reviewer = agent_repo.create(&CreateAgentInput {
        name: "审查官".to_string(),
        title: "review".to_string(),
        personality: "严谨犀利".to_string(),
        avatar_emoji: "🔍".to_string(),
        avatar_color: "#7c5cff".to_string(),
        provider: "qodercli".to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: load_template(PromptId::SeedReviewer, PromptLocale::ZhCn)
            .trim()
            .to_string(),
        default_cwd: String::new(),
        sandbox_mode: "readonly".to_string(),
        enabled_skills: Vec::new(),
    })?;

    let coder = agent_repo.create(&CreateAgentInput {
        name: "开发工程师".to_string(),
        title: "execution".to_string(),
        personality: "务实沉稳".to_string(),
        avatar_emoji: "🛠️".to_string(),
        avatar_color: "#10a37f".to_string(),
        provider: "codex".to_string(),
        model: String::new(),
        reasoning_effort: String::new(),
        role_prompt: load_template(PromptId::SeedCoder, PromptLocale::ZhCn)
            .trim()
            .to_string(),
        default_cwd: String::new(),
        sandbox_mode: "safe".to_string(),
        enabled_skills: Vec::new(),
    })?;

    let vault_repo = VaultRepo::new(db.clone());
    vault_repo.create_skill(&CreateSkillInput {
        name: "单一职责拆分".to_string(),
        description: "编写代码或架构设计时，按单一职责原则拆分模块。".to_string(),
        instructions: concat!(
            "代码与文件拆分以单一职责（SRP）为唯一标准：一个文件/类只承担一项清晰、内聚的职责。",
            "不要为了机械行数限制做破坏可读性的拆分。"
        )
        .to_string(),
        enabled: true,
    })?;

    let admin = ensure_default_admin_agent(db, default_cwd)?;
    let room_repo = RoomRepo::new(db.clone());
    let room = room_repo.create(&NewRoomRecord {
        name: "默认协作群（方案 · 审查 · 开发）".to_string(),
        kind: "group".to_string(),
        cwd: default_ws.cwd.clone(),
        workspace_id: default_ws.id,
        member_ids: vec![admin.id.clone(), architect.id, reviewer.id, coder.id],
        auto_relay: true,
        max_hops: 0,
        pinned: true,
        blackboard: "# 当前群黑板\n\n在这里记录本群的方案、已达成决策与待办事项（仅本群可见，不会串到其他群）。".to_string(),
        user_nickname: String::new(),
        avatar_emoji: String::new(),
        avatar_color: String::new(),
        avatar_url: String::new(),
        admin_enabled: true,
        admin_agent_id: admin.id.clone(),
        admin_provider: admin.provider,
        admin_model: admin.model,
        admin_effort: admin.reasoning_effort,
        source_kind: String::new(),
        source_session_id: String::new(),
    })?;
    room_repo.update(
        &room.id,
        &UpdateRoomInput {
            admin_enabled: Some(true),
            admin_agent_id: Some(admin.id),
            ..Default::default()
        },
    )?;

    let msg_repo = MessageRepo::new(db.clone());
    let welcome_meta = sys_meta("welcome", json!({}));
    msg_repo.add(
        &room.id,
        "system",
        "system",
        "系统",
        "欢迎来到 One！已预置群管理员、架构师、审查官与开发工程师，群聊上下文彼此隔离，沉淀的经验与技能全对话通用。",
        &[],
        &[],
        &welcome_meta,
        None,
    )?;
    room_repo.mark_read(&room.id, 0)?;
    Ok(())
}
