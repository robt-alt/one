use http::StatusCode;
use rusqlite::params;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

use crate::infra::remote::static_files::{serve_upload_file_strict, StaticFileResponse};
use crate::infra::sqlite::Database;

/// Resource ownership verdict for a managed upload filename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadAccessDecision {
    /// Accessible across spaces (e.g. shared agent avatar, user profile avatar, or newly staged upload).
    AllowGlobal,
    /// Bound to specific active space IDs.
    AllowSpaces(HashSet<String>),
    /// Referenced exclusively by deleted/missing spaces or invalid ownership.
    DenyScope,
}

/// Inspect SQLite references for `filename` to determine which active spaces own this upload.
pub fn resolve_upload_ownership(db: &Database, filename: &str) -> UploadAccessDecision {
    let conn = db.lock();

    let active_spaces: HashSet<String> = conn
        .prepare("SELECT id FROM spaces")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get::<_, String>(0))
                .ok()
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();

    let needle_plain = format!("%uploads/{filename}%");
    let needle_api = format!("%/api/uploads/{filename}%");
    let needle_file = format!("%{filename}%");

    // 1. Global user/agent avatar assets are shared across spaces (D84).
    let is_agent_avatar: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM agents
                WHERE avatar_emoji LIKE ?1 OR avatar_emoji LIKE ?2
             )",
            params![needle_plain, needle_api],
            |row| row.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    if is_agent_avatar {
        return UploadAccessDecision::AllowGlobal;
    }

    let is_user_avatar: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM app_settings
                WHERE key = 'user_avatar_url' AND (value LIKE ?1 OR value LIKE ?2 OR value = ?3)
             )",
            params![needle_plain, needle_api, filename],
            |row| row.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false);
    if is_user_avatar {
        return UploadAccessDecision::AllowGlobal;
    }

    let mut matched_spaces = HashSet::new();
    let mut saw_any_space_scoped_ref = false;

    // 2. Message attachments -> join room space_id
    if let Ok(mut stmt) = conn.prepare(
        "SELECT m.attachments_json, COALESCE(r.space_id, '')
         FROM messages m
         LEFT JOIN rooms r ON r.id = m.room_id
         WHERE m.attachments_json LIKE ?1",
    ) {
        if let Ok(rows) = stmt.query_map(params![needle_file], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            for (raw_json, space_id) in rows.flatten() {
                if attachment_json_contains_file(&raw_json, filename) {
                    saw_any_space_scoped_ref = true;
                    if !space_id.is_empty() && active_spaces.contains(&space_id) {
                        matched_spaces.insert(space_id);
                    }
                }
            }
        }
    }

    // 3. Room avatars
    if let Ok(mut stmt) = conn.prepare(
        "SELECT space_id FROM rooms WHERE avatar_url LIKE ?1 OR avatar_url LIKE ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![needle_plain, needle_api], |row| {
            row.get::<_, String>(0)
        }) {
            for space_id in rows.flatten() {
                saw_any_space_scoped_ref = true;
                if active_spaces.contains(&space_id) {
                    matched_spaces.insert(space_id);
                }
            }
        }
    }

    // 4. Project docs (space-scoped)
    if let Ok(mut stmt) = conn.prepare(
        "SELECT space_id FROM project_docs
         WHERE content LIKE ?1 OR draft_content LIKE ?1 OR content LIKE ?2 OR draft_content LIKE ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![needle_plain, needle_api], |row| {
            row.get::<_, String>(0)
        }) {
            for space_id in rows.flatten() {
                saw_any_space_scoped_ref = true;
                if active_spaces.contains(&space_id) {
                    matched_spaces.insert(space_id);
                }
            }
        }
    }

    // 5. Room docs -> join room space_id
    if let Ok(mut stmt) = conn.prepare(
        "SELECT COALESCE(r.space_id, '')
         FROM room_docs d
         LEFT JOIN rooms r ON r.id = d.room_id
         WHERE d.content LIKE ?1 OR d.content LIKE ?2",
    ) {
        if let Ok(rows) = stmt.query_map(params![needle_plain, needle_api], |row| {
            row.get::<_, String>(0)
        }) {
            for space_id in rows.flatten() {
                saw_any_space_scoped_ref = true;
                if !space_id.is_empty() && active_spaces.contains(&space_id) {
                    matched_spaces.insert(space_id);
                }
            }
        }
    }

    if !saw_any_space_scoped_ref {
        // Newly uploaded draft attachment not yet attached to a message.
        UploadAccessDecision::AllowGlobal
    } else if matched_spaces.is_empty() {
        // Only referenced by deleted rooms/spaces.
        UploadAccessDecision::DenyScope
    } else {
        UploadAccessDecision::AllowSpaces(matched_spaces)
    }
}

/// Serve a managed upload after caller authentication, space ownership authorization,
/// symlink rejection, and strict root containment checks.
pub async fn serve_authorized_upload(
    db: &Database,
    uploads_dir: &Path,
    raw_name: &str,
    requested_space_id: Option<&str>,
) -> StaticFileResponse {
    let trimmed = raw_name.trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return StaticFileResponse {
            status: StatusCode::BAD_REQUEST,
            content_type: "application/json; charset=utf-8".to_string(),
            cache_control: "private, no-store".to_string(),
            body: bytes::Bytes::from_static(
                br#"{"error":{"code":"remote.invalid_upload_path","detail":"Invalid upload path"}}"#,
            ),
        };
    }

    // Check space ownership before reading file bytes.
    let decision = resolve_upload_ownership(db, trimmed);
    let clean_req_space = requested_space_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let authorized = match decision {
        UploadAccessDecision::AllowGlobal => true,
        UploadAccessDecision::AllowSpaces(spaces) => match clean_req_space {
            Some(req_space) => spaces.contains(req_space),
            None => true,
        },
        UploadAccessDecision::DenyScope => false,
    };

    if !authorized {
        return StaticFileResponse {
            status: StatusCode::FORBIDDEN,
            content_type: "application/json; charset=utf-8".to_string(),
            cache_control: "private, no-store".to_string(),
            body: bytes::Bytes::from_static(
                br#"{"error":{"code":"remote.upload_scope_denied","detail":"Upload is outside authorized space scope"}}"#,
            ),
        };
    }

    serve_upload_file_strict(uploads_dir, trimmed).await
}

fn attachment_json_contains_file(raw_json: &str, filename: &str) -> bool {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw_json) else {
        return false;
    };
    items.iter().any(|item| {
        for field in ["url", "path"] {
            if let Some(val) = item.get(field).and_then(Value::as_str) {
                let cleaned = val.split(['?', '#']).next().unwrap_or("");
                if Path::new(cleaned)
                    .file_name()
                    .and_then(|n| n.to_str())
                    == Some(filename)
                {
                    return true;
                }
            }
        }
        false
    })
}
