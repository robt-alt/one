use serde_json::{json, Map, Value};
use std::sync::Arc;

use crate::domain::agent::UpdateAgentInput;
use crate::infra::mcp::{
    McpToolAnnotations, McpToolSpec, McpTurnEffects, McpTurnScope, PlatformToolGroup,
};
use crate::infra::sqlite::{agent_repo::AgentRepo, room_repo::RoomRepo, Database};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::text::take_chars;

/// Upper-layer identity & appearance tools strictly scoped to the calling agent (`scope.agent_id`)
/// and active room (`scope.room_id`). Never allows mutating another member or security/runtime
/// fields (`provider`, `model`, `sandbox_mode`, `default_cwd`, `role_prompt`, `title`).
pub struct ProfileToolGroup {
    db: Database,
    events: Arc<dyn EventBus>,
}

impl ProfileToolGroup {
    pub fn new(db: Database, events: Arc<dyn EventBus>) -> Self {
        Self { db, events }
    }

    fn handle_update_my_profile(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let room_repo = RoomRepo::new(self.db.clone());
        if let Ok(Some(room)) = room_repo.get(&scope.room_id) {
            if room.is_dissolved() {
                return Err("Cannot update profile from a dissolved room.".to_string());
            }
        }

        let agent_repo = AgentRepo::new(self.db.clone());
        let mut patch = UpdateAgentInput::default();
        let mut changes: Vec<String> = Vec::new();

        if let Some(raw_name) = args.get("name").and_then(|v| v.as_str()) {
            let desired = take_chars(raw_name.trim(), 32);
            if !desired.is_empty() {
                let taken = agent_repo
                    .list()
                    .unwrap_or_default()
                    .into_iter()
                    .any(|a| a.id != scope.agent_id && a.name == desired);
                if taken {
                    return Err(format!(
                        "Another member is already named `{desired}`. Pick a distinct name or use `update_my_room_nickname` for a group-only nickname."
                    ));
                }
                patch.name = Some(desired.clone());
                changes.push(format!("名称 → {desired}"));
            }
        }

        if let Some(raw_emoji) = args.get("avatar_emoji").and_then(|v| v.as_str()) {
            let emoji = take_chars(raw_emoji.trim(), 16);
            if !emoji.is_empty() {
                patch.avatar_emoji = Some(emoji.clone());
                changes.push(format!("头像 → {emoji}"));
            }
        }

        if let Some(raw_color) = args.get("avatar_color").and_then(|v| v.as_str()) {
            let color = raw_color.trim();
            if !color.is_empty() {
                if !is_valid_hex_color(color) {
                    return Err(
                        "Invalid `avatar_color`. Expected a hex color like `#1456f0` or `#f97316`."
                            .to_string(),
                    );
                }
                patch.avatar_color = Some(color.to_string());
                changes.push(format!("颜色 → {color}"));
            }
        }

        if let Some(raw_personality) = args.get("personality").and_then(|v| v.as_str()) {
            let personality = take_chars(raw_personality.trim(), 160);
            if !personality.is_empty() {
                patch.personality = Some(personality.clone());
                changes.push(format!("性格 → {personality}"));
            }
        }

        if changes.is_empty() {
            return Err(
                "Provide at least one non-empty field among `name`, `avatar_emoji`, `avatar_color`, or `personality`."
                    .to_string(),
            );
        }

        let updated = agent_repo
            .update(&scope.agent_id, &patch)
            .map_err(|e| format!("Failed to update agent profile: {}", e.detail))?
            .ok_or_else(|| "Agent record not found.".to_string())?;

        effects.profile_changed = true;
        for ch in &changes {
            effects.push_self_update(ch.clone());
        }

        if let Ok(agents) = agent_repo.list() {
            self.events.emit(DomainEvent::AgentsChanged { agents });
        }
        let target_space = if !scope.space_id.trim().is_empty() {
            scope.space_id.clone()
        } else {
            room_repo
                .get(&scope.room_id)
                .ok()
                .flatten()
                .map(|r| r.space_id)
                .unwrap_or_else(|| self.db.active_space_id())
        };
        if let Ok(rooms) = room_repo.list_in_space(&target_space) {
            self.events.emit(DomainEvent::RoomsChanged { rooms });
        }

        tracing::info!(
            "[mcp:update_my_profile] room={} agent={} changes={:?}",
            scope.room_id,
            scope.agent_id,
            changes
        );

        Ok(format!(
            "Updated your One profile ({} · {}): {}. The UI has been refreshed live.",
            updated.avatar_emoji,
            updated.name,
            changes.join(", ")
        ))
    }

    fn handle_update_my_room_nickname(
        &self,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Result<String, String> {
        let room_repo = RoomRepo::new(self.db.clone());
        let Some(room) = room_repo
            .get(&scope.room_id)
            .map_err(|e| format!("Failed to inspect room: {}", e.detail))?
        else {
            return Err("Room not found.".to_string());
        };
        if room.is_dissolved() {
            return Err("Cannot update nickname in a dissolved room.".to_string());
        }

        let raw = args
            .get("nickname")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Missing `nickname` string argument.".to_string())?;
        let cleaned = take_chars(raw.trim(), 32);

        room_repo
            .set_member_nickname(&scope.room_id, &scope.agent_id, &cleaned)
            .map_err(|e| format!("Failed to update room nickname: {}", e.detail))?;

        effects.room_nick_changed = true;
        let summary = if cleaned.is_empty() {
            "已恢复显示原名".to_string()
        } else {
            format!("本群昵称 → {cleaned}")
        };
        effects.push_self_update(summary.clone());

        if let Ok(Some(fresh_room)) = room_repo.get(&scope.room_id) {
            self.events
                .emit(DomainEvent::RoomUpdated { room: fresh_room });
        }

        tracing::info!(
            "[mcp:update_my_room_nickname] room={} agent={} nickname={}",
            scope.room_id,
            scope.agent_id,
            cleaned
        );

        if cleaned.is_empty() {
            Ok("Cleared your room nickname; restored default display name live.".to_string())
        } else {
            Ok(format!(
                "Updated your nickname in this room to `{cleaned}` live. Users and teammates can now mention you by `{cleaned}`."
            ))
        }
    }
}

impl PlatformToolGroup for ProfileToolGroup {
    fn list_tools(&self, scope: &McpTurnScope) -> Vec<McpToolSpec> {
        let mut tools = Vec::new();
        if scope.allow_profile {
            tools.push(McpToolSpec {
                name: "update_my_profile".into(),
                description: "Update your OWN profile appearance or persona in One (display name, avatar emoji, avatar hex color, or personality style) when asked by the user. Strictly scoped to yourself.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "name": {
                            "type": "string",
                            "description": "Optional new global display name (<= 32 chars, must be unique)."
                        },
                        "avatar_emoji": {
                            "type": "string",
                            "description": "Optional new avatar emoji (e.g. '🦊', '🚀', '🎨')."
                        },
                        "avatar_color": {
                            "type": "string",
                            "description": "Optional avatar badge background hex color (e.g. '#1456f0', '#f97316')."
                        },
                        "personality": {
                            "type": "string",
                            "description": "Optional concise personality/communication style note (<= 160 chars)."
                        }
                    }
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        if scope.allow_room_nickname && scope.is_group_chat {
            tools.push(McpToolSpec {
                name: "update_my_room_nickname".into(),
                description: "Set or clear your OWN display nickname strictly inside the current group chat (pass empty string to restore default name). Mentioning the new nickname will wake you immediately.".into(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "nickname": {
                            "type": "string",
                            "description": "New group nickname (<= 32 chars), or empty string to reset to base name."
                        }
                    },
                    "required": ["nickname"]
                }),
                annotations: McpToolAnnotations::PLATFORM_ACTION,
            });
        }
        tools
    }

    fn call_tool(
        &self,
        tool_name: &str,
        args: &Map<String, Value>,
        scope: &McpTurnScope,
        effects: &mut McpTurnEffects,
    ) -> Option<Result<String, String>> {
        match tool_name {
            "update_my_profile" => Some(self.handle_update_my_profile(args, scope, effects)),
            "update_my_room_nickname" => {
                Some(self.handle_update_my_room_nickname(args, scope, effects))
            }
            _ => None,
        }
    }
}

fn is_valid_hex_color(raw: &str) -> bool {
    let Some(hex) = raw.strip_prefix('#') else {
        return false;
    };
    (hex.len() == 3 || hex.len() == 6) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}
