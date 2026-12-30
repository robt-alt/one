use std::fs;
use std::path::{Path, PathBuf};

use crate::crypto::random_hex;
use crate::error::ServerError;

pub const DEFAULT_SERVER_BIND: &str = "127.0.0.1:8788";
pub const OTP_TTL_SECS: u64 = 300;
pub const OTP_COOLDOWN_SECS: u64 = 60;
pub const OTP_MAX_ATTEMPTS: i64 = 5;
pub const ACCESS_TOKEN_TTL_SECS: u64 = 2 * 3600;
pub const REFRESH_TOKEN_TTL_SECS: u64 = 30 * 24 * 3600;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind_addr: String,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub instance_name: String,
    pub jwt_secret: String,
    pub allow_signup: bool,
    pub allowed_email_domains: Vec<String>,
    pub resend_api_key: String,
    pub mail_from: String,
    pub dev_echo_code: bool,
    pub otp_cooldown_secs: u64,
    pub otp_ttl_secs: u64,
    pub access_token_ttl_secs: u64,
    pub refresh_token_ttl_secs: u64,
}

impl ServerConfig {
    pub fn from_env() -> Result<Self, ServerError> {
        let bind_addr = env_trimmed("ONE_SERVER_BIND")
            .unwrap_or_else(|| DEFAULT_SERVER_BIND.to_string());
        let data_dir = env_trimmed("ONE_SERVER_DATA_DIR")
            .map(expand_tilde)
            .unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".one-server")
            });
        fs::create_dir_all(&data_dir).map_err(|e| ServerError::internal(e.to_string()))?;
        let db_path = data_dir.join("one_server.sqlite3");

        let jwt_secret = match env_trimmed("ONE_JWT_SECRET") {
            Some(s) if s.len() >= 16 => s,
            _ => load_or_create_secret(&data_dir.join("server.secret"))?,
        };
        let instance_name = env_trimmed("ONE_INSTANCE_NAME")
            .unwrap_or_else(|| "One Team Server".to_string());
        let allow_signup = env_bool("ONE_ALLOW_SIGNUP", true);
        let allowed_email_domains = env_trimmed("ONE_ALLOWED_EMAIL_DOMAINS")
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let resend_api_key = env_trimmed("ONE_RESEND_API_KEY").unwrap_or_default();
        let mail_from = env_trimmed("ONE_MAIL_FROM")
            .unwrap_or_else(|| "One <no-reply@one.local>".to_string());
        let dev_echo_code = env_bool("ONE_DEV_ECHO_CODE", false);

        Ok(Self {
            bind_addr,
            data_dir,
            db_path,
            instance_name,
            jwt_secret,
            allow_signup,
            allowed_email_domains,
            resend_api_key,
            mail_from,
            dev_echo_code,
            otp_cooldown_secs: OTP_COOLDOWN_SECS,
            otp_ttl_secs: OTP_TTL_SECS,
            access_token_ttl_secs: ACCESS_TOKEN_TTL_SECS,
            refresh_token_ttl_secs: REFRESH_TOKEN_TTL_SECS,
        })
    }

    pub fn for_testing(data_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&data_dir);
        Self {
            bind_addr: "127.0.0.1:0".to_string(),
            db_path: data_dir.join("one_server_test.sqlite3"),
            data_dir,
            instance_name: "One Test Server".to_string(),
            jwt_secret: random_hex(32),
            allow_signup: true,
            allowed_email_domains: Vec::new(),
            resend_api_key: String::new(),
            mail_from: "One Test <no-reply@one.test>".to_string(),
            dev_echo_code: true,
            otp_cooldown_secs: 60,
            otp_ttl_secs: 300,
            access_token_ttl_secs: 7200,
            refresh_token_ttl_secs: 30 * 24 * 3600,
        }
    }

    pub fn mail_delivery_mode(&self) -> &'static str {
        if !self.resend_api_key.trim().is_empty() {
            "resend"
        } else {
            "console"
        }
    }
}

fn env_trimmed(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn env_bool(key: &str, default_val: bool) -> bool {
    match env_trimmed(key).as_deref() {
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("on") => true,
        Some("0") | Some("false") | Some("FALSE") | Some("no") | Some("off") => false,
        _ => default_val,
    }
}

fn expand_tilde(raw: String) -> PathBuf {
    if raw == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest);
    }
    PathBuf::from(raw)
}

fn load_or_create_secret(path: &Path) -> Result<String, ServerError> {
    if let Ok(existing) = fs::read_to_string(path) {
        let trimmed = existing.trim();
        if trimmed.len() >= 32 {
            return Ok(trimmed.to_string());
        }
    }
    let secret = random_hex(32);
    fs::write(path, format!("{secret}\n")).map_err(|e| ServerError::internal(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(secret)
}
