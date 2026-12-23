use chrono::DateTime;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use crate::domain::harness::{HarnessConversation, HarnessSourceMeta};
use crate::domain::orchestration::prompt_templates::INTERNAL_PROMPT_PREFIXES;
use crate::shared::text::truncate_chars;

static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static MY_REQ_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"##\s*My request:\s*(.+)$").unwrap());
static USER_REQ_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<USER_REQUEST>\s*(.*?)\s*</USER_REQUEST>").unwrap());
static OPEN_USER_REQ_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*<USER_REQUEST>\s*").unwrap());
static CLOSE_USER_REQ_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\s*</USER_REQUEST>.*$").unwrap());
static META_TAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\s*<ADDITIONAL_METADATA>.*$").unwrap());

pub fn source_meta(source: &str) -> Option<HarnessSourceMeta> {
    let meta = match source {
        "codex" => HarnessSourceMeta {
            source: "codex".to_string(),
            label: "Codex".to_string(),
            provider: "codex".to_string(),
            supports_native_fork: true,
            clone_mode: "native_fork".to_string(),
        },
        "qodercli" => HarnessSourceMeta {
            source: "qodercli".to_string(),
            label: "Qoder".to_string(),
            provider: "qodercli".to_string(),
            supports_native_fork: true,
            clone_mode: "native_fork".to_string(),
        },
        "agy_desktop" => HarnessSourceMeta {
            source: "agy_desktop".to_string(),
            label: "Antigravity Desktop".to_string(),
            provider: "agy".to_string(),
            supports_native_fork: false,
            clone_mode: "context_clone".to_string(),
        },
        "agy_cli" => HarnessSourceMeta {
            source: "agy_cli".to_string(),
            label: "Antigravity CLI".to_string(),
            provider: "agy".to_string(),
            supports_native_fork: false,
            clone_mode: "context_clone".to_string(),
        },
        _ => return None,
    };
    Some(meta)
}

pub fn all_source_metas() -> Vec<HarnessSourceMeta> {
    ["codex", "qodercli", "agy_desktop", "agy_cli"]
        .iter()
        .filter_map(|s| source_meta(s))
        .collect()
}

pub fn is_internal_prompt(text: &str) -> bool {
    let s = text.trim_start();
    INTERNAL_PROMPT_PREFIXES.iter().any(|p| s.starts_with(p))
}

pub fn clean_title(text: &str, fallback: &str) -> String {
    let collapsed = WS_RE.replace_all(text.trim(), " ");
    let s: String = if let Some(caps) = MY_REQ_RE.captures(&collapsed) {
        caps[1].trim().to_string()
    } else {
        collapsed.trim().to_string()
    };
    if s.is_empty() {
        fallback.to_string()
    } else {
        truncate_chars(&s, 64)
    }
}

pub fn parse_ts_value(val: Option<&Value>, fallback: f64) -> f64 {
    let Some(v) = val else {
        return fallback;
    };
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f < 1e12 { f } else { f / 1000.0 }
            } else {
                fallback
            }
        }
        Value::String(s) => parse_iso_str(s).unwrap_or(fallback),
        _ => fallback,
    }
}

pub fn parse_iso_str(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(num) = s.parse::<f64>() {
        return Some(if num < 1e12 { num } else { num / 1000.0 });
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp() as f64 + (dt.timestamp_subsec_nanos() as f64 / 1e9))
}

pub fn file_mtime_epoch(meta: &std::fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn extract_agy_user_text(raw: &str) -> String {
    if let Some(caps) = USER_REQ_RE.captures(raw) {
        return caps[1].trim().to_string();
    }
    let step1 = OPEN_USER_REQ_RE.replace(raw, "");
    let step2 = CLOSE_USER_REQ_RE.replace(&step1, "");
    let step3 = META_TAIL_RE.replace(&step2, "");
    step3.trim().to_string()
}

pub fn make_conversation(
    meta: &HarnessSourceMeta,
    session_id: String,
    title: String,
    cwd: String,
    updated_at: f64,
    preview: String,
    already_imported: bool,
) -> HarnessConversation {
    let project_name = crate::shared::paths::folder_base_name(&cwd);
    HarnessConversation {
        source: meta.source.clone(),
        label: meta.label.clone(),
        provider: meta.provider.clone(),
        supports_native_fork: meta.supports_native_fork,
        clone_mode: meta.clone_mode.clone(),
        session_id,
        title,
        cwd,
        project_name,
        updated_at,
        preview,
        already_imported,
    }
}
