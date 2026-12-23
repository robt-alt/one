use std::collections::HashSet;

use crate::domain::harness::{HarnessConversation, HarnessMessage, HarnessPreview};
use crate::infra::importer::common::source_meta;
use crate::infra::importer::{antigravity, codex, qoder};
use crate::shared::error::{AppError, AppResult};
use crate::shared::paths::folder_base_name;

pub fn list_harness_conversations(
    source: &str,
    query: &str,
    exclude_ids: &HashSet<String>,
    imported_ids: &HashSet<(String, String)>,
    limit: usize,
) -> Vec<HarnessConversation> {
    let per_source = if source == "all" {
        (limit / 2).max(35)
    } else {
        limit
    };
    let mut results = Vec::new();
    if source == "all" || source == "codex" {
        results.extend(codex::list_conversations(exclude_ids, imported_ids, per_source));
    }
    if source == "all" || source == "qodercli" {
        results.extend(qoder::list_conversations(exclude_ids, imported_ids, per_source));
    }
    if source == "all" || source == "agy_desktop" {
        results.extend(antigravity::list_conversations(
            "agy_desktop",
            exclude_ids,
            imported_ids,
            per_source,
        ));
    }
    if source == "all" || source == "agy_cli" {
        results.extend(antigravity::list_conversations(
            "agy_cli",
            exclude_ids,
            imported_ids,
            per_source,
        ));
    }

    let q = query.trim().to_ascii_lowercase();
    if !q.is_empty() {
        results.retain(|item| {
            item.title.to_ascii_lowercase().contains(&q)
                || item.project_name.to_ascii_lowercase().contains(&q)
                || item.cwd.to_ascii_lowercase().contains(&q)
                || item.label.to_ascii_lowercase().contains(&q)
        });
    }

    results.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
    results.truncate(limit);
    results
}

pub fn load_harness_conversation(
    source: &str,
    session_id: &str,
    max_messages: usize,
) -> AppResult<(HarnessPreview, Vec<HarnessMessage>)> {
    let Some(meta) = source_meta(source) else {
        return Err(AppError::invalid("importer.unsupported_source").with_param("source", source));
    };
    let (title, cwd, msgs) = match source {
        "codex" => {
            let (t, c, rollout) = codex::find_rollout_path(session_id)
                .ok_or_else(|| AppError::not_found("importer.conversation_not_found"))?;
            let m = codex::read_messages(&rollout, max_messages);
            (t, c, m)
        }
        "qodercli" => {
            let (t, c, path) = qoder::find_session_file(session_id)
                .ok_or_else(|| AppError::not_found("importer.conversation_not_found"))?;
            let m = qoder::read_messages(&path, max_messages);
            (t, c, m)
        }
        "agy_desktop" | "agy_cli" => {
            let (t, path) = antigravity::find_session_file(source, session_id)
                .ok_or_else(|| AppError::not_found("importer.conversation_not_found"))?;
            let m = antigravity::read_messages(&path, max_messages);
            (t, String::new(), m)
        }
        _ => return Err(AppError::invalid("importer.unsupported_source")),
    };

    let preview = HarnessPreview {
        source: meta.source,
        label: meta.label,
        provider: meta.provider,
        supports_native_fork: meta.supports_native_fork,
        clone_mode: meta.clone_mode,
        session_id: session_id.to_string(),
        title,
        project_name: folder_base_name(&cwd),
        cwd,
        total_messages: msgs.len(),
        messages: msgs.clone(),
    };
    Ok((preview, msgs))
}
