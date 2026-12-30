use serde::{Deserialize, Serialize};

/// Issued exclusively by an authenticated human session so a local One desktop/daemon
/// can attach as a restricted machine execution node (`one_node_...`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterNodeInput {
    pub node_id: String,
    pub node_name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub providers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterNodeResponse {
    pub node_id: String,
    pub node_token: String,
    pub ws_path: String,
}
