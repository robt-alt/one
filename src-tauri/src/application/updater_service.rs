use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::application::AppServices;
use crate::domain::updater::{
    compute_download_percent, current_platform_target, is_updater_configured, AppUpdateState,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::time::now_epoch;

/// First silent check happens 5 minutes after app launch (zero startup impact).
const INITIAL_CHECK_DELAY_SECS: u64 = 5 * 60;
/// Periodic silent check cadence while the desktop app remains open (1 hour).
const PERIODIC_CHECK_INTERVAL_SECS: u64 = 60 * 60;
/// HTTP timeout for manifest checks so slow or offline networks degrade swiftly.
const CHECK_TIMEOUT_SECS: u64 = 20;
/// Minimum interval between streamed download progress events emitted to the UI.
const PROGRESS_EMIT_INTERVAL_MS: u128 = 120;

struct InFlightGuard(Arc<AtomicBool>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Manages desktop application update checks, periodic hourly background polling,
/// streaming downloads with progress events, and graceful pre-restart shutdown.
#[derive(Clone)]
pub struct UpdaterService {
    events: Arc<dyn EventBus>,
    state: Arc<Mutex<AppUpdateState>>,
    pending_update: Arc<tokio::sync::Mutex<Option<Update>>>,
    in_flight: Arc<AtomicBool>,
    scheduler_started: Arc<AtomicBool>,
    app_handle: Arc<OnceLock<AppHandle>>,
}

impl UpdaterService {
    pub fn new(events: Arc<dyn EventBus>) -> Self {
        let initial = AppUpdateState::initial(
            env!("CARGO_PKG_VERSION"),
            current_platform_target(),
            false,
        );
        Self {
            events,
            state: Arc::new(Mutex::new(initial)),
            pending_update: Arc::new(tokio::sync::Mutex::new(None)),
            in_flight: Arc::new(AtomicBool::new(false)),
            scheduler_started: Arc::new(AtomicBool::new(false)),
            app_handle: Arc::new(OnceLock::new()),
        }
    }

    /// Attach the live Tauri `AppHandle` during `.setup()` and detect whether
    /// `plugins.updater` in `tauri.conf.json` has real signing key + release endpoints.
    pub fn attach_app(&self, app: AppHandle) {
        let version = app.package_info().version.to_string();
        let configured = detect_app_updater_configured(&app);
        let _ = self.app_handle.set(app);
        let mut guard = self.state.lock().unwrap();
        guard.current_version = version;
        guard.configured = configured;
        guard.status = if configured { "idle" } else { "unconfigured" }.to_string();
    }

    pub fn get_state(&self) -> AppUpdateState {
        self.state.lock().unwrap().clone()
    }

    fn update_and_emit(&self, next: AppUpdateState) {
        {
            let mut guard = self.state.lock().unwrap();
            *guard = next.clone();
        }
        self.events
            .emit(DomainEvent::AppUpdateProgress { state: next });
    }

    fn try_acquire_flight(&self) -> Option<InFlightGuard> {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Some(InFlightGuard(self.in_flight.clone()))
        } else {
            None
        }
    }

    /// Start the gentle background update check loop:
    /// waits 5 minutes after launch, then checks once every 1 hour.
    pub fn start_scheduler(&self) {
        if self.scheduler_started.swap(true, Ordering::SeqCst) {
            return;
        }
        if !self.get_state().configured {
            tracing::info!("App updater endpoints/pubkey are placeholders; skipping background check scheduler.");
            return;
        }
        let svc = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(INITIAL_CHECK_DELAY_SECS)).await;
            loop {
                let _ = svc.check_update("scheduled").await;
                tokio::time::sleep(Duration::from_secs(PERIODIC_CHECK_INTERVAL_SECS)).await;
            }
        });
    }

    /// Check remote manifest for a newer signed release.
    /// `trigger`: `"manual"` | `"scheduled"`.
    pub async fn check_update(&self, trigger: &str) -> AppResult<AppUpdateState> {
        let prev = self.get_state();
        if matches!(prev.status.as_str(), "downloading" | "installing") {
            return Ok(prev);
        }

        if !prev.configured {
            if trigger == "scheduled" {
                return Ok(prev);
            }
            let mut next = prev;
            next.status = "unconfigured".to_string();
            next.trigger = trigger.to_string();
            next.last_checked_at = now_epoch();
            next.error_code.clear();
            next.error_detail.clear();
            self.update_and_emit(next.clone());
            return Ok(next);
        }

        let Some(app) = self.app_handle.get().cloned() else {
            return Err(AppError::internal("updater app handle not attached"));
        };

        let Some(_guard) = self.try_acquire_flight() else {
            return Ok(self.get_state());
        };

        let mut checking = prev.clone();
        checking.status = "checking".to_string();
        checking.trigger = trigger.to_string();
        checking.error_code.clear();
        checking.error_detail.clear();
        if trigger == "manual" {
            self.update_and_emit(checking);
        }

        let updater = match app
            .updater_builder()
            .timeout(Duration::from_secs(CHECK_TIMEOUT_SECS))
            .build()
        {
            Ok(u) => u,
            Err(err) => {
                return Ok(self.handle_check_failure(prev, trigger, err.to_string()));
            }
        };

        match updater.check().await {
            Ok(Some(update)) => {
                let latest_version = update.version.clone();
                let release_notes = update.body.clone().unwrap_or_default();
                let published_at = update.date.map(|d| d.unix_timestamp() as f64).unwrap_or(0.0);
                {
                    let mut slot = self.pending_update.lock().await;
                    *slot = Some(update);
                }
                let mut next = prev;
                next.status = "available".to_string();
                next.trigger = trigger.to_string();
                next.latest_version = latest_version;
                next.release_notes = release_notes;
                next.published_at = published_at;
                next.downloaded_bytes = 0;
                next.total_bytes = 0;
                next.percent = 0.0;
                next.last_checked_at = now_epoch();
                next.error_code.clear();
                next.error_detail.clear();
                self.update_and_emit(next.clone());
                Ok(next)
            }
            Ok(None) => {
                {
                    let mut slot = self.pending_update.lock().await;
                    *slot = None;
                }
                let mut next = prev;
                next.status = "up_to_date".to_string();
                next.trigger = trigger.to_string();
                next.latest_version.clear();
                next.release_notes.clear();
                next.published_at = 0.0;
                next.downloaded_bytes = 0;
                next.total_bytes = 0;
                next.percent = 0.0;
                next.last_checked_at = now_epoch();
                next.error_code.clear();
                next.error_detail.clear();
                self.update_and_emit(next.clone());
                Ok(next)
            }
            Err(err) => Ok(self.handle_check_failure(prev, trigger, err.to_string())),
        }
    }

    fn handle_check_failure(
        &self,
        prev: AppUpdateState,
        trigger: &str,
        detail: String,
    ) -> AppUpdateState {
        if trigger == "scheduled" {
            tracing::debug!("Scheduled update check skipped/failed: {detail}");
            return prev;
        }
        let mut next = prev;
        next.status = "error".to_string();
        next.trigger = trigger.to_string();
        next.last_checked_at = now_epoch();
        next.error_code = "updater.check_failed".to_string();
        next.error_detail = detail;
        self.update_and_emit(next.clone());
        next
    }

    /// Begin streaming download of the pending update, gracefully stop active One background
    /// services, verify signature & install, then restart the desktop app.
    pub async fn start_install(&self, services: AppServices) -> AppResult<AppUpdateState> {
        let cur = self.get_state();
        if !cur.configured {
            return Err(AppError::invalid("updater.unconfigured"));
        }
        if matches!(cur.status.as_str(), "downloading" | "installing") {
            return Ok(cur);
        }

        let Some(app) = self.app_handle.get().cloned() else {
            return Err(AppError::internal("updater app handle not attached"));
        };

        let Some(guard) = self.try_acquire_flight() else {
            return Err(AppError::conflict("updater.in_progress"));
        };

        let pending = {
            let mut slot = self.pending_update.lock().await;
            slot.take()
        };
        let Some(update) = pending else {
            return Err(AppError::invalid("updater.no_pending_update"));
        };

        let mut downloading = cur;
        downloading.status = "downloading".to_string();
        downloading.trigger = "manual".to_string();
        downloading.downloaded_bytes = 0;
        downloading.total_bytes = 0;
        downloading.percent = 0.0;
        downloading.error_code.clear();
        downloading.error_detail.clear();
        self.update_and_emit(downloading.clone());

        let svc = self.clone();
        tauri::async_runtime::spawn(async move {
            let _flight_guard = guard;
            let downloaded = Arc::new(AtomicU64::new(0));
            let downloaded_chunk = downloaded.clone();
            let downloaded_finish = downloaded.clone();
            let mut last_emit = Instant::now();
            let mut last_pct: f64 = -1.0;

            let download_res = update
                .download(
                    |chunk_len, content_len| {
                        let total_so_far = downloaded_chunk
                            .fetch_add(chunk_len as u64, Ordering::Relaxed)
                            .saturating_add(chunk_len as u64);
                        let pct = compute_download_percent(total_so_far, content_len, false);
                        let should_emit = last_pct < 0.0
                            || last_emit.elapsed().as_millis() >= PROGRESS_EMIT_INTERVAL_MS
                            || (pct - last_pct).abs() >= 1.0;
                        if should_emit {
                            last_emit = Instant::now();
                            last_pct = pct;
                            let mut st = svc.get_state();
                            st.status = "downloading".to_string();
                            st.downloaded_bytes = total_so_far;
                            st.total_bytes = content_len.unwrap_or(0);
                            st.percent = pct;
                            svc.update_and_emit(st);
                        }
                    },
                    || {
                        let final_bytes = downloaded_finish.load(Ordering::Relaxed);
                        let mut st = svc.get_state();
                        st.status = "downloading".to_string();
                        st.downloaded_bytes = final_bytes;
                        if st.total_bytes == 0 {
                            st.total_bytes = final_bytes;
                        }
                        st.percent = 100.0;
                        svc.update_and_emit(st);
                    },
                )
                .await;

            let bytes = match download_res {
                Ok(b) => b,
                Err(err) => {
                    {
                        let mut slot = svc.pending_update.lock().await;
                        *slot = Some(update);
                    }
                    let mut st = svc.get_state();
                    st.status = "error".to_string();
                    st.error_code = "updater.download_failed".to_string();
                    st.error_detail = err.to_string();
                    svc.update_and_emit(st);
                    return;
                }
            };

            let mut installing = svc.get_state();
            installing.status = "installing".to_string();
            installing.percent = 100.0;
            svc.update_and_emit(installing);

            // Gracefully stop running work orders, loopback MCP server, and managed llama-server
            // before replacing binaries (prevents Windows file-lock errors during NSIS overwrite).
            let update_for_install = update.clone();
            let install_res = tokio::task::spawn_blocking(move || {
                services.work.abort_all_running();
                services.shutdown_mcp();
                services.local_runtime.shutdown_blocking();
                update_for_install.install(&bytes)
            })
            .await;

            match install_res {
                Ok(Ok(())) => {
                    // On Windows, `install()` already spawns the NSIS updater and exits the app.
                    // On macOS / Linux, explicitly restart to boot the freshly replaced bundle.
                    app.restart();
                }
                Ok(Err(err)) => {
                    {
                        let mut slot = svc.pending_update.lock().await;
                        *slot = Some(update);
                    }
                    let mut st = svc.get_state();
                    st.status = "error".to_string();
                    st.error_code = "updater.install_failed".to_string();
                    st.error_detail = err.to_string();
                    svc.update_and_emit(st);
                }
                Err(join_err) => {
                    {
                        let mut slot = svc.pending_update.lock().await;
                        *slot = Some(update);
                    }
                    let mut st = svc.get_state();
                    st.status = "error".to_string();
                    st.error_code = "updater.install_failed".to_string();
                    st.error_detail = join_err.to_string();
                    svc.update_and_emit(st);
                }
            }
        });

        Ok(downloading)
    }
}

fn detect_app_updater_configured(app: &AppHandle) -> bool {
    let Some(raw) = app.config().plugins.0.get("updater") else {
        return false;
    };
    let pubkey = raw
        .get("pubkey")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let endpoints: Vec<String> = raw
        .get("endpoints")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    is_updater_configured(pubkey, &endpoints)
}
