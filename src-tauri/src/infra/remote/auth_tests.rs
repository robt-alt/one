use super::*;
use tempfile::tempdir;

#[test]
fn pairing_exchange_bearer_verify_ws_ticket_and_revoke_lifecycle() {
    let dir = tempdir().unwrap();
    let db = Database::open(&dir.path().join("test.sqlite3")).unwrap();
    let auth = RemoteAuthManager::new(db, "node_test".into(), "Test Mac".into());

    let offer = auth.create_pairing_offer("https://one.example.com");
    assert!(offer.pair_url.starts_with("https://one.example.com/#pair="));
    assert!(offer.qr_data_url.is_some());

    // Code works case-insensitively and without hyphen, and is strictly single-use.
    let compact = offer.pairing_code.replace('-', "").to_lowercase();
    let paired = auth.exchange_pairing_code(&compact, "iPhone 16").unwrap();
    assert!(paired.device_token.starts_with("one_dev_"));
    assert!(auth.exchange_pairing_code(&offer.pairing_code, "Retry").is_err());

    // Bearer verification succeeds.
    let header = format!("Bearer {}", paired.device_token);
    let dev = auth.verify_bearer_header(Some(&header)).unwrap();
    assert_eq!(dev.device_id, paired.device_id);
    assert_eq!(dev.device_name, "iPhone 16");

    // Single-use WS ticket succeeds once then fails.
    let ticket = auth.issue_ws_ticket(dev);
    assert!(auth.consume_ws_ticket(&ticket).is_ok());
    assert!(auth.consume_ws_ticket(&ticket).is_err());

    // Revoking immediately rejects Bearer token.
    assert!(auth.revoke_device(&paired.device_id).unwrap());
    assert!(auth.verify_bearer_header(Some(&header)).is_err());
}
