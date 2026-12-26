use serde::{Deserialize, Serialize};

/// Live & persisted status of One's managed background tunnel (`cloudflared`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteTunnelStatus {
    /// `"stopped" | "installing" | "starting" | "running" | "error"`
    pub state: String,
    /// `"quick"` (zero-config `trycloudflare.com`) or `"named"` (persistent fixed domain)
    pub mode: String,
    /// Active reachable HTTPS URL once `state == "running"`.
    pub public_url: String,
    pub binary_found: bool,
    pub binary_path: String,
    pub has_named_token: bool,
    pub fixed_public_url: String,
    pub auto_start: bool,
    pub last_error: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveNamedTunnelConfigInput {
    /// Leave `None` to preserve the previously stored Cloudflare tunnel token.
    #[serde(default)]
    pub tunnel_token: Option<String>,
    /// Explicitly clear any saved tunnel token.
    #[serde(default)]
    pub clear_token: bool,
    #[serde(default)]
    pub fixed_public_url: String,
    #[serde(default)]
    pub auto_start: Option<bool>,
}

/// Live & persisted descriptor for a host machine participating in the One multi-node cluster.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteNodeInfo {
    pub node_id: String,
    pub node_name: String,
    pub os: String,
    pub arch: String,
    pub version: String,
    pub online: bool,
    pub is_local: bool,
    pub providers: Vec<String>,
    pub default_cwd: String,
    pub owner_user_id: String,
    pub last_seen_at: f64,
    pub active_jobs: usize,
}

/// Live status of this machine's embedded Edge Worker connection to a remote Hub cluster.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteEdgeWorkerStatus {
    /// `"disconnected" | "connecting" | "connected" | "error"`
    pub state: String,
    pub hub_url: String,
    pub hub_name: String,
    pub node_id: String,
    pub node_name: String,
    pub providers: Vec<String>,
    pub last_error: String,
    pub connected_at: f64,
}

/// Beginner-friendly payload for joining this machine into another One Hub's cluster.
#[derive(Debug, Clone, Deserialize)]
pub struct JoinHubClusterInput {
    /// Accepts a 1-click invite code (`one://join?hub=...&code=...`), a mobile pair link
    /// (`https://.../#pair=XXXX-XXXX`), a `one-daemon --join ...` command, or blank if
    /// `hub_url` and `pairing_code` are supplied directly.
    #[serde(default)]
    pub invite: String,
    #[serde(default)]
    pub hub_url: String,
    #[serde(default)]
    pub pairing_code: String,
    #[serde(default)]
    pub node_name: String,
}

