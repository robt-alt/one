use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::shared::error::{AppError, AppResult};
use crate::triggers::model::ScheduleRule;

/// Maximum window (in minutes) after a scheduled local slot during which it fires normally;
/// beyond this window (e.g. after machine sleep), `miss_policy` decides catch-up vs skip.
pub const NORMAL_FIRE_WINDOW_MINUTES: i64 = 2;

/// Maximum lookback (in hours) for missed-slot catch-up / notification.
pub const MISS_LOOKBACK_HOURS: i64 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueDecision {
    NotDue,
    FireNow { fire_key: String },
    CatchUp { fire_key: String },
    MarkMissedSleep { fire_key: String },
}

pub fn parse_hhmm(raw: &str) -> AppResult<(u32, u32)> {
    let trimmed = raw.trim();
    let Some((h_str, m_str)) = trimmed.split_once(':') else {
        return Err(AppError::validation(format!(
            "Invalid schedule time `{trimmed}`; expected HH:mm"
        )));
    };
    let h: u32 = h_str
        .parse()
        .map_err(|_| AppError::validation(format!("Invalid schedule hour in `{trimmed}`")))?;
    let m: u32 = m_str
        .parse()
        .map_err(|_| AppError::validation(format!("Invalid schedule minute in `{trimmed}`")))?;
    if h > 23 || m > 59 {
        return Err(AppError::validation(format!(
            "Schedule time `{trimmed}` out of range"
        )));
    }
    Ok((h, m))
}

pub fn format_fire_key(dt: NaiveDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute()
    )
}

pub fn date_matches_cycle(rule: &ScheduleRule, date: NaiveDate) -> bool {
    let wd = date.weekday().number_from_monday(); // 1..=7
    match rule.cycle.as_str() {
        "daily" => true,
        "weekdays" => (1..=5).contains(&wd),
        "weekly" => {
            if rule.weekdays.is_empty() {
                wd == 5
            } else {
                rule.weekdays.contains(&wd)
            }
        }
        "monthly" => {
            let target_day = rule.day_of_month.clamp(1, 28);
            date.day() == target_day
        }
        _ => false,
    }
}

/// Evaluate whether `rule` is due or missed at local timestamp `now_local`, given the latest
/// already-recorded `last_fired_key` (if any) and rule creation/update baseline.
pub fn evaluate_schedule_due(
    rule: &ScheduleRule,
    now_local: NaiveDateTime,
    last_fired_key: Option<&str>,
) -> AppResult<DueDecision> {
    if !rule.enabled {
        return Ok(DueDecision::NotDue);
    }
    let (hour, minute) = parse_hhmm(&rule.time)?;
    let target_time = NaiveTime::from_hms_opt(hour, minute, 0)
        .ok_or_else(|| AppError::validation("Invalid NaiveTime"))?;

    // Check today and yesterday to locate the most recent slot <= now_local within MISS_LOOKBACK_HOURS
    let today = now_local.date();
    let mut latest_slot: Option<NaiveDateTime> = None;
    for day_offset in [0_i64, 1_i64] {
        let Some(candidate_date) = today.checked_sub_signed(Duration::days(day_offset)) else {
            continue;
        };
        if !date_matches_cycle(rule, candidate_date) {
            continue;
        }
        let candidate_dt = candidate_date.and_time(target_time);
        if candidate_dt <= now_local {
            let lag = now_local.signed_duration_since(candidate_dt);
            if lag <= Duration::hours(MISS_LOOKBACK_HOURS) {
                latest_slot = Some(candidate_dt);
                break;
            }
        }
    }

    let Some(slot_dt) = latest_slot else {
        return Ok(DueDecision::NotDue);
    };

    let fire_key = format_fire_key(slot_dt);
    if last_fired_key == Some(fire_key.as_str()) {
        return Ok(DueDecision::NotDue);
    }

    let lag_minutes = now_local.signed_duration_since(slot_dt).num_minutes();
    if lag_minutes <= NORMAL_FIRE_WINDOW_MINUTES {
        Ok(DueDecision::FireNow { fire_key })
    } else if rule.miss_policy == "catch_up_once" {
        Ok(DueDecision::CatchUp { fire_key })
    } else {
        Ok(DueDecision::MarkMissedSleep { fire_key })
    }
}

pub fn format_schedule_human_label(rule: &ScheduleRule) -> String {
    match rule.cycle.as_str() {
        "daily" => format!("每天 {}", rule.time),
        "weekdays" => format!("工作日 {}", rule.time),
        "weekly" => {
            let names = ["一", "二", "三", "四", "五", "六", "日"];
            let days: Vec<String> = rule
                .weekdays
                .iter()
                .filter_map(|d| names.get((*d as usize).saturating_sub(1)).map(|n| format!("周{n}")))
                .collect();
            let joined = if days.is_empty() {
                "周五".to_string()
            } else {
                days.join("、")
            };
            format!("每{joined} {}", rule.time)
        }
        "monthly" => format!("每月 {} 日 {}", rule.day_of_month.clamp(1, 28), rule.time),
        _ => rule.time.clone(),
    }
}
