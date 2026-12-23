use chrono::{Datelike, DateTime, Local};
use std::time::{SystemTime, UNIX_EPOCH};

/// Current Unix epoch timestamp in seconds (fractional f64, matching legacy SQLite schema).
pub fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Format an epoch timestamp in local time for CLI prompts (`MM-DD HH:mm`, or `YYYY-MM-DD HH:mm`
/// when the timestamp belongs to a different calendar year than today).
pub fn format_prompt_timestamp(epoch_secs: f64) -> String {
    if !epoch_secs.is_finite() || epoch_secs <= 0.0 {
        return String::new();
    }
    let whole = epoch_secs.floor() as i64;
    let Some(utc_dt) = DateTime::from_timestamp(whole, 0) else {
        return String::new();
    };
    let local_dt = utc_dt.with_timezone(&Local);
    let now_year = Local::now().year();
    if local_dt.year() == now_year {
        local_dt.format("%m-%d %H:%M").to_string()
    } else {
        local_dt.format("%Y-%m-%d %H:%M").to_string()
    }
}
