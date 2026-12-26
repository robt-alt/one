use flate2::read::GzDecoder;
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use tar::Archive;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

use crate::domain::remote::{RemoteTunnelStatus, SaveNamedTunnelConfigInput};
use crate::infra::sqlite::Database;
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::runtime::spawn_bg;
use crate::shared::time::now_epoch;

#[derive(Debug, Clone)]
struct PersistedTunnelConfig {
    mode: String,
    tunnel_token: String,
    fixed_public_url: String,
    auto_start: bool,
}

impl Default for PersistedTunnelConfig {
    fn default() -> Self {
        Self {
            mode: "quick".to_string(),
            tunnel_token: String::new(),
            fixed_public_url: String::new(),
            auto_start: false,
        }
    }
}

struct TunnelRuntimeState {
    state: String,
    mode: String,
    public_url: String,
    last_error: String,
    generation: u64,
    child_pid: Option<u32>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl Default for TunnelRuntimeState {
    fn default() -> Self {
        Self {
            state: "stopped".to_string(),
            mode: "quick".to_string(),
            public_url: String::new(),
            last_error: String::new(),
            generation: 0,
            child_pid: None,
            stop_tx: None,
        }
    }
}

/// Manages One's embedded background `cloudflared` tunnel (`t3code`-style zero-terminal UX):
/// auto-discovers or auto-installs `cloudflared`, spawns & supervises Quick or Named tunnels,
/// parses the live `https://*.trycloudflare.com` URL from stderr, broadcasts `DomainEvent::RemoteTunnelStatus`,
/// and guarantees clean subprocess teardown on stop or app exit.
#[derive(Clone)]
pub struct ManagedTunnelManager {
    db: Database,
    runtime_dir: PathBuf,
    events: Arc<dyn EventBus>,
    inner: Arc<Mutex<TunnelRuntimeState>>,
}

impl ManagedTunnelManager {
    pub fn new(db: Database, runtime_dir: PathBuf, events: Arc<dyn EventBus>) -> Self {
        Self {
            db,
            runtime_dir,
            events,
            inner: Arc::new(Mutex::new(TunnelRuntimeState::default())),
        }
    }

    pub fn status(&self) -> RemoteTunnelStatus {
        let cfg = self.load_persisted_config();
        let bin = find_cloudflared_binary(&self.runtime_dir);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let active_mode = if guard.state == "stopped" {
            cfg.mode.clone()
        } else {
            guard.mode.clone()
        };
        RemoteTunnelStatus {
            state: guard.state.clone(),
            mode: active_mode,
            public_url: guard.public_url.clone(),
            binary_found: bin.is_some(),
            binary_path: bin
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            has_named_token: !cfg.tunnel_token.trim().is_empty(),
            fixed_public_url: cfg.fixed_public_url,
            auto_start: cfg.auto_start,
            last_error: guard.last_error.clone(),
        }
    }

    pub fn active_public_url(&self) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.state == "running" && !guard.public_url.trim().is_empty() {
            Some(guard.public_url.clone())
        } else {
            None
        }
    }

    /// Persist optional Cloudflare Named Tunnel settings (token + fixed public HTTPS domain).
    pub fn save_named_config(&self, input: &SaveNamedTunnelConfigInput) -> AppResult<RemoteTunnelStatus> {
        let mut cfg = self.load_persisted_config();
        if input.clear_token {
            cfg.tunnel_token.clear();
        } else if let Some(ref raw_tok) = input.tunnel_token {
            let trimmed = raw_tok.trim();
            if !trimmed.is_empty() {
                cfg.tunnel_token = trimmed.to_string();
            }
        }
        cfg.fixed_public_url = normalize_https_url(&input.fixed_public_url);
        if let Some(auto) = input.auto_start {
            cfg.auto_start = auto;
        }
        cfg.mode = if !cfg.tunnel_token.is_empty() && !cfg.fixed_public_url.is_empty() {
            "named".to_string()
        } else {
            "quick".to_string()
        };
        self.save_persisted_config(&cfg)?;
        let st = self.status();
        self.emit_status(&st);
        Ok(st)
    }

    /// Start the managed tunnel against `http://127.0.0.1:<local_port>`.
    /// Automatically downloads `cloudflared` into One's managed `runtime/bin/` if not present.
    pub fn start(&self, local_port: u16, requested_mode: Option<&str>) -> AppResult<RemoteTunnelStatus> {
        if local_port == 0 {
            return Err(AppError::with_detail(
                "remote.gateway_not_ready",
                "Local remote gateway port is not ready yet",
            ));
        }

        let mut cfg = self.load_persisted_config();
        let effective_mode = match requested_mode.map(str::trim) {
            Some("named") => "named".to_string(),
            Some("quick") => "quick".to_string(),
            _ => {
                if !cfg.tunnel_token.is_empty() && !cfg.fixed_public_url.is_empty() {
                    "named".to_string()
                } else {
                    "quick".to_string()
                }
            }
        };

        if effective_mode == "named"
            && (cfg.tunnel_token.trim().is_empty() || cfg.fixed_public_url.trim().is_empty())
        {
            return Err(AppError::with_detail(
                "remote.named_tunnel_incomplete",
                "Please configure both Cloudflare Tunnel Token and fixed public URL first",
            ));
        }

        cfg.mode = effective_mode.clone();
        // Remember user intent for seamless auto-start when Named Tunnel is configured.
        if effective_mode == "named" {
            cfg.auto_start = true;
        }
        let _ = self.save_persisted_config(&cfg);

        // Terminate any prior managed tunnel cleanly before spawning the new generation.
        self.signal_stop_inner(false);

        let bin_opt = find_cloudflared_binary(&self.runtime_dir);
        let initial_state = if bin_opt.is_some() {
            "starting"
        } else {
            "installing"
        };

        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let generation = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.generation = guard.generation.wrapping_add(1);
            guard.state = initial_state.to_string();
            guard.mode = effective_mode.clone();
            guard.public_url.clear();
            guard.last_error.clear();
            guard.stop_tx = Some(stop_tx);
            guard.generation
        };

        let st = self.status();
        self.emit_status(&st);

        let mgr = self.clone();
        let named_token = cfg.tunnel_token.clone();
        let fixed_url = cfg.fixed_public_url.clone();

        spawn_bg(async move {
            let binary_path = match bin_opt {
                Some(existing) => existing,
                None => match download_cloudflared_binary(&mgr.runtime_dir).await {
                    Ok(installed) => {
                        if !mgr.is_current_generation(generation) {
                            return;
                        }
                        mgr.set_state_if_current(generation, "starting", "", "");
                        installed
                    }
                    Err(err) => {
                        mgr.set_state_if_current(generation, "error", "", &err.to_string());
                        return;
                    }
                },
            };

            if !mgr.is_current_generation(generation) {
                return;
            }

            mgr.supervise_cloudflared(
                generation,
                binary_path,
                local_port,
                effective_mode,
                named_token,
                fixed_url,
                stop_rx,
            )
            .await;
        });

        Ok(st)
    }

    /// Automatically start the tunnel on app launch if `auto_start` is persisted in SQLite.
    pub fn start_if_auto_enabled(&self, local_port: u16) {
        let cfg = self.load_persisted_config();
        if cfg.auto_start {
            let mode = cfg.mode.clone();
            if let Err(err) = self.start(local_port, Some(&mode)) {
                tracing::warn!("[remote:tunnel] auto-start skipped: {}", err);
            }
        }
    }

    /// User-initiated stop: terminates `cloudflared` and disables `auto_start`.
    pub fn stop(&self) -> RemoteTunnelStatus {
        let mut cfg = self.load_persisted_config();
        if cfg.auto_start {
            cfg.auto_start = false;
            let _ = self.save_persisted_config(&cfg);
        }
        self.signal_stop_inner(true);
        let st = self.status();
        self.emit_status(&st);
        st
    }

    /// Synchronous exit teardown called on `RunEvent::Exit` / daemon Ctrl+C (preserves `auto_start`).
    pub fn shutdown_blocking(&self) {
        self.signal_stop_inner(true);
    }

    fn signal_stop_inner(&self, force_kill_pid: bool) {
        let (stop_tx, pid) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.generation = guard.generation.wrapping_add(1);
            guard.state = "stopped".to_string();
            guard.public_url.clear();
            guard.last_error.clear();
            (guard.stop_tx.take(), guard.child_pid.take())
        };
        if let Some(tx) = stop_tx {
            let _ = tx.send(());
        }
        if force_kill_pid {
            if let Some(p) = pid {
                terminate_pid_best_effort(p);
            }
        }
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.generation == generation
    }

    fn set_state_if_current(&self, generation: u64, state: &str, public_url: &str, err: &str) {
        let changed = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.generation != generation {
                false
            } else {
                guard.state = state.to_string();
                guard.public_url = public_url.to_string();
                guard.last_error = err.to_string();
                true
            }
        };
        if changed {
            let st = self.status();
            self.emit_status(&st);
        }
    }

    fn emit_status(&self, st: &RemoteTunnelStatus) {
        self.events.emit(DomainEvent::RemoteTunnelStatus {
            status: st.clone(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn supervise_cloudflared(
        &self,
        generation: u64,
        binary_path: PathBuf,
        local_port: u16,
        mode: String,
        named_token: String,
        fixed_public_url: String,
        mut stop_rx: oneshot::Receiver<()>,
    ) {
        let mut cmd = Command::new(&binary_path);
        cmd.arg("tunnel")
            .arg("--no-autoupdate")
            .arg("--protocol")
            .arg("http2");

        if mode == "named" {
            cmd.arg("run").arg("--token").arg(&named_token);
        } else {
            cmd.arg("--url")
                .arg(format!("http://127.0.0.1:{local_port}"));
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                self.set_state_if_current(
                    generation,
                    "error",
                    "",
                    &format!("Failed to launch cloudflared: {err}"),
                );
                return;
            }
        };

        let pid = child.id();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.generation != generation {
                let _ = child.start_kill();
                return;
            }
            guard.child_pid = pid;
        }

        let (log_tx, mut log_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        if let Some(stderr) = child.stderr.take() {
            let tx = log_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(line);
                }
            });
        }
        if let Some(stdout) = child.stdout.take() {
            let tx = log_tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(line);
                }
            });
        }
        drop(log_tx);

        let mut announced_running = false;
        let mut last_err_line = String::new();

        loop {
            tokio::select! {
                _ = &mut stop_rx => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    break;
                }
                maybe_line = log_rx.recv() => {
                    match maybe_line {
                        Some(line) => {
                            let lower = line.to_ascii_lowercase();
                            if lower.contains("err ") || lower.contains("error") || lower.contains("failed") {
                                last_err_line = line.trim().chars().take(240).collect();
                            }
                            if !announced_running {
                                if mode == "quick" {
                                    if let Some(url) = extract_trycloudflare_url(&line) {
                                        announced_running = true;
                                        tracing::info!("[remote:tunnel] quick tunnel online: {}", url);
                                        self.set_state_if_current(generation, "running", &url, "");
                                    }
                                } else if is_named_tunnel_connected_line(&line) {
                                    announced_running = true;
                                    tracing::info!("[remote:tunnel] named tunnel online: {}", fixed_public_url);
                                    self.set_state_if_current(generation, "running", &fixed_public_url, "");
                                }
                            }
                        }
                        None => {
                            // Streams closed; wait for process exit below.
                            let status = child.wait().await;
                            if self.is_current_generation(generation) {
                                let detail = if !last_err_line.is_empty() {
                                    last_err_line
                                } else {
                                    format!("cloudflared exited unexpectedly ({status:?})")
                                };
                                self.set_state_if_current(generation, "error", "", &detail);
                            }
                            break;
                        }
                    }
                }
                exit_res = child.wait() => {
                    if self.is_current_generation(generation) {
                        let detail = if !last_err_line.is_empty() {
                            last_err_line
                        } else {
                            format!("cloudflared exited ({exit_res:?})")
                        };
                        self.set_state_if_current(generation, "error", "", &detail);
                    }
                    break;
                }
            }
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.generation == generation {
            guard.child_pid = None;
        }
    }

    fn load_persisted_config(&self) -> PersistedTunnelConfig {
        let conn = self.db.lock();
        conn.query_row(
            "SELECT mode, tunnel_token, fixed_public_url, auto_start FROM remote_tunnel_config WHERE id = 1",
            [],
            |row| {
                Ok(PersistedTunnelConfig {
                    mode: row.get(0)?,
                    tunnel_token: row.get(1)?,
                    fixed_public_url: row.get(2)?,
                    auto_start: row.get::<_, i64>(3)? != 0,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    fn save_persisted_config(&self, cfg: &PersistedTunnelConfig) -> AppResult<()> {
        let conn = self.db.lock();
        conn.execute(
            "INSERT INTO remote_tunnel_config (id, mode, tunnel_token, fixed_public_url, auto_start, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               mode = excluded.mode,
               tunnel_token = excluded.tunnel_token,
               fixed_public_url = excluded.fixed_public_url,
               auto_start = excluded.auto_start,
               updated_at = excluded.updated_at",
            params![
                cfg.mode,
                cfg.tunnel_token,
                cfg.fixed_public_url,
                i64::from(cfg.auto_start),
                now_epoch()
            ],
        )?;
        Ok(())
    }
}

/// Extract a Cloudflare Quick Tunnel URL (`https://<slug>.trycloudflare.com`) from log output.
pub fn extract_trycloudflare_url(line: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"https://[a-z0-9-]+\.trycloudflare\.com").expect("valid trycloudflare regex")
    });
    re.find(line).map(|m| m.as_str().to_string())
}

fn is_named_tunnel_connected_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("registered tunnel connection") || lower.contains("connection registered")
}

fn normalize_https_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    }
}

/// Locate an existing `cloudflared` executable (managed One runtime bin first, then system paths).
pub fn find_cloudflared_binary(runtime_dir: &Path) -> Option<PathBuf> {
    let bin_name = if cfg!(target_os = "windows") {
        "cloudflared.exe"
    } else {
        "cloudflared"
    };
    let managed = runtime_dir.join("bin").join(bin_name);
    if managed.is_file() {
        return Some(managed);
    }

    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/snap/bin",
        ] {
            let cand = Path::new(dir).join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    None
}

/// Download the official `cloudflared` binary directly into `runtime_dir/bin/` so users never
/// need Homebrew or a terminal to enable one-click mobile remote access.
async fn download_cloudflared_binary(runtime_dir: &Path) -> AppResult<PathBuf> {
    let bin_dir = runtime_dir.join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;

    let (asset_name, is_tgz, target_name) = cloudflared_release_asset()?;
    let url = format!(
        "https://github.com/cloudflare/cloudflared/releases/latest/download/{asset_name}"
    );
    tracing::info!("[remote:tunnel] downloading cloudflared from {}", url);

    let client = reqwest::Client::builder()
        .user_agent("OneDesktop/0.1")
        .build()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| AppError::with_detail("remote.tunnel_download_failed", e.to_string()))?;
    if !resp.status().is_success() {
        return Err(AppError::with_detail(
            "remote.tunnel_download_failed",
            format!("HTTP {} while downloading cloudflared", resp.status()),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| AppError::with_detail("remote.tunnel_download_failed", e.to_string()))?;

    let target_path = bin_dir.join(target_name);
    let tmp_path = bin_dir.join(format!("{target_name}.part"));

    if is_tgz {
        let raw_vec = bytes.to_vec();
        let target_clone = tmp_path.clone();
        tokio::task::spawn_blocking(move || -> AppResult<()> {
            let gz = GzDecoder::new(&raw_vec[..]);
            let mut archive = Archive::new(gz);
            for entry_res in archive.entries()? {
                let mut entry = entry_res?;
                let path = entry.path()?;
                if path.file_name().and_then(|n| n.to_str()) == Some("cloudflared") {
                    let mut out = std::fs::File::create(&target_clone)?;
                    std::io::copy(&mut entry, &mut out)?;
                    return Ok(());
                }
            }
            Err(AppError::with_detail(
                "remote.tunnel_download_failed",
                "cloudflared binary missing from downloaded archive",
            ))
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))??;
    } else {
        tokio::fs::write(&tmp_path, &bytes).await?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755))?;
    }

    tokio::fs::rename(&tmp_path, &target_path).await?;
    tracing::info!(
        "[remote:tunnel] installed managed cloudflared at {}",
        target_path.display()
    );
    Ok(target_path)
}

fn cloudflared_release_asset() -> AppResult<(&'static str, bool, &'static str)> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Ok(("cloudflared-darwin-arm64.tgz", true, "cloudflared"));
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return Ok(("cloudflared-darwin-amd64.tgz", true, "cloudflared"));
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Ok(("cloudflared-linux-amd64", false, "cloudflared"));
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return Ok(("cloudflared-linux-arm64", false, "cloudflared"));
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Ok(("cloudflared-windows-amd64.exe", false, "cloudflared.exe"));
    #[allow(unreachable_code)]
    Err(AppError::with_detail(
        "remote.tunnel_unsupported_platform",
        "Auto-install of cloudflared is not supported on this platform",
    ))
}

fn terminate_pid_best_effort(pid: u32) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::remote::ws_bus::BroadcastEventBus;
    use tempfile::tempdir;

    #[test]
    fn extracts_trycloudflare_url_from_real_cloudflared_log_line() {
        let line = "2026-12-25T13:34:24Z INF |  https://solid-instant-stations-resumes.trycloudflare.com  |";
        assert_eq!(
            extract_trycloudflare_url(line).as_deref(),
            Some("https://solid-instant-stations-resumes.trycloudflare.com")
        );
        assert!(extract_trycloudflare_url("INF Starting tunnel").is_none());
    }

    #[test]
    fn persists_named_tunnel_config_without_exposing_raw_token() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("tunnel.sqlite3")).unwrap();
        let bus = Arc::new(BroadcastEventBus::new());
        let mgr = ManagedTunnelManager::new(db, dir.path().join("runtime"), bus);

        let initial = mgr.status();
        assert_eq!(initial.state, "stopped");
        assert!(!initial.has_named_token);

        let saved = mgr
            .save_named_config(&SaveNamedTunnelConfigInput {
                tunnel_token: Some("eyJhIjoiMTIzIn0=".to_string()),
                clear_token: false,
                fixed_public_url: "one.example.com/".to_string(),
                auto_start: Some(true),
            })
            .unwrap();
        assert!(saved.has_named_token);
        assert_eq!(saved.fixed_public_url, "https://one.example.com");
        assert_eq!(saved.mode, "named");
        assert!(saved.auto_start);

        // Clearing token falls back cleanly to quick mode.
        let cleared = mgr
            .save_named_config(&SaveNamedTunnelConfigInput {
                tunnel_token: None,
                clear_token: true,
                fixed_public_url: String::new(),
                auto_start: Some(false),
            })
            .unwrap();
        assert!(!cleared.has_named_token);
        assert_eq!(cleared.mode, "quick");
        assert!(!cleared.auto_start);
    }
}
