use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::domain::agent::{normalize_role_key, Agent};
use crate::domain::message::Message;
use crate::domain::usage::SessionUsage;

/// Maximum number of non-admin members sharing the same normalized role in a main group.
pub const MAX_MEMBERS_PER_ROLE: usize = 4;
/// Canonical `huddle_role_key` marker for a cross-role Role Lead huddle (participants span >=2 roles).
pub const CROSS_ROLE_HUDDLE_KEY: &str = "cross_role";
/// Maximum number of invited participants (excluding the chairing Role Lead) in a huddle.
pub const MAX_HUDDLE_INVITEES: usize = 4;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoomSession {
    pub provider_session_id: String,
    pub fork_from_session_id: String,
    pub turn_count: i64,
    pub status: String,
    pub last_error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_usage: Option<SessionUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomMember {
    #[serde(flatten)]
    pub agent: Agent,
    pub room_nickname: String,
    pub display_name: String,
    #[serde(default)]
    pub is_role_lead: bool,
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

/// Read-only main-group context scope explicitly authorized by the Role Lead when opening a huddle.
/// Enforced deterministically at the Rust/MCP layer so huddle peers stay focused on what the Lead
/// handed over instead of randomly rummaging through unrelated main-group docs, reports, or chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HuddleContextScope {
    /// Authorized main-group room document IDs (validated strictly inside `parent_room_id`).
    #[serde(default)]
    pub room_doc_ids: Vec<i64>,
    /// Authorized main-group stage report / weekly rollup journal IDs (validated strictly inside `parent_room_id`).
    #[serde(default)]
    pub journal_ids: Vec<String>,
    /// Authorized inclusive main-group message ID windows `(start_msg_id, end_msg_id)`.
    #[serde(default)]
    pub message_ranges: Vec<(i64, i64)>,
}

impl HuddleContextScope {
    pub fn is_empty(&self) -> bool {
        self.room_doc_ids.is_empty()
            && self.journal_ids.is_empty()
            && self.message_ranges.is_empty()
    }

    pub fn allows_room_doc(&self, doc_id: i64) -> bool {
        doc_id > 0 && self.room_doc_ids.contains(&doc_id)
    }

    pub fn allows_journal(&self, journal_id: &str) -> bool {
        let jid = journal_id.trim();
        !jid.is_empty() && self.journal_ids.iter().any(|allowed| allowed == jid)
    }

    pub fn allows_message_range(&self, start_msg_id: i64, end_msg_id: i64) -> bool {
        if start_msg_id <= 0 || end_msg_id < start_msg_id {
            return false;
        }
        self.message_ranges
            .iter()
            .any(|&(a, b)| start_msg_id >= a && end_msg_id <= b)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Room {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// Front-end presentation & routing envelope: `"chief"` (single-entry My Chief) or `"group"` (explicit multi-agent team).
    #[serde(default = "default_chat_mode")]
    pub chat_mode: String,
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
    #[serde(default)]
    pub space_id: String,
    pub workspace_id: String,
    pub pinned: bool,
    pub paused: bool,
    pub last_read_msg_id: i64,
    pub unread_count: i64,
    #[serde(default)]
    pub dissolved_at: Option<f64>,
    /// Parent main group ID when this room is a Role Huddle (`""` for top-level rooms).
    #[serde(default)]
    pub parent_room_id: String,
    /// Message ID of the Huddle Progress Card in `parent_room_id`.
    #[serde(default)]
    pub parent_msg_id: Option<i64>,
    /// Canonical role key represented by this Role Huddle (e.g. `"execution"`).
    #[serde(default)]
    pub huddle_role_key: String,
    /// Agent ID of the Role Lead chairing this Role Huddle.
    #[serde(default)]
    pub huddle_lead_agent_id: String,
    /// Huddle lifecycle state: `""` (not a huddle) | `"active"` | `"awaiting_human"` | `"concluded"` | `"terminated"`.
    #[serde(default)]
    pub huddle_status: String,
    /// Lead-authorized read-only main-group context scope for this Role Huddle.
    #[serde(default)]
    pub huddle_context_scope: HuddleContextScope,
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
    /// True when this room is presented as the single-entry "My Chief" workbench.
    pub fn is_chief_mode(&self) -> bool {
        self.chat_mode == "chief"
    }

    /// True when this room is the user's standalone personal memo ("chat with self").
    pub fn is_self_memo(&self) -> bool {
        self.kind == "self"
    }

    /// True when this room has been dissolved into read-only archived history.
    pub fn is_dissolved(&self) -> bool {
        self.dissolved_at.is_some()
    }

    /// True when this room is a child Role Huddle spawned under a top-level main group.
    pub fn is_huddle(&self) -> bool {
        !self.parent_room_id.trim().is_empty()
    }

    /// True when this room is a live Role Huddle still accepting discussion or awaiting human input.
    pub fn is_active_huddle(&self) -> bool {
        self.is_huddle()
            && !self.is_dissolved()
            && matches!(self.huddle_status.as_str(), "active" | "awaiting_human")
    }

    /// True when this Role Huddle is currently paused awaiting a human decision.
    pub fn is_huddle_awaiting_human(&self) -> bool {
        self.is_huddle() && !self.is_dissolved() && self.huddle_status == "awaiting_human"
    }

    /// True when this child huddle spans multiple roles (Role Leads meeting across roles).
    pub fn is_cross_role_huddle(&self) -> bool {
        self.is_huddle()
            && self
                .huddle_role_key
                .trim()
                .eq_ignore_ascii_case(CROSS_ROLE_HUDDLE_KEY)
    }

    /// Return the designated Role Lead for a canonical role key in this room (excluding admin).
    pub fn role_lead_for(&self, role_key: &str) -> Option<&RoomMember> {
        let target = normalize_role_key(role_key);
        let admin_id = self.admin_agent_id.trim();
        self.members.iter().find(|m| {
            (admin_id.is_empty() || m.agent.id != admin_id)
                && normalize_role_key(&m.agent.title) == target
                && m.is_role_lead
        })
    }

    /// True when `agent_id` is a non-lead member in a top-level main group whose normalized role
    /// already has a designated Role Lead. Shadowed non-leads stay silent in the main group
    /// unless explicitly `@`-mentioned by the human user or invited into a Role Huddle.
    pub fn is_shadowed_non_lead_in_main_group(&self, agent_id: &str) -> bool {
        if self.is_huddle() {
            return false;
        }
        let admin_id = self.admin_agent_id.trim();
        if !admin_id.is_empty() && agent_id == admin_id {
            return false;
        }
        let Some(target) = self.members.iter().find(|m| m.agent.id == agent_id) else {
            return false;
        };
        if target.is_role_lead {
            return false;
        }
        let role_key = normalize_role_key(&target.agent.title);
        self.members.iter().any(|m| {
            (admin_id.is_empty() || m.agent.id != admin_id)
                && m.is_role_lead
                && normalize_role_key(&m.agent.title) == role_key
        })
    }

    /// Return all non-admin members sharing the same normalized role key as `agent_id` (excluding self).
    pub fn same_role_peers_for(&self, agent_id: &str) -> Vec<&RoomMember> {
        let Some(me) = self.members.iter().find(|m| m.agent.id == agent_id) else {
            return Vec::new();
        };
        let my_role = normalize_role_key(&me.agent.title);
        let admin_id = self.admin_agent_id.trim();
        self.members
            .iter()
            .filter(|m| {
                m.agent.id != agent_id
                    && (admin_id.is_empty() || m.agent.id != admin_id)
                    && normalize_role_key(&m.agent.title) == my_role
            })
            .collect()
    }

    /// Return Role Leads of OTHER specialist roles in this main group (excluding self, admin,
    /// `coordination`, `companion`, and non-lead teammates of other roles).
    pub fn other_role_leads_for(&self, agent_id: &str) -> Vec<&RoomMember> {
        let Some(me) = self.members.iter().find(|m| m.agent.id == agent_id) else {
            return Vec::new();
        };
        let my_role = normalize_role_key(&me.agent.title);
        let admin_id = self.admin_agent_id.trim();
        self.members
            .iter()
            .filter(|m| {
                if m.agent.id == agent_id || (!admin_id.is_empty() && m.agent.id == admin_id) {
                    return false;
                }
                if !m.is_role_lead {
                    return false;
                }
                let rk = normalize_role_key(&m.agent.title);
                rk != my_role && !matches!(rk, "coordination" | "companion")
            })
            .collect()
    }

    /// Return all eligible huddle invitees for a Role Lead: `(same_role_peers, other_role_leads)`.
    pub fn huddle_invitees_for(&self, agent_id: &str) -> (Vec<&RoomMember>, Vec<&RoomMember>) {
        (
            self.same_role_peers_for(agent_id),
            self.other_role_leads_for(agent_id),
        )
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

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateRoomInput {
    pub name: String,
    #[serde(default = "default_group_kind")]
    pub kind: String,
    #[serde(default)]
    pub chat_mode: Option<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub member_ids: Vec<String>,
    /// Optional explicit Role Lead mapping `{ normalized_role_key -> agent_id }`.
    #[serde(default)]
    pub role_leads: HashMap<String, String>,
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

pub fn default_chat_mode() -> String {
    "group".to_string()
}

pub fn normalize_chat_mode(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("chief") {
        "chief"
    } else {
        "group"
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateRoomInput {
    pub name: Option<String>,
    pub chat_mode: Option<String>,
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
