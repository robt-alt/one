pub mod application;
pub mod domain;
pub mod infra;
pub mod ipc;
pub mod shared;

use std::sync::Arc;
use tauri::Manager;
use tracing_subscriber::EnvFilter;

use crate::application::AppServices;
use crate::infra::desktop::{badge::sync_unread_badge, tauri_bus::TauriEventBus};
use crate::infra::providers::process_runner::register_remote_turn_dispatcher;
use crate::infra::remote::{
    auth::{resolve_node_identity, RemoteAuthManager},
    edge_manager::ManagedEdgeWorker,
    node_hub::NodeHub,
    server::start_gateway_server,
    static_files::resolve_dist_dir,
    tunnel::ManagedTunnelManager,
    ws_bus::{BroadcastEventBus, CompositeEventBus},
    RemoteGatewayHandle, DEFAULT_REMOTE_GATEWAY_PORT,
};
use crate::infra::sqlite::{
    legacy_migration::migrate_legacy_if_needed,
    seed::{ensure_default_admin_agent, seed_defaults_if_empty},
    settings_repo::SettingsRepo,
    workspace_repo::WorkspaceRepo,
    Database,
};
use crate::shared::paths::{default_workspace_dir, resolve_app_data_dir, AppPaths};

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
            paths.ensure_dirs().expect("failed to create app data directories");

            // First-launch non-destructive migration from a legacy local data directory if present
            // (skipped when explicitly running an isolated `ONE_DATA_DIR` instance).
            if custom_data_dir {
                tracing::info!(
                    "Using isolated ONE_DATA_DIR: {}",
                    paths.data_dir.display()
                );
            } else if let Ok(report) = migrate_legacy_if_needed(&paths) {
                if report.migrated {
                    tracing::info!(
                        "Migrated legacy database from {} ({} files)",
                        report.source_dir,
                        report.copied_files
                    );
                }
            }

            let db = Database::open(&paths.db_path).expect("failed to open sqlite database");
            let default_ws = default_workspace_dir();
            seed_defaults_if_empty(&db, &default_ws).expect("failed to seed defaults");
            ensure_default_admin_agent(&db, &default_ws)
                .expect("failed to ensure default admin agent");
            let init_settings = SettingsRepo::new(db.clone())
                .get(&default_ws)
                .unwrap_or_else(|_| crate::domain::settings::AppSettings::with_defaults(&default_ws));
            let ws_cwd = if init_settings.default_workspace.trim().is_empty() {
                default_ws.as_str()
            } else {
                init_settings.default_workspace.as_str()
            };
            WorkspaceRepo::new(db.clone())
                .ensure_default(ws_cwd)
                .expect("failed to ensure default workspace");

            let tauri_bus = Arc::new(TauriEventBus::new(app.handle().clone(), db.clone()));
            let ws_bus = BroadcastEventBus::new();
            let bus: Arc<dyn crate::shared::events::EventBus> = Arc::new(CompositeEventBus::new(vec![
                tauri_bus,
                Arc::new(ws_bus.clone()),
            ]));
            let (node_id, node_name) = resolve_node_identity(&paths.data_dir);
            let remote_auth = Arc::new(RemoteAuthManager::new(
                db.clone(),
                node_id.clone(),
                node_name.clone(),
            ));
            let tunnel_mgr =
                ManagedTunnelManager::new(db.clone(), paths.runtime_dir.clone(), bus.clone());
            let node_hub = NodeHub::new(db.clone(), node_id, node_name, bus.clone());
            register_remote_turn_dispatcher(Arc::new(node_hub.clone()));
            node_hub.start_sweeper();

            let services = AppServices::new(paths, db, bus.clone());
            let edge_worker = ManagedEdgeWorker::new(services.clone(), bus);
            let dist_dir = resolve_dist_dir(None);
            let gateway_handle = RemoteGatewayHandle::new(
                remote_auth.clone(),
                ws_bus.clone(),
                tunnel_mgr.clone(),
                node_hub.clone(),
                edge_worker.clone(),
                dist_dir.is_some(),
            );
            let _ = services.rooms.open_or_create_self_memo();
            services.local_runtime.warmup_if_configured();
            services.maintenance.start_scheduler();
            services.journal_scheduler.start();
            services.updater.attach_app(app.handle().clone());
            services.updater.start_scheduler();
            gateway_handle.start_edge_worker_if_joined();
            {
                let pool = services.runtime_pool.clone();
                tauri::async_runtime::spawn(async move {
                    pool.start_reaper();
                });
            }

            // Start embedded local HTTP/WS Remote Gateway (`t3code`-style single port for
            // Cloudflare Tunnel / Tailscale / LAN pairing from mobile & remote devices).
            {
                let gw_services = services.clone();
                let gw_handle = gateway_handle.clone();
                let bind_host = std::env::var("ONE_GATEWAY_HOST")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "127.0.0.1".to_string());
                let preferred_port = std::env::var("ONE_GATEWAY_PORT")
                    .ok()
                    .and_then(|s| s.trim().parse::<u16>().ok())
                    .unwrap_or(DEFAULT_REMOTE_GATEWAY_PORT);
                tauri::async_runtime::spawn(async move {
                    match start_gateway_server(
                        &bind_host,
                        preferred_port,
                        true,
                        gw_services,
                        remote_auth,
                        ws_bus,
                        tunnel_mgr,
                        node_hub,
                        edge_worker,
                        dist_dir,
                    )
                    .await
                    {
                        Ok((addr, shutdown_tx)) => {
                            gw_handle.mark_started(addr, shutdown_tx);
                            gw_handle.start_tunnel_if_auto_enabled();
                            tracing::info!(
                                "[remote:gateway] embedded gateway listening on http://{}",
                                addr
                            );
                        }
                        Err(err) => {
                            tracing::warn!("[remote:gateway] failed to start embedded gateway: {}", err);
                        }
                    }
                });
            }

            // Silently pre-warm slow CLI model catalogs (`agy`, `qodercli`) 4.5s after launch
            // so the first open of Agent/Model selectors renders instantaneously.
            {
                let svc_warmup = services.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(4500)).await;
                    let _ = tokio::task::spawn_blocking(move || {
                        let Ok(st) = svc_warmup.settings.get() else {
                            return;
                        };
                        crate::infra::providers::catalog::warmup_cacheable_provider_catalogs(
                            Some(&svc_warmup.paths.runtime_dir),
                            &st.ollama_base_url,
                            &st.acp_agents,
                            Some(&st.provider_configs),
                        );
                    })
                    .await;
                });
            }

            if services.cloud_auth.is_signed_in() {
                let svc_auth = services.cloud_auth.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = svc_auth.refresh_session().await;
                });
            }

            if let Ok(unread) = services.rooms.total_unread() {
                sync_unread_badge(app.handle(), unread);
            }

            app.manage(services);
            app.manage(gateway_handle);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc::bootstrap::cmd_bootstrap,
            ipc::bootstrap::cmd_list_providers,
            ipc::bootstrap::cmd_get_provider_models,
            ipc::providers::cmd_save_provider_config,
            ipc::providers::cmd_install_provider,
            ipc::providers::cmd_uninstall_provider,
            ipc::providers::cmd_get_provider_install_state,
            ipc::providers::cmd_launch_provider_login,
            ipc::providers::cmd_open_provider_docs,
            ipc::providers::cmd_test_provider,
            ipc::spaces::cmd_list_spaces,
            ipc::spaces::cmd_list_space_summaries,
            ipc::spaces::cmd_create_space,
            ipc::spaces::cmd_update_space,
            ipc::spaces::cmd_switch_space,
            ipc::spaces::cmd_delete_space,
            ipc::workspaces::cmd_list_workspaces,
            ipc::workspaces::cmd_create_workspace,
            ipc::workspaces::cmd_update_workspace,
            ipc::workspaces::cmd_delete_workspace,
            ipc::project_docs::cmd_list_project_docs,
            ipc::project_docs::cmd_create_project_doc,
            ipc::project_docs::cmd_create_project_doc_draft,
            ipc::project_docs::cmd_update_project_doc,
            ipc::project_docs::cmd_save_project_doc_draft,
            ipc::project_docs::cmd_publish_project_doc,
            ipc::project_docs::cmd_discard_project_doc_draft,
            ipc::project_docs::cmd_delete_project_doc,
            ipc::project_docs::cmd_list_project_doc_revisions,
            ipc::project_docs::cmd_diff_project_doc_revisions,
            ipc::project_docs::cmd_list_project_doc_proposals,
            ipc::project_docs::cmd_diff_project_doc_proposal,
            ipc::project_docs::cmd_accept_project_doc_proposal,
            ipc::project_docs::cmd_reject_project_doc_proposal,
            ipc::room_docs::cmd_list_room_docs,
            ipc::room_docs::cmd_create_room_doc,
            ipc::room_docs::cmd_update_room_doc,
            ipc::room_docs::cmd_delete_room_doc,
            ipc::room_docs::cmd_promote_room_doc,
            ipc::room_docs::cmd_list_room_doc_revisions,
            ipc::room_docs::cmd_diff_room_doc_revisions,
            ipc::agents::cmd_list_agents,
            ipc::agents::cmd_create_agent,
            ipc::agents::cmd_update_agent,
            ipc::agents::cmd_delete_agent,
            ipc::agents::cmd_open_or_create_dm,
            ipc::agents::cmd_list_order_ephemeral_agents,
            ipc::agents::cmd_promote_ephemeral_agent,
            ipc::agents::cmd_list_agent_templates,
            ipc::rooms::cmd_list_rooms,
            ipc::rooms::cmd_get_room,
            ipc::rooms::cmd_open_or_create_self_memo,
            ipc::rooms::cmd_create_room,
            ipc::rooms::cmd_update_room,
            ipc::rooms::cmd_delete_room,
            ipc::rooms::cmd_dissolve_room,
            ipc::rooms::cmd_mark_room_read,
            ipc::rooms::cmd_add_room_member,
            ipc::rooms::cmd_remove_room_member,
            ipc::rooms::cmd_set_member_nickname,
            ipc::rooms::cmd_set_room_role_lead,
            ipc::rooms::cmd_conclude_role_huddle,
            ipc::rooms::cmd_open_peer_review_huddle,
            ipc::rooms::cmd_reset_member_session,
            ipc::rooms::cmd_stop_room,
            ipc::rooms::cmd_trigger_member,
            ipc::rooms::cmd_retry_failed_message,
            ipc::memory::cmd_list_room_milestones,
            ipc::memory::cmd_create_room_milestone,
            ipc::memory::cmd_update_room_milestone,
            ipc::memory::cmd_delete_room_milestone,
            ipc::memory::cmd_list_room_journals,
            ipc::memory::cmd_generate_member_stage_report,
            ipc::memory::cmd_generate_room_weekly_rollup,
            ipc::memory::cmd_delete_room_journal,
            ipc::memory::cmd_update_room_journal_docs,
            ipc::memory::cmd_rollover_member_session_with_memory,
            ipc::memory::cmd_resolve_goal_shift,
            ipc::messages::cmd_list_messages,
            ipc::messages::cmd_send_message,
            ipc::messages::cmd_list_room_topics,
            ipc::messages::cmd_get_topic_messages,
            ipc::vault::cmd_list_memories,
            ipc::vault::cmd_create_memory,
            ipc::vault::cmd_update_memory,
            ipc::vault::cmd_review_memory,
            ipc::vault::cmd_adopt_memory_to_skill,
            ipc::vault::cmd_delete_memory,
            ipc::vault::cmd_list_skills,
            ipc::vault::cmd_create_skill,
            ipc::vault::cmd_update_skill,
            ipc::vault::cmd_delete_skill,
            ipc::settings::cmd_get_settings,
            ipc::settings::cmd_update_settings,
            ipc::settings::cmd_apply_admin_to_all,
            ipc::settings::cmd_set_default_user_nickname,
            ipc::settings::cmd_import_legacy_data,
            ipc::maintenance::cmd_get_storage_report,
            ipc::maintenance::cmd_run_cleanup,
            ipc::maintenance::cmd_get_maintenance_state,
            ipc::updater::cmd_get_app_update_state,
            ipc::updater::cmd_check_app_update,
            ipc::updater::cmd_install_app_update,
            ipc::importer::cmd_list_harness_sessions,
            ipc::importer::cmd_preview_harness_session,
            ipc::importer::cmd_import_harness_session,
            ipc::files::cmd_pick_folder,
            ipc::files::cmd_pick_file,
            ipc::files::cmd_upload_file_bytes,
            ipc::files::cmd_upload_file_path,
            ipc::files::cmd_open_link,
            ipc::files::cmd_read_local_file_preview,
            ipc::local_runtime::cmd_get_local_runtime_status,
            ipc::local_runtime::cmd_test_ollama,
            ipc::local_runtime::cmd_start_builtin_setup,
            ipc::local_runtime::cmd_start_ollama_pull,
            ipc::local_runtime::cmd_cancel_local_download,
            ipc::local_runtime::cmd_delete_managed_model,
            ipc::local_runtime::cmd_configure_admin,
            ipc::local_runtime::cmd_complete_admin_onboarding,
            ipc::work::cmd_detect_work_driver,
            ipc::work::cmd_list_work_orders,
            ipc::work::cmd_get_work_order,
            ipc::work::cmd_create_work_order,
            ipc::work::cmd_update_work_order_meta,
            ipc::work::cmd_preview_work_roster,
            ipc::work::cmd_plan_work_order,
            ipc::work::cmd_ask_work_order_agent,
            ipc::work::cmd_quick_launch_work_order,
            ipc::work::cmd_approve_work_order,
            ipc::work::cmd_retry_work_order_with_mode,
            ipc::work::cmd_rework_work_order,
            ipc::work::cmd_append_work_review_stage,
            ipc::work::cmd_read_work_artifact_preview,
            ipc::work::cmd_list_checkpoint_artifacts,
            ipc::work::cmd_restore_work_checkpoint,
            ipc::work::cmd_deliver_work_order,
            ipc::work::cmd_stop_work_order,
            ipc::work::cmd_cancel_work_order,
            ipc::work::cmd_delete_work_order,
            ipc::work::cmd_open_work_externally,
            ipc::interactions::cmd_list_pending_interactions,
            ipc::interactions::cmd_respond_runtime_interaction,
            ipc::remote::cmd_get_remote_gateway_status,
            ipc::remote::cmd_list_remote_nodes,
            ipc::remote::cmd_remove_remote_node,
            ipc::remote::cmd_create_pairing_offer,
            ipc::remote::cmd_revoke_remote_device,
            ipc::remote::cmd_get_remote_tunnel_status,
            ipc::remote::cmd_start_remote_tunnel,
            ipc::remote::cmd_stop_remote_tunnel,
            ipc::remote::cmd_save_named_tunnel_config,
            ipc::remote::cmd_get_edge_worker_status,
            ipc::remote::cmd_join_hub_cluster,
            ipc::remote::cmd_leave_hub_cluster,
            ipc::cloud_auth::cmd_get_cloud_auth_state,
            ipc::cloud_auth::cmd_probe_team_server,
            ipc::cloud_auth::cmd_request_cloud_otp,
            ipc::cloud_auth::cmd_verify_cloud_otp,
            ipc::cloud_auth::cmd_refresh_cloud_session,
            ipc::cloud_auth::cmd_update_cloud_profile,
            ipc::cloud_auth::cmd_list_cloud_sessions,
            ipc::cloud_auth::cmd_revoke_cloud_session,
            ipc::cloud_auth::cmd_cloud_logout,
            ipc::cloud_auth::cmd_cloud_get_team_snapshot,
            ipc::cloud_auth::cmd_cloud_create_team,
            ipc::cloud_auth::cmd_cloud_update_team,
            ipc::cloud_auth::cmd_cloud_delete_team,
            ipc::cloud_auth::cmd_cloud_list_team_invites,
            ipc::cloud_auth::cmd_cloud_create_team_invite,
            ipc::cloud_auth::cmd_cloud_revoke_team_invite,
            ipc::cloud_auth::cmd_cloud_join_team,
            ipc::cloud_auth::cmd_cloud_list_team_members,
            ipc::cloud_auth::cmd_cloud_update_team_member_role,
            ipc::cloud_auth::cmd_cloud_remove_team_member,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(gateway) = app_handle.try_state::<RemoteGatewayHandle>() {
                    gateway.shutdown();
                }
                if let Some(services) = app_handle.try_state::<AppServices>() {
                    services.work.abort_all_running();
                    services.shutdown_runtime_pool();
                    services.shutdown_mcp();
                    services.local_runtime.shutdown_blocking();
                }
            }
        });
}


#[cfg(all(test, has_local_tests))]
mod tests;
