use regex::Regex;
use std::sync::LazyLock;

use crate::domain::project_doc::normalize_doc_category;
use crate::domain::room_doc::normalize_room_doc_relation;
use crate::shared::text::strip_code;

use super::NUMBER_RE;

/// Structured room-document write/update block emitted by non-MCP providers:
///
/// ```text
/// [ROOM_DOC: title=API Security Spec|category=design|summary=SM4-GCM+SM3 design]
/// # 1. Overview
/// ...
/// [/ROOM_DOC]
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomDocDirective {
    pub doc_id: Option<i64>,
    pub title: String,
    pub category: Option<String>,
    pub summary: Option<String>,
    pub parent_doc_id: Option<i64>,
    pub relation: Option<String>,
    pub content: String,
}

pub(super) static ROOM_DOC_OPEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[ROOM_DOC\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});

pub(super) static ROOM_DOC_CLOSE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[/ROOM_DOC\]\s*$").unwrap()
});

pub(super) static ROOM_DOC_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*\[ROOM_DOC\b").unwrap()
});

pub(super) static READ_ROOM_DOC_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^\s*\[READ_ROOM_DOC\s*[:：]\s*([^\]]+?)\s*\]\s*$").unwrap()
});

static TRAILING_DIRECTIVE_GUARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:\[(?:SUMMARY|DONE|NEXT|CITE_DOC|GOAL|GOAL_SHIFT|REROUTE|LEARN|WAIT_USER|NEED_HUMAN)\b|【\s*结论\s*[:：]|(?:HANDOFF|NEXT)\s*[:：])",
    )
    .unwrap()
});

fn parse_room_doc_header(
    raw_header: &str,
) -> (
    Option<i64>,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
) {
    let mut doc_id: Option<i64> = None;
    let mut title = String::new();
    let mut category: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut parent_doc_id: Option<i64> = None;
    let mut relation: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();

    for seg in raw_header.split(['|', '｜']) {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=').or_else(|| trimmed.split_once('＝')) {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "id" | "doc_id" => {
                    if let Some(m) = NUMBER_RE.find(val) {
                        if let Ok(n) = m.as_str().parse::<i64>() {
                            if n > 0 {
                                doc_id = Some(n);
                            }
                        }
                    }
                }
                "parent" | "parent_doc_id" => {
                    if let Some(m) = NUMBER_RE.find(val) {
                        if let Ok(n) = m.as_str().parse::<i64>() {
                            if n > 0 {
                                parent_doc_id = Some(n);
                            }
                        }
                    }
                }
                "relation" => {
                    relation = Some(normalize_room_doc_relation(val).to_string());
                }
                "title" => {
                    title = val.to_string();
                }
                "category" => {
                    category = Some(normalize_doc_category(val).to_string());
                }
                "summary" => {
                    summary = Some(val.to_string());
                }
                _ => {}
            }
        } else {
            positional.push(trimmed.to_string());
        }
    }

    if title.is_empty() {
        if let Some(first) = positional.first() {
            if let Some(rest) = first.strip_prefix('#') {
                if let Ok(n) = rest.trim().parse::<i64>() {
                    if n > 0 && doc_id.is_none() {
                        doc_id = Some(n);
                    }
                } else {
                    title = first.clone();
                }
            } else {
                title = first.clone();
            }
        }
    }

    (doc_id, title, category, summary, parent_doc_id, relation)
}

/// Extract all `[ROOM_DOC: ...]...[/ROOM_DOC]` blocks outside outer Markdown code fences.
/// Nested code fences *inside* a `[ROOM_DOC]` body are preserved verbatim.
pub fn extract_room_doc_directives(text: &str) -> Vec<RoomDocDirective> {
    let mut results = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    let mut in_outer_fence = false;

    while i < lines.len() {
        let line = lines[i];
        if line.trim_start().starts_with("```") {
            in_outer_fence = !in_outer_fence;
            i += 1;
            continue;
        }
        if !in_outer_fence {
            if let Some(caps) = ROOM_DOC_OPEN_RE.captures(line) {
                let raw_header = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let (doc_id, mut title, category, summary, parent_doc_id, relation) =
                    parse_room_doc_header(raw_header);
                i += 1;
                let mut body_lines: Vec<&str> = Vec::new();
                let mut in_inner_fence = false;
                while i < lines.len() {
                    let cur = lines[i];
                    if cur.trim_start().starts_with("```") {
                        in_inner_fence = !in_inner_fence;
                        body_lines.push(cur);
                        i += 1;
                        continue;
                    }
                    if !in_inner_fence && ROOM_DOC_CLOSE_RE.is_match(cur) {
                        i += 1;
                        break;
                    }
                    if !in_inner_fence && ROOM_DOC_OPEN_RE.is_match(cur) {
                        break;
                    }
                    body_lines.push(cur);
                    i += 1;
                }
                while let Some(last) = body_lines.last() {
                    let t = last.trim();
                    if t.is_empty() || TRAILING_DIRECTIVE_GUARD_RE.is_match(t) {
                        body_lines.pop();
                    } else {
                        break;
                    }
                }
                let content = body_lines.join("\n").trim().to_string();
                if content.is_empty() {
                    continue;
                }
                if title.is_empty() && doc_id.is_none() {
                    title = content
                        .lines()
                        .map(|l| l.trim().trim_start_matches(['#', ' ']).trim())
                        .find(|l| !l.is_empty() && !l.starts_with("```"))
                        .unwrap_or("Untitled Document")
                        .chars()
                        .take(48)
                        .collect();
                }
                results.push(RoomDocDirective {
                    doc_id,
                    title,
                    category,
                    summary,
                    parent_doc_id,
                    relation,
                    content,
                });
                continue;
            }
        }
        i += 1;
    }

    results
}

/// Strip all `[ROOM_DOC: ...]...[/ROOM_DOC]` blocks (and unclosed trailing blocks) outside outer
/// Markdown code fences while preserving any trailing platform directives or outer prose.
pub fn strip_room_doc_blocks(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut i = 0usize;
    let mut in_outer_fence = false;

    while i < lines.len() {
        let line = lines[i];
        if line.trim_start().starts_with("```") {
            in_outer_fence = !in_outer_fence;
            kept.push(line);
            i += 1;
            continue;
        }
        if !in_outer_fence && ROOM_DOC_OPEN_RE.is_match(line) {
            i += 1;
            let mut in_inner_fence = false;
            let mut closed = false;
            let mut trailing_after_unclosed: Vec<&str> = Vec::new();
            while i < lines.len() {
                let cur = lines[i];
                if cur.trim_start().starts_with("```") {
                    in_inner_fence = !in_inner_fence;
                    i += 1;
                    continue;
                }
                if !in_inner_fence && ROOM_DOC_CLOSE_RE.is_match(cur) {
                    i += 1;
                    closed = true;
                    break;
                }
                if !in_inner_fence && ROOM_DOC_OPEN_RE.is_match(cur) {
                    closed = true;
                    break;
                }
                if !in_inner_fence && TRAILING_DIRECTIVE_GUARD_RE.is_match(cur.trim()) {
                    trailing_after_unclosed.push(cur);
                } else if !cur.trim().is_empty() {
                    trailing_after_unclosed.clear();
                }
                i += 1;
            }
            if !closed && !trailing_after_unclosed.is_empty() {
                kept.extend(trailing_after_unclosed);
            }
            continue;
        }
        if !in_outer_fence && ROOM_DOC_CLOSE_RE.is_match(line) {
            i += 1;
            continue;
        }
        kept.push(line);
        i += 1;
    }

    kept.join("\n")
}

/// Detect whether raw streaming text currently has an open/in-progress `[ROOM_DOC` block.
pub fn has_streaming_room_doc_block(text: &str) -> bool {
    let mut in_outer_fence = false;
    let mut open = false;
    for line in text.lines() {
        if !open && line.trim_start().starts_with("```") {
            in_outer_fence = !in_outer_fence;
            continue;
        }
        if !in_outer_fence {
            if ROOM_DOC_START_RE.is_match(line) {
                open = true;
            } else if open && ROOM_DOC_CLOSE_RE.is_match(line) {
                open = false;
            }
        }
    }
    open
}

/// Extract `[READ_ROOM_DOC: #1, #2]` IDs (strictly outside code blocks).
pub fn extract_read_room_doc_ids(text: &str, max_count: usize) -> Vec<i64> {
    let cleaned = strip_code(text);
    let mut ids = Vec::new();
    for caps in READ_ROOM_DOC_LINE_RE.captures_iter(&cleaned) {
        let body = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        for m in NUMBER_RE.find_iter(body) {
            if let Ok(n) = m.as_str().parse::<i64>() {
                if n > 0 && !ids.contains(&n) {
                    ids.push(n);
                    if ids.len() >= max_count {
                        return ids;
                    }
                }
            }
        }
    }
    ids
}
