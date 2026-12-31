//! Deterministic Local Pre-Filter & Structured Field Matcher (`D90`, `A45`, `A67`–`A69`).
//!
//! Runs 100% locally with **ZERO** LLM calls:
//! - Source-level allowlists (`allowed_channels`, `allowed_senders`, `allowed_event_types`)
//! - Rule-level filters (`channels`, `senders`, `event_types`, `required_fields`,
//!   user-configured `keywords_any`, `keywords_all`, `exclude_keywords`, `prefix`).
//! Keywords & prefix NEVER trigger implicitly unless configured by the user (`6.5.2`).

use serde_json::Value;

use crate::triggers::events::model::{EventFilterSpec, EventSourceConfig, InboundEventEnvelope};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterOutcome {
    Matched,
    Rejected {
        reason_code: &'static str,
        detail: String,
    },
}

fn value_as_comparable_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn matches_allowlist_ci(allowlist: &[String], candidate: Option<&str>) -> bool {
    let cleaned: Vec<&str> = allowlist
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return true;
    }
    let Some(actual) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    cleaned.iter().any(|allowed| allowed.eq_ignore_ascii_case(actual))
}

fn sender_matches_allowlist(allowlist: &[String], env: &InboundEventEnvelope) -> bool {
    let cleaned: Vec<&str> = allowlist
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return true;
    }
    for cand in [env.sender_id.as_deref(), env.sender_name.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if cleaned.iter().any(|a| a.eq_ignore_ascii_case(cand)) {
            return true;
        }
    }
    false
}

/// Evaluate source-level channel, sender, and event-type allowlists before any rule runs (`A68`).
pub fn evaluate_source_scope(
    source: &EventSourceConfig,
    env: &InboundEventEnvelope,
) -> FilterOutcome {
    if !matches_allowlist_ci(&source.allowed_event_types, Some(&env.event_type)) {
        return FilterOutcome::Rejected {
            reason_code: "event.event_type_not_allowed",
            detail: format!(
                "Event type `{}` is not in source `{}` allowlist",
                env.event_type, source.id
            ),
        };
    }
    if !matches_allowlist_ci(&source.allowed_channels, env.channel_id.as_deref()) {
        return FilterOutcome::Rejected {
            reason_code: "event.channel_not_allowed",
            detail: format!(
                "Channel `{}` is not in source `{}` allowlist",
                env.channel_id.as_deref().unwrap_or("<none>"),
                source.id
            ),
        };
    }
    if !sender_matches_allowlist(&source.allowed_senders, env) {
        return FilterOutcome::Rejected {
            reason_code: "event.sender_not_allowed",
            detail: format!(
                "Sender `{}` is not in source `{}` allowlist",
                env.sender_id
                    .as_deref()
                    .or(env.sender_name.as_deref())
                    .unwrap_or("<none>"),
                source.id
            ),
        };
    }
    FilterOutcome::Matched
}

/// Evaluate rule-level deterministic pre-filter & structured field criteria (`A45`, `A67`–`A69`).
pub fn evaluate_event_filter(
    filter: &EventFilterSpec,
    env: &InboundEventEnvelope,
) -> FilterOutcome {
    if !matches_allowlist_ci(&filter.event_types, Some(&env.event_type)) {
        return FilterOutcome::Rejected {
            reason_code: "event.filter_event_type_mismatch",
            detail: format!("Rule event_types did not match `{}`", env.event_type),
        };
    }
    if !matches_allowlist_ci(&filter.channels, env.channel_id.as_deref()) {
        return FilterOutcome::Rejected {
            reason_code: "event.filter_channel_mismatch",
            detail: format!(
                "Rule channels did not match `{}`",
                env.channel_id.as_deref().unwrap_or("<none>")
            ),
        };
    }
    if !sender_matches_allowlist(&filter.senders, env) {
        return FilterOutcome::Rejected {
            reason_code: "event.filter_sender_mismatch",
            detail: format!(
                "Rule senders did not match `{}`",
                env.sender_id
                    .as_deref()
                    .or(env.sender_name.as_deref())
                    .unwrap_or("<none>")
            ),
        };
    }

    // Structured trusted field exact comparisons (case-insensitive)
    for (field_key, expected_val) in &filter.required_fields {
        let key = field_key.trim();
        let expected = expected_val.trim();
        if key.is_empty() {
            continue;
        }
        let actual_opt = env
            .fields
            .get(key)
            .map(value_as_comparable_string)
            .or_else(|| match key {
                "ticket_id" | "ticketId" => env.ticket_id.clone(),
                "project_key" | "projectKey" => env.project_key.clone(),
                "channel_id" | "channelId" => env.channel_id.clone(),
                "sender_id" | "senderId" => env.sender_id.clone(),
                "sender_name" | "senderName" => env.sender_name.clone(),
                "event_type" | "eventType" => Some(env.event_type.clone()),
                _ => None,
            });
        let matched = actual_opt
            .as_deref()
            .is_some_and(|act| act.trim().eq_ignore_ascii_case(expected));
        if !matched {
            return FilterOutcome::Rejected {
                reason_code: "event.filter_field_mismatch",
                detail: format!(
                    "Field `{key}` expected `{expected}`, got `{}`",
                    actual_opt.as_deref().unwrap_or("<missing>")
                ),
            };
        }
    }

    let text_trimmed = env.text.trim();
    let text_lower = text_trimmed.to_ascii_lowercase();

    // Prefix only checked when user explicitly configured one
    if let Some(pref) = filter
        .prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !text_lower.starts_with(&pref.to_ascii_lowercase()) {
            return FilterOutcome::Rejected {
                reason_code: "event.filter_prefix_mismatch",
                detail: format!("Message text did not start with required prefix `{pref}`"),
            };
        }
    }

    // Exclude keywords
    for kw in filter
        .exclude_keywords
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if text_lower.contains(&kw.to_ascii_lowercase()) {
            return FilterOutcome::Rejected {
                reason_code: "event.filter_excluded_keyword",
                detail: format!("Message matched excluded keyword `{kw}`"),
            };
        }
    }

    // Required all keywords
    for kw in filter
        .keywords_all
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !text_lower.contains(&kw.to_ascii_lowercase()) {
            return FilterOutcome::Rejected {
                reason_code: "event.filter_missing_keyword",
                detail: format!("Message missing required keyword `{kw}`"),
            };
        }
    }

    // Any-of keywords (only checked when non-empty)
    let any_clean: Vec<&str> = filter
        .keywords_any
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !any_clean.is_empty()
        && !any_clean
            .iter()
            .any(|kw| text_lower.contains(&kw.to_ascii_lowercase()))
    {
        return FilterOutcome::Rejected {
            reason_code: "event.filter_keyword_mismatch",
            detail: format!("Message matched none of keywords_any ({})", any_clean.join(", ")),
        };
    }

    FilterOutcome::Matched
}
