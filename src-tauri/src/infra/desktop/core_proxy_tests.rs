use super::*;
use crate::infra::core_runtime::{CoreRuntimeBuilder, CoreRuntimeConfig};
use tempfile::TempDir;

#[tokio::test]
async fn core_proxy_discovers_handshakes_forwards_rpc_and_leaves_core_running_on_disconnect() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("proxy_e2e_data");
    let paths = AppPaths::from_data_dir(data_dir.clone());

    let mut cfg = CoreRuntimeConfig::for_data_dir(data_dir.clone());
    cfg.preferred_port = 0;
    cfg.fallback_ephemeral = true;
    cfg.enable_local_warmup = false;
    cfg.open_self_memo_on_boot = false;
    let runtime = CoreRuntimeBuilder::start(cfg)
        .await
        .expect("start CoreRuntime");

    let proxy = CoreProxy::new(paths.clone(), true);

    // 1. Proxy discovers live CoreRuntime via core.json + Protected Local Channel handshake.
    let sess = proxy
        .ensure_connected(false, false)
        .await
        .expect("proxy handshake with live Core");
    assert_eq!(sess.boot_instance, runtime.boot_instance);
    assert!(sess.session_token.starts_with("one_loc_"));
    assert_eq!(proxy.connection_state().status, "connected");

    // 2. Business RPC forwards cleanly over loopback HTTP with short-lived one_loc_* token.
    let spaces = proxy
        .call_command("cmd_list_spaces", json!({}), None)
        .await
        .expect("cmd_list_spaces via HTTP RPC");
    assert!(spaces.is_array(), "cmd_list_spaces must return JSON array");
    assert!(
        !spaces.as_array().unwrap().is_empty(),
        "seeded default space must exist"
    );

    // 3. Host-management admin RPC executes over OS-authenticated Protected Local Channel.
    let gw_status = proxy
        .call_command("cmd_get_remote_gateway_status", json!({}), None)
        .await
        .expect("cmd_get_remote_gateway_status via Protected Local Channel");
    assert_eq!(gw_status["running"], true);

    let unread = proxy
        .call_command("cmd_list_unread_counts", json!({}), None)
        .await
        .expect("cmd_list_unread_counts");
    assert_eq!(unread["total_unread"], 0);

    // 4. Desktop closing calls `disconnect_only()` -> Core MUST remain alive and serving!
    proxy.disconnect_only();
    local_channel::ping(&runtime.local_endpoint)
        .await
        .expect("D86: closing desktop proxy MUST leave CoreRuntime running");

    // 5. A fresh second desktop shell attaches cleanly to the exact same running Core instance!
    let proxy2 = CoreProxy::new(paths, true);
    let sess2 = proxy2
        .ensure_connected(false, false)
        .await
        .expect("second desktop proxy reconnect");
    assert_eq!(sess2.boot_instance, runtime.boot_instance);

    // 6. Clean Core teardown drains all tasks and closes SQLite deterministically.
    proxy2.disconnect_only();
    runtime.shutdown().await.expect("Core shutdown cleanly");
}

#[tokio::test]
async fn core_proxy_stop_local_core_respects_user_stop_marker() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("proxy_stop_data");
    let paths = AppPaths::from_data_dir(data_dir.clone());

    let mut cfg = CoreRuntimeConfig::for_data_dir(data_dir.clone());
    cfg.preferred_port = 0;
    cfg.fallback_ephemeral = true;
    cfg.enable_local_warmup = false;
    cfg.open_self_memo_on_boot = false;
    let runtime = CoreRuntimeBuilder::start(cfg)
        .await
        .expect("start CoreRuntime");
    let shutdown_tok = runtime.shutdown_token();

    let proxy = CoreProxy::new(paths.clone(), true);
    proxy
        .ensure_connected(false, false)
        .await
        .expect("initial connect");

    // Explicitly stop Core via Protected Local Channel (`user_stop`).
    let state = proxy.stop_local_core().await.expect("stop_local_core");
    assert_eq!(state.status, "stopped");
    assert!(
        shutdown_tok.is_cancelled(),
        "CoreRuntime shutdown token must be cancelled by user_stop"
    );

    // Complete Core shutdown as `one-daemon` main() would upon shutdown_tok.cancelled().
    runtime.shutdown().await.expect("Core shutdown cleanly");

    // Subsequent passive reconnect MUST respect `stopped_by_user` without respawning!
    let err = proxy
        .ensure_connected(false, false)
        .await
        .expect_err("passive reconnect must respect user_stop");
    assert_eq!(err.code, "core.stopped_by_user");
}
