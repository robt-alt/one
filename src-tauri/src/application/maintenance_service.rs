use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::application::{
    local_runtime_service::LocalRuntimeService,
    provider_setup_service::ProviderSetupService,
};
use crate::domain::maintenance::{
    CleanupReport, CleanupRuleEstimate, MaintenanceRunState, StorageReport,
};
use crate::domain::settings::UpdateSettingsInput;
use crate::infra::maintenance::registry::all_cleanup_rules;
use crate::infra::maintenance::rule::{
    MaintenanceContext, DEFAULT_ORPHAN_GRACE_SECS, DEFAULT_TEMP_GRACE_SECS,
};
use crate::infra::maintenance::storage_stats::compute_storage_categories_with_index;
use crate::infra::sqlite::{settings_repo::SettingsRepo, Database};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::paths::{default_workspace_dir, AppPaths};
use crate::shared::time::now_epoch;

const STARTUP_SWEEP_DELAY_SECS: u64 = 60;
const SCHEDULE_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// Background maintenance & scheduled cleanup service.
/// Drives every registered [`crate::infra::maintenance::rule::CleanupRule`] without knowing
/// rule internals, emits live progress into `DomainEvent::MaintenanceProgress`, and schedules
/// a gentle daily background sweep (60s post-launch delay + 24h interval).
#[derive(Clone)]
pub struct MaintenanceService {
    paths: AppPaths,
    db: Database,
    settings_repo: SettingsRepo,
    events: Arc<dyn EventBus>,
    local_runtime: LocalRuntimeService,
    provider_setup: ProviderSetupService,
    state: Arc<Mutex<MaintenanceRunState>>,
    scheduler_started: Arc<AtomicBool>,
}

impl MaintenanceService {
    pub fn new(
        paths: AppPaths,
        db: Database,
        events: Arc<dyn EventBus>,
        local_runtime: LocalRuntimeService,
        provider_setup: ProviderSetupService,
    ) -> Self {
        Self {
            paths,
            settings_repo: SettingsRepo::new(db.clone()),
            db,
            events,
            local_runtime,
            provider_setup,
            state: Arc::new(Mutex::new(MaintenanceRunState {
                status: "idle".to_string(),
                ..Default::default()
            })),
            scheduler_started: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn get_state(&self) -> MaintenanceRunState {
        self.state.lock().unwrap().clone()
    }

    fn update_and_emit(&self, next: MaintenanceRunState) {
        {
            let mut guard = self.state.lock().unwrap();
            *guard = next.clone();
        }
        self.events.emit(DomainEvent::MaintenanceProgress { state: next });
    }

    fn has_active_transfers(&self) -> bool {
        self.local_runtime.has_active_download() || self.provider_setup.has_active_operation()
    }

    /// Compute full storage usage breakdown and per-rule reclaimable estimates.
    pub fn scan_storage(&self) -> AppResult<StorageReport> {
        self.scan_storage_with_grace(DEFAULT_ORPHAN_GRACE_SECS, DEFAULT_TEMP_GRACE_SECS)
    }

    pub fn scan_storage_with_grace(
        &self,
        orphan_grace_secs: u64,
        temp_grace_secs: u64,
    ) -> AppResult<StorageReport> {
        let fallback_ws = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback_ws)?;
        let (categories, sandbox_index) = compute_storage_categories_with_index(&self.paths);
        let total_bytes: u64 = categories.iter().map(|c| c.bytes).sum();

        let ctx = MaintenanceContext {
            paths: &self.paths,
            db: &self.db,
            log_retention_days: settings.log_retention_days.clamp(1, 90) as u64,
            orphan_grace_secs,
            temp_grace_secs,
            user_avatar_url: &settings.user_avatar_url,
            active_transfers: self.has_active_transfers(),
            sandbox_unit_footprints: Some(&sandbox_index),
        };

        let rules: Vec<CleanupRuleEstimate> = all_cleanup_rules()
            .iter()
            .map(|r| r.scan(&ctx))
            .collect();
        let reclaimable_bytes: u64 = rules.iter().map(|r| r.reclaimable_bytes).sum();

        Ok(StorageReport {
            total_bytes,
            reclaimable_bytes,
            categories,
            rules,
            last_cleanup_at: settings.last_cleanup_at,
            auto_cleanup_enabled: settings.auto_cleanup_enabled,
            log_retention_days: settings.log_retention_days,
        })
    }

    /// Execute one cleanup pass synchronously (used by background worker and unit tests).
    pub fn run_cleanup_sync_with_grace(
        &self,
        trigger: &str,
        orphan_grace_secs: u64,
        temp_grace_secs: u64,
    ) -> AppResult<CleanupReport> {
        let fallback_ws = default_workspace_dir();
        let settings = self.settings_repo.get(&fallback_ws)?;
        let rules = all_cleanup_rules();
        let total_rules = rules.len() as u32;

        let ctx = MaintenanceContext {
            paths: &self.paths,
            db: &self.db,
            log_retention_days: settings.log_retention_days.clamp(1, 90) as u64,
            orphan_grace_secs,
            temp_grace_secs,
            user_avatar_url: &settings.user_avatar_url,
            active_transfers: self.has_active_transfers(),
            sandbox_unit_footprints: None,
        };

        let mut outcomes = Vec::with_capacity(rules.len());
        let mut total_removed = 0u64;
        let mut total_freed = 0u64;

        for (idx, rule) in rules.iter().enumerate() {
            self.update_and_emit(MaintenanceRunState {
                status: "running".to_string(),
                trigger: trigger.to_string(),
                current_rule: rule.id().to_string(),
                completed_rules: idx as u32,
                total_rules,
                freed_bytes: total_freed,
                removed_count: total_removed,
                error: String::new(),
                report: None,
            });

            let outcome = rule.clean(&ctx);
            total_removed = total_removed.saturating_add(outcome.removed_count);
            total_freed = total_freed.saturating_add(outcome.freed_bytes);
            outcomes.push(outcome);
        }

        let finished_at = now_epoch();
        let updated_settings = self.settings_repo.update(
            &UpdateSettingsInput {
                last_cleanup_at: Some(finished_at),
                ..Default::default()
            },
            &fallback_ws,
        )?;
        self.events.emit(DomainEvent::SettingsChanged {
            settings: updated_settings,
        });

        let report = CleanupReport {
            trigger: trigger.to_string(),
            finished_at,
            total_removed,
            total_freed_bytes: total_freed,
            outcomes,
        };

        self.update_and_emit(MaintenanceRunState {
            status: "done".to_string(),
            trigger: trigger.to_string(),
            current_rule: String::new(),
            completed_rules: total_rules,
            total_rules,
            freed_bytes: total_freed,
            removed_count: total_removed,
            error: String::new(),
            report: Some(report.clone()),
        });

        Ok(report)
    }

    /// Launch an asynchronous background cleanup run and return immediately.
    pub fn start_cleanup(&self, trigger: &str) -> AppResult<MaintenanceRunState> {
        {
            let guard = self.state.lock().unwrap();
            if guard.status == "running" {
                return Ok(guard.clone());
            }
        }

        let total_rules = all_cleanup_rules().len() as u32;
        let initial = MaintenanceRunState {
            status: "running".to_string(),
            trigger: trigger.to_string(),
            current_rule: all_cleanup_rules()
                .first()
                .map(|r| r.id().to_string())
                .unwrap_or_default(),
            completed_rules: 0,
            total_rules,
            freed_bytes: 0,
            removed_count: 0,
            error: String::new(),
            report: None,
        };
        self.update_and_emit(initial.clone());

        let svc = self.clone();
        let trig = trigger.to_string();
        let fut = async move {
            let svc_blocking = svc.clone();
            let trig_blocking = trig.clone();
            let res = tokio::task::spawn_blocking(move || {
                svc_blocking.run_cleanup_sync_with_grace(
                    &trig_blocking,
                    DEFAULT_ORPHAN_GRACE_SECS,
                    DEFAULT_TEMP_GRACE_SECS,
                )
            })
            .await;

            match res {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    svc.update_and_emit(MaintenanceRunState {
                        status: "error".to_string(),
                        trigger: trig,
                        current_rule: String::new(),
                        completed_rules: 0,
                        total_rules,
                        freed_bytes: 0,
                        removed_count: 0,
                        error: if !err.detail.is_empty() {
                            err.detail
                        } else {
                            err.code
                        },
                        report: None,
                    });
                }
                Err(join_err) => {
                    svc.update_and_emit(MaintenanceRunState {
                        status: "error".to_string(),
                        trigger: trig,
                        current_rule: String::new(),
                        completed_rules: 0,
                        total_rules,
                        freed_bytes: 0,
                        removed_count: 0,
                        error: AppError::internal(join_err.to_string()).detail,
                        report: None,
                    });
                }
            }
        };

        crate::shared::runtime::spawn_bg(fut);

        Ok(initial)
    }

    /// Start the once-per-process background daily cleanup timer (60s post-launch delay + 24h loop).
    pub fn start_scheduler(&self) {
        if self.scheduler_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let svc = self.clone();
        crate::shared::runtime::spawn_bg(async move {
            svc.run_scheduler_loop(tokio_util::sync::CancellationToken::new())
                .await;
        });
    }

    /// Start the background daily cleanup scheduler tracked inside `tracker` so `CoreRuntime`
    /// cancels and drains it cleanly before calling `Database::try_close()` (`T-P0-05`).
    pub fn start_scheduler_tracked(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        tracker: &tokio_util::task::TaskTracker,
    ) {
        if self.scheduler_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let svc = self.clone();
        tracker.spawn(async move {
            svc.run_scheduler_loop(cancel).await;
        });
    }

    async fn run_scheduler_loop(self, cancel: tokio_util::sync::CancellationToken) {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(STARTUP_SWEEP_DELAY_SECS)) => {}
        }
        let mut ticker = tokio::time::interval(Duration::from_secs(SCHEDULE_INTERVAL_SECS));
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {
                    let fallback_ws = default_workspace_dir();
                    let Ok(settings) = self.settings_repo.get(&fallback_ws) else {
                        continue;
                    };
                    if !settings.auto_cleanup_enabled {
                        continue;
                    }
                    let elapsed = now_epoch() - settings.last_cleanup_at;
                    if settings.last_cleanup_at <= 0.0 || elapsed >= (SCHEDULE_INTERVAL_SECS as f64) {
                        let _ = self.start_cleanup("scheduled");
                    }
                }
            }
        }
    }
}
