use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::domain::harness::{HarnessConversation, HarnessMessage};
use crate::infra::importer::common::{
    clean_title, file_mtime_epoch, is_internal_prompt, make_conversation, parse_ts_value,
    source_meta,
};
use crate::shared::paths::home_dir;
use crate::shared::text::take_chars;

fn qoder_projects_dir() -> PathBuf {
    home_dir().join(".qoder").join("projects")
}

fn extract_qoder_text(obj: &Value) -> String {
    let Some(msg) = obj.get("message").and_then(|v| v.as_object()) else {
        return String::new();
    };
    let Some(content) = msg.get("content") else {
        return String::new();
    };
    match content {
        Value::String(s) => s.trim().to_string(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| {
                let map = item.as_object()?;
                if map.get("type").and_then(|v| v.as_str()) != Some("text") {
                    return None;
                }
                let t = map.get("text").and_then(|v| v.as_str())?.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn scan_head(path: &Path) -> Option<(String, String, String, f64)> {
    let session_id = path.file_stem()?.to_string_lossy().into_owned();
    let file = File::open(path).ok()?;
    let mut cwd = String::new();
    let mut first_user = String::new();
    for (idx, line) in BufReader::new(file).lines().map_while(Result::ok).enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let t = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if t == "workspace-directories" && cwd.is_empty() {
            if let Some(first_dir) = obj
                .get("directories")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
            {
                cwd = first_dir.trim().to_string();
            }
        } else if t == "user" {
            if cwd.is_empty() {
                if let Some(c) = obj.get("cwd").and_then(|v| v.as_str()) {
                    cwd = c.trim().to_string();
                }
            }
            if first_user.is_empty() {
                let txt = extract_qoder_text(&obj);
                if !txt.is_empty() {
                    first_user = txt;
                }
            }
        }
        if idx > 800 && !first_user.is_empty() {
            break;
        }
    }
    if first_user.is_empty() || is_internal_prompt(&first_user) {
        return None;
    }
    let mtime = std::fs::metadata(path)
        .map(|m| file_mtime_epoch(&m))
        .unwrap_or(0.0);
    Some((session_id, first_user, cwd, mtime))
}

fn collect_jsonl_files() -> Vec<(f64, PathBuf)> {
    let root = qoder_projects_dir();
    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    for proj in entries.flatten() {
        let p = proj.path();
        if !p.is_dir() {
            continue;
        }
        let Ok(sub) = std::fs::read_dir(&p) else {
            continue;
        };
        for f in sub.flatten() {
            let fp = f.path();
            if fp.extension().and_then(|e| e.to_str()) == Some("jsonl") && fp.is_file() {
                let mtime = std::fs::metadata(&fp)
                    .map(|m| file_mtime_epoch(&m))
                    .unwrap_or(0.0);
                files.push((mtime, fp));
            }
        }
    }
    files.sort_by(|a, b| b.0.total_cmp(&a.0));
    files
}

pub fn list_conversations(
    exclude_ids: &HashSet<String>,
    imported_ids: &HashSet<(String, String)>,
    limit: usize,
) -> Vec<HarnessConversation> {
    let Some(meta) = source_meta("qodercli") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (_, path) in collect_jsonl_files() {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if stem.is_empty() || exclude_ids.contains(&stem) {
            continue;
        }
        if let Some((sid, first_user, cwd, mtime)) = scan_head(&path) {
            let fallback = format!("Qoder {}", take_chars(&sid, 8));
            let already = imported_ids.contains(&("qodercli".to_string(), sid.clone()));
            let title = clean_title(&first_user, &fallback);
            out.push(make_conversation(
                &meta,
                sid,
                title.clone(),
                cwd,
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

pub fn find_session_file(session_id: &str) -> Option<(String, String, PathBuf)> {
    for (_, path) in collect_jsonl_files() {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if stem == session_id {
            if let Some((sid, first_user, cwd, _)) = scan_head(&path) {
                let fallback = format!("Qoder {}", take_chars(&sid, 8));
                return Some((clean_title(&first_user, &fallback), cwd, path));
            }
        }
    }
    None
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
        if t != "user" && t != "assistant" {
            continue;
        }
        let txt = extract_qoder_text(&obj);
        if txt.is_empty() {
            continue;
        }
        let ts = parse_ts_value(obj.get("timestamp"), 0.0);
        messages.push(HarnessMessage {
            role: t.to_string(),
            content: txt,
            created_at: ts,
        });
    }
    if messages.len() > max_messages {
        messages.split_off(messages.len() - max_messages)
    } else {
        messages
    }
}
