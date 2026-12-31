use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::infra::remote::local_channel::LOCAL_CHANNEL_PROTOCOL_VERSION;
use crate::shared::error::AppResult;
use crate::shared::time::now_epoch;

fn default_protocol_version() -> u32 {
    LOCAL_CHANNEL_PROTOCOL_VERSION
}

/// Local Core discovery record written atomically by `one-daemon` into `<data_dir>/runtime/core.json`
/// so local desktop shells / CLI tools can locate the active Core Protected Local Channel endpoint
/// and verify `(data_dir, protocol_version, boot_instance)` before exchanging a short-lived local
/// session token (D86 / T-P0-05). Raw admin tokens are NOT persisted to `core.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreDiscoveryRecord {
    pub pid: u32,
    pub boot_instance: String,
    pub base_url: String,
    #[serde(default)]
    pub data_dir: String,
    #[serde(default)]
    pub local_endpoint: String,
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub admin_token: String,
    pub version: String,
    pub started_at: f64,
}

pub fn core_discovery_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("core.json")
}

/// RAII guard owning `<runtime_dir>/core.json` for the lifetime of a `one-daemon` Core process.
pub struct CoreDiscoveryGuard {
    path: PathBuf,
    boot_instance: String,
}

impl CoreDiscoveryGuard {
    /// Publish discovery metadata advertising the Protected Local Channel endpoint WITHOUT
    /// persisting any bearer/admin secret on disk (D86 / T-P2-01).
    pub fn publish_local(
        runtime_dir: &Path,
        data_dir: &Path,
        boot_instance: impl Into<String>,
        base_url: impl Into<String>,
        local_endpoint: impl Into<String>,
    ) -> AppResult<Self> {
        Self::write_record(
            runtime_dir,
            CoreDiscoveryRecord {
                pid: std::process::id(),
                boot_instance: boot_instance.into(),
                base_url: base_url.into(),
                data_dir: data_dir.to_string_lossy().into_owned(),
                local_endpoint: local_endpoint.into(),
                protocol_version: LOCAL_CHANNEL_PROTOCOL_VERSION,
                admin_token: String::new(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                started_at: now_epoch(),
            },
        )
    }

    pub fn publish(
        runtime_dir: &Path,
        boot_instance: impl Into<String>,
        base_url: impl Into<String>,
        admin_token: impl Into<String>,
    ) -> AppResult<Self> {
        Self::write_record(
            runtime_dir,
            CoreDiscoveryRecord {
                pid: std::process::id(),
                boot_instance: boot_instance.into(),
                base_url: base_url.into(),
                data_dir: runtime_dir
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                local_endpoint: String::new(),
                protocol_version: LOCAL_CHANNEL_PROTOCOL_VERSION,
                admin_token: admin_token.into(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                started_at: now_epoch(),
            },
        )
    }

    fn write_record(runtime_dir: &Path, record: CoreDiscoveryRecord) -> AppResult<Self> {
        fs::create_dir_all(runtime_dir)?;
        let boot_instance = record.boot_instance.clone();
        let path = core_discovery_path(runtime_dir);
        let tmp = runtime_dir.join(format!("core.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&record)?;
        fs::write(&tmp, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &path)?;
        Ok(Self {
            path,
            boot_instance,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for CoreDiscoveryGuard {
    fn drop(&mut self) {
        if let Ok(raw) = fs::read(&self.path) {
            if let Ok(rec) = serde_json::from_slice::<CoreDiscoveryRecord>(&raw) {
                if rec.boot_instance == self.boot_instance {
                    let _ = fs::remove_file(&self.path);
                }
            }
        }
    }
}

/// Read the currently advertised local `one-daemon` Core record if present and valid.
pub fn read_core_discovery(runtime_dir: &Path) -> Option<CoreDiscoveryRecord> {
    let raw = fs::read(core_discovery_path(runtime_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn core_discovery_publishes_local_without_secret_and_cleans_up_on_drop() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("one_core_disc_{}_{}", std::process::id(), nanos));
        let runtime = base.join("runtime");
        let guard = CoreDiscoveryGuard::publish_local(
            &runtime,
            &base,
            "boot_test_1",
            "http://127.0.0.1:18765",
            "/tmp/one/core.sock",
        )
        .unwrap();
        let rec = read_core_discovery(&runtime).expect("core.json must be readable");
        assert_eq!(rec.boot_instance, "boot_test_1");
        assert_eq!(rec.base_url, "http://127.0.0.1:18765");
        assert_eq!(rec.local_endpoint, "/tmp/one/core.sock");
        assert_eq!(rec.protocol_version, LOCAL_CHANNEL_PROTOCOL_VERSION);
        assert!(rec.admin_token.is_empty(), "core.json must not persist raw admin token");
        drop(guard);
        assert!(read_core_discovery(&runtime).is_none(), "core.json must be removed on drop");
        let _ = fs::remove_dir_all(&base);
    }
}
