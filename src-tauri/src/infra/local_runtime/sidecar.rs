use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::domain::local_runtime::RuntimeVariant;
use crate::infra::local_runtime::hardware::detect_hardware;
use crate::infra::local_runtime::model_catalog::resolve_installed_model;
use crate::infra::providers::cli_locator::resolve_cli;
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::AppPaths;

struct RunningServer {
    child: Child,
    port: u16,
    model_id: String,
    model_path: PathBuf,
}

/// Manages the lifecycle of One's embedded/downloaded `llama-server` local inference sidecar.
#[derive(Clone)]
pub struct BuiltinSidecarManager {
    paths: AppPaths,
    state: Arc<Mutex<Option<RunningServer>>>,
    start_lock: Arc<Mutex<()>>,
}

impl BuiltinSidecarManager {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            state: Arc::new(Mutex::new(None)),
            start_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.paths.runtime_dir
    }

    pub fn runtime_variant_dir(&self, variant: &RuntimeVariant) -> PathBuf {
        self.paths.runtime_dir.join(variant.as_str())
    }

    /// Locate `llama-server` across bundled installer resources, AppData managed runtime, or system PATH.
    pub fn locate_server_binary(&self, variant: &RuntimeVariant) -> Option<PathBuf> {
        let exe_name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };

        // 1. Pre-bundled inside installer resources (for dedicated macOS / Win-GPU / Win-CPU packages)
        if let Ok(cur_exe) = std::env::current_exe() {
            if let Some(exe_dir) = cur_exe.parent() {
                let bundled_candidates = [
                    exe_dir.join("runtime").join(variant.as_str()).join(exe_name),
                    exe_dir.join("runtime").join(exe_name),
                    exe_dir
                        .join("..")
                        .join("Resources")
                        .join("runtime")
                        .join(variant.as_str())
                        .join(exe_name),
                    exe_dir
                        .join("..")
                        .join("Resources")
                        .join("runtime")
                        .join(exe_name),
                ];
                for cand in bundled_candidates {
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }

        // 2. Auto-downloaded managed runtime in AppData/runtime/<variant>/
        let managed = self.runtime_variant_dir(variant).join(exe_name);
        if managed.is_file() {
            return Some(managed);
        }

        // 3. System-installed llama-server on PATH
        resolve_cli("llama-server")
    }

    pub async fn status_snapshot(&self) -> (bool, u16, String) {
        let mut guard = self.state.lock().await;
        if let Some(ref mut srv) = *guard {
            match srv.child.try_wait() {
                Ok(None) => return (true, srv.port, srv.model_id.clone()),
                _ => {
                    *guard = None;
                }
            }
        }
        (false, 0, String::new())
    }

    /// Ensure `llama-server` is running and healthy with `model_id`, returning its local base URL.
    pub async fn ensure_running(&self, model_id: &str) -> AppResult<String> {
        let hw = detect_hardware();
        let Some((spec, model_path)) = resolve_installed_model(&self.paths.models_dir, model_id) else {
            return Err(AppError::not_found("runtime.model_not_installed")
                .with_param("model", model_id.to_string()));
        };
        let Some(bin_path) = self.locate_server_binary(&hw.active_variant) else {
            return Err(AppError::not_found("runtime.engine_not_installed"));
        };

        // Serialize concurrent launches without holding `self.state` during health-check polling,
        // so `status_snapshot()` returns immediately even while `llama-server` is warming up.
        let _start_guard = self.start_lock.lock().await;
        {
            let mut guard = self.state.lock().await;
            if let Some(ref mut existing) = *guard {
                let alive = matches!(existing.child.try_wait(), Ok(None));
                if alive && existing.model_id == spec.id && existing.model_path == model_path {
                    return Ok(format!("http://127.0.0.1:{}", existing.port));
                }
                let _ = existing.child.kill().await;
                *guard = None;
            }
        }

        // Reap any orphaned llama-server left over from a killed dev/previous app session.
        let pid_path = self.paths.runtime_dir.join("llama-server.pid");
        reap_stale_sidecar_pid(&pid_path);

        let port = pick_free_loopback_port()?;
        let log_path = self.paths.runtime_dir.join("llama-server.log");
        let stderr_cfg = std::fs::File::create(&log_path)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());

        let mut cmd = Command::new(&bin_path);
        cmd.arg("-m")
            .arg(&model_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-c")
            .arg("4096")
            .arg("--parallel")
            .arg("1")
            .arg("--no-webui")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_cfg)
            .kill_on_drop(true);

        if hw.active_variant.uses_gpu() {
            cmd.arg("-ngl").arg("99");
        } else {
            cmd.arg("-ngl").arg("0");
        }

        if let Some(bin_dir) = bin_path.parent() {
            cmd.current_dir(bin_dir);
            #[cfg(target_os = "macos")]
            cmd.env("DYLD_LIBRARY_PATH", bin_dir);
            #[cfg(target_os = "linux")]
            cmd.env("LD_LIBRARY_PATH", bin_dir);
        }

        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| AppError::internal(format!("Failed to start llama-server: {e}")))?;

        if let Some(pid) = child.id() {
            let _ = std::fs::write(&pid_path, pid.to_string());
        }

        let base_url = format!("http://127.0.0.1:{port}");
        if let Err(err) = wait_until_healthy(&base_url, &mut child, &log_path).await {
            let _ = child.kill().await;
            let _ = std::fs::remove_file(&pid_path);
            return Err(err);
        }

        let mut guard = self.state.lock().await;
        *guard = Some(RunningServer {
            child,
            port,
            model_id: spec.id.to_string(),
            model_path,
        });
        Ok(base_url)
    }

    pub async fn stop(&self) {
        let mut guard = self.state.lock().await;
        if let Some(mut srv) = guard.take() {
            let _ = srv.child.kill().await;
        }
        let _ = std::fs::remove_file(self.paths.runtime_dir.join("llama-server.pid"));
    }

    /// Synchronous best-effort cleanup for Tauri `RunEvent::Exit`.
    pub fn shutdown_blocking(&self) {
        if let Ok(mut guard) = self.state.try_lock() {
            if let Some(mut srv) = guard.take() {
                let _ = srv.child.start_kill();
            }
        }
        let _ = std::fs::remove_file(self.paths.runtime_dir.join("llama-server.pid"));
    }

    pub fn is_engine_installed(&self) -> bool {
        let hw = detect_hardware();
        self.locate_server_binary(&hw.active_variant).is_some()
    }

    pub fn models_dir(&self) -> &Path {
        &self.paths.models_dir
    }
}

fn reap_stale_sidecar_pid(pid_path: &Path) {
    let Ok(raw) = std::fs::read_to_string(pid_path) else {
        return;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        let _ = std::fs::remove_file(pid_path);
        return;
    };
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        // Only terminate if the recorded PID is genuinely a llama-server process.
        if let Ok(out) = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
        {
            let comm = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            if comm.contains("llama-server") {
                let _ = std::process::Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status();
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(0x08000000)
            .status();
    }
    let _ = std::fs::remove_file(pid_path);
}

fn pick_free_loopback_port() -> AppResult<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| AppError::internal(format!("Failed to allocate local port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| AppError::internal(format!("Failed reading local port: {e}")))?
        .port();
    Ok(port)
}

fn read_log_tail(log_path: &Path) -> String {
    let Ok(raw) = std::fs::read_to_string(log_path) else {
        return String::new();
    };
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(4);
    lines[start..].join(" | ")
}

async fn wait_until_healthy(base_url: &str, child: &mut Child, log_path: &Path) -> AppResult<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| AppError::internal(e.to_string()))?;
    let health_url = format!("{base_url}/health");

    for _ in 0..300 {
        if let Ok(Some(status)) = child.try_wait() {
            let tail = read_log_tail(log_path);
            let detail = if tail.is_empty() {
                format!("Local llama-server exited early with status {status}")
            } else {
                format!("Local llama-server exited ({status}): {tail}")
            };
            return Err(AppError::internal(detail));
        }
        if let Ok(resp) = client.get(&health_url).send().await {
            if resp.status().is_success() {
                return Ok(());
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    let tail = read_log_tail(log_path);
    let detail = if tail.is_empty() {
        "Timed out waiting for local llama-server to become ready".to_string()
    } else {
        format!("Timed out waiting for local llama-server: {tail}")
    };
    Err(AppError::internal(detail))
}
