use futures_util::future::BoxFuture;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::application::AppServices;
use crate::domain::updater::{
    compute_download_percent, current_platform_target, is_updater_configured,
    next_scheduled_check_delay_secs, should_run_stale_silent_check, AppUpdateState,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::time::now_epoch;

/// First silent check happens 15 seconds after app launch (non-blocking for cold start,
/// yet discovers new releases promptly without waiting 5 minutes).
const INITIAL_CHECK_DELAY_SECS: u64 = 15;
/// Wall-clock staleness threshold (30 minutes) used when the app wakes from sleep / returns
/// to foreground or when the user opens Settings.
const STALE_SILENT_CHECK_AFTER_SECS: f64 = 30.0 * 60.0;
/// Minimum wall-clock gap (60 seconds) between silent catch-up attempts to avoid burst requests
/// across rapid tab switches or window focus toggles.
const MIN_SILENT_ATTEMPT_GAP_SECS: f64 = 60.0;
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
    last_attempt_at: Arc<Mutex<f64>>,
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
            last_attempt_at: Arc::new(Mutex::new(0.0)),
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
    /// waits 15 seconds after launch, uses short backoff retries (2m -> 5m -> 15m) on transient
    /// failures, and settles to once every 1 hour after a successful check.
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
            let mut consecutive_failures: u32 = 0;
            loop {
                match svc.check_update_inner("scheduled").await {
                    Ok((_, true)) => consecutive_failures = 0,
                    _ => consecutive_failures = consecutive_failures.saturating_add(1),
                }
                let delay = next_scheduled_check_delay_secs(consecutive_failures);
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
        });
    }

    /// Wall-clock-gated silent catch-up check triggered when the user opens Settings or when
    /// the window returns from background/macOS sleep. Skips instantaneously if recently checked.
    pub async fn check_update_if_stale(&self) -> AppResult<AppUpdateState> {
        let cur = self.get_state();
        let last_attempt = *self.last_attempt_at.lock().unwrap();
        if !should_run_stale_silent_check(
            &cur,
            now_epoch(),
            last_attempt,
            STALE_SILENT_CHECK_AFTER_SECS,
            MIN_SILENT_ATTEMPT_GAP_SECS,
        ) {
            return Ok(cur);
        }
        self.check_update("scheduled").await
    }

    /// Check remote manifest for a newer signed release.
    /// `trigger`: `"manual"` | `"scheduled"`.
    pub async fn check_update(&self, trigger: &str) -> AppResult<AppUpdateState> {
        let (state, _) = self.check_update_inner(trigger).await?;
        Ok(state)
    }

    /// Internal check helper returning `(state, succeeded)` so the background scheduler can
    /// apply short backoff retries on transient network errors without altering the UI state.
    async fn check_update_inner(&self, trigger: &str) -> AppResult<(AppUpdateState, bool)> {
        let prev = self.get_state();
        if matches!(prev.status.as_str(), "downloading" | "installing") {
            return Ok((prev, true));
        }

        if !prev.configured {
            if trigger == "scheduled" {
                return Ok((prev, true));
            }
            let mut next = prev;
            next.status = "unconfigured".to_string();
            next.trigger = trigger.to_string();
            next.last_checked_at = now_epoch();
            next.error_code.clear();
            next.error_detail.clear();
            self.update_and_emit(next.clone());
            return Ok((next, true));
        }

        let Some(app) = self.app_handle.get().cloned() else {
            return Err(AppError::internal("updater app handle not attached"));
        };

        let Some(_guard) = self.try_acquire_flight() else {
            return Ok((self.get_state(), true));
        };
        {
            let mut attempt_guard = self.last_attempt_at.lock().unwrap();
            *attempt_guard = now_epoch();
        }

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
                return Ok((self.handle_check_failure(prev, trigger, err.to_string()), false));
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
                Ok((next, true))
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
                Ok((next, true))
            }
            Err(err) => Ok((self.handle_check_failure(prev, trigger, err.to_string()), false)),
        }
    }

    fn handle_check_failure(
        &self,
        prev: AppUpdateState,
        trigger: &str,
        detail: String,
    ) -> AppUpdateState {
        if trigger == "scheduled" {
            tracing::warn!("Scheduled update check skipped/failed: {detail}");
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
        let hook: BoxFuture<'static, AppResult<()>> = Box::pin(async move {
            let _ = tokio::task::spawn_blocking(move || {
                services.work.abort_all_running();
                services.shutdown_mcp();
                services.local_runtime.shutdown_blocking();
            })
            .await;
            Ok(())
        });
        self.start_install_with_prepare(Some(hook)).await
    }

    /// Thin-shell variant accepting an async `pre_install` hook (used by `CoreProxy` to request
    /// `prepare_maintenance` + graceful shutdown from `one-daemon` over Protected Local Channel
    /// before replacing binaries, without touching SQLite in the desktop process).
    pub async fn start_install_with_prepare(
        &self,
        pre_install: Option<BoxFuture<'static, AppResult<()>>>,
    ) -> AppResult<AppUpdateState> {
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

            if let Some(hook) = pre_install {
                if let Err(err) = hook.await {
                    tracing::warn!("[updater] pre-install Core shutdown hook warning: {}", err);
                }
            }

            let update_for_install = update.clone();
            let install_res =
                tokio::task::spawn_blocking(move || update_for_install.install(&bytes)).await;

            match install_res {
                Ok(Ok(())) => {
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
