use super::*;
use crate::infra::remote::ws_bus::BroadcastEventBus;
use tempfile::tempdir;

#[test]
fn extracts_trycloudflare_url_from_real_cloudflared_log_line() {
    let line = "2026-12-25T13:34:24Z INF |  https://solid-instant-stations-resumes.trycloudflare.com  |";
    assert_eq!(
        extract_trycloudflare_url(line).as_deref(),
        Some("https://solid-instant-stations-resumes.trycloudflare.com")
    );
    assert!(extract_trycloudflare_url("INF Starting tunnel").is_none());
}

#[test]
fn persists_named_tunnel_config_without_exposing_raw_token() {
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("tunnel.sqlite3")).unwrap();
    let bus = Arc::new(BroadcastEventBus::new());
    let mgr = ManagedTunnelManager::new(db, dir.path().join("runtime"), bus);

    let initial = mgr.status();
    assert_eq!(initial.state, "stopped");
    assert!(!initial.has_named_token);

    let saved = mgr
        .save_named_config(&SaveNamedTunnelConfigInput {
            tunnel_token: Some("eyJhIjoiMTIzIn0=".to_string()),
            clear_token: false,
            fixed_public_url: "one.example.com/".to_string(),
            auto_start: Some(true),
        })
        .unwrap();
    assert!(saved.has_named_token);
    assert_eq!(saved.fixed_public_url, "https://one.example.com");
    assert_eq!(saved.mode, "named");
    assert!(saved.auto_start);

    // Clearing token falls back cleanly to quick mode.
    let cleared = mgr
        .save_named_config(&SaveNamedTunnelConfigInput {
            tunnel_token: None,
            clear_token: true,
            fixed_public_url: String::new(),
            auto_start: Some(false),
        })
        .unwrap();
    assert!(!cleared.has_named_token);
    assert_eq!(cleared.mode, "quick");
    assert!(!cleared.auto_start);
}
