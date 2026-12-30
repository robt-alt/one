use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudTeam {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub owner_user_id: String,
    pub owner_name: String,
    /// `"owner"` | `"admin"` | `"member"`
    pub my_role: String,
    pub member_count: usize,
    /// Latest active invite code visible to owners/admins for 1-click copy; empty for regular members.
    #[serde(default)]
    pub active_invite_code: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudTeamInvite {
    pub id: String,
    pub team_id: String,
    pub code: String,
    /// `0` means unlimited redemptions before expiry.
    pub max_uses: i64,
    pub used_count: i64,
    pub expires_at: f64,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudSharedAgentOffer {
    pub id: String,
    pub owner_user_id: String,
    pub local_agent_id: String,
    pub name: String,
    pub role_key: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub avatar_emoji: String,
    #[serde(default)]
    pub avatar_color: String,
    pub allow_clone: bool,
    pub allow_full: bool,
    #[serde(default)]
    pub remote_node_id: String,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudTeamMember {
    pub user_id: String,
    pub team_id: String,
    pub email: String,
    pub display_name: String,
    #[serde(default)]
    pub role_title: String,
    #[serde(default)]
    pub avatar_url: String,
    /// `"owner"` | `"admin"` | `"member"`
    pub team_role: String,
    pub is_self: bool,
    pub online: bool,
    #[serde(default)]
    pub shared_agents: Vec<CloudSharedAgentOffer>,
    pub joined_at: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TeamWorkspaceSnapshot {
    pub teams: Vec<CloudTeam>,
    pub members: Vec<CloudTeamMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTeamInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateTeamInput {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinTeamInput {
    pub code: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateInviteInput {
    #[serde(default)]
    pub max_uses: Option<i64>,
    #[serde(default)]
    pub expires_in_hours: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateTeamMemberRoleInput {
    /// `"admin"` | `"member"`
    pub role: String,
}
