pub mod application;
pub mod domain;
pub mod execution;
pub mod infra;
pub mod ipc;
pub mod plugins;
pub mod sessions;
pub mod shared;
pub mod triggers;
pub mod work;
pub mod workflows;

use std::sync::Arc;
use tauri::Manager;
use tracing_subscriber::EnvFilter;

use crate::application::updater_service::UpdaterService;
use crate::infra::desktop::core_proxy::CoreProxy;
use crate::infra::desktop::tauri_bus::TauriDirectEventBus;
use crate::shared::paths::{resolve_app_data_dir, AppPaths};

/// Thin desktop shell entrypoint (`D86` / `T-P0-05` / `T-P1-07`):
/// - NEVER opens business SQLite directly (`one-daemon` is the sole DB & execution owner).
/// - Discovers or spawns detached local `one-daemon` over the OS-authenticated Protected Local
///   Channel with exponential backoff (`0.25/0.5/1/2/4s`).
/// - Forwards business & local-admin IPC through `CoreProxy`, streams Core events to the WebView,
///   and syncs the native OS Dock/Taskbar unread badge from Core without touching SQLite.
/// - Closing the desktop window/app disconnects the proxy ONLY — `one-daemon` keeps executing
///   background WorkOrders, workflows, and cron schedules uninterrupted.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let default_app_data_dir = app
                .path()
                .app_data_dir()
                .expect("failed to resolve app data directory");
            let (app_data_dir, custom_data_dir) = resolve_app_data_dir(default_app_data_dir);
            let paths = AppPaths::from_data_dir(app_data_dir);
            paths
                .ensure_dirs()
                .expect("failed to create app data directories");

            if custom_data_dir {
                tracing::info!(
                    "[desktop] using isolated ONE_DATA_DIR: {}",
                    paths.data_dir.display()
                );
            }

            let core_proxy = CoreProxy::new(paths, custom_data_dir);
            core_proxy.start_event_bridge(app.handle().clone());

            let direct_bus = Arc::new(TauriDirectEventBus::new(app.handle().clone()));
            let updater = UpdaterService::new(direct_bus);
            updater.attach_app(app.handle().clone());
            updater.start_scheduler();

            app.manage(core_proxy);
            app.manage(updater);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Thin-shell Core Proxy & lifecycle commands
            ipc::proxy::cmd_core_proxy,
            ipc::proxy::cmd_get_core_connection_state,
            ipc::proxy::cmd_reconnect_core,
            ipc::proxy::cmd_stop_local_core,
            ipc::proxy::cmd_set_proxy_active_space,
            // Native OS desktop shell commands (local file pickers, OS openers, terminal login, updater)
            ipc::files::cmd_pick_folder,
            ipc::files::cmd_pick_file,
            ipc::files::cmd_open_link,
            ipc::files::cmd_read_local_file_preview,
            ipc::work::cmd_open_work_externally,
            ipc::providers::cmd_launch_provider_login,
            ipc::providers::cmd_open_provider_docs,
            ipc::updater::cmd_get_app_update_state,
            ipc::updater::cmd_check_app_update,
            ipc::updater::cmd_install_app_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                // D86: Disconnect proxy cleanly WITHOUT stopping `one-daemon` so background
                // tasks, workflows, and scheduled triggers keep running after Desktop closes.
                if let Some(proxy) = app_handle.try_state::<CoreProxy>() {
                    proxy.disconnect_only();
                }
            }
        });
}

#[cfg(all(test, has_local_tests))]
mod tests;
