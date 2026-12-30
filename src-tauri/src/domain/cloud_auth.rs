use serde::{Deserialize, Serialize};

pub use one_team_protocol::{
    CloudTeam, CloudTeamInvite, CloudTeamMember, CloudUser, CreateInviteInput, CreateTeamInput,
    HealthResponse, JoinTeamInput, OtpRequestResponse, TeamWorkspaceSnapshot, UpdateProfileInput,
    UpdateTeamInput, UpdateTeamMemberRoleInput, UserSessionInfo,
};

pub const CLOUD_MODE_LOCAL_ONLY: &str = "local_only";
pub const CLOUD_MODE_SIGNED_IN: &str = "signed_in";

/// Public, secret-free cloud authentication snapshot pushed to the desktop UI.
/// Never exposes raw `access_token` or `refresh_token` across the IPC boundary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudAuthState {
    /// `"local_only"` (offline/single-machine; team interconnection disabled)
    /// | `"signed_in"` (authenticated against a One Team Server; team interconnection enabled)
    pub mode: String,
    #[serde(default)]
    pub server_url: String,
    #[serde(default)]
    pub user: Option<CloudUser>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub access_expires_at: f64,
    #[serde(default)]
    pub refresh_expires_at: f64,
}

impl CloudAuthState {
    pub fn local_only(last_server_url: String) -> Self {
        Self {
            mode: CLOUD_MODE_LOCAL_ONLY.to_string(),
            server_url: last_server_url,
            user: None,
            session_id: String::new(),
            access_expires_at: 0.0,
            refresh_expires_at: 0.0,
        }
    }

    pub fn is_signed_in(&self) -> bool {
        self.mode == CLOUD_MODE_SIGNED_IN && self.user.is_some()
    }
}

/// Sensitive local session record persisted strictly on disk (`0600`) inside Rust.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCloudSession {
    pub server_url: String,
    pub user: CloudUser,
    pub session_id: String,
    pub access_token: String,
    pub access_expires_at: f64,
    pub refresh_token: String,
    pub refresh_expires_at: f64,
}

impl StoredCloudSession {
    pub fn to_public_state(&self) -> CloudAuthState {
        CloudAuthState {
            mode: CLOUD_MODE_SIGNED_IN.to_string(),
            server_url: self.server_url.clone(),
            user: Some(self.user.clone()),
            session_id: self.session_id.clone(),
            access_expires_at: self.access_expires_at,
            refresh_expires_at: self.refresh_expires_at,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RequestCloudOtpInput {
    pub server_url: String,
    pub email: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VerifyCloudOtpInput {
    pub server_url: String,
    pub email: String,
    pub code: String,
    #[serde(default)]
    pub device_name: String,
}
