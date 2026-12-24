use serde::{Deserialize, Serialize};

use crate::domain::agent::Agent;
use crate::domain::message::Message;

/// Maximum number of members sharing the same normalized role in a group chat.
/// Temporarily capped at 1 on `main` until multi-member Role Huddle lands.
pub const MAX_MEMBERS_PER_ROLE: usize = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSession {
    pub provider_session_id: String,
    pub fork_from_session_id: String,
    pub turn_count: i64,
    pub status: String,
    pub last_error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMember {
    #[serde(flatten)]
    pub agent: Agent,
    pub room_nickname: String,
    pub display_name: String,
    pub last_seen_msg_id: i64,
    pub session: RoomSession,
}

impl RoomMember {
    /// Canonical display name inside a room: `display_name` -> `room_nickname` -> `agent.name`.
    pub fn effective_name(&self) -> &str {
        if !self.display_name.trim().is_empty() {
            self.display_name.trim()
        } else if !self.room_nickname.trim().is_empty() {
            self.room_nickname.trim()
        } else {
            self.agent.name.trim()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub cwd: String,
    pub auto_relay: bool,
    pub max_hops: i32,
    pub blackboard: String,
    #[serde(default)]
    pub active_goal: String,
    #[serde(default)]
    pub active_goal_since_msg_id: i64,
    pub user_nickname: String,
    pub avatar_emoji: String,
    pub avatar_color: String,
    pub avatar_url: String,
    pub admin_enabled: bool,
    pub admin_agent_id: String,
    pub admin_agent: Option<Agent>,
    pub admin_provider: String,
    pub admin_model: String,
    pub admin_effort: String,
    pub source_kind: String,
    pub source_session_id: String,
    pub workspace_id: String,
    pub pinned: bool,
    pub paused: bool,
    pub last_read_msg_id: i64,
    pub unread_count: i64,
    #[serde(default)]
    pub dissolved_at: Option<f64>,
    pub created_at: f64,
    pub updated_at: f64,
    pub members: Vec<RoomMember>,
    pub message_count: i64,
    pub last_message: Option<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DissolveRoomResult {
    pub room: Room,
    pub cleaned_sessions: usize,
    pub cancelled_tasks: usize,
}

impl Room {
    /// True when this room is the user's standalone personal memo ("chat with self").
    pub fn is_self_memo(&self) -> bool {
        self.kind == "self"
    }

    /// True when this room has been dissolved into read-only archived history.
    pub fn is_dissolved(&self) -> bool {
        self.dissolved_at.is_some()
    }

    /// Effective label for the human user in this room (room nickname or fallback).
    pub fn effective_user_label<'a>(&'a self, fallback: &'a str) -> &'a str {
        if self.user_nickname.trim().is_empty() {
            fallback
        } else {
            self.user_nickname.trim()
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateRoomInput {
    pub name: String,
    #[serde(default = "default_group_kind")]
    pub kind: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub member_ids: Vec<String>,
    pub auto_relay: Option<bool>,
    pub max_hops: Option<i32>,
    #[serde(default)]
    pub blackboard: String,
    #[serde(default)]
    pub user_nickname: String,
    #[serde(default)]
    pub avatar_emoji: String,
    #[serde(default)]
    pub avatar_color: String,
    #[serde(default)]
    pub avatar_url: String,
    pub admin_enabled: Option<bool>,
    pub admin_agent_id: Option<String>,
    pub admin_provider: Option<String>,
    pub admin_model: Option<String>,
    pub admin_effort: Option<String>,
}

fn default_group_kind() -> String {
    "group".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateRoomInput {
    pub name: Option<String>,
    pub cwd: Option<String>,
    pub workspace_id: Option<String>,
    pub auto_relay: Option<bool>,
    pub max_hops: Option<i32>,
    pub blackboard: Option<String>,
    pub active_goal: Option<String>,
    pub user_nickname: Option<String>,
    pub avatar_emoji: Option<String>,
    pub avatar_color: Option<String>,
    pub avatar_url: Option<String>,
    pub admin_enabled: Option<bool>,
    pub admin_agent_id: Option<String>,
    pub admin_provider: Option<String>,
    pub admin_model: Option<String>,
    pub admin_effort: Option<String>,
    pub pinned: Option<bool>,
    pub paused: Option<bool>,
}
