use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::application::{AppServices, CoreLifecycleProbes};
use crate::infra::providers::process_runner::{
    register_remote_turn_dispatcher_scoped, unregister_remote_turn_dispatcher, RemoteTurnDispatcher,
};
use crate::infra::remote::auth::{resolve_node_identity, RemoteAuthManager};
use crate::infra::remote::core_discovery::CoreDiscoveryGuard;
use crate::infra::remote::edge_manager::ManagedEdgeWorker;
use crate::infra::remote::local_channel::{
    start_local_channel_server, LocalChannelContext, LocalChannelHandle,
};
use crate::infra::remote::node_hub::NodeHub;
use crate::infra::remote::server::start_gateway_server_tracked;
use crate::infra::remote::tunnel::ManagedTunnelManager;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use crate::infra::remote::{RemoteGatewayHandle, DEFAULT_REMOTE_GATEWAY_PORT};
use crate::infra::sqlite::legacy_migration::migrate_legacy_if_needed;
use crate::infra::sqlite::seed::{ensure_default_admin_agent, seed_defaults_if_empty};
use crate::infra::sqlite::settings_repo::SettingsRepo;
use crate::infra::sqlite::workspace_repo::WorkspaceRepo;
use crate::infra::sqlite::{Database, DirectoryLock};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::EventBus;
use crate::shared::paths::{default_workspace_dir, AppPaths};
use crate::shared::time::now_epoch;

const MAINTENANCE_MARKER_FILE: &str = "maintenance.json";
const STOPPED_BY_USER_MARKER_FILE: &str = "stopped_by_user.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStateMarker {
    pub reason: String,
    pub pid: u32,
    pub created_at: f64,
}

pub fn maintenance_marker_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(MAINTENANCE_MARKER_FILE)
}

pub fn stopped_by_user_marker_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(STOPPED_BY_USER_MARKER_FILE)
}

pub fn write_maintenance_marker(runtime_dir: &Path, reason: &str) -> AppResult<()> {
    write_marker_file(&maintenance_marker_path(runtime_dir), reason)
}

pub fn clear_maintenance_marker(runtime_dir: &Path) {
    let _ = std::fs::remove_file(maintenance_marker_path(runtime_dir));
}

pub fn read_maintenance_marker(runtime_dir: &Path) -> Option<RuntimeStateMarker> {
    let raw = std::fs::read(maintenance_marker_path(runtime_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn write_user_stopped_marker(runtime_dir: &Path, reason: &str) -> AppResult<()> {
    write_marker_file(&stopped_by_user_marker_path(runtime_dir), reason)
}

pub fn clear_user_stopped_marker(runtime_dir: &Path) {
    let _ = std::fs::remove_file(stopped_by_user_marker_path(runtime_dir));
}

pub fn is_stopped_by_user(runtime_dir: &Path) -> bool {
    stopped_by_user_marker_path(runtime_dir).is_file()
}

fn write_marker_file(path: &Path, reason: &str) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let marker = RuntimeStateMarker {
        reason: reason.to_string(),
        pid: std::process::id(),
        created_at: now_epoch(),
    };
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&marker)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Configuration for building a self-contained, single-owner One Core runtime (`D86` / `T-P0-05`).
#[derive(Debug, Clone)]
pub struct CoreRuntimeConfig {
    pub data_dir: PathBuf,
    pub allow_legacy_migration: bool,
    pub bind_host: String,
    pub preferred_port: u16,
    pub fallback_ephemeral: bool,
    pub dist_dir: Option<PathBuf>,
    pub node_name_override: Option<String>,
    pub start_background_daemons: bool,
    pub enable_local_warmup: bool,
    pub open_self_memo_on_boot: bool,
}

impl CoreRuntimeConfig {
    pub fn for_data_dir(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            allow_legacy_migration: false,
            bind_host: "127.0.0.1".to_string(),
            preferred_port: DEFAULT_REMOTE_GATEWAY_PORT,
            fallback_ephemeral: true,
            dist_dir: None,
            node_name_override: None,
            start_background_daemons: true,
            enable_local_warmup: true,
            open_self_memo_on_boot: true,
        }
    }
}

/// Weak references exposed before shutdown so tests can verify ZERO `Arc` reference cycles
/// remain after `CoreRuntime::shutdown()` completes (`N-P1-01`).
#[derive(Clone)]
pub struct CoreRuntimeDropProbes {
    pub app: CoreLifecycleProbes,
    pub remote_dispatcher: Weak<dyn RemoteTurnDispatcher>,
    pub auth: Weak<RemoteAuthManager>,
}

impl CoreRuntimeDropProbes {
    pub fn all_dropped(&self) -> bool {
        self.app.all_dropped()
            && self.remote_dispatcher.upgrade().is_none()
            && self.auth.upgrade().is_none()
    }
}

/// Single-owner One Core runtime housing SQLite, `AppServices`, HTTP/WS Gateway, Protected Local
/// Channel, `CoreDiscoveryGuard`, `DirectoryLock`, and ALL background loops inside one unified
/// `TaskTracker + CancellationToken` for deterministic `Database::try_close()` (`T-P0-05`).
pub struct CoreRuntime {
    pub paths: AppPaths,
    pub boot_instance: String,
    pub local_addr: SocketAddr,
    pub base_url: String,
    pub local_endpoint: String,
    pub node_name: String,
    pub dist_dir: Option<PathBuf>,
    db: Database,
    services: AppServices,
    auth: Arc<RemoteAuthManager>,
    gateway: RemoteGatewayHandle,
    node_hub_dispatcher_owner: Arc<dyn RemoteTurnDispatcher>,
    _local_channel: LocalChannelHandle,
    _discovery_guard: CoreDiscoveryGuard,
    _directory_lock: DirectoryLock,
    cancel: CancellationToken,
    tracker: TaskTracker,
}

pub struct CoreRuntimeBuilder;

impl CoreRuntimeBuilder {
    /// Boot a complete One Core runtime adhering strictly to `D86` ordering:
    /// 1. Acquire exclusive `DirectoryLock` (`one.lock`) BEFORE touching SQLite or binding ports.
    /// 2. Optionally run non-destructive legacy migration into `<data_dir>`.
    /// 3. Open SQLite, seed defaults, construct `AppServices` and gateway managers.
    /// 4. Start HTTP/WS gateway and Protected Local Channel inside unified `TaskTracker`.
    /// 5. Publish `core.json` (without raw secrets) and launch tracked background schedulers.
    pub async fn start(cfg: CoreRuntimeConfig) -> AppResult<CoreRuntime> {
        Box::pin(Self::start_inner(cfg)).await
    }

    async fn start_inner(cfg: CoreRuntimeConfig) -> AppResult<CoreRuntime> {
        let paths = AppPaths::from_data_dir(cfg.data_dir.clone());
        paths.ensure_dirs()?;

        let directory_lock = DirectoryLock::acquire(&paths.data_dir)?;
        clear_user_stopped_marker(&paths.runtime_dir);

        if cfg.allow_legacy_migration {
            if let Ok(report) = migrate_legacy_if_needed(&paths) {
                if report.migrated {
                    tracing::info!(
                        "[core_runtime] migrated legacy database from {} ({} files)",
                        report.source_dir,
                        report.copied_files
                    );
                }
            }
        }

        let db = Database::open(&paths.db_path)?;
        let default_ws = default_workspace_dir();
        seed_defaults_if_empty(&db, &default_ws)?;
        ensure_default_admin_agent(&db, &default_ws)?;

        let init_settings = SettingsRepo::new(db.clone())
            .get(&default_ws)
            .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&default_ws));
        let ws_cwd = if init_settings.default_workspace.trim().is_empty() {
            default_ws.as_str()
        } else {
            init_settings.default_workspace.as_str()
        };
        WorkspaceRepo::new(db.clone()).ensure_default_in_space(
            crate::domain::space::DEFAULT_SPACE_ID,
            ws_cwd,
        )?;

        let ws_bus = BroadcastEventBus::with_db(db.clone());
        let event_bus: Arc<dyn EventBus> = Arc::new(ws_bus.clone());
        let (node_id, detected_name) = resolve_node_identity(&paths.data_dir);
        let node_name = cfg
            .node_name_override
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(detected_name);

        let services = AppServices::new(paths.clone(), db.clone(), event_bus.clone());
        let boot_instance = services.boot_instance.clone();

        if cfg.enable_local_warmup {
            services.local_runtime.warmup_if_configured();
        }
        if cfg.open_self_memo_on_boot {
            let _ = services.rooms.open_or_create_self_memo();
        }

        let auth = Arc::new(RemoteAuthManager::new(
            db.clone(),
            node_id.clone(),
            node_name.clone(),
        ));
        let tunnel_mgr =
            ManagedTunnelManager::new(db.clone(), paths.runtime_dir.clone(), event_bus.clone());
        let node_hub = NodeHub::new(
            db.clone(),
            node_id.clone(),
            node_name.clone(),
            event_bus.clone(),
        );
        let node_hub_dispatcher_owner: Arc<dyn RemoteTurnDispatcher> = Arc::new(node_hub.clone());
        register_remote_turn_dispatcher_scoped(
            boot_instance.clone(),
            Arc::downgrade(&node_hub_dispatcher_owner),
        );

        let edge_worker = ManagedEdgeWorker::new(services.clone(), event_bus);
        let gateway = RemoteGatewayHandle::new(
            auth.clone(),
            ws_bus.clone(),
            tunnel_mgr.clone(),
            node_hub.clone(),
            edge_worker.clone(),
            cfg.dist_dir.is_some(),
        );

        let cancel = CancellationToken::new();
        let tracker = TaskTracker::new();

        let (local_addr, gw_shutdown_tx) = start_gateway_server_tracked(
            &cfg.bind_host,
            cfg.preferred_port,
            cfg.fallback_ephemeral,
            services.clone(),
            auth.clone(),
            ws_bus,
            tunnel_mgr,
            node_hub.clone(),
            edge_worker.clone(),
            cfg.dist_dir.clone(),
            cancel.clone(),
            &tracker,
        )
        .await
        .map_err(|e| AppError::with_detail("core.gateway_bind_failed", e.to_string()))?;
        gateway.mark_started(local_addr, gw_shutdown_tx);
        let base_url = format!("http://127.0.0.1:{}", local_addr.port());

        let cancel_for_lc = cancel.clone();
        let core_cancel_for_lc = services.core_shutdown.clone();
        let runtime_dir_for_lc = paths.runtime_dir.clone();
        let lc_ctx = LocalChannelContext {
            data_dir: paths.data_dir.to_string_lossy().into_owned(),
            boot_instance: boot_instance.clone(),
            base_url: base_url.clone(),
            auth: auth.clone(),
            gateway: gateway.clone(),
            services: services.clone(),
            on_shutdown_request: Some(Arc::new(move |reason, mark_maintenance| {
                tracing::info!(
                    "[core_runtime] local shutdown requested: reason={} maintenance={}",
                    reason,
                    mark_maintenance
                );
                if mark_maintenance {
                    let _ = write_maintenance_marker(&runtime_dir_for_lc, reason);
                } else if reason == "user_stop" {
                    let _ = write_user_stopped_marker(&runtime_dir_for_lc, reason);
                }
                core_cancel_for_lc.cancel();
                cancel_for_lc.cancel();
            })),
        };
        let local_channel =
            start_local_channel_server(&paths.runtime_dir, lc_ctx, cancel.clone(), &tracker)
                .await?;
        let local_endpoint = local_channel.endpoint().to_string();

        let discovery_guard = CoreDiscoveryGuard::publish_local(
            &paths.runtime_dir,
            &paths.data_dir,
            &boot_instance,
            &base_url,
            &local_endpoint,
        )?;

        if cfg.start_background_daemons {
            services
                .runtime_pool
                .start_reaper_tracked(cancel.clone(), &tracker);
            services
                .maintenance
                .start_scheduler_tracked(cancel.clone(), &tracker);
            services
                .journal_scheduler
                .start_tracked(cancel.clone(), &tracker);
            services.start_core_loops_tracked(&tracker);
            node_hub.start_sweeper_tracked(cancel.clone(), &tracker);
            edge_worker.start_if_joined();
        }

        Ok(CoreRuntime {
            paths,
            boot_instance,
            local_addr,
            base_url,
            local_endpoint,
            node_name,
            dist_dir: cfg.dist_dir,
            db,
            services,
            auth,
            gateway,
            node_hub_dispatcher_owner,
            _local_channel: local_channel,
            _discovery_guard: discovery_guard,
            _directory_lock: directory_lock,
            cancel,
            tracker,
        })
    }
}

impl CoreRuntime {
    pub fn services(&self) -> &AppServices {
        &self.services
    }

    pub fn auth(&self) -> &Arc<RemoteAuthManager> {
        &self.auth
    }

    pub fn gateway(&self) -> &RemoteGatewayHandle {
        &self.gateway
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn drop_probes(&self) -> CoreRuntimeDropProbes {
        CoreRuntimeDropProbes {
            app: self.services.weak_lifecycle_probes(),
            remote_dispatcher: Arc::downgrade(&self.node_hub_dispatcher_owner),
            auth: Arc::downgrade(&self.auth),
        }
    }

    /// Deterministically stop every listener, background loop, MCP server thread, runtime pool,
    /// and service handle, then assert `Database::try_close()` returns `Ok(())` before releasing
    /// `one.lock` (`T-P0-05` / `N-P1-01`).
    pub async fn shutdown(self) -> AppResult<()> {
        Box::pin(self.shutdown_inner()).await
    }

    async fn shutdown_inner(self) -> AppResult<()> {
        let CoreRuntime {
            boot_instance,
            db,
            services,
            auth,
            gateway,
            node_hub_dispatcher_owner,
            _local_channel,
            _discovery_guard,
            _directory_lock,
            cancel,
            tracker,
            ..
        } = self;

        // 1. Remove discovery record immediately so new clients stop targeting this instance.
        drop(_discovery_guard);

        // 2. Revoke ephemeral local session tokens and broadcast cancellation to all tasks.
        auth.revoke_all_local_session_tokens();
        services.shutdown_core_loops();
        cancel.cancel();

        // 3. Stop network servers, MCP thread, managed external MCP pool, runtime pools, and local LLM sidecar.
        gateway.shutdown();
        services.shutdown_mcp();
        services.shutdown_plugin_runtime().await;
        services.shutdown_runtime_pool();
        services.local_runtime.shutdown_blocking();
        unregister_remote_turn_dispatcher(&boot_instance);
        drop(node_hub_dispatcher_owner);

        // 4. Wait for EVERY tracked task (gateway, local channel, execution engine, triggers,
        //    maintenance, journal scheduler, node sweeper, runtime reaper) to exit cleanly.
        tracker.close();
        let _ = tokio::time::timeout(Duration::from_secs(10), tracker.wait()).await;

        // 5. Drop all high-level service owners and socket handles so only `db` remains.
        drop(_local_channel);
        drop(gateway);
        drop(services);
        drop(auth);

        // 6. Deterministically drain WAL read-only pool and close SQLite connection.
        if let Err((_still_open, err)) = db.try_close() {
            drop(_directory_lock);
            return Err(err);
        }

        // 7. Release exclusive `one.lock` strictly AFTER SQLite is closed.
        drop(_directory_lock);
        Ok(())
    }
}

/// Perform an offline exclusive-lock SQLite backup (`PRAGMA locking_mode = EXCLUSIVE` +
/// `BEGIN EXCLUSIVE; COMMIT;` + `rusqlite::backup::Backup`) into a staged `.tmp` file, run
/// `PRAGMA integrity_check` on a fresh connection, and atomically rename to `backup_dst`
/// (`T-P0-05` / `A280`). Must be called while `Database::try_close()` has already succeeded.
pub fn run_exclusive_maintenance_backup(db_path: &Path, backup_dst: &Path) -> AppResult<()> {
    if !db_path.is_file() {
        return Err(AppError::not_found("maintenance.db_not_found")
            .with_param("path", db_path.to_string_lossy().into_owned()));
    }
    if let Some(parent) = backup_dst.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let tmp_dst = backup_dst.with_extension(format!("sqlite3.bak.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp_dst);

    {
        let src = rusqlite::Connection::open(db_path)?;
        src.busy_timeout(Duration::from_secs(5))?;
        let mode: String = src.query_row("PRAGMA locking_mode = EXCLUSIVE", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("exclusive") {
            return Err(AppError::with_detail(
                "maintenance.exclusive_lock_failed",
                format!("Expected EXCLUSIVE locking_mode, got `{mode}`"),
            ));
        }
        // Trigger actual OS exclusive lock acquisition on the database file.
        src.execute_batch("BEGIN EXCLUSIVE; COMMIT;")?;

        let mut dst = rusqlite::Connection::open(&tmp_dst)?;
        let backup = rusqlite::backup::Backup::new(&src, &mut dst)?;
        backup.run_to_completion(100, Duration::from_millis(5), None)?;
    }

    {
        let verify = rusqlite::Connection::open_with_flags(
            &tmp_dst,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let integrity: String = verify.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if !integrity.eq_ignore_ascii_case("ok") {
            let _ = std::fs::remove_file(&tmp_dst);
            return Err(AppError::with_detail(
                "maintenance.backup_integrity_failed",
                format!("Backup failed PRAGMA integrity_check: {integrity}"),
            ));
        }
    }

    if let Err(err) = std::fs::rename(&tmp_dst, backup_dst) {
        let _ = std::fs::remove_file(&tmp_dst);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "core_runtime_tests.rs"]
mod tests;
