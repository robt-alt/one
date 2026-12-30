use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Standard structured error envelope returned by `one-server`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorEnvelope {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
}

/// Public server capability probe returned by `GET /api/v1/health`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub service: String,
    pub version: String,
    pub instance_name: String,
    pub allow_signup: bool,
    /// `"console"` (dev/self-host log output) | `"resend"` | `"smtp"`
    pub mail_delivery_mode: String,
    pub allowed_email_domains_restricted: bool,
}

/// Authenticated user account profile owned by `one-server`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CloudUser {
    pub id: String,
    pub email: String,
    pub display_name: String,
    #[serde(default)]
    pub role_title: String,
    #[serde(default)]
    pub avatar_url: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtpRequestInput {
    pub email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtpRequestResponse {
    pub email: String,
    pub cooldown_secs: u64,
    pub expires_in_secs: u64,
    /// `"console"` | `"resend"` | `"smtp"`
    pub delivery_mode: String,
    /// Populated ONLY when the server operator explicitly enables `ONE_DEV_ECHO_CODE=1`
    /// for local testing; always `None` in production.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtpVerifyInput {
    pub email: String,
    pub code: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub device_os: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthTokensResponse {
    pub user: CloudUser,
    pub session_id: String,
    pub access_token: String,
    pub access_expires_at: f64,
    pub refresh_token: String,
    pub refresh_expires_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshTokenInput {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProfileInput {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub role_title: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSessionInfo {
    pub id: String,
    pub device_name: String,
    pub device_os: String,
    pub created_at: f64,
    pub last_seen_at: f64,
    pub expires_at: f64,
    pub is_current: bool,
}
