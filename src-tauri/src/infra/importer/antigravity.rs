use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::domain::harness::{HarnessConversation, HarnessMessage};
use crate::infra::importer::common::{
    clean_title, extract_agy_user_text, file_mtime_epoch, is_internal_prompt, make_conversation,
    parse_ts_value, source_meta,
};
use crate::shared::paths::home_dir;
use crate::shared::text::take_chars;

pub fn brain_dir(source_key: &str) -> PathBuf {
    match source_key {
        "agy_cli" => home_dir().join(".gemini").join("antigravity-cli").join("brain"),
        _ => home_dir().join(".gemini").join("antigravity").join("brain"),
    }
}

fn transcript_path(source_key: &str, conv_id: &str) -> PathBuf {
    brain_dir(source_key)
        .join(conv_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

fn scan_head(transcript: &Path) -> Option<(String, f64)> {
    let file = File::open(transcript).ok()?;
    let mut first_user = String::new();
    for (idx, line) in BufReader::new(file).lines().map_while(Result::ok).enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if obj.get("type").and_then(|v| v.as_str()) == Some("USER_INPUT") {
            let raw = obj.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let txt = extract_agy_user_text(raw);
            if !txt.is_empty() {
                first_user = txt;
                break;
            }
        }
        if idx > 120 {
            break;
        }
    }
    if first_user.is_empty() || is_internal_prompt(&first_user) {
        return None;
    }
    let mtime = std::fs::metadata(transcript)
        .map(|m| file_mtime_epoch(&m))
        .unwrap_or(0.0);
    Some((first_user, mtime))
}

pub fn list_conversations(
    source_key: &str,
    exclude_ids: &HashSet<String>,
    imported_ids: &HashSet<(String, String)>,
    limit: usize,
) -> Vec<HarnessConversation> {
    let dir = brain_dir(source_key);
    if !dir.is_dir() {
        return Vec::new();
    }
    let Some(meta) = source_meta(source_key) else {
        return Vec::new();
    };

    let mut candidates: Vec<(f64, String, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let cid = entry.file_name().to_string_lossy().into_owned();
            if exclude_ids.contains(&cid) {
                continue;
            }
            let tr = p.join(".system_generated").join("logs").join("transcript.jsonl");
            if tr.is_file() {
                let mtime = std::fs::metadata(&tr)
                    .map(|m| file_mtime_epoch(&m))
                    .unwrap_or(0.0);
                candidates.push((mtime, cid, tr));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut out = Vec::new();
    for (_, cid, tr) in candidates.into_iter().take((limit * 3).max(120)) {
        if let Some((first_user, mtime)) = scan_head(&tr) {
            let fallback = format!("Antigravity {}", take_chars(&cid, 8));
            let title = clean_title(&first_user, &fallback);
            let already = imported_ids.contains(&(source_key.to_string(), cid.clone()));
            out.push(make_conversation(
                &meta,
                cid,
                title.clone(),
                String::new(),
                mtime,
                title,
                already,
            ));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

pub fn find_session_file(source_key: &str, conv_id: &str) -> Option<(String, PathBuf)> {
    let tr = transcript_path(source_key, conv_id);
    if !tr.is_file() {
        return None;
    }
    let (first_user, _) = scan_head(&tr)?;
    let fallback = format!("Antigravity {}", take_chars(conv_id, 8));
    Some((clean_title(&first_user, &fallback), tr))
}

pub fn read_messages(path: &Path, max_messages: usize) -> Vec<HarnessMessage> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut messages = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let t = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if t == "USER_INPUT" {
            let raw = obj.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let txt = extract_agy_user_text(raw);
            if !txt.is_empty() {
                messages.push(HarnessMessage {
                    role: "user".to_string(),
                    content: txt,
                    created_at: parse_ts_value(obj.get("created_at"), 0.0),
                });
            }
        } else if t == "PLANNER_RESPONSE" {
            let txt = obj
                .get("content")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if !txt.is_empty() {
                messages.push(HarnessMessage {
                    role: "assistant".to_string(),
                    content: txt.to_string(),
                    created_at: parse_ts_value(obj.get("created_at"), 0.0),
                });
            }
        }
    }
    if messages.len() > max_messages {
        messages.split_off(messages.len() - max_messages)
    } else {
        messages
    }
}
