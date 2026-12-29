use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::domain::maintenance::{CleanupRuleEstimate, CleanupRuleOutcome};
use crate::infra::maintenance::rule::{CleanupRule, MaintenanceContext};

fn extract_upload_filename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed
        .strip_prefix("uploads/")
        .or_else(|| trimmed.strip_prefix("/uploads/"))
        .or_else(|| trimmed.strip_prefix("uploads\\"))
    {
        let name = rest.split(['?', '#']).next().unwrap_or("").trim();
        if !name.is_empty() && !name.contains('/') && !name.contains('\\') {
            return Some(name.to_string());
        }
    }
    Path::new(trimmed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn collect_referenced_upload_names(ctx: &MaintenanceContext<'_>) -> HashSet<String> {
    let mut referenced = HashSet::new();

    if let Some(name) = extract_upload_filename(ctx.user_avatar_url) {
        referenced.insert(name);
    }

    // Grab raw SQLite strings in one brief lock, then release `db.lock()` BEFORE parsing JSON
    // or scanning document contents so interactive UI queries never contend on SQLite mutex.
    let (raw_attachments, raw_avatars, raw_docs) = {
        let conn = ctx.db.lock();

        let attachments: Vec<String> = conn
            .prepare("SELECT attachments_json FROM messages WHERE attachments_json != '[]' AND attachments_json != ''")
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(0))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();

        let mut avatars: Vec<String> = conn
            .prepare("SELECT avatar_url FROM rooms WHERE avatar_url != ''")
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(0))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT avatar_emoji FROM agents WHERE avatar_emoji LIKE '/api/uploads/%' OR avatar_emoji LIKE 'uploads/%'",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                avatars.extend(rows.flatten());
            }
        }

        let mut docs: Vec<String> = conn
            .prepare(
                "SELECT content || '\n' || draft_content FROM project_docs WHERE content LIKE '%uploads/%' OR draft_content LIKE '%uploads/%'",
            )
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map([], |row| row.get::<_, String>(0))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        if let Ok(mut stmt) = conn.prepare("SELECT content FROM room_docs WHERE content LIKE '%uploads/%'") {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                docs.extend(rows.flatten());
            }
        }

        (attachments, avatars, docs)
    };

    // 1. All attachments referenced by existing messages
    for raw in raw_attachments {
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) {
            for item in items {
                if let Some(url) = item.get("url").and_then(|v| v.as_str()) {
                    if let Some(name) = extract_upload_filename(url) {
                        referenced.insert(name);
                    }
                }
                if let Some(path) = item.get("path").and_then(|v| v.as_str()) {
                    if let Some(name) = extract_upload_filename(path) {
                        referenced.insert(name);
                    }
                }
            }
        }
    }

    // 2. Custom room avatars
    for raw in raw_avatars {
        if let Some(name) = extract_upload_filename(&raw) {
            referenced.insert(name);
        }
    }

    // 3. Any upload links embedded inside Project Space documents
    for content in raw_docs {
        let mut rest = content.as_str();
        while let Some(idx) = rest.find("uploads/") {
            let after = &rest[idx + "uploads/".len()..];
            let end = after
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '>' | '?' | '#')
                })
                .unwrap_or(after.len());
            let fname = after[..end].trim();
            if !fname.is_empty() && !fname.contains('/') && !fname.contains('\\') {
                referenced.insert(fname.to_string());
            }
            rest = &after[end..];
        }
    }

    referenced
}

fn find_orphan_files(ctx: &MaintenanceContext<'_>) -> Vec<(PathBuf, u64)> {
    if !ctx.paths.uploads_dir.is_dir() {
        return Vec::new();
    }
    let referenced = collect_referenced_upload_names(ctx);
    let mut orphans = Vec::new();

    if let Ok(entries) = std::fs::read_dir(&ctx.paths.uploads_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(name) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            if referenced.contains(&name) {
                continue;
            }
            if !MaintenanceContext::is_older_than(meta.modified().ok(), ctx.orphan_grace_secs) {
                continue;
            }
            orphans.push((path, meta.len()));
        }
    }

    orphans
}

/// Safely removes files in `AppData/uploads/` that have zero references across messages,
/// room avatars, project docs, and user profile avatar, and are past the 24h safety grace window.
pub struct OrphanUploadsRule;

impl CleanupRule for OrphanUploadsRule {
    fn id(&self) -> &'static str {
        "orphan_uploads"
    }

    fn scan(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleEstimate {
        let orphans = find_orphan_files(ctx);
        let bytes = orphans.iter().map(|(_, b)| *b).sum();
        CleanupRuleEstimate {
            rule_id: self.id().to_string(),
            item_count: orphans.len() as u64,
            reclaimable_bytes: bytes,
        }
    }

    fn clean(&self, ctx: &MaintenanceContext<'_>) -> CleanupRuleOutcome {
        let orphans = find_orphan_files(ctx);
        let mut removed = 0u64;
        let mut freed = 0u64;
        for (path, size) in orphans {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
                freed = freed.saturating_add(size);
            }
        }
        CleanupRuleOutcome {
            rule_id: self.id().to_string(),
            removed_count: removed,
            freed_bytes: freed,
            skipped_reason: String::new(),
        }
    }
}
