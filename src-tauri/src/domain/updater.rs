use serde::{Deserialize, Serialize};

/// Pure domain snapshot of One's desktop application updater lifecycle.
/// Zero Tauri/IO dependencies so rules & state transitions remain 100% unit-testable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppUpdateState {
    /// "idle" | "unconfigured" | "checking" | "up_to_date" | "available" | "downloading" | "installing" | "error"
    pub status: String,
    pub current_version: String,
    /// Standardized platform target string (e.g. "macos-arm64", "macos-x64", "windows-x64", "linux-x64").
    pub platform_target: String,
    /// True once both a valid updater public key and non-placeholder release endpoint are configured.
    pub configured: bool,
    /// "" | "manual" | "scheduled"
    pub trigger: String,
    pub latest_version: String,
    pub release_notes: String,
    /// Release publish timestamp as Unix epoch seconds (0.0 if omitted by manifest).
    pub published_at: f64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub last_checked_at: f64,
    pub error_code: String,
    pub error_detail: String,
}

impl AppUpdateState {
    pub fn initial(
        current_version: impl Into<String>,
        platform_target: impl Into<String>,
        configured: bool,
    ) -> Self {
        Self {
            status: if configured { "idle" } else { "unconfigured" }.to_string(),
            current_version: current_version.into(),
            platform_target: platform_target.into(),
            configured,
            trigger: String::new(),
            latest_version: String::new(),
            release_notes: String::new(),
            published_at: 0.0,
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0.0,
            last_checked_at: 0.0,
            error_code: String::new(),
            error_detail: String::new(),
        }
    }
}

/// Detect whether the updater config has been populated with real signing key & release endpoints
/// rather than initial repository placeholders.
pub fn is_updater_configured(pubkey: &str, endpoints: &[String]) -> bool {
    let key = pubkey.trim();
    if key.is_empty() || contains_placeholder(key) {
        return false;
    }
    if endpoints.is_empty() {
        return false;
    }
    endpoints.iter().any(|url| {
        let u = url.trim();
        !u.is_empty()
            && (u.starts_with("https://") || u.starts_with("http://"))
            && !contains_placeholder(u)
    })
}

fn contains_placeholder(raw: &str) -> bool {
    let upper = raw.to_ascii_uppercase();
    upper.contains("OWNER/REPO")
        || upper.contains("YOUR_ORG")
        || upper.contains("YOUR_REPO")
        || upper.contains("REPLACE_WITH_")
        || upper.contains("PLACEHOLDER")
}

/// Standardized current platform/arch label displayed in Settings and diagnostics.
pub fn current_platform_target() -> String {
    if let Some(variant) = option_env!("ONE_RUNTIME_VARIANT") {
        let v = variant.trim();
        if !v.is_empty() {
            return match v {
                "macos-arm64-metal" => "macos-arm64".to_string(),
                "macos-x64-cpu" => "macos-x64".to_string(),
                "linux-x64-cpu" => "linux-x64".to_string(),
                other => other.to_string(),
            };
        }
    }
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64".to_string(),
        ("macos", "x86_64") => "macos-x64".to_string(),
        ("windows", "x86_64") => "windows-x64".to_string(),
        ("windows", "aarch64") => "windows-arm64".to_string(),
        ("linux", "x86_64") => "linux-x64".to_string(),
        ("linux", "aarch64") => "linux-arm64".to_string(),
        (os, arch) => format!("{os}-{arch}"),
    }
}

/// Clamp download progress percentage into `[0.0, 99.9]` while streaming (`100.0` once finished).
pub fn compute_download_percent(downloaded: u64, total: Option<u64>, finished: bool) -> f64 {
    if finished {
        return 100.0;
    }
    match total {
        Some(t) if t > 0 => {
            let pct = (downloaded as f64 / t as f64) * 100.0;
            (pct.clamp(0.0, 99.9) * 10.0).round() / 10.0
        }
        _ => 0.0,
    }
}

/// Compute the next background sleep interval (in seconds) after a scheduled update check:
/// - `0` consecutive failures (last check succeeded): 1 hour steady cadence.
/// - `1 / 2 / 3` consecutive failures: short backoff retries (2 min -> 5 min -> 15 min) so
///   transient GitHub timeouts or proxy handoffs recover quickly instead of sleeping a full hour.
/// - `>= 4` consecutive failures: cap back to 1 hour.
pub fn next_scheduled_check_delay_secs(consecutive_failures: u32) -> u64 {
    match consecutive_failures {
        0 => 60 * 60,
        1 => 2 * 60,
        2 => 5 * 60,
        3 => 15 * 60,
        _ => 60 * 60,
    }
}

/// Pure wall-clock gate deciding whether a foreground/Settings silent catch-up check should run.
/// Uses wall-clock Unix timestamps (`now_secs`) so macOS sleep & App Nap (which pause monotonic
/// timers) never leave the updater stuck in `"idle"` or stale states.
pub fn should_run_stale_silent_check(
    state: &AppUpdateState,
    now_secs: f64,
    last_attempt_secs: f64,
    stale_after_secs: f64,
    min_attempt_gap_secs: f64,
) -> bool {
    if !state.configured {
        return false;
    }
    if matches!(
        state.status.as_str(),
        "checking" | "downloading" | "installing"
    ) {
        return false;
    }
    if last_attempt_secs > 0.0 && (now_secs - last_attempt_secs) < min_attempt_gap_secs {
        return false;
    }
    state.last_checked_at <= 0.0 || (now_secs - state.last_checked_at) >= stale_after_secs
}

#[cfg(test)]
mod tests {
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
}
