use super::*;
use crate::infra::remote::edge_manager::ManagedEdgeWorker;
use crate::infra::remote::node_hub::NodeHub;
use crate::infra::remote::tunnel::ManagedTunnelManager;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use crate::infra::sqlite::Database;
use crate::shared::paths::AppPaths;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::TempDir;

#[tokio::test]
async fn protected_local_channel_enforces_os_perms_handshake_and_admin_calls() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let paths = AppPaths::from_data_dir(data_dir.clone());
    paths.ensure_dirs().expect("ensure dirs");
    let db = Database::open(&paths.db_path).expect("open db");
    let ws_bus = BroadcastEventBus::with_db(db.clone());
    let event_bus: Arc<dyn crate::shared::events::EventBus> = Arc::new(ws_bus.clone());
    let services = AppServices::new(paths.clone(), db.clone(), event_bus.clone());
    let auth = Arc::new(RemoteAuthManager::new(
        db.clone(),
        "node_lc_test".to_string(),
        "Local Test Host".to_string(),
    ));
    let tunnel = ManagedTunnelManager::new(db.clone(), paths.runtime_dir.clone(), event_bus.clone());
    let node_hub = NodeHub::new(
        db.clone(),
        "node_lc_test".to_string(),
        "Local Test Host".to_string(),
        event_bus.clone(),
    );
    let edge_worker = ManagedEdgeWorker::new(services.clone(), event_bus);
    let gateway = RemoteGatewayHandle::new(
        auth.clone(),
        ws_bus,
        tunnel,
        node_hub,
        edge_worker,
        false,
    );

    let shutdown_called = Arc::new(AtomicBool::new(false));
    let shutdown_flag = shutdown_called.clone();
    let cancel = CancellationToken::new();
    let cancel_for_cb = cancel.clone();
    let tracker = TaskTracker::new();

    let ctx = LocalChannelContext {
        data_dir: data_dir.to_string_lossy().into_owned(),
        boot_instance: "boot_lc_1".to_string(),
        base_url: "http://127.0.0.1:19999".to_string(),
        auth: auth.clone(),
        gateway,
        services,
        on_shutdown_request: Some(Arc::new(move |_reason, _maint| {
            shutdown_flag.store(true, Ordering::SeqCst);
            cancel_for_cb.cancel();
        })),
    };

    let handle = start_local_channel_server(&paths.runtime_dir, ctx, cancel.clone(), &tracker)
        .await
        .expect("start local channel");
    let endpoint = handle.endpoint().to_string();

    // 1. Verify Unix permissions strictly enforce 0700 parent dir & 0600 socket owned by current UID.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let sock_path = Path::new(&endpoint);
        let dir_meta = std::fs::symlink_metadata(sock_path.parent().unwrap()).unwrap();
        let sock_meta = std::fs::symlink_metadata(sock_path).unwrap();
        let uid = nix::unistd::geteuid().as_raw();
        assert_eq!(dir_meta.uid(), uid);
        assert_eq!(dir_meta.mode() & 0o777, 0o700, "socket dir must be 0700");
        assert_eq!(sock_meta.uid(), uid);
        assert_eq!(sock_meta.mode() & 0o777, 0o600, "socket file must be 0600");
    }

    // 2. Mismatched data_dir must be rejected cleanly before minting a session token.
    let wrong_dir = tmp.path().join("other_data");
    let err = handshake(&endpoint, Some(&wrong_dir), "WrongClient")
        .await
        .expect_err("data_dir mismatch must fail");
    assert_eq!(err.code, "local_channel.data_dir_mismatch");

    // 3. Valid handshake returns boot_instance + short-lived `one_loc_*` session token accepted as local admin.
    let info = handshake(&endpoint, Some(&data_dir), "One Desktop Test")
        .await
        .expect("valid handshake");
    assert_eq!(info.boot_instance, "boot_lc_1");
    assert_eq!(info.protocol_version, LOCAL_CHANNEL_PROTOCOL_VERSION);
    assert!(info.session_token.starts_with("one_loc_"));
    assert!(auth.is_local_admin_token(&info.session_token));

    // 4. Local-admin command succeeds over Protected Local Channel.
    let unread = admin_call(&endpoint, "cmd_list_unread_counts", json!({}), None)
        .await
        .expect("cmd_list_unread_counts");
    assert_eq!(unread["total_unread"], 0);

    let gw_status = admin_call(&endpoint, "cmd_get_remote_gateway_status", json!({}), None)
        .await
        .expect("cmd_get_remote_gateway_status");
    assert_eq!(gw_status["node_id"], "node_lc_test");

    // 5. RequestShutdown revokes active local session tokens and triggers shutdown callback.
    let ack = request_shutdown(&endpoint, "unit_test").await.expect("shutdown ack");
    assert_eq!(ack, "unit_test");
    assert!(shutdown_called.load(Ordering::SeqCst));
    assert!(
        !auth.is_local_admin_token(&info.session_token),
        "shutdown must revoke ephemeral local session tokens"
    );

    tracker.close();
    tracker.wait().await;
    drop(handle);

    #[cfg(unix)]
    assert!(
        !Path::new(&endpoint).exists(),
        "unix socket file must be removed when LocalChannelHandle drops"
    );
}
