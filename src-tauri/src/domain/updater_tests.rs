use super::*;

#[test]
fn detects_placeholder_updater_config() {
    assert!(!is_updater_configured("", &[]));
    assert!(!is_updater_configured(
        "REPLACE_WITH_PUBKEY",
        &["https://github.com/acme/one/releases/latest/download/latest.json".to_string()]
    ));
    assert!(!is_updater_configured(
        "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk=",
        &["https://github.com/OWNER/REPO/releases/latest/download/latest.json".to_string()]
    ));
    assert!(is_updater_configured(
        "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk=",
        &["https://github.com/acme/one/releases/latest/download/latest.json".to_string()]
    ));
}

#[test]
fn computes_bounded_download_percent() {
    assert_eq!(compute_download_percent(0, None, false), 0.0);
    assert_eq!(compute_download_percent(50, Some(200), false), 25.0);
    assert_eq!(compute_download_percent(250, Some(200), false), 99.9);
    assert_eq!(compute_download_percent(200, Some(200), true), 100.0);
}

#[test]
fn computes_short_backoff_for_scheduled_failures_and_wall_clock_staleness() {
    assert_eq!(next_scheduled_check_delay_secs(0), 3600);
    assert_eq!(next_scheduled_check_delay_secs(1), 120);
    assert_eq!(next_scheduled_check_delay_secs(2), 300);
    assert_eq!(next_scheduled_check_delay_secs(3), 900);
    assert_eq!(next_scheduled_check_delay_secs(4), 3600);

    let mut st = AppUpdateState::initial("0.1.0", "macos-arm64", true);
    // Never checked yet -> should trigger immediately if not inside attempt cooldown
    assert!(should_run_stale_silent_check(&st, 1000.0, 0.0, 1800.0, 60.0));
    // Inside 60s attempt cooldown -> skipped
    assert!(!should_run_stale_silent_check(&st, 1030.0, 1000.0, 1800.0, 60.0));
    // Past 60s attempt cooldown after an earlier failed attempt (last_checked_at still 0) -> retries
    assert!(should_run_stale_silent_check(&st, 1065.0, 1000.0, 1800.0, 60.0));

    // After a successful check, skip until wall-clock elapsed >= 30m (1800s)
    st.status = "up_to_date".to_string();
    st.last_checked_at = 2000.0;
    assert!(!should_run_stale_silent_check(&st, 2500.0, 2000.0, 1800.0, 60.0));
    assert!(should_run_stale_silent_check(&st, 3800.0, 2000.0, 1800.0, 60.0));

    // Never interrupt active download/install
    st.status = "downloading".to_string();
    assert!(!should_run_stale_silent_check(&st, 9999.0, 0.0, 1800.0, 60.0));

    // Unconfigured updater never runs
    let uncfg = AppUpdateState::initial("0.1.0", "macos-arm64", false);
    assert!(!should_run_stale_silent_check(&uncfg, 9999.0, 0.0, 1800.0, 60.0));
}
