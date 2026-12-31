use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Resolved local CLI login specification returned by Core so the thin desktop shell can open
/// the user's native terminal without opening SQLite directly (`T-P1-07`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderLoginLaunchSpec {
    pub exe: String,
    pub args: Vec<String>,
    pub extra_env: Vec<(String, String)>,
}

use crate::domain::provider::{ProviderInfo, ProviderInstallState, ProviderTestResult};
use crate::domain::settings::{ProviderUserConfig, UpdateSettingsInput};
use crate::infra::local_runtime::sidecar::BuiltinSidecarManager;
use crate::infra::providers::adapter::ProbeContext;
use crate::infra::providers::catalog::invalidate_provider_catalog_cache;
use crate::infra::providers::cli_locator::resolve_cli_for_provider;
use crate::infra::providers::installer::{
    install_managed_npm_cli, launch_interactive_login, open_external_url, probe_cli_version,
    uninstall_managed_npm_cli,
};
use crate::infra::providers::registry::{find_adapter, probe_provider_info};
use crate::infra::providers::runtime_pool::PersistentRuntimePool;
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::{default_workspace_dir, AppPaths};

const MAX_INSTALL_LOG_LINES: usize = 160;

/// Provider-agnostic application service for installing managed CLIs, persisting scoped provider
/// config/credentials, triggering official interactive logins, and testing CLI readiness.
///
/// Never branches on provider IDs — everything is driven strictly by `ProviderAdapter::install_spec`
/// and `ProviderAdapter::auth_spec`.
#[derive(Clone)]
pub struct ProviderSetupService {
    paths: AppPaths,
    settings_repo: SettingsRepo,
    sidecar: BuiltinSidecarManager,
    events: Arc<dyn EventBus>,
    install_states: Arc<Mutex<HashMap<String, ProviderInstallState>>>,
    runtime_pool: Option<Arc<PersistentRuntimePool>>,
}

impl ProviderSetupService {
    pub fn new(
        paths: AppPaths,
        db: Database,
        events: Arc<dyn EventBus>,
        sidecar: BuiltinSidecarManager,
    ) -> Self {
        Self {
            paths,
            settings_repo: SettingsRepo::new(db),
            sidecar,
            events,
            install_states: Arc::new(Mutex::new(HashMap::new())),
            runtime_pool: None,
        }
    }

    pub fn with_runtime_pool(mut self, pool: Arc<PersistentRuntimePool>) -> Self {
        self.runtime_pool = Some(pool);
        self
    }

    pub fn has_active_operation(&self) -> bool {
        self.install_states
            .lock()
            .unwrap()
            .values()
            .any(|s| s.status == "running")
    }

    pub fn get_install_state(&self, provider_id: &str) -> ProviderInstallState {
        let guard = self.install_states.lock().unwrap();
        guard
            .get(provider_id)
            .cloned()
            .unwrap_or_else(|| ProviderInstallState {
                provider_id: provider_id.to_string(),
                status: "idle".to_string(),
                ..Default::default()
            })
    }

    fn update_and_emit(&self, state: ProviderInstallState) {
        {
            let mut guard = self.install_states.lock().unwrap();
            guard.insert(state.provider_id.clone(), state.clone());
        }
        self.events.emit(DomainEvent::ProviderInstallProgress { state });
    }

    fn append_log_line(&self, provider_id: &str, line: String) {
        let next = {
            let mut guard = self.install_states.lock().unwrap();
            let entry = guard
                .entry(provider_id.to_string())
                .or_insert_with(|| ProviderInstallState {
                    provider_id: provider_id.to_string(),
                    status: "running".to_string(),
                    ..Default::default()
                });
            entry.logs.push(line);
            if entry.logs.len() > MAX_INSTALL_LOG_LINES {
                let drop_count = entry.logs.len() - MAX_INSTALL_LOG_LINES;
                entry.logs.drain(0..drop_count);
            }
            entry.clone()
        };
        self.events
            .emit(DomainEvent::ProviderInstallProgress { state: next });
    }

    /// Persist user `binary_path` and scoped `env` overrides for a single provider, returning
    /// its freshly probed [`ProviderInfo`].
    pub fn save_config(
        &self,
        provider_id: &str,
        config: ProviderUserConfig,
    ) -> AppResult<ProviderInfo> {
        let adapter = find_adapter(provider_id).ok_or_else(|| {
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        })?;

        let fallback_ws = default_workspace_dir();
        let mut settings = self.settings_repo.get(&fallback_ws)?;
        let mut map = settings.provider_configs.clone();
        map.insert(provider_id.to_string(), config);

        settings = self.settings_repo.update(
            &UpdateSettingsInput {
                provider_configs: Some(map),
                ..Default::default()
            },
            &fallback_ws,
        )?;

        invalidate_provider_catalog_cache(provider_id);
        if let Some(ref pool) = self.runtime_pool {
            pool.evict_provider(provider_id);
        }
        self.events.emit(DomainEvent::SettingsChanged {
            settings: settings.clone(),
        });

        let ctx = ProbeContext {
            sidecar: Some(&self.sidecar),
            runtime_dir: Some(&self.paths.runtime_dir),
            ollama_base_url: &settings.ollama_base_url,
            acp_agents: &settings.acp_agents,
            provider_configs: Some(&settings.provider_configs),
        };
        Ok(probe_provider_info(adapter, &ctx))
    }

    /// Start an asynchronous managed CLI installation based on `adapter.install_spec()`.
    pub fn start_install(&self, provider_id: &str) -> AppResult<ProviderInstallState> {
        let adapter = find_adapter(provider_id).ok_or_else(|| {
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        })?;
        let spec = adapter.install_spec().ok_or_else(|| {
            AppError::invalid("provider.install_unsupported")
                .with_param("provider", adapter.meta().label.to_string())
        })?;
        if spec.strategy != "npm_managed" || spec.npm_package.trim().is_empty() {
            return Err(AppError::invalid("provider.install_unsupported")
                .with_param("provider", adapter.meta().label.to_string()));
        }

        {
            let guard = self.install_states.lock().unwrap();
            if let Some(existing) = guard.get(provider_id) {
                if existing.status == "running" {
                    return Ok(existing.clone());
                }
            }
        }

        let initial = ProviderInstallState {
            provider_id: provider_id.to_string(),
            action: "install".to_string(),
            status: "running".to_string(),
            step: format!("Installing {}", spec.npm_package),
            logs: Vec::new(),
            error_code: String::new(),
            error: String::new(),
        };
        self.update_and_emit(initial.clone());

        let svc = self.clone();
        let pid = provider_id.to_string();
        let npm_package = spec.npm_package;
        let expected_cli = adapter.meta().cli.to_string();
        let runtime_dir = self.paths.runtime_dir.clone();

        let install_fut = async move {
            let svc_log = svc.clone();
            let pid_log = pid.clone();
            let res = install_managed_npm_cli(
                &runtime_dir,
                &pid,
                &npm_package,
                &expected_cli,
                move |line| {
                    svc_log.append_log_line(&pid_log, line);
                },
            )
            .await;

            match res {
                Ok(_bin) => {
                    invalidate_provider_catalog_cache(&pid);
                    let mut final_state = svc.get_install_state(&pid);
                    final_state.status = "done".to_string();
                    final_state.step = "done".to_string();
                    final_state.error_code.clear();
                    final_state.error.clear();
                    svc.update_and_emit(final_state);
                }
                Err(err) => {
                    let mut final_state = svc.get_install_state(&pid);
                    final_state.status = "error".to_string();
                    final_state.step = "error".to_string();
                    final_state.error_code = err.code.clone();
                    final_state.error = err.detail.clone();
                    svc.update_and_emit(final_state);
                }
            }
        };

        crate::shared::runtime::spawn_bg(install_fut);

        Ok(initial)
    }

    /// Start an asynchronous background removal of One's isolated managed CLI directory.
    pub fn start_uninstall(&self, provider_id: &str) -> AppResult<ProviderInstallState> {
        let adapter = find_adapter(provider_id).ok_or_else(|| {
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        })?;
        let spec = adapter.install_spec().ok_or_else(|| {
            AppError::invalid("provider.uninstall_unsupported")
                .with_param("provider", adapter.meta().label.to_string())
        })?;
        if spec.strategy != "npm_managed" {
            return Err(AppError::invalid("provider.uninstall_unsupported")
                .with_param("provider", adapter.meta().label.to_string()));
        }

        {
            let guard = self.install_states.lock().unwrap();
            if let Some(existing) = guard.get(provider_id) {
                if existing.status == "running" {
                    return Err(AppError::conflict("provider.install_in_progress")
                        .with_param("provider", adapter.meta().label.to_string()));
                }
            }
        }

        let initial = ProviderInstallState {
            provider_id: provider_id.to_string(),
            action: "uninstall".to_string(),
            status: "running".to_string(),
            step: "uninstalling".to_string(),
            logs: Vec::new(),
            error_code: String::new(),
            error: String::new(),
        };
        self.update_and_emit(initial.clone());

        let svc = self.clone();
        let pid = provider_id.to_string();
        let runtime_dir = self.paths.runtime_dir.clone();

        let uninstall_fut = async move {
            let pid_blocking = pid.clone();
            let res = tokio::task::spawn_blocking(move || {
                uninstall_managed_npm_cli(&runtime_dir, &pid_blocking)
            })
            .await;

            match res {
                Ok(Ok(_)) => {
                    invalidate_provider_catalog_cache(&pid);
                    svc.update_and_emit(ProviderInstallState {
                        provider_id: pid,
                        action: "uninstall".to_string(),
                        status: "done".to_string(),
                        step: "done".to_string(),
                        logs: Vec::new(),
                        error_code: String::new(),
                        error: String::new(),
                    });
                }
                Ok(Err(err)) => {
                    svc.update_and_emit(ProviderInstallState {
                        provider_id: pid,
                        action: "uninstall".to_string(),
                        status: "error".to_string(),
                        step: "error".to_string(),
                        logs: Vec::new(),
                        error_code: err.code,
                        error: err.detail,
                    });
                }
                Err(join_err) => {
                    svc.update_and_emit(ProviderInstallState {
                        provider_id: pid,
                        action: "uninstall".to_string(),
                        status: "error".to_string(),
                        step: "error".to_string(),
                        logs: Vec::new(),
                        error_code: "internal".to_string(),
                        error: join_err.to_string(),
                    });
                }
            }
        };

        crate::shared::runtime::spawn_bg(uninstall_fut);

        Ok(initial)
    }

    /// Resolve the interactive terminal login executable, args, and extra env from persisted
    /// settings without spawning a terminal inside headless Core (`T-P1-07`).
    pub fn resolve_login_spec(&self, provider_id: &str) -> AppResult<ProviderLoginLaunchSpec> {
        let adapter = find_adapter(provider_id).ok_or_else(|| {
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        })?;
        let auth_spec = adapter.auth_spec().ok_or_else(|| {
            AppError::invalid("provider.login_unsupported")
                .with_param("provider", adapter.meta().label.to_string())
        })?;
        if !auth_spec.supports_oauth_login {
            return Err(AppError::invalid("provider.login_unsupported")
                .with_param("provider", adapter.meta().label.to_string()));
        }

        let fallback_ws = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback_ws)?;
        let custom_bin = settings
            .provider_configs
            .get(provider_id)
            .map(|c| c.binary_path.as_str())
            .unwrap_or("");
        let (exe, _) = resolve_cli_for_provider(
            provider_id,
            adapter.meta().cli,
            custom_bin,
            Some(&self.paths.runtime_dir),
        )
        .ok_or_else(|| {
            AppError::invalid("provider.cli_not_found")
                .with_param("cli", adapter.meta().cli.to_string())
        })?;

        let extra_env: Vec<(String, String)> = settings
            .provider_configs
            .get(provider_id)
            .map(|c| c.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();

        Ok(ProviderLoginLaunchSpec {
            exe: exe.to_string_lossy().into_owned(),
            args: auth_spec.login_args,
            extra_env,
        })
    }

    /// Launch the provider's official interactive login command inside the user's native terminal.
    pub fn launch_login(&self, provider_id: &str) -> AppResult<String> {
        let spec = self.resolve_login_spec(provider_id)?;
        launch_interactive_login(&PathBuf::from(&spec.exe), &spec.args, &spec.extra_env)
    }

    /// Resolve the official download / documentation URL for a provider without opening a browser.
    pub fn resolve_docs_url(&self, provider_id: &str) -> AppResult<String> {
        let adapter = find_adapter(provider_id).ok_or_else(|| {
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        })?;
        Ok(adapter
            .install_spec()
            .map(|s| s.docs_url)
            .unwrap_or_default())
    }

    /// Open the provider's official download / documentation page in the default browser.
    pub fn open_docs(&self, provider_id: &str) -> AppResult<()> {
        let url = self.resolve_docs_url(provider_id)?;
        open_external_url(&url)
    }

    /// Re-probe one provider and run a fast `--version` check when a CLI executable is present.
    pub async fn test_provider(&self, provider_id: &str) -> AppResult<ProviderTestResult> {
        let adapter = find_adapter(provider_id).ok_or_else(|| {
            AppError::invalid("provider.unsupported").with_param("provider", provider_id.to_string())
        })?;

        let fallback_ws = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback_ws)?;
        let sidecar = self.sidecar.clone();
        let runtime_dir = self.paths.runtime_dir.clone();
        let provider_id_owned = provider_id.to_string();

        let (info, extra_env) = tokio::task::spawn_blocking(move || {
            let ctx = ProbeContext {
                sidecar: Some(&sidecar),
                runtime_dir: Some(&runtime_dir),
                ollama_base_url: &settings.ollama_base_url,
                acp_agents: &settings.acp_agents,
                provider_configs: Some(&settings.provider_configs),
            };
            let info = probe_provider_info(adapter, &ctx);
            let env_pairs: Vec<(String, String)> = settings
                .provider_configs
                .get(&provider_id_owned)
                .map(|c| c.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            (info, env_pairs)
        })
        .await
        .map_err(|e| AppError::internal(e.to_string()))?;

        if !info.installed {
            return Ok(ProviderTestResult {
                ok: false,
                installed: false,
                auth_status: info.auth_status,
                resolved_path: info.resolved_path,
                version: String::new(),
                detail: String::new(),
            });
        }

        let mut version = String::new();
        let mut exec_err = String::new();
        if (info.capabilities.transport == "cli" || info.capabilities.transport == "acp")
            && !info.resolved_path.is_empty()
        {
            let exe = PathBuf::from(&info.resolved_path);
            if exe.is_file() {
                match probe_cli_version(&exe, &extra_env).await {
                    Ok(v) => version = v,
                    Err(e) => exec_err = e,
                }
            }
        }

        let ok = info.available && exec_err.is_empty();
        let detail = if !exec_err.is_empty() {
            exec_err
        } else {
            info.auth_detail
        };

        Ok(ProviderTestResult {
            ok,
            installed: info.installed,
            auth_status: info.auth_status,
            resolved_path: info.resolved_path,
            version,
            detail,
        })
    }
}
