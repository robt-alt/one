use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use crate::domain::agent::UpdateAgentInput;
use crate::domain::local_runtime::{DownloadTaskState, LocalRuntimeStatus, OllamaStatus};
use crate::domain::settings::{AppSettings, UpdateSettingsInput};
use crate::infra::local_runtime::{
    downloader::{download_with_mirrors, extract_llama_archive, resolve_llama_release_asset},
    hardware::detect_hardware,
    model_catalog::{
        find_model_spec, list_managed_models, model_file_path, resolve_installed_model,
        DEFAULT_MANAGED_MODEL_ID,
    },
    sidecar::BuiltinSidecarManager,
};
use crate::infra::providers::ollama::{ensure_ollama_serving, probe_ollama, pull_ollama_model};
use crate::infra::providers::registry::{adapter_capabilities, is_valid_provider};
use crate::infra::sqlite::{
    agent_repo::AgentRepo, room_repo::RoomRepo, seed::ensure_default_admin_agent,
    settings_repo::SettingsRepo, Database,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::{default_workspace_dir, AppPaths};

struct LocalRuntimeInner {
    paths: AppPaths,
    db: Database,
    events: Arc<dyn EventBus>,
    sidecar: BuiltinSidecarManager,
    download_state: StdMutex<DownloadTaskState>,
    active_cancel: StdMutex<Option<Arc<AtomicBool>>>,
}

#[derive(Clone)]
pub struct LocalRuntimeService {
    inner: Arc<LocalRuntimeInner>,
}

impl LocalRuntimeService {
    pub fn new(
        paths: AppPaths,
        db: Database,
        events: Arc<dyn EventBus>,
        sidecar: BuiltinSidecarManager,
    ) -> Self {
        Self {
            inner: Arc::new(LocalRuntimeInner {
                paths,
                db,
                events,
                sidecar,
                download_state: StdMutex::new(DownloadTaskState::default()),
                active_cancel: StdMutex::new(None),
            }),
        }
    }

    pub fn sidecar(&self) -> &BuiltinSidecarManager {
        &self.inner.sidecar
    }

    pub fn has_active_download(&self) -> bool {
        self.inner.active_cancel.lock().unwrap().is_some()
    }

    /// Quietly pre-warm a specific built-in model in the background if engine and file are installed.
    pub fn warmup_model(&self, model_id: &str) {
        let target = if model_id.trim().is_empty() {
            self.current_settings()
                .map(|s| s.builtin_model_id)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_MANAGED_MODEL_ID.to_string())
        } else {
            model_id.trim().to_string()
        };
        if !self.inner.sidecar.is_engine_installed()
            || resolve_installed_model(&self.inner.paths.models_dir, &target).is_none()
        {
            return;
        }
        let sidecar = self.inner.sidecar.clone();
        self.warmup_model_with_delay(&target, Duration::ZERO, sidecar);
    }

    fn warmup_model_with_delay(
        &self,
        model_id: &str,
        delay: Duration,
        sidecar: BuiltinSidecarManager,
    ) {
        let target = model_id.to_string();
        spawn_bg(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            match sidecar.ensure_running(&target).await {
                Ok(base_url) => {
                    // Run a 1-token warm-up completion so GPU compute kernels & KV cache are hot before the first user turn.
                    if let Ok(client) = reqwest::Client::builder()
                        .no_proxy()
                        .timeout(std::time::Duration::from_secs(15))
                        .build()
                    {
                        let _ = client
                            .post(format!("{base_url}/v1/chat/completions"))
                            .json(&serde_json::json!({
                                "model": target,
                                "messages": [{ "role": "user", "content": "hi" }],
                                "max_tokens": 1,
                                "temperature": 0.0,
                                "stream": false
                            }))
                            .send()
                            .await;
                    }
                }
                Err(e) => {
                    tracing::warn!("Background warmup of builtin llama-server failed: {e}");
                }
            }
        });
    }

    /// Quietly pre-warm a managed local model when the agent's provider uses built-in managed models.
    pub fn warmup_if_managed(&self, provider: &str, model_id: &str) {
        if adapter_capabilities(provider)
            .map(|c| c.uses_managed_models)
            .unwrap_or(false)
        {
            self.warmup_model(model_id);
        }
    }

    /// Quietly pre-warm the built-in local inference engine on startup when configured on the
    /// default Group Admin (via onboarding, Settings, or Contacts), eliminating cold-start wait.
    pub fn warmup_if_configured(&self) {
        // Always sweep stale `llama-server.<dead_owner>.pid` files on startup even when builtin is
        // currently disabled, so hard-killed dev/daemon sessions never leave orphaned sidecars behind.
        let sweep_sidecar = self.inner.sidecar.clone();
        spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || sweep_sidecar.reap_stale_orphans()).await;
        });

        let Ok(settings) = self.current_settings() else {
            return;
        };
        let admin_agent = if !settings.default_admin_agent_id.trim().is_empty() {
            AgentRepo::new(self.inner.db.clone())
                .get(&settings.default_admin_agent_id)
                .ok()
                .flatten()
        } else {
            None
        };

        let is_managed = |provider: &str| {
            adapter_capabilities(provider)
                .map(|c| c.uses_managed_models)
                .unwrap_or(false)
        };
        let uses_builtin = admin_agent
            .as_ref()
            .map(|a| is_managed(&a.provider))
            .unwrap_or(false)
            || is_managed(&settings.default_admin_provider);

        if !uses_builtin {
            return;
        }
        let model_id = admin_agent
            .as_ref()
            .map(|a| a.model.clone())
            .filter(|m| !m.trim().is_empty())
            .or_else(|| {
                let m = settings.default_admin_model.trim();
                if m.is_empty() { None } else { Some(m.to_string()) }
            })
            .unwrap_or_else(|| settings.builtin_model_id.clone());

        // Stagger launch warmup by 2.5s so llama-server never competes with first-frame hydration or initial clicks.
        let target = if model_id.trim().is_empty() {
            DEFAULT_MANAGED_MODEL_ID.to_string()
        } else {
            model_id.trim().to_string()
        };
        if self.inner.sidecar.is_engine_installed()
            && resolve_installed_model(&self.inner.paths.models_dir, &target).is_some()
        {
            self.warmup_model_with_delay(
                &target,
                Duration::from_millis(2500),
                self.inner.sidecar.clone(),
            );
        }
    }

    pub fn shutdown_blocking(&self) {
        if let Some(flag) = self.inner.active_cancel.lock().unwrap().take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.inner.sidecar.shutdown_blocking();
    }

    fn current_settings(&self) -> AppResult<AppSettings> {
        let fallback = default_workspace_dir();
        SettingsRepo::new(self.inner.db.clone()).get(&fallback)
    }

    fn emit_progress(&self, next: DownloadTaskState) {
        {
            let mut guard = self.inner.download_state.lock().unwrap();
            *guard = next.clone();
        }
        self.inner
            .events
            .emit(DomainEvent::LocalRuntimeProgress { download: next });
    }

    fn is_download_active(&self) -> bool {
        let guard = self.inner.download_state.lock().unwrap();
        matches!(
            guard.stage.as_str(),
            "preparing" | "downloading_engine" | "extracting_engine" | "downloading_model" | "pulling"
        )
    }

    pub async fn status(&self) -> AppResult<LocalRuntimeStatus> {
        let svc = self.clone();
        let settings = tokio::task::spawn_blocking(move || svc.current_settings())
            .await
            .map_err(|e| AppError::internal(e.to_string()))??;
        let hardware = detect_hardware();
        let engine_installed = self.inner.sidecar.is_engine_installed();
        let (engine_running, engine_port, running_model) = self.inner.sidecar.status_snapshot().await;
        let active_model_id = if !running_model.is_empty() {
            running_model
        } else if !settings.builtin_model_id.trim().is_empty() {
            settings.builtin_model_id.clone()
        } else {
            DEFAULT_MANAGED_MODEL_ID.to_string()
        };
        let models_dir = self.inner.paths.models_dir.clone();
        let active_for_list = active_model_id.clone();
        let models = tokio::task::spawn_blocking(move || {
            list_managed_models(&models_dir, &active_for_list)
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))?;
        let ollama = probe_ollama(&settings.ollama_base_url).await;
        let download = self.inner.download_state.lock().unwrap().clone();

        Ok(LocalRuntimeStatus {
            hardware,
            engine_installed,
            engine_running,
            engine_port,
            active_model_id,
            models,
            ollama,
            download,
        })
    }

    pub async fn test_ollama(&self, base_url_override: Option<&str>) -> AppResult<OllamaStatus> {
        let settings = self.current_settings()?;
        let url = base_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(settings.ollama_base_url.as_str());
        Ok(ensure_ollama_serving(url).await)
    }

    /// Configure the default Group Admin agent to any valid provider/model and optionally complete onboarding.
    pub fn configure_admin(
        &self,
        provider: &str,
        model: &str,
        effort: &str,
        mark_onboarded: bool,
    ) -> AppResult<AppSettings> {
        let clean_provider = provider.trim();
        if !is_valid_provider(clean_provider) {
            return Err(AppError::invalid("provider.unsupported")
                .with_param("provider", clean_provider.to_string()));
        }
        let fallback = default_workspace_dir();
        let admin = ensure_default_admin_agent(&self.inner.db, &fallback)?;
        let agent_repo = AgentRepo::new(self.inner.db.clone());
        let room_repo = RoomRepo::new(self.inner.db.clone());
        let settings_repo = SettingsRepo::new(self.inner.db.clone());

        agent_repo.update(
            &admin.id,
            &UpdateAgentInput {
                provider: Some(clean_provider.to_string()),
                model: Some(model.trim().to_string()),
                reasoning_effort: Some(effort.trim().to_string()),
                ..Default::default()
            },
        )?;

        let updated = settings_repo.update(
            &UpdateSettingsInput {
                default_admin_provider: Some(clean_provider.to_string()),
                default_admin_model: Some(model.trim().to_string()),
                default_admin_effort: Some(effort.trim().to_string()),
                builtin_model_id: if clean_provider == "builtin" && !model.trim().is_empty() {
                    Some(model.trim().to_string())
                } else {
                    None
                },
                admin_onboarding_completed: if mark_onboarded { Some(true) } else { None },
                ..Default::default()
            },
            &fallback,
        )?;

        self.inner.events.emit(DomainEvent::AgentsChanged {
            agents: agent_repo.list()?,
        });
        let active_space = self.inner.db.active_space_id();
        self.inner.events.emit(DomainEvent::RoomsChanged {
            rooms: room_repo.list_in_space(&active_space)?,
        });
        self.inner.events.emit(DomainEvent::SettingsChanged {
            settings: updated.clone(),
        });
        if clean_provider == "builtin" {
            self.warmup_model(model);
        }
        Ok(updated)
    }

    pub fn mark_onboarding_completed(&self) -> AppResult<AppSettings> {
        let fallback = default_workspace_dir();
        let updated = SettingsRepo::new(self.inner.db.clone()).update(
            &UpdateSettingsInput {
                admin_onboarding_completed: Some(true),
                ..Default::default()
            },
            &fallback,
        )?;
        self.inner.events.emit(DomainEvent::SettingsChanged {
            settings: updated.clone(),
        });
        Ok(updated)
    }

    /// Download missing `llama-server` runtime + GGUF model with mirror failover & Range resume,
    /// then optionally bind the Group Admin automatically.
    pub fn start_builtin_setup(
        &self,
        model_id: &str,
        bind_admin: bool,
    ) -> AppResult<DownloadTaskState> {
        if self.is_download_active() {
            return Err(AppError::invalid("runtime.download_in_progress"));
        }
        let target_id = if model_id.trim().is_empty() {
            DEFAULT_MANAGED_MODEL_ID
        } else {
            model_id.trim()
        };
        let spec = find_model_spec(target_id).ok_or_else(|| {
            AppError::not_found("runtime.model_not_found").with_param("model", target_id.to_string())
        })?;

        let cancel = Arc::new(AtomicBool::new(false));
        *self.inner.active_cancel.lock().unwrap() = Some(cancel.clone());

        let initial = DownloadTaskState {
            kind: "builtin_setup".to_string(),
            target_id: spec.id.to_string(),
            stage: "preparing".to_string(),
            downloaded_bytes: 0,
            total_bytes: spec.size_bytes,
            speed_bytes_per_sec: 0,
            percent: 0.0,
            message: String::new(),
            error: String::new(),
        };
        self.emit_progress(initial.clone());

        let svc = self.clone();
        spawn_bg(async move {
            let res = svc.run_builtin_setup_task(spec.id, bind_admin, cancel.clone()).await;
            *svc.inner.active_cancel.lock().unwrap() = None;
            match res {
                Ok(()) => {
                    svc.emit_progress(DownloadTaskState {
                        kind: "builtin_setup".to_string(),
                        target_id: spec.id.to_string(),
                        stage: "ready".to_string(),
                        downloaded_bytes: spec.size_bytes,
                        total_bytes: spec.size_bytes,
                        speed_bytes_per_sec: 0,
                        percent: 100.0,
                        message: String::new(),
                        error: String::new(),
                    });
                }
                Err(e) => {
                    let cancelled = cancel.load(Ordering::Relaxed) || e.code == "runtime.download_cancelled";
                    svc.emit_progress(DownloadTaskState {
                        kind: "builtin_setup".to_string(),
                        target_id: spec.id.to_string(),
                        stage: if cancelled { "cancelled" } else { "error" }.to_string(),
                        downloaded_bytes: 0,
                        total_bytes: spec.size_bytes,
                        speed_bytes_per_sec: 0,
                        percent: 0.0,
                        message: String::new(),
                        error: if cancelled { String::new() } else { e.to_string() },
                    });
                }
            }
        });

        Ok(initial)
    }

    async fn run_builtin_setup_task(
        &self,
        model_id: &str,
        bind_admin: bool,
        cancel: Arc<AtomicBool>,
    ) -> AppResult<()> {
        let spec = find_model_spec(model_id)
            .ok_or_else(|| AppError::not_found("runtime.model_not_found"))?;
        let hw = detect_hardware();

        // Step 1: Download & extract llama-server for active platform variant if not yet installed
        if !self.inner.sidecar.is_engine_installed() {
            self.emit_progress(DownloadTaskState {
                kind: "builtin_setup".to_string(),
                target_id: spec.id.to_string(),
                stage: "downloading_engine".to_string(),
                downloaded_bytes: 0,
                total_bytes: 0,
                speed_bytes_per_sec: 0,
                percent: 0.0,
                message: hw.active_variant.as_str().to_string(),
                error: String::new(),
            });

            let (asset_name, urls, expected_size) =
                resolve_llama_release_asset(&hw.active_variant).await?;
            let variant_dir = self.inner.sidecar.runtime_variant_dir(&hw.active_variant);
            std::fs::create_dir_all(&variant_dir)?;
            let archive_path = variant_dir.join(&asset_name);

            let svc_ref = self.clone();
            let tid = spec.id.to_string();
            let variant_label = hw.active_variant.as_str().to_string();
            download_with_mirrors(&urls, &archive_path, expected_size, cancel.clone(), move |p| {
                let pct = if p.total_bytes > 0 {
                    ((p.downloaded_bytes as f64) * 100.0 / (p.total_bytes as f64)).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                svc_ref.emit_progress(DownloadTaskState {
                    kind: "builtin_setup".to_string(),
                    target_id: tid.clone(),
                    stage: "downloading_engine".to_string(),
                    downloaded_bytes: p.downloaded_bytes,
                    total_bytes: p.total_bytes,
                    speed_bytes_per_sec: p.speed_bytes_per_sec,
                    percent: pct,
                    message: variant_label.clone(),
                    error: String::new(),
                });
            })
            .await?;

            self.emit_progress(DownloadTaskState {
                kind: "builtin_setup".to_string(),
                target_id: spec.id.to_string(),
                stage: "extracting_engine".to_string(),
                downloaded_bytes: expected_size,
                total_bytes: expected_size,
                speed_bytes_per_sec: 0,
                percent: 100.0,
                message: asset_name,
                error: String::new(),
            });

            let archive_for_extract = archive_path.clone();
            let target_for_extract = variant_dir.clone();
            tokio::task::spawn_blocking(move || {
                let res = extract_llama_archive(&archive_for_extract, &target_for_extract);
                let _ = std::fs::remove_file(&archive_for_extract);
                res
            })
            .await
            .map_err(|e| AppError::internal(e.to_string()))??;
        }

        // Step 2: Download GGUF model if not yet installed
        if resolve_installed_model(&self.inner.paths.models_dir, spec.id).is_none() {
            let dest = model_file_path(&self.inner.paths.models_dir, spec);
            let urls: Vec<String> = spec.urls.iter().map(|s| (*s).to_string()).collect();
            let svc_ref = self.clone();
            let tid = spec.id.to_string();
            download_with_mirrors(&urls, &dest, spec.size_bytes, cancel.clone(), move |p| {
                let pct = if p.total_bytes > 0 {
                    ((p.downloaded_bytes as f64) * 100.0 / (p.total_bytes as f64)).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                svc_ref.emit_progress(DownloadTaskState {
                    kind: "builtin_setup".to_string(),
                    target_id: tid.clone(),
                    stage: "downloading_model".to_string(),
                    downloaded_bytes: p.downloaded_bytes,
                    total_bytes: p.total_bytes,
                    speed_bytes_per_sec: p.speed_bytes_per_sec,
                    percent: pct,
                    message: spec.label.to_string(),
                    error: String::new(),
                });
            })
            .await?;
        }

        // Step 3: Warm up engine & bind admin if requested (without prematurely marking the
        // full multi-step first-run wizard completed while user is still on later steps).
        let _ = self.inner.sidecar.ensure_running(spec.id).await;
        if bind_admin {
            self.configure_admin("builtin", spec.id, "", false)?;
        } else {
            let fallback = default_workspace_dir();
            let updated = SettingsRepo::new(self.inner.db.clone()).update(
                &UpdateSettingsInput {
                    builtin_model_id: Some(spec.id.to_string()),
                    ..Default::default()
                },
                &fallback,
            )?;
            self.inner
                .events
                .emit(DomainEvent::SettingsChanged { settings: updated });
        }
        Ok(())
    }

    /// Pull a model through the user's local Ollama server with streaming progress events.
    pub fn start_ollama_pull(
        &self,
        model_name: &str,
        bind_admin: bool,
    ) -> AppResult<DownloadTaskState> {
        if self.is_download_active() {
            return Err(AppError::invalid("runtime.download_in_progress"));
        }
        let clean_name = model_name.trim().to_string();
        if clean_name.is_empty() {
            return Err(AppError::invalid("runtime.model_name_required"));
        }
        let settings = self.current_settings()?;
        let base_url = settings.ollama_base_url;

        let cancel = Arc::new(AtomicBool::new(false));
        *self.inner.active_cancel.lock().unwrap() = Some(cancel.clone());

        let initial = DownloadTaskState {
            kind: "ollama_pull".to_string(),
            target_id: clean_name.clone(),
            stage: "pulling".to_string(),
            downloaded_bytes: 0,
            total_bytes: 0,
            speed_bytes_per_sec: 0,
            percent: 0.0,
            message: "starting".to_string(),
            error: String::new(),
        };
        self.emit_progress(initial.clone());

        let svc = self.clone();
        spawn_bg(async move {
            let svc_prog = svc.clone();
            let tid = clean_name.clone();
            let res = pull_ollama_model(&base_url, &clean_name, cancel.clone(), move |sample| {
                let pct = if sample.total > 0 {
                    ((sample.completed as f64) * 100.0 / (sample.total as f64)).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                svc_prog.emit_progress(DownloadTaskState {
                    kind: "ollama_pull".to_string(),
                    target_id: tid.clone(),
                    stage: "pulling".to_string(),
                    downloaded_bytes: sample.completed,
                    total_bytes: sample.total,
                    speed_bytes_per_sec: 0,
                    percent: pct,
                    message: sample.status,
                    error: String::new(),
                });
            })
            .await;

            *svc.inner.active_cancel.lock().unwrap() = None;
            match res {
                Ok(()) => {
                    if bind_admin {
                        let _ = svc.configure_admin("ollama", &clean_name, "", false);
                    }
                    svc.emit_progress(DownloadTaskState {
                        kind: "ollama_pull".to_string(),
                        target_id: clean_name,
                        stage: "ready".to_string(),
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        speed_bytes_per_sec: 0,
                        percent: 100.0,
                        message: "success".to_string(),
                        error: String::new(),
                    });
                }
                Err(e) => {
                    let cancelled = cancel.load(Ordering::Relaxed) || e.code == "runtime.download_cancelled";
                    svc.emit_progress(DownloadTaskState {
                        kind: "ollama_pull".to_string(),
                        target_id: clean_name,
                        stage: if cancelled { "cancelled" } else { "error" }.to_string(),
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        speed_bytes_per_sec: 0,
                        percent: 0.0,
                        message: String::new(),
                        error: if cancelled { String::new() } else { e.to_string() },
                    });
                }
            }
        });

        Ok(initial)
    }

    pub fn cancel_download(&self) -> AppResult<bool> {
        if let Some(flag) = self.inner.active_cancel.lock().unwrap().as_ref() {
            flag.store(true, Ordering::Relaxed);
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn delete_managed_model(&self, model_id: &str) -> AppResult<LocalRuntimeStatus> {
        let spec = find_model_spec(model_id).ok_or_else(|| {
            AppError::not_found("runtime.model_not_found").with_param("model", model_id.to_string())
        })?;
        let (_, _, running_id) = self.inner.sidecar.status_snapshot().await;
        if running_id == spec.id {
            self.inner.sidecar.stop().await;
        }
        let path = model_file_path(&self.inner.paths.models_dir, spec);
        let part = path.with_extension("gguf.part");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&part);
        self.status().await
    }
}

fn spawn_bg<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    crate::shared::runtime::spawn_bg(fut);
}
