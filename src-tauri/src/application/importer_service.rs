use serde_json::{json, Map};
use std::path::Path;
use std::sync::Arc;

use crate::domain::agent::CreateAgentInput;
use crate::domain::harness::{HarnessConversation, HarnessImportInput, HarnessPreview, HarnessSourceMeta};
use crate::domain::message::attach_sys_msg;
use crate::domain::room::Room;
use crate::domain::workspace::CreateWorkspaceInput;
use crate::infra::importer::common::all_source_metas;
use crate::infra::importer::registry::{list_harness_conversations, load_harness_conversation};
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    message_repo::MessageRepo,
    room_repo::{NewRoomRecord, RoomRepo, SessionPatch},
    settings_repo::SettingsRepo,
    workspace_repo::WorkspaceRepo,
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::{default_workspace_dir, normalize_path_str};

#[derive(Clone)]
pub struct ImporterService {
    db: Database,
    agent_repo: AgentRepo,
    room_repo: RoomRepo,
    msg_repo: MessageRepo,
    ws_repo: WorkspaceRepo,
    settings_repo: SettingsRepo,
    events: Arc<dyn EventBus>,
}

impl ImporterService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            agent_repo: AgentRepo::new(db.clone()),
            room_repo: RoomRepo::new(db.clone()),
            msg_repo: MessageRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            events,
        }
    }

    pub fn list(
        &self,
        source: &str,
        query: &str,
        limit: usize,
    ) -> AppResult<(Vec<HarnessConversation>, Vec<HarnessSourceMeta>)> {
        let exclude = self.room_repo.list_known_provider_session_ids()?;
        let imported = self.room_repo.list_imported_source_ids()?;
        let items = list_harness_conversations(source, query, &exclude, &imported, limit.clamp(1, 200));
        Ok((items, all_source_metas()))
    }

    pub fn preview(&self, source: &str, session_id: &str, limit: usize) -> AppResult<HarnessPreview> {
        let (mut prev, _) = load_harness_conversation(source, session_id, limit.clamp(1, 40))?;
        if prev.messages.len() > limit {
            prev.messages = prev.messages.split_off(prev.messages.len() - limit);
        }
        Ok(prev)
    }

    pub fn import_clone(&self, input: &HarnessImportInput) -> AppResult<Room> {
        let (info, msgs) = load_harness_conversation(&input.source, &input.session_id, 80)?;
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        let default_cwd = if settings.default_workspace.trim().is_empty() {
            fallback.clone()
        } else {
            settings.default_workspace.clone()
        };

        // Pick explicitly chosen agent, or matching-provider non-admin contact, or auto-create one.
        let agent = if !input.agent_id.trim().is_empty() {
            self.agent_repo
                .get(input.agent_id.trim())?
                .ok_or_else(|| AppError::not_found("agent.not_found"))?
        } else {
            let all_agents = self.agent_repo.list()?;
            let found = all_agents
                .into_iter()
                .find(|a| a.provider == info.provider && a.id != settings.default_admin_agent_id);
            match found {
                Some(a) => a,
                None => {
                    let base_name = format!("{} 助手", info.label);
                    let mut unique = base_name.clone();
                    let mut n = 2;
                    while self.agent_repo.get_by_name(&unique)?.is_some() {
                        unique = format!("{base_name} {n}");
                        n += 1;
                    }
                    let (emoji, color) = match info.provider.as_str() {
                        "codex" => ("🛠️", "#10a37f"),
                        "qodercli" => ("🔍", "#7c5cff"),
                        _ => ("🧠", "#1456f0"),
                    };
                    let created = self.agent_repo.create(&CreateAgentInput {
                        name: unique,
                        provider: info.provider.clone(),
                        title: format!("{} 对话分支", info.label),
                        personality: "务实沉稳".to_string(),
                        avatar_emoji: emoji.to_string(),
                        avatar_color: color.to_string(),
                        model: String::new(),
                        reasoning_effort: String::new(),
                        role_prompt: String::new(),
                        default_cwd: info.cwd.clone(),
                        sandbox_mode: "safe".to_string(),
                        enabled_skills: Vec::new(),
                        node_id: String::new(),
                        max_parallel_tasks: None,
                    })?;
                    self.events.emit(DomainEvent::AgentsChanged {
                        agents: self.agent_repo.list()?,
                    });
                    created
                }
            }
        };

        // Resolve target workspace:
        // 1) Explicit workspace_id
        // 2) Explicit workspace_cwd (or original conversation cwd when no workspace_id was chosen):
        //    match existing workspace by normalized cwd, or auto-create a new workspace if missing.
        // 3) Fallback to default workspace.
        let active_space = self.db.active_space_id();
        let default_ws = self.ws_repo.ensure_default_in_space(&active_space, &default_cwd)?;
        let default_norm = normalize_path_str(&default_cwd);
        let desired_cwd = if !input.workspace_cwd.trim().is_empty() {
            input.workspace_cwd.trim().to_string()
        } else if input.workspace_id.trim().is_empty() && !info.cwd.trim().is_empty() {
            info.cwd.trim().to_string()
        } else {
            String::new()
        };

        let target_ws = if !input.workspace_id.trim().is_empty() {
            self.ws_repo
                .get(input.workspace_id.trim())?
                .unwrap_or_else(|| default_ws.clone())
        } else if !desired_cwd.is_empty() {
            let norm = normalize_path_str(&desired_cwd);
            let existing_list = self.ws_repo.list()?;
            if let Some(found) = existing_list
                .iter()
                .find(|w| !w.cwd.is_empty() && normalize_path_str(&w.cwd) == norm)
            {
                found.clone()
            } else if norm == default_norm {
                default_ws
            } else {
                let raw_name = Path::new(&desired_cwd)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        let p = info.project_name.trim();
                        if p.is_empty() { None } else { Some(p.to_string()) }
                    })
                    .unwrap_or_else(|| "导入空间".to_string());
                let mut unique_name = raw_name.clone();
                let mut suffix = 2;
                while existing_list.iter().any(|w| w.name == unique_name) {
                    unique_name = format!("{raw_name} ({suffix})");
                    suffix += 1;
                }
                let created = self.ws_repo.create_in_space(
                    &active_space,
                    &CreateWorkspaceInput {
                        name: unique_name,
                        cwd: desired_cwd.clone(),
                        description: String::new(),
                        parent_id: String::new(),
                        ..Default::default()
                    },
                    &default_cwd,
                )?;
                self.events.emit(DomainEvent::WorkspacesChanged {
                    workspaces: self.ws_repo.list_in_space(&created.space_id)?,
                });
                created
            }
        } else {
            default_ws
        };

        let room_cwd = if !desired_cwd.is_empty() {
            desired_cwd
        } else if !info.cwd.trim().is_empty() {
            info.cwd.clone()
        } else if !target_ws.cwd.trim().is_empty() {
            target_ws.cwd.clone()
        } else {
            default_cwd
        };
        let room_name = if !input.room_name.trim().is_empty() {
            input.room_name.trim().to_string()
        } else if !info.title.trim().is_empty() {
            info.title.trim().to_string()
        } else {
            agent.name.clone()
        };

        let room = self.room_repo.create(&NewRoomRecord {
            name: room_name,
            kind: "dm".to_string(),
            cwd: room_cwd,
            workspace_id: target_ws.id,
            member_ids: vec![agent.id.clone()],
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
            admin_provider: "agy".to_string(),
            admin_model: String::new(),
            admin_effort: String::new(),
            source_kind: input.source.clone(),
            source_session_id: input.session_id.clone(),
            ..Default::default()
        })?;

        let clone_note = if info.supports_native_fork {
            format!(
                "已从 {} 克隆分支「{}」（原对话不受影响；你发第一条新消息时将通过原生分支续接上下文）。",
                info.label, info.title
            )
        } else {
            format!(
                "已从 {} 克隆分支「{}」（原对话不受影响；已还原历史对话，你发第一条新消息时将自动注入上下文建立独立分支）。",
                info.label, info.title
            )
        };
        let mut banner_meta = Map::new();
        banner_meta.insert("is_import_banner".to_string(), json!(true));
        banner_meta.insert("source_kind".to_string(), json!(input.source));
        banner_meta.insert("source_session_id".to_string(), json!(input.session_id));
        attach_sys_msg(
            &mut banner_meta,
            if info.supports_native_fork {
                "import_native_fork"
            } else {
                "import_context_clone"
            },
            json!({ "source": info.label, "title": info.title }),
        );
        self.msg_repo.add(
            &room.id,
            "system",
            "system",
            "系统",
            &clone_note,
            &[],
            &[],
            &banner_meta,
            None,
        )?;

        let mut last_imported_id = 0i64;
        for m in &msgs {
            let is_user = m.role == "user";
            let mut meta = Map::new();
            meta.insert("imported".to_string(), json!(true));
            if !is_user {
                meta.insert("provider".to_string(), json!(agent.provider));
                meta.insert("avatar_emoji".to_string(), json!(agent.avatar_emoji));
                meta.insert("avatar_color".to_string(), json!(agent.avatar_color));
                meta.insert("title".to_string(), json!(agent.title));
            }
            let saved = self.msg_repo.add(
                &room.id,
                if is_user { "user" } else { "agent" },
                if is_user { "user" } else { &agent.id },
                if is_user { "我" } else { &agent.name },
                &m.content,
                &[],
                &[],
                &meta,
                if m.created_at > 0.0 {
                    Some(m.created_at)
                } else {
                    None
                },
            )?;
            last_imported_id = saved.id;
        }

        self.room_repo.update_session(
            &room.id,
            &agent.id,
            &SessionPatch {
                provider_session_id: Some(String::new()),
                fork_from_session_id: Some(if info.supports_native_fork {
                    input.session_id.clone()
                } else {
                    String::new()
                }),
                status: Some("idle".to_string()),
                last_error: Some(String::new()),
                last_seen_msg_id: Some(last_imported_id),
                ..Default::default()
            },
        )?;
        if last_imported_id > 0 {
            self.room_repo.mark_read(&room.id, last_imported_id)?;
        }

        let fresh = self.room_repo.get(&room.id)?.unwrap_or(room);
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&fresh.space_id)?,
        });
        Ok(fresh)
    }
}
