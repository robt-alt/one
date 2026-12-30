use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::domain::cloud_auth::StoredCloudSession;
use crate::shared::error::AppResult;

const SESSION_FILE_NAME: &str = "cloud_session.json";
const SERVER_PREF_FILE_NAME: &str = "cloud_server_pref.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CloudServerPref {
    pub last_server_url: String,
}

fn session_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SESSION_FILE_NAME)
}

fn pref_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SERVER_PREF_FILE_NAME)
}

pub fn load_cloud_session(data_dir: &Path) -> Option<StoredCloudSession> {
    let raw = fs::read_to_string(session_path(data_dir)).ok()?;
    serde_json::from_str::<StoredCloudSession>(&raw).ok()
}

pub fn save_cloud_session(data_dir: &Path, session: &StoredCloudSession) -> AppResult<()> {
    let path = session_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(session)?;
    fs::write(&tmp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path)?;
    save_last_server_url(data_dir, &session.server_url);
    Ok(())
}

pub fn delete_cloud_session(data_dir: &Path) -> AppResult<()> {
    let path = session_path(data_dir);
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub fn load_last_server_url(data_dir: &Path) -> String {
    fs::read_to_string(pref_path(data_dir))
        .ok()
        .and_then(|raw| serde_json::from_str::<CloudServerPref>(&raw).ok())
        .map(|p| p.last_server_url.trim().to_string())
        .unwrap_or_default()
}

pub fn save_last_server_url(data_dir: &Path, url: &str) {
    let clean = url.trim().trim_end_matches('/').to_string();
    if clean.is_empty() {
        return;
    }
    let path = pref_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(body) = serde_json::to_string_pretty(&CloudServerPref {
        last_server_url: clean,
    }) {
        let _ = fs::write(path, body);
    }
}
