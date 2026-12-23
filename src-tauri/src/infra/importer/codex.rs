use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::domain::harness::{HarnessConversation, HarnessMessage};
use crate::infra::importer::common::{
    clean_title, is_internal_prompt, make_conversation, parse_iso_str, parse_ts_value, source_meta,
};
use crate::shared::paths::home_dir;
use crate::shared::text::take_chars;

const CODEX_NOISE_PREFIXES: &[&str] = &[
    "<environment_context>",
    "<permissions",
    "<app-context>",
    "<multi_agent_",
    "<collaboration_mode>",
    "<INSTRUCTIONS>",
];

fn codex_dir() -> PathBuf {
    home_dir().join(".codex")
}

fn load_index_names() -> HashMap<String, String> {
    let mut names = HashMap::new();
    let idx_path = codex_dir().join("session_index.jsonl");
    let Ok(file) = File::open(idx_path) else {
        return names;
    };
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let tid = obj.get("id").and_then(|v| v.as_str()).map(str::trim).unwrap_or("");
        let tname = obj
            .get("thread_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if !tid.is_empty() && !tname.is_empty() {
            names.insert(tid.to_string(), tname.to_string());
        }
    }
    names
}

pub fn list_conversations(
    exclude_ids: &HashSet<String>,
    imported_ids: &HashSet<(String, String)>,
    limit: usize,
) -> Vec<HarnessConversation> {
    let db_path = codex_dir().join("state_5.sqlite");
    if !db_path.is_file() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    let Some(meta) = source_meta("codex") else {
        return Vec::new();
    };
    let index_names = load_index_names();
    let fetch_limit = (limit * 2).max(120) as i64;
    let Ok(mut stmt) = conn.prepare(
        r#"
        SELECT id, title, name, cwd, updated_at, rollout_path, first_user_message
        FROM threads
        WHERE COALESCE(archived, 0) = 0
        ORDER BY updated_at DESC
        LIMIT ?1
        "#,
    ) else {
        return Vec::new();
    };

    let rows = match stmt.query_map([fetch_limit], |r| {
        let id: String = r.get::<_, Option<String>>(0)?.unwrap_or_default();
        let title: String = r.get::<_, Option<String>>(1)?.unwrap_or_default();
        let name: String = r.get::<_, Option<String>>(2)?.unwrap_or_default();
        let cwd: String = r.get::<_, Option<String>>(3)?.unwrap_or_default();
        let updated_raw: rusqlite::types::Value = r.get(4)?;
        let rollout: String = r.get::<_, Option<String>>(5)?.unwrap_or_default();
        let first_msg: String = r.get::<_, Option<String>>(6)?.unwrap_or_default();
        Ok((id, title, name, cwd, updated_raw, rollout, first_msg))
    }) {
        Ok(iter) => iter,
        Err(_) => return Vec::new(),
    };

    let mut out = Vec::new();
    for row_res in rows {
        let Ok((id, title, name, cwd, updated_raw, rollout, first_msg)) = row_res else {
            continue;
        };
        let sid = id.trim();
        if sid.is_empty() || exclude_ids.contains(sid) {
            continue;
        }
        let raw_title = if !title.trim().is_empty() {
            title.as_str()
        } else {
            first_msg.as_str()
        };
        if is_internal_prompt(raw_title) {
            continue;
        }
        let rollout_trimmed = rollout.trim();
        if !rollout_trimmed.is_empty() && !Path::new(rollout_trimmed).is_file() {
            continue;
        }
        let fallback_title = format!("Codex {}", take_chars(sid, 8));
        let display = index_names
            .get(sid)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let n = name.trim();
                if n.is_empty() { None } else { Some(n) }
            })
            .unwrap_or(raw_title);

        let updated_at = match updated_raw {
            rusqlite::types::Value::Integer(i) => {
                let f = i as f64;
                if f < 1e12 { f } else { f / 1000.0 }
            }
            rusqlite::types::Value::Real(f) => if f < 1e12 { f } else { f / 1000.0 },
            rusqlite::types::Value::Text(s) => parse_iso_str(&s).unwrap_or(0.0),
            _ => 0.0,
        };
        let already = imported_ids.contains(&("codex".to_string(), sid.to_string()));
        out.push(make_conversation(
            &meta,
            sid.to_string(),
            clean_title(display, &fallback_title),
            cwd.trim().to_string(),
            updated_at,
            clean_title(&first_msg, ""),
            already,
        ));
        if out.len() >= limit {
            break;
        }
    }
    out
}

pub fn find_rollout_path(session_id: &str) -> Option<(String, String, String)> {
    let db_path = codex_dir().join("state_5.sqlite");
    if !db_path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let index_names = load_index_names();
    let row = conn
        .query_row(
            "SELECT title, name, cwd, rollout_path, first_user_message FROM threads WHERE id = ?1 LIMIT 1",
            [session_id],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                ))
            },
        )
        .ok()?;
    let (title, name, cwd, rollout, first_msg) = row;
    let raw = index_names
        .get(session_id)
        .map(String::as_str)
        .or_else(|| if !name.trim().is_empty() { Some(name.trim()) } else { None })
        .or_else(|| if !title.trim().is_empty() { Some(title.trim()) } else { None })
        .unwrap_or(first_msg.trim());
    Some((
        clean_title(raw, &format!("Codex {}", take_chars(session_id, 8))),
        cwd.trim().to_string(),
        rollout.trim().to_string(),
    ))
}

pub fn read_messages(rollout_path: &str, max_messages: usize) -> Vec<HarnessMessage> {
    let Ok(file) = File::open(rollout_path) else {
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
        if obj.get("type").and_then(|v| v.as_str()) != Some("response_item") {
            continue;
        }
        let Some(payload) = obj.get("payload").and_then(|v| v.as_object()) else {
            continue;
        };
        if payload.get("type").and_then(|v| v.as_str()) != Some("message") {
            continue;
        }
        let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let mut parts = Vec::new();
        if let Some(arr) = payload.get("content").and_then(|v| v.as_array()) {
            for item in arr {
                let Some(c) = item.as_object() else { continue };
                let ct = c.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if matches!(ct, "input_text" | "output_text" | "text") {
                    if let Some(t) = c.get("text").and_then(|v| v.as_str()) {
                        let ts = t.trim();
                        if !ts.is_empty() {
                            parts.push(ts.to_string());
                        }
                    }
                }
            }
        }
        let mut txt = parts.join("\n").trim().to_string();
        if txt.is_empty() {
            continue;
        }
        if role == "user" && CODEX_NOISE_PREFIXES.iter().any(|p| txt.starts_with(p)) {
            continue;
        }
        if role == "user" {
            if let Some((_, after)) = txt.split_once("## My request:") {
                txt = after.trim().to_string();
            }
        }
        if txt.is_empty() {
            continue;
        }
        let ts = parse_ts_value(obj.get("timestamp"), 0.0);
        messages.push(HarnessMessage {
            role: role.to_string(),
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
