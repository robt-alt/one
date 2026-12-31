use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::domain::agent::{normalize_role_key, role_label_zh};
use crate::domain::message::{attach_sys_msg, sys_meta, Message, TopicIndexItem};
use crate::domain::room::{
    normalize_chat_mode, CreateRoomInput, DissolveRoomResult, Room, UpdateRoomInput,
    MAX_MEMBERS_PER_ROLE,
};
use crate::infra::providers::adapter::ProbeContext;
use crate::infra::providers::registry::{find_adapter, resolve_default_admin_provider};
use crate::infra::providers::runtime_pool::{chat_slot_key, PersistentRuntimePool};
use crate::infra::sqlite::{
    agent_repo::AgentRepo,
    message_repo::MessageRepo,
    room_repo::{NewRoomRecord, RoomRepo},
    settings_repo::SettingsRepo,
    topic_repo::TopicRepo,
    workspace_repo::WorkspaceRepo,
    Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::default_workspace_dir;

#[derive(Clone)]
pub struct RoomService {
    db: Database,
    room_repo: RoomRepo,
    agent_repo: AgentRepo,
    msg_repo: MessageRepo,
    topic_repo: TopicRepo,
    ws_repo: WorkspaceRepo,
    settings_repo: SettingsRepo,
    events: Arc<dyn EventBus>,
    runtime_pool: Option<Arc<PersistentRuntimePool>>,
}

impl RoomService {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self {
            room_repo: RoomRepo::new(db.clone()),
            agent_repo: AgentRepo::new(db.clone()),
            msg_repo: MessageRepo::new(db.clone()),
            topic_repo: TopicRepo::new(db.clone()),
            ws_repo: WorkspaceRepo::new(db.clone()),
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            events,
            runtime_pool: None,
        }
    }

    pub fn with_runtime_pool(mut self, pool: Arc<PersistentRuntimePool>) -> Self {
        self.runtime_pool = Some(pool);
        self
    }

    pub fn list(&self) -> AppResult<Vec<Room>> {
        let sid = self.db.active_space_id();
        self.list_in_space(&sid)
    }

    pub fn list_in_space(&self, space_id: &str) -> AppResult<Vec<Room>> {
        self.room_repo.list_in_space(space_id)
    }

    pub fn get(&self, room_id: &str) -> AppResult<Room> {
        self.room_repo
            .get(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))
    }

    pub fn list_child_huddles(&self, parent_room_id: &str) -> AppResult<Vec<Room>> {
        self.room_repo.list_child_huddles(parent_room_id)
    }

    pub fn total_unread(&self) -> AppResult<i64> {
        self.room_repo.total_unread()
    }

    /// Ensure the user's standalone pinned Personal Memo ("chat with self") room exists.
    /// Does not belong to any project (`workspace_id = ""`) and starts pinned at top.
    pub fn open_or_create_self_memo(&self) -> AppResult<Room> {
        let sid = self.db.active_space_id();
        self.open_or_create_self_memo_in_space(&sid)
    }

    pub fn open_or_create_self_memo_in_space(&self, space_id: &str) -> AppResult<Room> {
        if let Some(existing) = self.room_repo.find_self_memo_in_space(space_id)? {
            return Ok(existing);
        }

        let fallback = default_workspace_dir();
        let (default_user_nickname, default_admin_provider) = self
            .settings_repo
            .get(&fallback)
            .map(|s| (s.default_user_nickname, s.default_admin_provider))
            .unwrap_or_default();

        let mut room = self.room_repo.create(&NewRoomRecord {
            name: "我的备忘录".to_string(),
            kind: "self".to_string(),
            cwd: String::new(),
            space_id: space_id.to_string(),
            workspace_id: String::new(),
            member_ids: Vec::new(),
            auto_relay: false,
            max_hops: 0,
            pinned: true,
            blackboard: String::new(),
            user_nickname: default_user_nickname,
            avatar_emoji: String::new(),
            avatar_color: String::new(),
            avatar_url: String::new(),
            admin_enabled: false,
            admin_agent_id: String::new(),
            admin_provider: resolve_default_admin_provider(&default_admin_provider),
            admin_model: String::new(),
            admin_effort: String::new(),
            source_kind: String::new(),
            source_session_id: String::new(),
            ..Default::default()
        })?;

        let meta = sys_meta("self_memo_welcome", json!({}));
        let _ = self.msg_repo.add(
            &room.id,
            "system",
            "system",
            "系统",
            "这里是你的个人备忘录，不属于任何项目、默认置顶。随时给自己发灵感、待办、截图或文件，不会唤醒任何 Agent。",
            &[],
            &[],
            &meta,
            None,
        );
        let _ = self.room_repo.mark_read(&room.id, 0);
        if let Some(fresh) = self.room_repo.get(&room.id)? {
            room = fresh;
        }
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&room.space_id)?,
        });
        Ok(room)
    }

    pub fn create(&self, input: &CreateRoomInput) -> AppResult<Room> {
        let sid = self.db.active_space_id();
        self.create_in_space(&sid, input)
    }

    pub fn create_in_space(&self, space_id: &str, input: &CreateRoomInput) -> AppResult<Room> {
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        let default_cwd = if settings.default_workspace.trim().is_empty() {
            fallback.clone()
        } else {
            settings.default_workspace.clone()
        };
        let is_group = input.kind == "group";
        let resolved_chat_mode = if is_group {
            normalize_chat_mode(input.chat_mode.as_deref().unwrap_or("group"))
        } else {
            "group"
        };
        let is_chief = resolved_chat_mode == "chief";
        let chosen_admin_id = input
            .admin_agent_id
            .clone()
            .unwrap_or_else(|| {
                if is_group {
                    settings.default_admin_agent_id.clone()
                } else {
                    String::new()
                }
            });

        let mut member_ids = input.member_ids.clone();
        if is_chief && member_ids.is_empty() {
            // Auto-assemble the Chief's underlying specialist roster up to the per-role cap.
            let mut auto_role_counts: HashMap<&'static str, usize> = HashMap::new();
            for ag in self.agent_repo.list()? {
                if !chosen_admin_id.is_empty() && ag.id == chosen_admin_id {
                    continue;
                }
                let rk = normalize_role_key(&ag.title);
                let cnt = auto_role_counts.entry(rk).or_insert(0);
                if *cnt < MAX_MEMBERS_PER_ROLE {
                    *cnt += 1;
                    member_ids.push(ag.id);
                }
            }
        }
        if is_group
            && !chosen_admin_id.is_empty()
            && !member_ids.iter().any(|id| id == &chosen_admin_id)
            && self.agent_repo.get(&chosen_admin_id)?.is_some()
        {
            member_ids.insert(0, chosen_admin_id.clone());
        }

        // Enforce main-group per-role cap (`MAX_MEMBERS_PER_ROLE = 4`) on non-admin members.
        if is_group {
            let mut seen_ids: HashSet<&str> = HashSet::new();
            let mut role_counts: HashMap<&'static str, usize> = HashMap::new();
            for aid in &member_ids {
                if !seen_ids.insert(aid.as_str()) {
                    continue;
                }
                if !chosen_admin_id.is_empty() && aid == &chosen_admin_id {
                    continue;
                }
                if let Some(ag) = self.agent_repo.get(aid)? {
                    let rk = normalize_role_key(&ag.title);
                    let cnt = role_counts.entry(rk).or_insert(0);
                    *cnt += 1;
                    if *cnt > MAX_MEMBERS_PER_ROLE {
                        return Err(AppError::invalid("room.role_limit_reached")
                            .with_param("role", role_label_zh(rk))
                            .with_param("role_key", rk)
                            .with_param("max", MAX_MEMBERS_PER_ROLE));
                    }
                }
            }
        }

        let target_ws = if !input.workspace_id.trim().is_empty() {
            match self.ws_repo.get(input.workspace_id.trim())? {
                Some(ws) => ws,
                None => self.ws_repo.ensure_default_in_space(space_id, &default_cwd)?,
            }
        } else {
            self.ws_repo.ensure_default_in_space(space_id, &default_cwd)?
        };

        let room_cwd = if !input.cwd.trim().is_empty() {
            input.cwd.trim().to_string()
        } else {
            self.ws_repo.resolve_effective_cwd(&target_ws.id)?
        };

        let mut room = self.room_repo.create(&NewRoomRecord {
            name: input.name.clone(),
            kind: input.kind.clone(),
            chat_mode: resolved_chat_mode.to_string(),
            cwd: room_cwd,
            workspace_id: target_ws.id,
            member_ids,
            auto_relay: input.auto_relay.unwrap_or(if is_chief {
                true
            } else if is_group {
                settings.default_auto_relay
            } else {
                false
            }),
            max_hops: input
                .max_hops
                .unwrap_or(if is_group { settings.default_max_hops } else { 1 }),
            pinned: false,
            blackboard: input.blackboard.clone(),
            user_nickname: if input.user_nickname.trim().is_empty() {
                settings.default_user_nickname.clone()
            } else {
                input.user_nickname.trim().to_string()
            },
            avatar_emoji: input.avatar_emoji.clone(),
            avatar_color: input.avatar_color.clone(),
            avatar_url: input.avatar_url.clone(),
            admin_enabled: input.admin_enabled.unwrap_or(if is_chief {
                true
            } else if is_group {
                settings.default_admin_enabled
            } else {
                false
            }),
            admin_agent_id: chosen_admin_id,
            admin_provider: input
                .admin_provider
                .clone()
                .unwrap_or_else(|| settings.default_admin_provider.clone()),
            admin_model: input
                .admin_model
                .clone()
                .unwrap_or_else(|| settings.default_admin_model.clone()),
            admin_effort: input
                .admin_effort
                .clone()
                .unwrap_or_else(|| settings.default_admin_effort.clone()),
            source_kind: String::new(),
            source_session_id: String::new(),
            role_leads: input.role_leads.clone(),
            ..Default::default()
        })?;

        if room.kind == "group" && !is_chief {
            let names = room
                .members
                .iter()
                .map(|m| m.effective_name())
                .collect::<Vec<_>>()
                .join("、");
            let meta = if names.is_empty() {
                sys_meta("room_created_empty", json!({ "name": room.name }))
            } else {
                sys_meta("room_created", json!({ "name": room.name, "members": names }))
            };
            self.msg_repo.add(
                &room.id,
                "system",
                "system",
                "系统",
                &format!(
                    "已创建群聊「{}」，成员：{}。本群拥有独立上下文，与其他群聊互不串记忆。",
                    room.name,
                    if names.is_empty() { "暂无" } else { &names }
                ),
                &[],
                &[],
                &meta,
                None,
            )?;
            self.room_repo.mark_read(&room.id, 0)?;
            if let Some(fresh) = self.room_repo.get(&room.id)? {
                room = fresh;
            }
        }

        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&room.space_id)?,
        });
        Ok(room)
    }

    pub fn update(&self, room_id: &str, patch: &UpdateRoomInput) -> AppResult<Room> {
        let existing = self.get(room_id)?;
        if existing.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let mut effective = patch.clone();

        if existing.is_self_memo() {
            // Standalone personal memo never binds to any project, cwd, or agent admin.
            effective.workspace_id = Some(String::new());
            effective.cwd = Some(String::new());
            effective.auto_relay = Some(false);
            effective.admin_enabled = Some(false);
            effective.admin_agent_id = Some(String::new());
        } else {
            // Moving a non-cloned room to another workspace strictly inherits that workspace chain's cwd
            // (empty string if the target project and its ancestors bind no local directory).
            if let Some(ref target_ws_id) = patch.workspace_id {
                if !target_ws_id.trim().is_empty() && target_ws_id != &existing.workspace_id {
                    let target_ws = self
                        .ws_repo
                        .get(target_ws_id)?
                        .ok_or_else(|| AppError::not_found("workspace.not_found"))?;
                    if existing.source_kind.is_empty() && patch.cwd.is_none() {
                        effective.cwd = Some(self.ws_repo.resolve_effective_cwd(&target_ws.id)?);
                    }
                }
            }

            // Setting an admin_agent_id guarantees that agent is a member of the room.
            if let Some(ref aid) = patch.admin_agent_id {
                if !aid.trim().is_empty() && self.agent_repo.get(aid)?.is_some() {
                    self.room_repo.add_member(room_id, aid)?;
                }
            }
        }

        let updated = self
            .room_repo
            .update(room_id, &effective)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        let _ = self.room_repo.ensure_role_leads(room_id);
        let updated = self.room_repo.get(room_id)?.unwrap_or(updated);
        if updated.cwd != existing.cwd || updated.workspace_id != existing.workspace_id {
            if let Some(ref pool) = self.runtime_pool {
                pool.evict_room(room_id);
            }
        }
        self.events.emit(DomainEvent::RoomUpdated {
            room: updated.clone(),
        });
        Ok(updated)
    }

    pub fn delete(&self, room_id: &str) -> AppResult<()> {
        let space_id = self
            .room_repo
            .get(room_id)?
            .map(|r| r.space_id)
            .unwrap_or_else(|| self.db.active_space_id());
        if let Some(ref pool) = self.runtime_pool {
            pool.evict_room(room_id);
        }
        if !self.room_repo.delete(room_id)? {
            return Err(AppError::not_found("room.not_found"));
        }
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&space_id)?,
        });
        Ok(())
    }

    /// Identify external CLI sessions that were created exclusively by One inside `room`
    /// (never returning imported source sessions or sessions shared with any other room).
    pub fn collect_dissolvable_sessions(&self, room: &Room) -> Vec<(String, String)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let imported_kind = room.source_kind.trim();
        let imported_sid = room.source_session_id.trim();

        for m in &room.members {
            let sid = m.session.provider_session_id.trim();
            if sid.is_empty() {
                continue;
            }
            if !imported_sid.is_empty() && sid == imported_sid {
                continue;
            }
            let fork_src = m.session.fork_from_session_id.trim();
            if !fork_src.is_empty() && sid == fork_src {
                continue;
            }
            if !imported_kind.is_empty()
                && m.agent.provider.eq_ignore_ascii_case(imported_kind)
                && fork_src.is_empty()
            {
                continue;
            }
            if self
                .room_repo
                .is_session_referenced_outside_room(&room.id, sid)
                .unwrap_or(true)
            {
                continue;
            }
            let key = (m.agent.provider.to_ascii_lowercase(), sid.to_string());
            if seen.insert(key.clone()) {
                out.push(key);
            }
        }
        out
    }

    /// Dissolve a room into permanent read-only archived history, preserving chat history and
    /// all Workbench / Project Space links while cleaning up One-created orphan CLI sessions.
    pub fn dissolve(
        &self,
        room_id: &str,
        runtime_dir: Option<&Path>,
        cancelled_tasks: usize,
    ) -> AppResult<DissolveRoomResult> {
        let room = self.get(room_id)?;
        if room.is_self_memo() {
            return Err(AppError::forbidden("room.self_cannot_dissolve"));
        }
        if room.is_dissolved() {
            return Ok(DissolveRoomResult {
                room,
                cleaned_sessions: 0,
                cancelled_tasks,
            });
        }

        let sessions_to_clean = self.collect_dissolvable_sessions(&room);
        if let Some(ref pool) = self.runtime_pool {
            pool.evict_room(room_id);
        }
        let dissolved = self
            .room_repo
            .dissolve(room_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;

        let fallback = default_workspace_dir();
        let settings = self
            .settings_repo
            .get(&fallback)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&fallback));
        let probe_ctx = ProbeContext {
            sidecar: None,
            runtime_dir,
            ollama_base_url: &settings.ollama_base_url,
            acp_agents: &settings.acp_agents,
            provider_configs: Some(&settings.provider_configs),
        };

        let mut cleaned_sessions = 0usize;
        for (provider, sid) in sessions_to_clean {
            if let Some(adapter) = find_adapter(&provider) {
                if adapter.delete_session(&sid, &probe_ctx) {
                    cleaned_sessions += 1;
                }
            }
        }

        // Cascade dissolution to any active child Role Huddles, OR synchronize huddle state &
        // parent-room progress card when dissolving a child huddle directly.
        let huddle_was_concluded = room.is_huddle() && room.huddle_status == "concluded";
        if room.is_huddle() {
            if !huddle_was_concluded {
                let _ = self.room_repo.update_huddle_state(room_id, "terminated", None);
            }
            if let Some(pmid) = room.parent_msg_id {
                let already_closed = self
                    .msg_repo
                    .get(pmid)
                    .ok()
                    .flatten()
                    .and_then(|m| {
                        m.meta
                            .get("huddle_status")
                            .and_then(|v| v.as_str())
                            .map(|s| matches!(s, "concluded" | "terminated"))
                    })
                    .unwrap_or(false);
                if !already_closed {
                    let lead_name = room
                        .members
                        .iter()
                        .find(|m| m.agent.id == room.huddle_lead_agent_id)
                        .map(|m| m.effective_name().to_string())
                        .unwrap_or_default();
                    let mut patch = serde_json::Map::new();
                    patch.insert("huddle_status".to_string(), json!("terminated"));
                    patch.insert("huddle_wait_reason".to_string(), json!(""));
                    attach_sys_msg(
                        &mut patch,
                        "huddle_card_terminated",
                        json!({ "title": room.name, "lead": lead_name }),
                    );
                    if let Ok(Some(updated_card)) = self.msg_repo.patch_meta(pmid, &patch) {
                        self.events
                            .emit(DomainEvent::MessageUpdated { message: updated_card });
                    }
                }
            }
        } else if let Ok(children) = self.room_repo.list_child_huddles(room_id) {
            for child in children {
                if !child.is_dissolved() {
                    if let Ok(res) = self.dissolve(&child.id, runtime_dir, 0) {
                        cleaned_sessions += res.cleaned_sessions;
                    }
                }
            }
        }

        let (meta, fallback_text) = if room.is_huddle() {
            let lead_name = room
                .members
                .iter()
                .find(|m| m.agent.id == room.huddle_lead_agent_id)
                .map(|m| m.effective_name().to_string())
                .unwrap_or_else(|| "主骨干".to_string());
            if huddle_was_concluded {
                let meta = sys_meta(
                    "huddle_concluded_notice",
                    json!({
                        "lead": lead_name,
                        "cleaned_sessions": cleaned_sessions,
                    }),
                );
                let text = format!(
                    "讨论已收敛，最终结论已由「{lead_name}」汇总回主群，本小群已自动归档为只读记录。"
                );
                (meta, text)
            } else {
                let meta = sys_meta(
                    "huddle_dissolved_notice",
                    json!({
                        "cleaned_sessions": cleaned_sessions,
                    }),
                );
                let text = format!(
                    "角色小群已关闭归档（已清理 {cleaned_sessions} 个外部 CLI 会话）。当前仅支持查阅历史记录。"
                );
                (meta, text)
            }
        } else {
            let meta = sys_meta(
                "room_dissolved",
                json!({
                    "cleaned_sessions": cleaned_sessions,
                    "cancelled_tasks": cancelled_tasks,
                }),
            );
            let text = if cleaned_sessions > 0 {
                format!(
                    "群聊已解散（已自动清理 {cleaned_sessions} 个由 One 创建的外部 CLI 会话）。当前仅支持查阅历史记录、项目文档与工作台关联。"
                )
            } else {
                "群聊已解散。当前仅支持查阅历史记录、项目文档与工作台关联。".to_string()
            };
            (meta, text)
        };
        if let Ok(sys_msg) = self
            .msg_repo
            .add_dissolution_notice(room_id, &fallback_text, &meta)
        {
            self.events
                .emit(DomainEvent::MessageCreated { message: sys_msg });
        }

        let fresh = self.get(room_id).unwrap_or(dissolved);
        self.events
            .emit(DomainEvent::RoomUpdated { room: fresh.clone() });
        self.events.emit(DomainEvent::RoomsChanged {
            rooms: self.room_repo.list_in_space(&fresh.space_id)?,
        });
        Ok(DissolveRoomResult {
            room: fresh,
            cleaned_sessions,
            cancelled_tasks,
        })
    }

    pub fn mark_read(&self, room_id: &str, up_to_msg_id: i64) -> AppResult<Room> {
        let room = self
            .room_repo
            .mark_read(room_id, up_to_msg_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        self.events.emit(DomainEvent::RoomRead {
            room_id: room.id.clone(),
            last_read_msg_id: room.last_read_msg_id,
            unread_count: room.unread_count,
        });
        Ok(room)
    }

    pub fn add_member(&self, room_id: &str, agent_id: &str) -> AppResult<Room> {
        let existing = self.get(room_id)?;
        if existing.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let agent = self
            .agent_repo
            .get(agent_id)?
            .ok_or_else(|| AppError::not_found("agent.not_found"))?;
        let already_in = existing.members.iter().any(|m| m.agent.id == agent_id);
        // Enforce main-group per-role cap (huddle rooms remain open for temporary cross-role guests).
        if !already_in
            && existing.kind == "group"
            && !existing.is_huddle()
            && (existing.admin_agent_id.is_empty() || existing.admin_agent_id != agent_id)
        {
            let target_role = normalize_role_key(&agent.title);
            let current_count = existing
                .members
                .iter()
                .filter(|m| {
                    (existing.admin_agent_id.is_empty() || m.agent.id != existing.admin_agent_id)
                        && normalize_role_key(&m.agent.title) == target_role
                })
                .count();
            if current_count >= MAX_MEMBERS_PER_ROLE {
                return Err(AppError::invalid("room.role_limit_reached")
                    .with_param("role", role_label_zh(target_role))
                    .with_param("role_key", target_role)
                    .with_param("max", MAX_MEMBERS_PER_ROLE));
            }
        }
        let room = self
            .room_repo
            .add_member(room_id, agent_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        let _ = self.room_repo.ensure_role_leads(room_id);
        let meta = sys_meta("member_invited", json!({ "name": agent.name }));
        let sys_msg = self.msg_repo.add(
            room_id,
            "system",
            "system",
            "系统",
            &format!(
                "已邀请「{}」加入本群（独立会话槽位，仅同步本群消息与通用经验技能）。",
                agent.name
            ),
            &[],
            &[],
            &meta,
            None,
        )?;
        self.events
            .emit(DomainEvent::MessageCreated { message: sys_msg });
        let fresh = self.get(room_id).unwrap_or(room);
        self.events
            .emit(DomainEvent::RoomUpdated { room: fresh.clone() });
        Ok(fresh)
    }

    pub fn set_role_lead(&self, room_id: &str, agent_id: &str) -> AppResult<Room> {
        let existing = self.get(room_id)?;
        if existing.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if existing.kind != "group" || existing.is_huddle() {
            return Err(AppError::invalid("room.role_lead_main_group_only"));
        }
        if !existing.admin_agent_id.is_empty() && existing.admin_agent_id == agent_id {
            return Err(AppError::invalid("room.role_lead_cannot_be_admin"));
        }
        if !existing.members.iter().any(|m| m.agent.id == agent_id) {
            return Err(AppError::not_found("room.member_not_found"));
        }
        let room = self
            .room_repo
            .set_role_lead(room_id, agent_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        self.events
            .emit(DomainEvent::RoomUpdated { room: room.clone() });
        Ok(room)
    }

    pub fn set_member_nickname(
        &self,
        room_id: &str,
        agent_id: &str,
        nickname: &str,
    ) -> AppResult<Room> {
        let existing = self.get(room_id)?;
        if existing.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if self.agent_repo.get(agent_id)?.is_none() {
            return Err(AppError::not_found("agent.not_found"));
        }
        let room = self
            .room_repo
            .set_member_nickname(room_id, agent_id, nickname)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        self.events
            .emit(DomainEvent::RoomUpdated { room: room.clone() });
        Ok(room)
    }

    pub fn remove_member(&self, room_id: &str, agent_id: &str) -> AppResult<Room> {
        let fallback = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback)?;
        let room_before = self.get(room_id)?;
        if room_before.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        if room_before.kind == "group"
            && ((!settings.default_admin_agent_id.is_empty()
                && settings.default_admin_agent_id == agent_id)
                || (!room_before.admin_agent_id.is_empty()
                    && room_before.admin_agent_id == agent_id))
        {
            return Err(AppError::forbidden("room.admin_cannot_remove"));
        }
        let agent = self.agent_repo.get(agent_id)?;
        if let Some(ref pool) = self.runtime_pool {
            pool.evict_slot(&chat_slot_key(room_id, agent_id));
        }
        let room = self
            .room_repo
            .remove_member(room_id, agent_id)?
            .ok_or_else(|| AppError::not_found("room.not_found"))?;
        let _ = self.room_repo.ensure_role_leads(room_id);
        if let Some(ag) = agent {
            let meta = sys_meta("member_removed", json!({ "name": ag.name }));
            let sys_msg = self.msg_repo.add(
                room_id,
                "system",
                "system",
                "系统",
                &format!("「{}」已移出本群。", ag.name),
                &[],
                &[],
                &meta,
                None,
            )?;
            self.events
                .emit(DomainEvent::MessageCreated { message: sys_msg });
        }
        let fresh = self.get(room_id).unwrap_or(room);
        self.events
            .emit(DomainEvent::RoomUpdated { room: fresh.clone() });
        Ok(fresh)
    }

    pub fn reset_member_session(&self, room_id: &str, agent_id: &str) -> AppResult<Room> {
        let existing = self.get(room_id)?;
        if existing.is_dissolved() {
            return Err(AppError::forbidden("room.dissolved"));
        }
        let agent = self
            .agent_repo
            .get(agent_id)?
            .ok_or_else(|| AppError::not_found("agent.not_found"))?;
        if let Some(ref pool) = self.runtime_pool {
            pool.evict_slot(&chat_slot_key(room_id, agent_id));
        }
        self.room_repo.reset_session(room_id, agent_id)?;
        let meta = sys_meta("session_reset", json!({ "name": agent.name }));
        let sys_msg = self.msg_repo.add(
            room_id,
            "system",
            "system",
            "系统",
            &format!("已重置「{}」在本群的独立会话上下文（不影响其他群与通用经验）。", agent.name),
            &[],
            &[],
            &meta,
            None,
        )?;
        self.events
            .emit(DomainEvent::MessageCreated { message: sys_msg });
        let fresh = self.get(room_id)?;
        self.events
            .emit(DomainEvent::RoomUpdated { room: fresh.clone() });
        Ok(fresh)
    }

    pub fn list_messages(&self, room_id: &str, after_id: i64, limit: i64) -> AppResult<Vec<Message>> {
        let _ = self.get(room_id)?;
        self.msg_repo.list(room_id, after_id, limit.clamp(1, 500))
    }

    pub fn list_topics(&self, room_id: &str, limit: usize) -> AppResult<Vec<TopicIndexItem>> {
        let _ = self.get(room_id)?;
        self.topic_repo
            .list_room_topics(room_id, None, 0, limit.clamp(1, 60))
    }

    pub fn get_topic_messages(&self, room_id: &str, topic_id: i64) -> AppResult<Vec<Message>> {
        let _ = self.get(room_id)?;
        self.topic_repo.get_topic_messages(room_id, topic_id)
    }
}
