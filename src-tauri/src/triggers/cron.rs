use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::shared::error::{AppError, AppResult};
use crate::triggers::model::ScheduleRule;

/// Maximum window (in minutes) after a scheduled local slot during which it fires normally;
/// beyond this window (e.g. after machine sleep), `miss_policy` decides catch-up vs skip.
pub const NORMAL_FIRE_WINDOW_MINUTES: i64 = 2;

/// Maximum lookback (in hours) when a rule has never fired before (`last_fired_key == None`).
pub const MISS_LOOKBACK_HOURS: i64 = 24;

/// Maximum lookback (in days) when computing consolidated missed slots after extended offline sleep (`A269`).
pub const MAX_OFFLINE_LOOKBACK_DAYS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueDecision {
    NotDue,
    FireNow { fire_key: String },
    CatchUp { fire_key: String },
    MarkMissedSleep { fire_key: String },
}

/// Rich multi-slot decision supporting offline consecutive missed-run consolidation (`A269`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueBatchDecision {
    NotDue,
    FireNow {
        fire_key: String,
        slot_dt: NaiveDateTime,
        earlier_missed_keys: Vec<String>,
    },
    CatchUpLatest {
        latest_key: String,
        latest_slot_dt: NaiveDateTime,
        skipped_older_keys: Vec<String>,
    },
    MissedSleepSummary {
        missed_keys: Vec<String>,
        latest_key: String,
    },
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

pub fn parse_fire_key(raw: &str) -> Option<NaiveDateTime> {
    let clean = raw
        .trim()
        .strip_prefix("catchup:")
        .unwrap_or(raw.trim());
    NaiveDateTime::parse_from_str(clean, "%Y-%m-%dT%H:%M").ok()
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

/// Evaluate ALL due/missed slots between `last_fired_key` and `now_local` (`A269`).
pub fn evaluate_schedule_due_batch(
    rule: &ScheduleRule,
    now_local: NaiveDateTime,
    last_fired_key: Option<&str>,
) -> AppResult<DueBatchDecision> {
    if !rule.enabled || rule.needs_target_rebind {
        return Ok(DueBatchDecision::NotDue);
    }
    let (hour, minute) = parse_hhmm(&rule.time)?;
    let target_time = NaiveTime::from_hms_opt(hour, minute, 0)
        .ok_or_else(|| AppError::validation("Invalid NaiveTime"))?;

    let today = now_local.date();
    let mut matched_slots: Vec<NaiveDateTime> = Vec::new();

    if let Some(last_dt) = last_fired_key.and_then(parse_fire_key) {
        let min_date = today
            .checked_sub_signed(Duration::days(MAX_OFFLINE_LOOKBACK_DAYS))
            .unwrap_or(today);
        let start_date = if last_dt.date() > min_date {
            last_dt.date()
        } else {
            min_date
        };
        let mut cursor = start_date;
        while cursor <= today {
            if date_matches_cycle(rule, cursor) {
                let candidate = cursor.and_time(target_time);
                if candidate > last_dt && candidate <= now_local {
                    matched_slots.push(candidate);
                }
            }
            match cursor.succ_opt() {
                Some(next) => cursor = next,
                None => break,
            }
        }
    } else {
        // First-time evaluation without prior fire history: check within MISS_LOOKBACK_HOURS
        for day_offset in [1_i64, 0_i64] {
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
                    matched_slots.push(candidate_dt);
                }
            }
        }
    }

    let Some(&latest_dt) = matched_slots.last() else {
        return Ok(DueBatchDecision::NotDue);
    };

    let latest_key = format_fire_key(latest_dt);
    if last_fired_key == Some(latest_key.as_str()) {
        return Ok(DueBatchDecision::NotDue);
    }

    let earlier_keys: Vec<String> = matched_slots[..matched_slots.len().saturating_sub(1)]
        .iter()
        .map(|dt| format_fire_key(*dt))
        .collect();
    let lag_minutes = now_local.signed_duration_since(latest_dt).num_minutes();

    if lag_minutes <= NORMAL_FIRE_WINDOW_MINUTES {
        Ok(DueBatchDecision::FireNow {
            fire_key: latest_key,
            slot_dt: latest_dt,
            earlier_missed_keys: earlier_keys,
        })
    } else if rule.miss_policy == "catch_up_once" {
        Ok(DueBatchDecision::CatchUpLatest {
            latest_key,
            latest_slot_dt: latest_dt,
            skipped_older_keys: earlier_keys,
        })
    } else {
        let missed_keys: Vec<String> = matched_slots.iter().map(|dt| format_fire_key(*dt)).collect();
        Ok(DueBatchDecision::MissedSleepSummary {
            missed_keys,
            latest_key,
        })
    }
}

/// Single-slot compatibility evaluator delegating to [`evaluate_schedule_due_batch`].
pub fn evaluate_schedule_due(
    rule: &ScheduleRule,
    now_local: NaiveDateTime,
    last_fired_key: Option<&str>,
) -> AppResult<DueDecision> {
    match evaluate_schedule_due_batch(rule, now_local, last_fired_key)? {
        DueBatchDecision::NotDue => Ok(DueDecision::NotDue),
        DueBatchDecision::FireNow { fire_key, .. } => Ok(DueDecision::FireNow { fire_key }),
        DueBatchDecision::CatchUpLatest { latest_key, .. } => {
            Ok(DueDecision::CatchUp { fire_key: latest_key })
        }
        DueBatchDecision::MissedSleepSummary { latest_key, .. } => {
            Ok(DueDecision::MarkMissedSleep { fire_key: latest_key })
        }
    }
}

/// Compute a deterministic, cycle-aware period window description for `slot_dt` (`A28`, `A44`, `A50`).
/// - `"weekly"` -> previous Mon..Sun window (e.g. `2026-08-24 ~ 2026-08-30`)
/// - `"monthly"` -> previous calendar month window (e.g. `2026-08-01 ~ 2026-08-31`)
/// - `"daily"` / `"weekdays"` -> previous day / slot date
pub fn compute_period_window(rule: &ScheduleRule, slot_dt: NaiveDateTime) -> String {
    let d = slot_dt.date();
    match rule.cycle.as_str() {
        "weekly" => {
            let days_since_mon = i64::from(d.weekday().num_days_from_monday());
            let this_mon = d - Duration::days(days_since_mon);
            let prev_mon = this_mon - Duration::days(7);
            let prev_sun = this_mon - Duration::days(1);
            format!(
                "weekly:{}..{}",
                prev_mon.format("%Y-%m-%d"),
                prev_sun.format("%Y-%m-%d")
            )
        }
        "monthly" => {
            let first_of_this_month =
                NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap_or(d);
            let last_of_prev_month = first_of_this_month - Duration::days(1);
            let first_of_prev_month = NaiveDate::from_ymd_opt(
                last_of_prev_month.year(),
                last_of_prev_month.month(),
                1,
            )
            .unwrap_or(last_of_prev_month);
            format!(
                "monthly:{}..{}",
                first_of_prev_month.format("%Y-%m-%d"),
                last_of_prev_month.format("%Y-%m-%d")
            )
        }
        "weekdays" | "daily" => {
            let prev = d - Duration::days(1);
            format!("daily:{}", prev.format("%Y-%m-%d"))
        }
        _ => format!("slot:{}", d.format("%Y-%m-%d")),
    }
}

/// Compute the next upcoming scheduled slot strictly after `after_local` (for parity verification `A49`).
pub fn compute_next_fire_key(rule: &ScheduleRule, after_local: NaiveDateTime) -> AppResult<String> {
    let (hour, minute) = parse_hhmm(&rule.time)?;
    let target_time = NaiveTime::from_hms_opt(hour, minute, 0)
        .ok_or_else(|| AppError::validation("Invalid NaiveTime"))?;
    let mut cursor = after_local.date();
    for _ in 0..40 {
        if date_matches_cycle(rule, cursor) {
            let candidate = cursor.and_time(target_time);
            if candidate > after_local {
                return Ok(format_fire_key(candidate));
            }
        }
        cursor = cursor
            .succ_opt()
            .ok_or_else(|| AppError::internal("Date overflow computing next fire key"))?;
    }
    Err(AppError::validation("Unable to compute next schedule occurrence"))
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
